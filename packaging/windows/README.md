# Windows per-user installer

Run `iroh-share-<version>-windows-x64-setup.exe` from the release. Setup installs
under `%LOCALAPPDATA%\Programs\Iroh Share`, adds Start menu shortcuts, and
installs the daemon as a service of your account. The service starts at login
from the registry's Run key, and needs no administrator rights. It is not a
Windows system service, and it does not run before login.

A new desktop configuration is paired automatically using a one-time invitation.
The GUI keeps its own endpoint identity. An existing GUI connection, including a
remote daemon, is preserved. Local folder integration is enabled for the
installer-paired daemon. Closing the GUI leaves the daemon running.

The Start menu includes **Start background daemon** and **Stop background
daemon**. They run `iroh-share.exe service start --user` and
`iroh-share.exe service stop --user`. On Windows 11 24H2 and later, the daemon
starts at sign-in without a console window, and the shortcuts open none. Older
versions of Windows show a console window for a moment.

Windows **Settings → Apps → Startup** lists the service as Iroh Share, and
controls whether it starts at login. To retry the setup, run
`iroh-share.exe service install --user --in-place` and then
`iroh-share.exe control pair-gui` in the install folder. The log is
`%LOCALAPPDATA%\iroh-share\iroh-share.log`. Once it is larger than 5 MiB, its
contents move to `iroh-share.previous.log`.

An upgrade stops the daemon before it replaces the binaries, and starts it
again afterwards. An upgrade from 0.1.15 or older also stops and removes the
old `iroh-share-background.exe` helper, and replaces its login entry. Uninstall
removes the service, the installed files and the login entry. Saved daemon
state, GUI identity and settings, and shared and downloaded files stay on disk.
The installer is unsigned, like the standalone binaries.

The release workflow builds the installer with Inno Setup and tests silent
installation, local pairing, sharing, upgrade, uninstall, and preservation of
user data on a Windows runner. Portable ZIP archives remain available.
