"""Checks iroh-share itself after an install on an ephemeral CI runner.

n0-daemon's packaging runs it after the install, the upgrade and the uninstall
of the macOS package, the Windows installer and the user service from the Linux
archive, with N0_PACKAGE_PHASE, N0_PACKAGE_BINARY and N0_PACKAGE_KIND set. The
packaging checks its own parts, such as the app's owner, the startup entry and
the binary.
"""
import hashlib
import json
import os
import pathlib
import subprocess
import sys
import tempfile
import time

if os.environ.get("CI") != "true":
    raise SystemExit("Run this installation test only on an ephemeral CI runner")
phase = os.environ["N0_PACKAGE_PHASE"]
# The installers pair the desktop app. An install from the Linux archive has no desktop app.
pairs_gui = os.environ.get("N0_PACKAGE_KIND", "package") == "package"
home = pathlib.Path.home()
if sys.platform == "darwin":
    state = home / "Library/Application Support/iroh-share"
    gui = home / "Library/Application Support/iroh-share-gui"
elif sys.platform == "win32":
    state = pathlib.Path(os.environ["LOCALAPPDATA"]) / "iroh-share"
    gui = pathlib.Path(os.environ["APPDATA"]) / "iroh-share-gui"
else:
    state = pathlib.Path(os.environ.get("XDG_STATE_HOME", home / ".local/state")) / "iroh-share"
    gui = None
installed = pathlib.Path(os.environ["N0_PACKAGE_BINARY"])
source = home / "iroh-share-installer-test.txt"
# The GUI's identity and daemon at the install, to compare after the upgrade and the uninstall.
record = pathlib.Path(os.environ.get("RUNNER_TEMP", tempfile.gettempdir())) / "iroh-share-smoke.json"


def cli(*args):
    return subprocess.run([installed, *map(str, args)], check=True, capture_output=True, text=True,
                          timeout=30).stdout


def gui_files():
    names = ("control-client.key", "client.json")
    return {name: hashlib.sha256((gui / name).read_bytes()).hexdigest() for name in names}


if phase == "install":
    if pairs_gui:
        assert (gui / "local-endpoint").is_file(), "the GUI was not paired"
        record.write_text(json.dumps(gui_files()))
    source.write_text("Installer lifecycle check")
    cli("share", source)
    deadline = time.monotonic() + 30
    while "Seeding" not in cli("list"):
        assert time.monotonic() < deadline, "the share did not finish"
        time.sleep(0.25)
elif phase == "upgrade":
    if pairs_gui:
        assert gui_files() == json.loads(record.read_text()), "the upgrade changed the GUI's daemon"
    assert "Seeding" in cli("list"), "the upgrade lost the share"
elif phase == "uninstall":
    assert not (state / "control.addr").exists(), "the uninstall did not stop the daemon"
    if pairs_gui:
        assert gui_files() == json.loads(record.read_text()), "the uninstall changed the GUI's identity"
else:
    raise SystemExit(f"unknown phase {phase}")
print(f"PASS: {phase}")
