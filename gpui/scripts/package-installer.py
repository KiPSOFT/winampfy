"""Wrap a verified portable archive in a host-native installer."""
import argparse
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import time
import zipfile

SCRIPTS = Path(__file__).resolve().parent


def run(*args, **kwargs):
    return subprocess.run(list(map(str, args)), check=True, **kwargs)


def hdiutil_retry(*args):
    for attempt in range(4):
        try:
            run("hdiutil", *args)
            return
        except subprocess.CalledProcessError:
            if attempt == 3:
                raise
            time.sleep(attempt + 2)


def dmg(package, output, work):
    staging = work / "image"
    staging.mkdir()
    run("ditto", package / "Winampfy.app", staging / "Winampfy.app")
    shutil.copy2(package / "README.txt", staging)
    (staging / "Applications").symlink_to("/Applications")
    hdiutil_retry("create", "-ov", "-volname", "Winampfy", "-fs", "HFS+",
                  "-format", "UDZO", "-srcfolder", staging, output)
    run("hdiutil", "verify", output)
    mount = work / "mounted"
    mount.mkdir()
    hdiutil_retry("attach", "-readonly", "-nobrowse", "-noautoopen", "-mountpoint", mount, output)
    try:
        app = mount / "Winampfy.app"
        if (mount / "Applications").readlink() != Path("/Applications"):
            raise RuntimeError("DMG is missing its Applications shortcut")
        run("codesign", "--verify", "--deep", "--strict", app)
        run(app / "Contents/MacOS/winampfy", "--skin-check", cwd=work)
        run(app / "Contents/MacOS/winampfy-milkdrop", "--self-test-follow", cwd=work)
    finally:
        hdiutil_retry("detach", mount)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path)
    parser.add_argument("output_dir", type=Path)
    args = parser.parse_args()
    archive = args.archive.resolve(strict=True)
    out = args.output_dir.resolve()
    host, arch, src_ext, dst_ext = {
        "Darwin": ("macos", "arm64", ".tar.gz", ".dmg"),
        "Windows": ("windows", "x64", ".zip", ".msi"),
        "Linux": ("linux", "x64", ".tar.gz", ".AppImage"),
    }[platform.system()]
    machine = {"arm64": "arm64", "aarch64": "arm64", "amd64": "x64", "x86_64": "x64"}
    if machine.get(platform.machine().lower()) != arch:
        parser.error(f"expected a {host} {arch} runner")
    match = re.fullmatch(rf"winampfy-(\d+\.\d+\.\d+)-{host}-{arch}{re.escape(src_ext)}", archive.name)
    if not match:
        parser.error(f"unexpected {host} archive name: {archive.name}")
    version = match[1]
    prefix = archive.name.removesuffix(src_ext)
    final = out / (prefix + dst_ext)
    out.mkdir(parents=True, exist_ok=True)

    with tempfile.TemporaryDirectory(prefix="winampfy-installer-") as temp:
        work = Path(temp).resolve()
        unpacked = work / "unpacked"
        if src_ext == ".zip":
            with zipfile.ZipFile(archive) as payload:
                payload.extractall(unpacked)
        else:
            with tarfile.open(archive, "r:gz") as payload:
                payload.extractall(unpacked, filter="data")
        package = unpacked / prefix
        if not package.is_dir():
            raise RuntimeError(f"missing expected directory {prefix} in archive")
        built = work / final.name
        if host == "macos":
            dmg(package, built, work)
        elif host == "windows":
            run("pwsh", "-NoProfile", "-File", SCRIPTS / "package-msi.ps1",
                "-PackageDir", package, "-Version", version, "-Output", built)
        else:
            run(sys.executable, SCRIPTS / "package-appimage.py", package, built)
        if built.stat().st_size == 0:
            raise RuntimeError("installer is empty")
        shutil.copy2(built, final)
        print(f"Verified {final}", flush=True)


if __name__ == "__main__":
    main()
