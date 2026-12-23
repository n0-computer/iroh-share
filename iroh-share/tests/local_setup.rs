use anyhow::{Context, Result};
use iroh_share_proto::client::{self, ControlClient};
use std::{
    ffi::OsStr,
    fs::File,
    path::Path,
    process::{Child, Command, ExitStatus},
    time::Duration,
};

const BINARY: &str = env!("CARGO_BIN_EXE_iroh-share");

struct Foreground(Child);

impl Drop for Foreground {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn setup_daemon(state: &Path, log: &Path) -> Result<Foreground> {
    let log = File::create(log)?;
    let child = Command::new(BINARY)
        .arg("--state-dir")
        .arg(state)
        .args(["daemon", "--no-announce", "--no-pairing-ticket"])
        .stdout(log.try_clone()?)
        .stderr(log)
        .spawn()?;
    Ok(Foreground(child))
}

fn run_cli(state: &Path, args: &[&OsStr]) -> Result<()> {
    let output = Command::new(BINARY)
        .arg("--state-dir")
        .arg(state)
        .args(args)
        .output()?;
    anyhow::ensure!(
        output.status.success(),
        "{args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

fn run_pair_gui(state: &Path, gui: &Path) -> Result<()> {
    let args = ["control", "pair-gui", "--gui-config-dir"].map(OsStr::new);
    run_cli(state, &[&args[..], &[gui.as_os_str()]].concat())
}

async fn exit_of(daemon: &mut Foreground) -> Result<ExitStatus> {
    let status = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(status) = daemon.0.try_wait()? {
                break Ok::<_, std::io::Error>(status);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await??;
    Ok(status)
}

#[tokio::test]
async fn pair_gui_pairs_once_and_keeps_a_remote_daemon() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let state = temp.path().join("daemon state");
    let gui = temp.path().join("gui config");
    let log = temp.path().join("daemon.log");
    let mut daemon = setup_daemon(&state, &log)?;

    run_pair_gui(&state, &gui)?;
    let identity = std::fs::read(gui.join("control-client.key"))?;
    let config = std::fs::read(gui.join("client.json"))?;
    let connection = ControlClient::connect_configured(&gui).await?;
    assert!(connection.list().await?.is_empty());
    drop(connection);
    run_pair_gui(&state, &gui)?;

    assert_eq!(std::fs::read(gui.join("control-client.key"))?, identity);
    assert_eq!(std::fs::read(gui.join("client.json"))?, config);
    assert!(!std::fs::read_to_string(&log)?.contains("one-client ticket"));

    let remote = client::load_or_create_key(&temp.path().join("remote.key"))?.public();
    client::configure_endpoint(&gui, Some(remote))?;
    client::configure_endpoint(&state, Some(remote))?;
    run_pair_gui(&state, &gui)?;
    assert_eq!(client::configured_endpoint(&gui)?, Some(remote));

    client::configure_endpoint(&state, None)?;
    run_cli(&state, &["control", "stop"].map(OsStr::new))?;
    assert!(exit_of(&mut daemon).await?.success());
    assert!(!state.join("control.addr").exists());
    assert_eq!(std::fs::read(gui.join("control-client.key"))?, identity);
    assert!(state
        .join("daemon.key")
        .try_exists()
        .context("state check")?);
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn daemon_stops_cleanly_on_sigterm() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let state = temp.path().join("state");
    let mut daemon = setup_daemon(&state, &temp.path().join("daemon.log"))?;
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Ok(owner) = ControlClient::connect_local(&state).await {
                if owner.list().await.is_ok() {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await?;

    assert!(Command::new("/bin/kill")
        .arg("-TERM")
        .arg(daemon.0.id().to_string())
        .status()?
        .success());

    assert!(exit_of(&mut daemon).await?.success());
    assert!(!state.join("control.addr").exists());
    Ok(())
}
