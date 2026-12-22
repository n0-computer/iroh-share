mod control;
mod dns_records;
mod names;
mod paths;
mod recovery;
mod transfer;
mod uploads;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use iroh::{endpoint::presets, protocol::Router, Endpoint};
use iroh_blobs::{store::fs::FsStore, BlobsProtocol, Hash};
use iroh_share_proto::client::ControlClient;
use iroh_share_proto::{
    ControlMessage, DiscoveryMode, DownloadSource, Job, JobKind, JobState, NameTarget, RpcResult,
    Url, WatchEvent,
};
use irpc::WithChannels;
use n0_daemon::{Daemon, DaemonCommand, DaemonCtx, Scope};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::sync::{mpsc, watch};

/// The name of the program, its service and its directories.
const NAME: &str = "iroh-share";

/// The launchd label of the service, and the bundle identifier of the macOS app.
const LABEL: &str = "computer.n0.iroh-share";

/// How long `control pair-gui` waits for the daemon to answer.
const READY_TIMEOUT: Duration = Duration::from_secs(45);

#[derive(Parser)]
struct Args {
    /// State directory. Defaults to the data directory of the user service.
    #[arg(long)]
    state_dir: Option<PathBuf>,
    #[command(subcommand)]
    command: CommandLine,
}

#[derive(Subcommand)]
enum CommandLine {
    /// Run the daemon in the foreground, as the service does.
    Daemon {
        /// Disable public Mainline announcements; direct tickets still work.
        #[arg(long)]
        no_announce: bool,
        /// Do not print a first-start invitation (for the service).
        #[arg(long)]
        no_pairing_ticket: bool,
        /// Public folder for ticket imports (defaults to Downloads/Iroh Share).
        #[arg(long)]
        import_dir: Option<PathBuf>,
    },
    Share {
        path: PathBuf,
        /// Include the directory basename in collection paths.
        #[arg(long)]
        include_directory_name: bool,
    },
    Download {
        /// Collection blake3.net URL, z32/hex hash, or blob ticket.
        source: DownloadSource,
        target: PathBuf,
        /// Also discover providers if the supplied ticket's provider cannot complete the download.
        #[arg(long)]
        discover: bool,
    },
    List,
    /// Rescan a local directory followed by a managed name.
    Refresh {
        id: u64,
    },
    Control {
        #[command(subcommand)]
        command: ControlCommand,
    },
    Names {
        #[command(subcommand)]
        command: NameCommand,
    },
    Watch,
    Remove {
        id: u64,
    },
    /// Install and control the daemon as a service, started at login.
    Service {
        #[command(subcommand)]
        op: DaemonCommand,
    },
}

#[derive(Subcommand)]
enum ControlCommand {
    /// Gracefully stop the daemon.
    Stop,
    /// Print a one-client pairing ticket for the TUI.
    Pair,
    Id,
    Endpoint,
    List,
    Allow {
        endpoint: iroh_share_proto::EndpointId,
    },
    Revoke {
        endpoint: iroh_share_proto::EndpointId,
    },
    /// Pair this account's GUI with the local daemon, unless the GUI has a daemon already.
    PairGui {
        /// The GUI's config directory. Defaults to the GUI's own.
        #[arg(long)]
        gui_config_dir: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum NameCommand {
    /// Export all pkarr keys and signed records to a new ZIP file on this computer.
    Export {
        output: PathBuf,
    },
    /// Export one name's pkarr key and signed record to a new ZIP file on this computer.
    ExportName {
        label: String,
        output: PathBuf,
    },
    /// Restore names from a ZIP written by `export` or `export-name`.
    Import {
        archive: PathBuf,
    },
    Create {
        label: String,
        #[command(flatten)]
        target: TargetArgs,
    },
    Update {
        label: String,
        #[command(flatten)]
        target: TargetArgs,
    },
    List,
    Remove {
        label: String,
    },
}
#[derive(clap::Args)]
#[group(required = true, multiple = false)]
struct TargetArgs {
    #[arg(long)]
    url: Option<Url>,
    #[arg(long)]
    job: Option<u64>,
}
impl TargetArgs {
    fn into_target(self) -> NameTarget {
        match self.url {
            Some(url) => NameTarget::Url(url),
            None => NameTarget::Job(self.job.expect("clap requires a target")),
        }
    }
}

struct Actor {
    rx: mpsc::Receiver<ControlMessage>,
    jobs: BTreeMap<u64, Job>,
    tasks: BTreeMap<u64, tokio::task::JoinHandle<()>>,
    names: names::Names,
    checkpoints_tx: mpsc::Sender<recovery::Checkpoint>,
    checkpoints_rx: mpsc::Receiver<recovery::Checkpoint>,
    name_updates_rx: mpsc::Receiver<names::Published>,
    store: FsStore,
    endpoint: Endpoint,
    access: control::Access,
    pairing: control::Pairing,
    watchers: Vec<irpc::channel::mpsc::Sender<RpcResult<WatchEvent>>>,
    refreshes: BTreeMap<u64, mpsc::Sender<()>>,
    imports_dir: PathBuf,
    updates_tx: mpsc::Sender<Job>,
    updates_rx: mpsc::Receiver<Job>,
    uploads: watch::Receiver<BTreeMap<Hash, u32>>,
    announcements: watch::Sender<std::collections::HashSet<Hash>>,
    /// Per-data announcement settings, for `WatchAnnounce` streams.
    announce_settings: watch::Sender<iroh_share_proto::AnnounceSnapshot>,
}

impl Actor {
    async fn run(mut self, mut shutdown: watch::Receiver<bool>) {
        let mut upload_tick = tokio::time::interval(Duration::from_millis(250));
        loop {
            let message = tokio::select! {
                _ = shutdown.changed() => break,
                _ = upload_tick.tick() => {
                    let mut changed = Vec::new();
                    for job in self.jobs.values_mut() {
                        if let JobState::Seeding { ticket, active_uploads } = &mut job.state {
                            let count = self.uploads.borrow().get(&ticket.hash()).copied().unwrap_or(0);
                            if *active_uploads != count {
                                *active_uploads = count;
                                changed.push(job.clone());
                            }
                        }
                    }
                    for job in changed {
                        self.broadcast(WatchEvent::JobUpdated(Box::new(job))).await;
                    }
                    continue;
                }
                message = self.rx.recv() => match message { Some(message) => message, None => break },
                Some(checkpoint) = self.checkpoints_rx.recv() => {
                    let result = self.names.checkpoint(checkpoint.id, checkpoint.phase).map_err(|e| e.to_string());
                    let _ = checkpoint.ack.send(result);
                    continue;
                }
                Some(update) = self.name_updates_rx.recv() => {
                    if let Some(name) = self.names.published(update) {
                        self.broadcast(WatchEvent::NameUpdated(Box::new(name))).await;
                    }
                    continue;
                }
                update = self.updates_rx.recv() => {
                    if let Some(job) = update {
                        if let std::collections::btree_map::Entry::Occupied(mut entry) = self.jobs.entry(job.id) {
                            entry.insert(job.clone());
                            self.refresh_announcements();
                            self.refresh_names().await;
                            self.broadcast(WatchEvent::JobUpdated(Box::new(job))).await;
                        }
                    }
                    continue;
                }
            };
            match message {
                ControlMessage::Shutdown(message) => {
                    let _ = message.tx.send(Ok(())).await;
                    break;
                }
                ControlMessage::GetGateway(message) => {
                    let _ = message.tx.send(Ok(removed_gateway())).await;
                }
                ControlMessage::SetGateway(message) => {
                    let _ = message.tx.send(Err(GATEWAY_REMOVED.to_owned())).await;
                }
                ControlMessage::CreatePairingTicket(message) => {
                    let ticket = self.pairing.issue(control::pairing_address(&self.endpoint));
                    let _ = message.tx.send(Ok(ticket)).await;
                }
                ControlMessage::CompletePath(message) => {
                    // Directory I/O must not hold up Watch events or other control requests.
                    tokio::spawn(async move {
                        let result = tokio::task::spawn_blocking(move || {
                            paths::complete(&message.inner.path)
                        })
                        .await
                        .map_err(anyhow::Error::from)
                        .and_then(|result| result)
                        .map_err(|error| format!("{error:#}"));
                        let _ = message.tx.send(result).await;
                    });
                }
                ControlMessage::AllowControl(message) => {
                    let result = self
                        .access
                        .update(message.inner.endpoint, true)
                        .map_err(|e| e.to_string());
                    let _ = message.tx.send(result).await;
                }
                ControlMessage::RevokeControl(message) => {
                    let result = self
                        .access
                        .update(message.inner.endpoint, false)
                        .map_err(|e| e.to_string());
                    let _ = message.tx.send(result).await;
                }
                ControlMessage::ListControl(message) => {
                    let _ = message.tx.send(Ok(self.access.list())).await;
                }

                ControlMessage::CreateName(message) => {
                    let WithChannels { inner, tx, .. } = message;
                    let result = {
                        self.names
                            .set(inner.label, inner.target, true, &self.jobs)
                            .map_err(|e| e.to_string())
                    };
                    if let Ok(name) = &result {
                        self.broadcast(WatchEvent::NameUpdated(Box::new(name.clone())))
                            .await;
                    }
                    let _ = tx.send(result).await;
                }
                ControlMessage::UpdateName(message) => {
                    let WithChannels { inner, tx, .. } = message;
                    let result = {
                        self.names
                            .set(inner.label, inner.target, false, &self.jobs)
                            .map_err(|e| e.to_string())
                    };
                    if let Ok(name) = &result {
                        self.broadcast(WatchEvent::NameUpdated(Box::new(name.clone())))
                            .await;
                    }
                    let _ = tx.send(result).await;
                }
                ControlMessage::ExportNames(message) => {
                    let result = self.names.export_zip().map_err(|e| e.to_string());
                    let _ = message.tx.send(result).await;
                }
                ControlMessage::ExportName(message) => {
                    let WithChannels { inner, tx, .. } = message;
                    let result = self
                        .names
                        .export_name(&inner.label)
                        .map_err(|e| e.to_string());
                    let _ = tx.send(result).await;
                }
                ControlMessage::ImportNames(message) => {
                    let WithChannels { inner, tx, .. } = message;
                    let result = self
                        .names
                        .import_zip(&inner.archive, &self.jobs)
                        .map_err(|e| format!("{e:#}"));
                    if let Ok(outcomes) = &result {
                        for name in self.names.list() {
                            let imported = outcomes.iter().any(|o| {
                                matches!(&o.outcome, iroh_share_proto::ImportOutcome::Imported { label } if *label == name.label)
                            });
                            if imported {
                                self.broadcast(WatchEvent::NameUpdated(Box::new(name)))
                                    .await;
                            }
                        }
                    }
                    let _ = tx.send(result).await;
                }
                ControlMessage::ListNames(message) => {
                    let result = { Ok(self.names.list()) };
                    let _ = message.tx.send(result).await;
                }
                ControlMessage::RemoveName(message) => {
                    let WithChannels { inner, tx, .. } = message;
                    let result = {
                        self.names
                            .remove(&inner.label, &self.jobs)
                            .map_err(|e| e.to_string())
                    };
                    if result.is_ok() {
                        self.broadcast(WatchEvent::NameRemoved { label: inner.label })
                            .await;
                    }
                    let _ = tx.send(result).await;
                }
                ControlMessage::GetImportDirectory(message) => {
                    let _ = message.tx.send(Ok(self.imports_dir.clone())).await;
                }
                ControlMessage::Import(message) => {
                    let result = self
                        .import_ticket(message.inner.source, message.inner.id, None, None)
                        .await;
                    self.imported(&result).await;
                    let _ = message.tx.send(result).await;
                }
                ControlMessage::ImportWithOptions(message) => {
                    let WithChannels { inner, tx, .. } = message;
                    let result = self
                        .import_ticket(
                            inner.source,
                            inner.id,
                            Some(inner.include_directory_name),
                            Some(inner.announce),
                        )
                        .await;
                    self.imported(&result).await;
                    let _ = tx.send(result).await;
                }
                ControlMessage::SetAnnounce(message) => {
                    let WithChannels { inner, tx, .. } = message;
                    let result = if self.jobs.contains_key(&inner.id) {
                        self.names
                            .set_announce(inner.id, inner.announce)
                            .map_err(|e| e.to_string())
                    } else {
                        Err("This data is no longer available".into())
                    };
                    self.refresh_announcements();
                    let _ = tx.send(result).await;
                }
                ControlMessage::WatchAnnounce(message) => {
                    let mut settings = self.announce_settings.subscribe();
                    tokio::spawn(async move {
                        loop {
                            let snapshot = settings.borrow_and_update().clone();
                            if message.tx.send(Ok(snapshot)).await.is_err() {
                                break;
                            }
                            tokio::select! {
                                changed = settings.changed() => if changed.is_err() { break },
                                _ = message.tx.closed() => break,
                            }
                        }
                    });
                }
                ControlMessage::Refresh(message) => {
                    let result = self.request_refresh(message.inner.id);
                    let _ = message.tx.send(result).await;
                }
                ControlMessage::Share(message) => {
                    let WithChannels { inner, tx, .. } = message;
                    let result = {
                        self.start(JobKind::Share {
                            path: inner.path,
                            include_directory_name: inner.include_directory_name,
                        })
                    };
                    if let Ok(job) = &result {
                        self.broadcast(WatchEvent::JobUpdated(Box::new(job.clone())))
                            .await;
                    }
                    let _ = tx.send(result).await;
                }
                ControlMessage::Download(message) => {
                    let WithChannels { inner, tx, .. } = message;
                    let result = {
                        self.start(JobKind::Download {
                            source: inner.source,
                            target: inner.target,
                        })
                    };
                    if let Ok(job) = &result {
                        self.broadcast(WatchEvent::JobUpdated(Box::new(job.clone())))
                            .await;
                    }
                    let _ = tx.send(result).await;
                }
                ControlMessage::List(message) => {
                    let jobs = { Ok(self.jobs.values().cloned().collect()) };
                    let _ = message.tx.send(jobs).await;
                }
                ControlMessage::Remove(message) => {
                    let WithChannels { inner, tx, .. } = message;
                    if self.jobs.contains_key(&inner.id) {
                        if let Err(error) = self.names.forget_job(inner.id) {
                            let _ = tx.send(Err(error.to_string())).await;
                            continue;
                        }
                    }
                    let result = if self.jobs.remove(&inner.id).is_some() {
                        self.refreshes.remove(&inner.id);
                        if let Some(task) = self.tasks.remove(&inner.id) {
                            task.abort();
                            let _ = task.await;
                        }
                        if let Err(error) = self
                            .store
                            .tags()
                            .delete(format!("iroh-share/data/{}", inner.id))
                            .await
                        {
                            tracing::warn!(%error, "Cannot remove persistent data tag");
                        }
                        if let Err(error) = self
                            .store
                            .tags()
                            .delete(format!("iroh-share/previous/{}", inner.id))
                            .await
                        {
                            tracing::warn!(%error, "Cannot remove previous content tag");
                        }
                        self.refresh_announcements();
                        self.refresh_names().await;
                        self.broadcast(WatchEvent::JobRemoved { id: inner.id })
                            .await;
                        Ok(())
                    } else {
                        Err(format!("unknown job {}", inner.id))
                    };
                    let _ = tx.send(result).await;
                }
                ControlMessage::Watch(message) => {
                    let tx = message.tx;
                    let mut alive = true;
                    for job in self.jobs.values() {
                        if !send_update(&tx, WatchEvent::JobUpdated(Box::new(job.clone()))).await {
                            alive = false;
                            break;
                        }
                    }
                    if alive {
                        for name in self.names.list() {
                            if !send_update(&tx, WatchEvent::NameUpdated(Box::new(name))).await {
                                alive = false;
                                break;
                            }
                        }
                    }
                    if alive {
                        alive =
                            send_update(&tx, WatchEvent::GatewayUpdated(removed_gateway())).await;
                    }
                    if alive && send_update(&tx, WatchEvent::SnapshotComplete).await {
                        self.watchers.push(tx);
                    }
                }
            }
        }
        for task in self.tasks.values() {
            task.abort();
        }
        for (_, task) in self.tasks {
            let _ = task.await;
        }
    }

    async fn refresh_names(&mut self) {
        match self.names.refresh(&self.jobs) {
            Ok(names) => {
                for name in names {
                    self.broadcast(WatchEvent::NameUpdated(Box::new(name)))
                        .await;
                }
            }
            Err(error) => tracing::error!(%error, "Cannot update pkarr names"),
        }
    }

    fn refresh_announcements(&self) {
        let snapshot = self.names.announce_snapshot();
        self.announcements.send_replace(
            self.jobs
                .values()
                .filter(|job| !snapshot.disabled.contains(&job.id))
                .filter_map(|job| match &job.state {
                    JobState::Seeding { ticket, .. } => Some(ticket.hash()),
                    _ => None,
                })
                .collect(),
        );
        self.announce_settings.send_if_modified(|current| {
            let changed = *current != snapshot;
            *current = snapshot;
            changed
        });
    }

    async fn broadcast(&mut self, event: WatchEvent) {
        let mut active = Vec::new();
        for watcher in self.watchers.drain(..) {
            if send_update(&watcher, event.clone()).await {
                active.push(watcher);
            }
        }
        self.watchers = active;
    }

    async fn imported(&mut self, result: &RpcResult<Job>) {
        if let Ok(job) = result {
            self.refresh_announcements();
            self.refresh_names().await;
            self.broadcast(WatchEvent::JobUpdated(Box::new(job.clone())))
                .await;
        }
    }

    /// Without an explicit layout, new data keeps its paths and updates reuse
    /// the layout of the data they replace. Likewise, without an explicit
    /// announcement new data is announced and updates keep their setting.
    async fn import_ticket(
        &mut self,
        source: DownloadSource,
        id: Option<u64>,
        include_directory_name: Option<bool>,
        announce: Option<bool>,
    ) -> RpcResult<Job> {
        source.validate().map_err(|e| e.to_string())?;
        if let Some(id) = id {
            let job = self
                .jobs
                .get(&id)
                .ok_or("This data is no longer available")?;
            if !matches!(
                job.state,
                JobState::Seeding { .. } | JobState::Failed { .. }
            ) {
                return Err("Wait for the current transfer to finish before updating".into());
            }
        }
        // A fresh destination preserves user files and permits changed collection layouts.
        let target = self.imports_dir.join(format!(
            "{}-{}",
            &source.hash.to_hex()[..12],
            hex::encode(rand::random::<[u8; 4]>())
        ));
        std::fs::create_dir_all(&self.imports_dir).map_err(|e| e.to_string())?;
        std::fs::create_dir(&target).map_err(|e| e.to_string())?;
        let target = target.canonicalize().map_err(|e| e.to_string())?;
        let kind = JobKind::Download { source, target };
        let Some(id) = id else {
            return self.start_saved(
                recovery::SavedData::import(&kind, include_directory_name.unwrap_or(true)),
                announce.unwrap_or(true),
            );
        };
        if let Some(announce) = announce {
            self.names
                .set_announce(id, announce)
                .map_err(|e| e.to_string())?;
        }
        let include_directory_name = include_directory_name.unwrap_or_else(|| {
            self.names
                .saved(id)
                .is_none_or(recovery::SavedData::include_directory_name)
        });
        let saved = recovery::SavedData::import(&kind, include_directory_name);
        // Keep the previous collection rooted while the replacement is fetched.
        if let JobState::Seeding { ticket, .. } = &self.jobs[&id].state {
            self.store
                .tags()
                .set(
                    format!("iroh-share/previous/{id}"),
                    iroh_blobs::HashAndFormat::new(ticket.hash(), ticket.format()),
                )
                .await
                .map_err(|e| e.to_string())?;
        }
        self.names
            .replace_job(id, saved.clone())
            .map_err(|e| e.to_string())?;
        if let Some(task) = self.tasks.remove(&id) {
            task.abort();
            let _ = task.await;
        }
        // The stopped worker can have buffered progress; don't apply it to its replacement.
        while let Ok(job) = self.updates_rx.try_recv() {
            if job.id != id && self.jobs.contains_key(&job.id) {
                self.jobs.insert(job.id, job.clone());
                self.broadcast(WatchEvent::JobUpdated(Box::new(job))).await;
            }
        }
        Ok(self.spawn_saved(id, saved))
    }

    fn request_refresh(&self, id: u64) -> RpcResult<()> {
        let job = self
            .jobs
            .get(&id)
            .ok_or("This data is no longer available")?;
        let JobKind::Share { path, .. } = &job.kind else {
            return Err("Only shared local directories can be refreshed".into());
        };
        if !path.is_dir() {
            return Err("The shared path must be an existing directory".into());
        }
        if !self
            .names
            .list()
            .iter()
            .any(|name| name.target == NameTarget::Job(id))
        {
            return Err("Create a name that follows this directory before refreshing".into());
        }
        if !matches!(
            job.state,
            JobState::Seeding { .. } | JobState::Failed { .. }
        ) {
            return Err("Wait for the current import to finish".into());
        }
        self.refreshes
            .get(&id)
            .ok_or("The share worker is unavailable")?
            .try_send(())
            .map_err(|_| "A refresh is already pending or the share worker stopped".into())
    }

    fn start(&mut self, kind: JobKind) -> RpcResult<Job> {
        self.start_saved(recovery::SavedData::new(&kind), true)
    }

    fn start_saved(&mut self, saved: recovery::SavedData, announce: bool) -> RpcResult<Job> {
        let include_directory_name = saved.include_directory_name();
        let mut kind = saved.kind();
        let path = match &mut kind {
            JobKind::Share { path, .. } => path,
            JobKind::Download { target, .. } => target,
        };
        *path = paths::resolve(path).map_err(|e| e.to_string())?;
        match &mut kind {
            JobKind::Share { path, .. } => {
                *path = path.canonicalize().map_err(|e| e.to_string())?;
                if !path.is_file() && !path.is_dir() {
                    return Err("expected a file or directory".into());
                }
            }
            JobKind::Download { source, target } => {
                source.validate().map_err(|error| error.to_string())?;
                std::fs::create_dir_all(&*target).map_err(|e| e.to_string())?;
                *target = target.canonicalize().map_err(|e| e.to_string())?;
                // Avoid two jobs racing to export into overlapping target directories.
                if self.jobs.values().any(|job| matches!(&job.kind, JobKind::Download { target: existing, .. } if target.starts_with(existing) || existing.starts_with(&*target))) {
                    return Err("download target overlaps an existing job; remove that job first".into());
                }
            }
        }
        // Shares carry their layout in the kind; this only sets it for downloads.
        let saved = recovery::SavedData::import(&kind, include_directory_name);
        let id = self
            .names
            .allocate_saved(saved.clone(), announce)
            .map_err(|e| e.to_string())?;
        Ok(self.spawn_saved(id, saved))
    }

    fn spawn_saved(&mut self, id: u64, saved: recovery::SavedData) -> Job {
        let phase = saved.phase();
        let include_directory_name = saved.include_directory_name();
        let kind = saved.kind();
        let job = Job {
            id,
            kind,
            state: JobState::Queued,
        };
        let (refresh_tx, refresh_rx) = mpsc::channel(1);
        self.refreshes.insert(id, refresh_tx);
        self.tasks.insert(
            id,
            tokio::spawn(transfer::run_refreshable(
                self.store.as_ref().clone(),
                self.endpoint.clone(),
                job.clone(),
                self.updates_tx.clone(),
                phase,
                include_directory_name,
                Some(self.checkpoints_tx.clone()),
                refresh_rx,
            )),
        );
        self.jobs.insert(id, job.clone());
        job
    }
}

const GATEWAY_REMOVED: &str =
    "This daemon no longer includes a gateway. Install Iroh Link Gateway to browse blake3.net and pkarr.net links.";

/// What the daemon reports to clients from 0.1.7 and earlier, which still
/// show gateway settings.
fn removed_gateway() -> iroh_share_proto::GatewaySnapshot {
    iroh_share_proto::GatewaySnapshot {
        config: iroh_share_proto::GatewayConfig {
            enabled: false,
            ..Default::default()
        },
        state: iroh_share_proto::GatewayState::Disabled,
    }
}

async fn send_update(
    tx: &irpc::channel::mpsc::Sender<RpcResult<WatchEvent>>,
    event: WatchEvent,
) -> bool {
    matches!(
        tokio::time::timeout(Duration::from_millis(100), tx.send(Ok(event))).await,
        Ok(Ok(()))
    )
}

async fn daemon(
    state_dir: &Path,
    no_announce: bool,
    print_pairing_ticket: bool,
    import_dir: Option<PathBuf>,
    ctx: DaemonCtx,
) -> Result<()> {
    // Relative paths in requests start at home. A service manager may start the daemon in `/`.
    if ctx.scope().is_some() {
        if let Some(home) = dirs::home_dir() {
            std::env::set_current_dir(home)?;
        }
    }
    let imports_dir = match import_dir {
        Some(path) => paths::resolve(&path)?,
        None => dirs::download_dir()
            .or_else(dirs::home_dir)
            .context("cannot determine public import directory; provide --import-dir")?
            .join("Iroh Share"),
    };
    tracing::info!(path = %imports_dir.display(), "Ticket import directory");
    tokio::fs::create_dir_all(state_dir).await?;
    // Keep this file handle alive until shutdown. The OS releases the lock even
    // after a crash; a second daemon must fail before changing credentials.
    let daemon_lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(state_dir.join("daemon.lock"))?;
    daemon_lock
        .try_lock()
        .context("another daemon is using this state directory")?;
    let store = FsStore::load(state_dir.join("blobs")).await?;
    let owner =
        iroh_share_proto::client::load_or_create_key(&state_dir.join("control-client.key"))?;
    let access = control::Access::load(state_dir, owner.public())?;
    let first_start = !state_dir.join("daemon.key").try_exists()?;
    let pairing = control::Pairing::default();
    let server_key = iroh_share_proto::client::load_or_create_key(&state_dir.join("daemon.key"))?;
    let blob_endpoint = Endpoint::builder(presets::N0)
        .secret_key(server_key)
        .address_lookup(iroh::address_lookup::pkarr::PkarrPublisher::n0_dns())
        .address_lookup(iroh::address_lookup::dns::DnsAddressLookup::n0_dns())
        .bind()
        .await?;
    let (tx, rx) = mpsc::channel(64);
    let (upload_events, uploads) = uploads::track();
    let router = Router::builder(blob_endpoint.clone())
        .accept(
            iroh_share_proto::PAIRING_ALPN,
            control::PairingProtocol {
                access: access.clone(),
                pairing: pairing.clone(),
            },
        )
        .accept(
            iroh_blobs::ALPN,
            BlobsProtocol::new(&store, Some(upload_events)),
        )
        .accept(
            iroh_share_proto::CONTROL_ALPN,
            control::Control::new(access.clone(), irpc::LocalSender::from(tx)),
        )
        .spawn();
    let mut local_addr = iroh::EndpointAddr::from(blob_endpoint.id());
    for socket in blob_endpoint.bound_sockets() {
        let address = std::net::SocketAddr::new(
            if socket.is_ipv4() {
                std::net::Ipv4Addr::LOCALHOST.into()
            } else {
                std::net::Ipv6Addr::LOCALHOST.into()
            },
            socket.port(),
        );
        local_addr = local_addr.with_ip_addr(address);
    }
    tokio::fs::write(
        state_dir.join("control.addr"),
        serde_json::to_vec(&local_addr)?,
    )
    .await?;
    tracing::info!(endpoint = %blob_endpoint.id(), "Blob and control endpoint ready");
    let (updates_tx, updates_rx) = mpsc::channel(128);
    let (announcements, hashes) = watch::channel(Default::default());
    let dht = if no_announce {
        None
    } else {
        // A random port, not Mainline's default 6881: behind a port-preserving
        // NAT, two machines on 6881 share one public socket and overwrite each
        // other's address-index record.
        Some(n0_mainline::Dht::builder().port(0).build()?)
    };
    let (names, name_publications) = names::Names::load(state_dir, !no_announce)?;
    let restored_data = names.restored_data();
    let (name_updates_tx, name_updates_rx) = mpsc::channel(128);
    let name_publisher = dht
        .clone()
        .map(|dht| tokio::spawn(names::publish(dht, name_publications, name_updates_tx)));
    let announcer = if no_announce {
        None
    } else {
        Some(tokio::spawn(transfer::announce(
            dht.unwrap(),
            blob_endpoint.secret_key().clone(),
            hashes,
        )))
    };
    let (checkpoints_tx, checkpoints_rx) = mpsc::channel(64);
    let mut actor = Actor {
        announce_settings: watch::channel(names.announce_snapshot()).0,
        rx,
        jobs: BTreeMap::new(),
        tasks: BTreeMap::new(),
        names,
        checkpoints_tx,
        checkpoints_rx,
        name_updates_rx,
        store: store.clone(),
        endpoint: blob_endpoint,
        access,
        pairing,
        watchers: Vec::new(),
        refreshes: BTreeMap::new(),
        imports_dir,
        updates_tx,
        updates_rx,
        announcements,
        uploads,
    };
    for (id, saved) in restored_data {
        actor.spawn_saved(id, saved);
    }
    actor.refresh_names().await;
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let server_id = actor.endpoint.id();
    println!("iroh-share endpoint {server_id}");
    if first_start && print_pairing_ticket {
        // Gather relay hints without requiring Internet access for local setup.
        let _ = tokio::time::timeout(Duration::from_secs(5), actor.endpoint.online()).await;
        let ticket = actor
            .pairing
            .issue(control::pairing_address(&actor.endpoint));
        println!("Connect the TUI with this one-client ticket:\niroh-share-tui '{ticket}'");
    }
    let mut actor_task = tokio::spawn(actor.run(shutdown_rx));
    tokio::select! {
        _ = ctx.shutdown().cancelled() => {},
        result = &mut actor_task => { result?; },
    }
    let _ = shutdown_tx.send(true);
    if !actor_task.is_finished() {
        actor_task.await?;
    }
    if let Some(task) = announcer {
        task.abort();
        let _ = task.await;
    }
    if let Some(task) = name_publisher {
        task.abort();
        let _ = task.await;
    }
    router.shutdown().await?;
    tokio::fs::remove_file(state_dir.join("control.addr")).await?;
    Ok(())
}

/// Returns the daemon's service, as n0-daemon installs and runs it.
fn service() -> Daemon {
    Daemon::new(NAME)
        .label(LABEL)
        .display_name("Iroh Share")
        .description("Iroh Share daemon")
        .version(env!("CARGO_PKG_VERSION"))
        .bundle_identifier(LABEL)
        // Upgrades from 0.1.15 and older need this: every service they set up passes the flag.
        // Remove it a few releases after the switch to n0-daemon.
        .legacy_marker("--no-pairing-ticket")
        .args(["daemon", "--no-pairing-ticket"])
}

/// Returns the data directory of the user service, the default state directory.
fn default_state_dir() -> Result<PathBuf> {
    let dirs = service()
        .dirs(Scope::User)
        .context("cannot determine the state directory; provide --state-dir")?;
    Ok(dirs.data)
}

/// Runs a service command, such as `install`, for the daemon's user service.
async fn run_service_command(op: DaemonCommand) -> Result<()> {
    // Calls to the service manager block, so the command runs on a blocking thread.
    let outcome = tokio::task::spawn_blocking(move || {
        let service = service();
        // The daemon shares the files of one account, so it runs as that account.
        anyhow::ensure!(
            op.scope(&service)? == Scope::User,
            "iroh-share runs only as a service of your own account. Run the command \
             without sudo and without --system."
        );
        let outcome = op.run(&service)?;
        Ok::<_, anyhow::Error>(outcome)
    })
    .await??;
    if outcome.exit_code() != 0 {
        std::process::exit(outcome.exit_code());
    }
    Ok(())
}

/// Pairs the GUI with its config in `config` with the local daemon.
///
/// A GUI with a daemon already, local or remote, stays as it is. `config`
/// defaults to the GUI's own config directory.
async fn pair_gui(state_dir: &Path, config: Option<PathBuf>) -> Result<()> {
    let config = config
        .or_else(|| dirs::config_dir().map(|dir| dir.join("iroh-share-gui")))
        .context("cannot determine the GUI's config directory")?;
    let owner = wait_for_owner(state_dir).await?;
    let result = async {
        if iroh_share_proto::client::configured_endpoint(&config)?.is_none() {
            let ticket = owner.create_pairing_ticket().await?;
            iroh_share_proto::client::pair(&config, &ticket).await?;
            std::fs::write(config.join("local-endpoint"), ticket.addr.id.to_string())?;
        }
        Ok(())
    }
    .await;
    owner.close().await;
    result
}

/// Connects to the local daemon as its owner, and waits for it to answer.
async fn wait_for_owner(state_dir: &Path) -> Result<ControlClient> {
    tokio::time::timeout(READY_TIMEOUT, async {
        loop {
            let attempt = async {
                let owner = ControlClient::connect_local(state_dir).await?;
                owner.list().await?;
                Ok::<_, anyhow::Error>(owner)
            };
            if let Ok(Ok(owner)) = tokio::time::timeout(Duration::from_secs(2), attempt).await {
                break owner;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    })
    .await
    .context("the daemon did not become ready; see `iroh-share service logs`")
}

async fn client(state_dir: &Path, command: CommandLine) -> Result<()> {
    if matches!(
        command,
        CommandLine::Control {
            command: ControlCommand::Id
        }
    ) {
        println!(
            "{}",
            iroh_share_proto::client::load_or_create_key(&state_dir.join("control-client.key"))?
                .public()
        );
        return Ok(());
    }
    if matches!(
        command,
        CommandLine::Control {
            command: ControlCommand::Endpoint
        }
    ) {
        let addr: iroh::EndpointAddr =
            serde_json::from_slice(&std::fs::read(state_dir.join("control.addr"))?)?;
        println!("{}", addr.id);
        return Ok(());
    }
    let client = iroh_share_proto::client::ControlClient::connect(state_dir).await?;
    let result = async {
        match command {
            CommandLine::Control { command } => match command {
                ControlCommand::Id | ControlCommand::Endpoint | ControlCommand::PairGui { .. } => {
                    unreachable!()
                }
                ControlCommand::Stop => client.shutdown().await?,
                ControlCommand::Pair => println!("{}", client.create_pairing_ticket().await?),
                ControlCommand::Allow { endpoint } => client.allow_control(endpoint).await?,
                ControlCommand::Revoke { endpoint } => client.revoke_control(endpoint).await?,
                ControlCommand::List => {
                    for endpoint in client.list_control().await? {
                        println!("{endpoint}");
                    }
                }
            },
            CommandLine::Refresh { id } => {
                client.refresh(id).await?;
                println!("Refresh requested");
            }
            CommandLine::Share {
                path,
                include_directory_name,
            } => println!(
                "{:#?}",
                client
                    .share_with_options(path, include_directory_name)
                    .await?
            ),
            CommandLine::Download {
                mut source,
                target,
                discover,
            } => {
                if discover {
                    source.discovery = DiscoveryMode::Mainline;
                }
                println!("{:#?}", client.download(source, target).await?)
            }
            CommandLine::List => {
                for job in client.list().await? {
                    println!("{job:#?}");
                }
            }
            CommandLine::Watch => {
                let mut updates = client.watch().await?;
                while let Some(event) = updates.recv().await? {
                    println!("{:#?}", event.map_err(anyhow::Error::msg)?);
                }
            }
            CommandLine::Remove { id } => client.remove(id).await?,
            CommandLine::Names { command } => match command {
                NameCommand::Create { label, target } => {
                    let name = client.create_name(label, target.into_target()).await?;
                    println!("{}  {}\n{:#?}", name.label, name.key.url(), name);
                }
                NameCommand::Update { label, target } => {
                    let name = client.update_name(label, target.into_target()).await?;
                    println!("{}  {}\n{:#?}", name.label, name.key.url(), name);
                }
                NameCommand::Export { output } => {
                    client.export_names(&output).await?;
                    println!("Exported pkarr names to {}", output.display());
                }
                NameCommand::ExportName { label, output } => {
                    client.export_name(label, &output).await?;
                    println!("Exported pkarr name to {}", output.display());
                }
                NameCommand::Import { archive } => {
                    for imported in client.import_names(&archive).await? {
                        match imported.outcome {
                            iroh_share_proto::ImportOutcome::Imported { label } => {
                                println!("{}  imported as {label}", imported.key)
                            }
                            iroh_share_proto::ImportOutcome::Skipped { reason } => {
                                println!("{}  skipped: {reason}", imported.key)
                            }
                        }
                    }
                }
                NameCommand::List => {
                    for name in client.list_names().await? {
                        println!("{}  {}\n{:#?}", name.label, name.key.url(), name);
                    }
                }
                NameCommand::Remove { label } => client.remove_name(label).await?,
            },
            CommandLine::Daemon { .. } | CommandLine::Service { .. } => unreachable!(),
        }
        Ok(())
    }
    .await;
    // Without this, dropping the endpoint logs an error on every command.
    client.close().await;
    result
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "warn,iroh_share=info".into()),
        )
        .with_writer(std::io::stderr)
        .init();
    let Args { state_dir, command } = Args::parse();
    match command {
        CommandLine::Daemon {
            no_announce,
            no_pairing_ticket,
            import_dir,
        } => {
            service()
                .serve(move |ctx| async move {
                    let state_dir = match state_dir.or_else(|| Some(ctx.dirs()?.data.clone())) {
                        Some(dir) => dir,
                        None => default_state_dir()?,
                    };
                    daemon(&state_dir, no_announce, !no_pairing_ticket, import_dir, ctx).await
                })
                .await
        }
        CommandLine::Service { op } => run_service_command(op).await,
        CommandLine::Control {
            command: ControlCommand::PairGui { gui_config_dir },
        } => {
            pair_gui(
                &state_dir.map_or_else(default_state_dir, Ok)?,
                gui_config_dir,
            )
            .await
        }
        command => client(&state_dir.map_or_else(default_state_dir, Ok)?, command).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh_share_proto::{ControlProtocol, Download, List, Remove, Share, Watch};

    #[tokio::test]
    async fn control_jobs_share_one_store_and_remove_without_deleting_files() -> Result<()> {
        tokio::time::timeout(Duration::from_secs(15), control_lifecycle()).await??;
        Ok(())
    }

    async fn control_lifecycle() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let source = temp.path().join("hello.txt");
        std::fs::write(&source, b"hello")?;
        let store = FsStore::load(temp.path().join("store")).await?;
        let endpoint = Endpoint::builder(presets::Minimal)
            .bind_addr("127.0.0.1:0")?
            .bind()
            .await?;
        let (tx, rx) = mpsc::channel(64);
        let control_client = Endpoint::builder(presets::Minimal)
            .bind_addr("127.0.0.1:0")?
            .bind()
            .await?;
        let access = control::Access::load(temp.path(), control_client.id())?;
        let client = irpc::Client::<ControlProtocol>::iroh(
            control_client.clone(),
            endpoint.addr(),
            iroh_share_proto::CONTROL_ALPN,
        );
        let (upload_events, uploads) = uploads::track();
        let router = Router::builder(endpoint.clone())
            .accept(
                iroh_blobs::ALPN,
                BlobsProtocol::new(&store, Some(upload_events)),
            )
            .accept(
                iroh_share_proto::CONTROL_ALPN,
                control::Control::new(access.clone(), irpc::LocalSender::from(tx)),
            )
            .spawn();
        let (updates_tx, updates_rx) = mpsc::channel(128);
        let (announcements, hashes) = watch::channel(Default::default());
        let (names, _) = names::Names::load(temp.path(), false)?;
        let (_name_updates_tx, name_updates_rx) = mpsc::channel(128);
        let (checkpoints_tx, checkpoints_rx) = mpsc::channel(64);
        let actor = Actor {
            announce_settings: watch::channel(names.announce_snapshot()).0,
            rx,
            jobs: BTreeMap::new(),
            tasks: BTreeMap::new(),
            names,
            checkpoints_tx,
            checkpoints_rx,
            name_updates_rx,
            store: store.clone(),
            endpoint: endpoint.clone(),
            access,
            pairing: control::Pairing::default(),
            watchers: Vec::new(),
            refreshes: BTreeMap::new(),
            imports_dir: temp.path().join("imports"),
            updates_tx,
            updates_rx,
            announcements,
            uploads,
        };
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let task = tokio::spawn(actor.run(shutdown_rx));
        let mut updates = client.server_streaming(Watch {}, 64).await?;
        // Clients from 0.1.7 and earlier still expect gateway state.
        assert!(matches!(
            updates
                .recv()
                .await?
                .context("watch closed")?
                .map_err(anyhow::Error::msg)?,
            WatchEvent::GatewayUpdated(snapshot) if snapshot == removed_gateway()
        ));
        assert!(matches!(
            updates
                .recv()
                .await?
                .context("watch closed")?
                .map_err(anyhow::Error::msg)?,
            WatchEvent::SnapshotComplete
        ));
        let gateway = client
            .rpc(iroh_share_proto::GetGateway {})
            .await?
            .map_err(anyhow::Error::msg)?;
        assert_eq!(gateway, removed_gateway());
        assert_eq!(
            client
                .rpc(iroh_share_proto::SetGateway {
                    config: Default::default(),
                })
                .await?
                .unwrap_err(),
            GATEWAY_REMOVED
        );
        let invitation = client
            .rpc(iroh_share_proto::CreatePairingTicket {})
            .await?
            .map_err(anyhow::Error::msg)?;
        assert_eq!(invitation.addr.id, endpoint.id());
        let completions = client
            .rpc(iroh_share_proto::CompletePath {
                path: temp.path().join("hell"),
            })
            .await?
            .map_err(anyhow::Error::msg)?;
        assert_eq!(
            completions.candidates,
            vec![iroh_share_proto::PathCandidate {
                path: source.clone(),
                kind: iroh_share_proto::PathKind::File,
            }]
        );
        assert!(client
            .rpc(iroh_share_proto::CompletePath {
                path: temp.path().join("missing/")
            })
            .await?
            .is_err());
        let started = client
            .rpc(Share {
                path: source.clone(),
                include_directory_name: false,
            })
            .await?
            .map_err(anyhow::Error::msg)?;
        loop {
            let update = updates
                .recv()
                .await?
                .context("watch closed")?
                .map_err(anyhow::Error::msg)?;
            let WatchEvent::JobUpdated(update) = update else {
                anyhow::bail!("unexpected event");
            };
            assert_eq!(update.id, started.id);
            if let JobState::Importing { progress } = &update.state {
                assert_eq!(progress.bytes_total, 5);
                assert_eq!(progress.files_total, 1);
            }
            if let JobState::Seeding { ticket, .. } = update.state {
                assert_eq!(ticket.addr().id, endpoint.id());
                // Reject a download that has neither providers nor discovery.
                let source = DownloadSource {
                    hash: ticket.hash(),
                    providers: Vec::new(),
                    discovery: DiscoveryMode::Disabled,
                };
                let result = client
                    .rpc(Download {
                        source,
                        target: temp.path().join("download"),
                    })
                    .await?;
                assert_eq!(
                    result.unwrap_err(),
                    "supply at least one provider or enable Mainline discovery"
                );
                break;
            }
        }
        assert_eq!(hashes.borrow().len(), 1);
        assert!(client
            .rpc(iroh_share_proto::Refresh { id: started.id })
            .await?
            .unwrap_err()
            .contains("directory"));
        // A second subscriber receives the full current state, then the boundary.
        let mut snapshot = client.server_streaming(Watch {}, 64).await?;
        let first = snapshot
            .recv()
            .await?
            .context("watch closed")?
            .map_err(anyhow::Error::msg)?;
        assert!(matches!(
            first,
            WatchEvent::JobUpdated(job) if matches!(job.state, JobState::Seeding { .. })
        ));
        assert!(matches!(
            snapshot
                .recv()
                .await?
                .context("watch closed")?
                .map_err(anyhow::Error::msg)?,
            WatchEvent::GatewayUpdated(_)
        ));
        assert!(matches!(
            snapshot
                .recv()
                .await?
                .context("watch closed")?
                .map_err(anyhow::Error::msg)?,
            WatchEvent::SnapshotComplete
        ));
        client
            .rpc(Remove { id: started.id })
            .await?
            .map_err(anyhow::Error::msg)?;
        let removed = updates
            .recv()
            .await?
            .context("watch closed")?
            .map_err(anyhow::Error::msg)?;
        assert!(matches!(removed, WatchEvent::JobRemoved { id } if id == started.id));
        assert!(hashes.borrow().is_empty());
        assert!(client
            .rpc(List {})
            .await?
            .map_err(anyhow::Error::msg)?
            .is_empty());
        assert_eq!(std::fs::read(source)?, b"hello");
        let directory = temp.path().join("website");
        std::fs::create_dir(&directory)?;
        std::fs::write(directory.join("index.html"), "hello")?;
        let shared = client
            .rpc(Share {
                path: directory,
                include_directory_name: false,
            })
            .await?
            .map_err(anyhow::Error::msg)?;
        let mut first_hash = None;
        while let Some(event) = updates.recv().await? {
            if let WatchEvent::JobUpdated(job) = event.map_err(anyhow::Error::msg)? {
                if job.id == shared.id {
                    if let JobState::Seeding { ticket, .. } = job.state {
                        first_hash = Some(ticket.hash());
                        break;
                    }
                }
            }
        }
        assert!(first_hash.is_some());
        assert!(client
            .rpc(iroh_share_proto::Refresh { id: shared.id })
            .await?
            .unwrap_err()
            .contains("name"));
        let name = client
            .rpc(iroh_share_proto::CreateName {
                label: "website".into(),
                target: NameTarget::Job(shared.id),
            })
            .await?
            .map_err(anyhow::Error::msg)?;
        client
            .rpc(iroh_share_proto::Refresh { id: shared.id })
            .await?
            .map_err(anyhow::Error::msg)?;
        let mut importing = false;
        while let Some(event) = updates.recv().await? {
            if let WatchEvent::JobUpdated(job) = event.map_err(anyhow::Error::msg)? {
                if job.id != shared.id {
                    continue;
                }
                if matches!(job.state, JobState::Importing { .. }) {
                    importing = true;
                }
                if let JobState::Seeding { ticket, .. } = job.state {
                    assert!(importing);
                    assert_eq!(Some(ticket.hash()), first_hash);
                    break;
                }
            }
        }
        let names = client
            .rpc(iroh_share_proto::ListNames {})
            .await?
            .map_err(anyhow::Error::msg)?;
        assert_eq!(names[0].key, name.key);
        assert_eq!(names[0].target, NameTarget::Job(shared.id));
        let current = client.rpc(List {}).await?.map_err(anyhow::Error::msg)?;
        let ticket = current
            .iter()
            .find_map(|job| match &job.state {
                JobState::Seeding { ticket, .. } if job.id == shared.id => Some(ticket.clone()),
                _ => None,
            })
            .context("missing seeded directory")?;
        let mut announce = client
            .server_streaming(iroh_share_proto::WatchAnnounce {}, 8)
            .await?;
        let initial = announce.recv().await?.context("no announce snapshot")?;
        assert!(initial.map_err(anyhow::Error::msg)?.disabled.is_empty());
        assert!(hashes.borrow().contains(&ticket.hash()));
        client
            .rpc(iroh_share_proto::SetAnnounce {
                id: shared.id,
                announce: false,
            })
            .await?
            .map_err(anyhow::Error::msg)?;
        let off = announce.recv().await?.context("no announce update")?;
        assert!(off
            .map_err(anyhow::Error::msg)?
            .disabled
            .contains(&shared.id));
        assert!(!hashes.borrow().contains(&ticket.hash()));
        client
            .rpc(iroh_share_proto::SetAnnounce {
                id: shared.id,
                announce: true,
            })
            .await?
            .map_err(anyhow::Error::msg)?;
        let on = announce.recv().await?.context("no announce update")?;
        assert!(on.map_err(anyhow::Error::msg)?.disabled.is_empty());
        assert!(hashes.borrow().contains(&ticket.hash()));
        // New data can start unannounced, set in the same step that creates it.
        let quiet = client
            .rpc(iroh_share_proto::ImportWithOptions {
                source: ticket.clone().try_into()?,
                id: None,
                include_directory_name: true,
                announce: false,
            })
            .await?
            .map_err(anyhow::Error::msg)?;
        let off = announce.recv().await?.context("no announce update")?;
        assert!(off
            .map_err(anyhow::Error::msg)?
            .disabled
            .contains(&quiet.id));
        client
            .rpc(Remove { id: quiet.id })
            .await?
            .map_err(anyhow::Error::msg)?;
        let gone = announce.recv().await?.context("no announce update")?;
        assert!(gone.map_err(anyhow::Error::msg)?.disabled.is_empty());
        let imported = client
            .rpc(iroh_share_proto::Import {
                source: ticket.clone().try_into()?,
                id: None,
            })
            .await?
            .map_err(anyhow::Error::msg)?;
        let JobKind::Download {
            target: first_target,
            ..
        } = &imported.kind
        else {
            anyhow::bail!("expected imported data")
        };
        assert!(first_target.starts_with(temp.path().join("imports").canonicalize()?));
        loop {
            if let Some(Ok(WatchEvent::JobUpdated(job))) = updates.recv().await? {
                if job.id == imported.id && matches!(job.state, JobState::Seeding { .. }) {
                    break;
                }
            }
        }
        let remote_name = client
            .rpc(iroh_share_proto::CreateName {
                label: "remote-site".into(),
                target: NameTarget::Job(imported.id),
            })
            .await?
            .map_err(anyhow::Error::msg)?;
        std::fs::write(temp.path().join("website/index.html"), "new version")?;
        client
            .rpc(iroh_share_proto::Refresh { id: shared.id })
            .await?
            .map_err(anyhow::Error::msg)?;
        let replacement_ticket = loop {
            if let Some(Ok(WatchEvent::JobUpdated(job))) = updates.recv().await? {
                if job.id == shared.id {
                    if let JobState::Seeding {
                        ticket: new_ticket, ..
                    } = job.state
                    {
                        if new_ticket.hash() != ticket.hash() {
                            break new_ticket;
                        }
                    }
                }
            }
        };
        let updated = client
            .rpc(iroh_share_proto::Import {
                source: replacement_ticket.clone().try_into()?,
                id: Some(imported.id),
            })
            .await?
            .map_err(anyhow::Error::msg)?;
        assert_eq!(updated.id, imported.id);
        let JobKind::Download {
            target: next_target,
            ..
        } = &updated.kind
        else {
            anyhow::bail!("expected updated import")
        };
        assert_ne!(first_target, next_target);
        assert_eq!(std::fs::read(first_target.join("index.html"))?, b"hello");
        loop {
            if let Some(Ok(WatchEvent::JobUpdated(job))) = updates.recv().await? {
                if job.id == imported.id && matches!(job.state, JobState::Seeding { .. }) {
                    break;
                }
            }
        }
        assert_eq!(
            std::fs::read(next_target.join("index.html"))?,
            b"new version"
        );
        let listed_names = client
            .rpc(iroh_share_proto::ListNames {})
            .await?
            .map_err(anyhow::Error::msg)?;
        let updated_name = listed_names
            .iter()
            .find(|name| name.label == "remote-site")
            .unwrap();
        assert_eq!(updated_name.key, remote_name.key);
        assert_eq!(updated_name.target, NameTarget::Job(imported.id));
        let archive = client
            .rpc(iroh_share_proto::ExportNames {})
            .await?
            .map_err(anyhow::Error::msg)?;
        let backup = zip::ZipArchive::new(std::io::Cursor::new(archive))?;
        assert!(backup.file_names().any(|name| name.ends_with(".key")));
        let (restored, _) = names::Names::load(temp.path(), false)?;
        let saved = restored.restored_data();
        assert!(
            matches!(&saved[&imported.id], recovery::SavedData::Download { target, phase: recovery::DownloadPhase::Seeding, .. } if target == next_target)
        );
        assert!(client
            .rpc(iroh_share_proto::Refresh { id: u64::MAX })
            .await?
            .is_err());
        client
            .rpc(iroh_share_proto::Shutdown {})
            .await?
            .map_err(anyhow::Error::msg)?;
        tokio::time::timeout(Duration::from_secs(5), task).await??;
        drop(shutdown_tx);
        control_client.close().await;
        router.shutdown().await?;
        Ok(())
    }
}
