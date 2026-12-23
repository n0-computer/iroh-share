# macOS per-user installer

On Apple Silicon with macOS 13 or later, open
`iroh-share-<version>-macos-arm64.pkg`. It installs `Iroh Share.app` in
`~/Applications`, installs the daemon as a service of your account, and pairs a
new GUI configuration. Install for your own account, without `sudo`. Existing GUI
connections stay.

The daemon starts at login and keeps running after the GUI closes. launchd
restarts it after a failed exit. After `iroh-share service stop`, it stays
stopped until the next login or `iroh-share service start`. The daemon handles
SIGTERM for logout and service shutdown. The CLI is
`~/Applications/Iroh Share.app/Contents/MacOS/iroh-share`. The LaunchAgent is
`~/Library/LaunchAgents/computer.n0.iroh-share.plist`, the state is in
`~/Library/Application Support/iroh-share`, and the log is
`~/Library/Logs/iroh-share.log`.

macOS can ask you to approve background activity and access to protected folders.
Installation does not bypass Downloads/Documents/Desktop privacy permissions.
The app has an ad-hoc signature for bundle integrity; the package is not Developer
ID signed or notarized, so this build still requires explicit approval under
macOS download protections.

To remove it, close the GUI and run `~/Applications/Uninstall Iroh Share.command`.
It uninstalls the service, then removes the app and the uninstaller. Saved
state, GUI identity and settings, and shared and downloaded files stay.
