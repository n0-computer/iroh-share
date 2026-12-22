"""Package native daemon, terminal client, and desktop client release binaries."""

import hashlib
import pathlib
import plistlib
import shutil
import sys
import subprocess
import tarfile
import tempfile
import tomllib
import zipfile


def package(target: str) -> pathlib.Path:
    root = pathlib.Path(__file__).resolve().parents[2]
    binaries = root / "target" / target / "release"
    dist = root / "dist"
    dist.mkdir(exist_ok=True)
    windows = "windows" in target
    suffix = ".exe" if windows else ""
    name = f"iroh-share-{target}"
    # Linux releases are static musl builds without the GUI, which needs
    # X11, Wayland and OpenGL at runtime.
    if "linux" in target:
        included = ("iroh-share", "iroh-share-tui")
    else:
        included = ("iroh-share", "iroh-share-tui", "iroh-share-gui")
    with tempfile.TemporaryDirectory() as temporary:
        bundle = pathlib.Path(temporary) / name
        bundle.mkdir()
        for binary in included:
            shutil.copy2(binaries / (binary + suffix), bundle / (binary + suffix))
        shutil.copy2(root / "README.md", bundle / "README.md")
        for license in ("LICENSE-APACHE", "LICENSE-MIT"):
            shutil.copy2(root / license, bundle / license)
        shutil.copy2(root / "iroh-share-proto" / "UI.md", bundle / "UI.md")
        if "apple" in target:
            with (root / "Cargo.toml").open("rb") as manifest:
                version = tomllib.load(manifest)["workspace"]["package"]["version"]
            # The archive's app matches the one in the pkg, which n0-daemon's packaging builds.
            packaging = root / "packaging"
            with (packaging / "package.toml").open("rb") as config:
                macos = tomllib.load(config)["macos"]
            contents = bundle / "Iroh Share.app" / "Contents"
            (contents / "MacOS").mkdir(parents=True)
            (contents / "Resources").mkdir()
            shutil.copy2(packaging / macos["icon"], contents / "Resources" / "AppIcon.icns")
            for binary in macos["binaries"]:
                shutil.copy2(binaries / binary, contents / "MacOS" / binary)
            with (contents / "Info.plist").open("wb") as file:
                plistlib.dump({
                    "CFBundleExecutable": macos["executable"],
                    "CFBundleIconFile": "AppIcon",
                    "CFBundleIdentifier": macos["bundle-id"],
                    "CFBundleName": "Iroh Share",
                    "CFBundlePackageType": "APPL",
                    "CFBundleShortVersionString": version,
                    "CFBundleVersion": version,
                    "LSUIElement": macos["background"],
                    "LSMinimumSystemVersion": macos.get("minimum", "13.0"),
                    **macos["info"],
                }, file)
            subprocess.run(["codesign", "--force", "--deep", "--sign", "-", str(bundle / "Iroh Share.app")], check=True)
        archive = dist / (name + (".zip" if windows else ".tar.gz"))
        if windows:
            with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as output:
                for path in sorted(bundle.rglob("*")):
                    if path.is_file():
                        output.write(path, path.relative_to(bundle.parent))
        else:
            with tarfile.open(archive, "w:gz") as output:
                output.add(bundle, arcname=name)
        with archive.open("rb") as file:
            checksum = hashlib.file_digest(file, "sha256").hexdigest()
        archive.with_name(archive.name + ".sha256").write_text(f"{checksum}  {archive.name}\n")
    print(archive)
    return archive


if __name__ == "__main__":
    package(sys.argv[1])
