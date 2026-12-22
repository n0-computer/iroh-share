"""Checks the installed macOS package of iroh-share on an ephemeral CI runner.

n0-daemon's packaging runs it after the install and after the upgrade, with
N0_PACKAGE_PHASE and N0_PACKAGE_BINARY set. The release workflow runs it with
the phase `uninstalled` after the uninstall.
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
phase = sys.argv[1] if len(sys.argv) > 1 else os.environ["N0_PACKAGE_PHASE"]
home = pathlib.Path.home()
app = home / "Applications/Iroh Share.app"
state = home / "Library/Application Support/iroh-share"
gui = home / "Library/Application Support/iroh-share-gui"
source = home / "iroh-share-installer-test.txt"
# The GUI's identity and daemon at the install, to compare after the upgrade and the uninstall.
record = pathlib.Path(os.environ.get("RUNNER_TEMP", tempfile.gettempdir())) / "iroh-share-smoke.json"


def cli(*args):
    binary = os.environ["N0_PACKAGE_BINARY"]
    return subprocess.run([binary, *map(str, args)], check=True, capture_output=True, text=True,
                          timeout=30).stdout


def gui_files():
    names = ("control-client.key", "client.json")
    return {name: hashlib.sha256((gui / name).read_bytes()).hexdigest() for name in names}


if phase == "install":
    assert app.stat().st_uid == os.getuid(), "the installing user must own the app"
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
elif phase == "uninstalled":
    assert not app.exists(), "the uninstall left the app"
    assert not (state / "control.addr").exists(), "the uninstall did not stop the daemon"
    assert source.is_file() and (state / "names.json").is_file(), "the uninstall removed user data"
    assert gui_files() == json.loads(record.read_text()), "the uninstall changed the GUI's identity"
else:
    raise SystemExit(f"unknown phase {phase}")
print(f"PASS: {phase}")
