"""Checks the installed macOS package or Windows installer of iroh-share on an ephemeral CI runner.

n0-daemon's packaging runs it after the install, the upgrade and the uninstall,
with N0_PACKAGE_PHASE and N0_PACKAGE_BINARY set.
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
home = pathlib.Path.home()
if sys.platform == "darwin":
    app = home / "Applications/Iroh Share.app"
    state = home / "Library/Application Support/iroh-share"
    gui = home / "Library/Application Support/iroh-share-gui"
else:
    app = pathlib.Path(os.environ["LOCALAPPDATA"]) / "Programs/Iroh Share"
    state = pathlib.Path(os.environ["LOCALAPPDATA"]) / "iroh-share"
    gui = pathlib.Path(os.environ["APPDATA"]) / "iroh-share-gui"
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
    if sys.platform == "darwin":
        assert app.stat().st_uid == os.getuid(), "the installing user must own the app"
    else:
        for name in ("iroh-share.exe", "iroh-share-gui.exe", "iroh-share-tui.exe"):
            assert (app / name).is_file(), f"the installer left out {name}"
    assert (gui / "local-endpoint").is_file(), "the GUI was not paired"
    record.write_text(json.dumps(gui_files()))
    source.write_text("Installer lifecycle check")
    cli("share", source)
    deadline = time.monotonic() + 30
    while "Seeding" not in cli("list"):
        assert time.monotonic() < deadline, "the share did not finish"
        time.sleep(0.25)
elif phase == "upgrade":
    assert gui_files() == json.loads(record.read_text()), "the upgrade changed the GUI's daemon"
    assert "Seeding" in cli("list"), "the upgrade lost the share"
elif phase == "uninstall":
    assert not installed.exists(), "the uninstall left the binary"
    assert not (state / "control.addr").exists(), "the uninstall did not stop the daemon"
    assert source.is_file() and (state / "names.json").is_file(), "the uninstall removed user data"
    assert gui_files() == json.loads(record.read_text()), "the uninstall changed the GUI's identity"
else:
    raise SystemExit(f"unknown phase {phase}")
print(f"PASS: {phase}")
