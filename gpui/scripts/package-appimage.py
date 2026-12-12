"""Wrap the verified Linux x86_64 portable payload in an AppImage on Linux.

This keeps the Ubuntu 24.04 portable build's system-library requirements.
The versioned AppImage tool and embedded runtime both have pinned digests.
"""

import argparse
import hashlib
import os
from pathlib import Path
import platform
import shutil
import subprocess
from tempfile import TemporaryDirectory

ICON = Path(__file__).resolve().parents[1] / "assets" / "winampfy-mark.png"
TOOL_URL = (
    "https://github.com/AppImage/appimagetool/releases/download/"
    "1.9.1/appimagetool-x86_64.AppImage"
)
TOOL_SHA = "ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0"
RUNTIME_URL = (
    "https://github.com/AppImage/type2-runtime/releases/download/"
    "20251108/runtime-x86_64"
)
RUNTIME_SHA = "2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d"

APP_RUN = """#!/bin/sh
set -eu
app_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
exec "$app_dir/bin/winampfy" "$@"
"""

DESKTOP = """[Desktop Entry]
Type=Application
Name=Winampfy
Comment=Retro desktop music player
Exec=winampfy
Icon=winampfy
Terminal=false
Categories=AudioVideo;Audio;Player;
"""


def run(*args, **kwargs):
    subprocess.run([str(arg) for arg in args], check=True, **kwargs)


def download(url, expected, dest):
    run("curl", "--fail", "--silent", "--show-error", "--location",
        "--proto", "=https", "--proto-redir", "=https", "--retry", "3",
        "--connect-timeout", "20", "--max-time", "120",
        "--output", dest, url)
    with dest.open("rb") as data:
        actual = hashlib.file_digest(data, "sha256").hexdigest()
    if actual != expected:
        raise RuntimeError(f"SHA-256 mismatch for {dest.name}: {actual}")


def stage_appdir(package, appdir):
    package = package.resolve(strict=True)
    for rel in ("bin/winampfy", "bin/winampfy-milkdrop"):
        binary = package / rel
        if not binary.is_file() or not os.access(binary, os.X_OK):
            raise ValueError(f"Portable executable missing or not executable: {binary}")
    if not (package / "Resources" / "Starter.wsz").is_file():
        raise ValueError("The portable package is missing Resources/Starter.wsz")

    appdir.mkdir()
    for name in ("bin", "Resources"):
        source = package / name
        if source.is_symlink():
            raise ValueError(f"Expected a real portable directory: {source}")
        for path in source.rglob("*"):
            if path.is_symlink() and (
                os.path.isabs(os.readlink(path))
                or not path.resolve(strict=True).is_relative_to(source)
            ):
                raise ValueError(f"Symlink escapes the package directory: {path}")
        # projectM has relative SONAME symlinks which must remain symlinks.
        shutil.copytree(source, appdir / name, symlinks=True)
    shutil.copy2(package / "README.txt", appdir)
    shutil.copy2(ICON, appdir / "winampfy.png")
    (appdir / ".DirIcon").symlink_to("winampfy.png")
    (appdir / "winampfy.desktop").write_text(DESKTOP, encoding="utf-8")
    runner = appdir / "AppRun"
    runner.write_text(APP_RUN, encoding="utf-8")
    runner.chmod(0o755)


def package_appimage(package, output):
    if platform.system() != "Linux" or platform.machine() != "x86_64":
        raise ValueError("This packager runs on Linux x86_64")
    if output.suffix != ".AppImage":
        raise ValueError("Output must have an .AppImage extension")
    output.parent.mkdir(parents=True, exist_ok=True)
    with TemporaryDirectory(prefix=".appimage-", dir=output.parent) as temp:
        work = Path(temp)
        appdir = work / "Winampfy.AppDir"
        tool = work / "appimagetool.AppImage"
        runtime = work / "runtime-x86_64"
        staged = work / output.name

        stage_appdir(package, appdir)
        download(TOOL_URL, TOOL_SHA, tool)
        download(RUNTIME_URL, RUNTIME_SHA, runtime)
        tool.chmod(0o755)
        run(tool, "--appimage-extract-and-run", "--no-appstream",
            "--runtime-file", runtime, appdir, staged,
            cwd=work, env={**os.environ, "ARCH": "x86_64"})
        if not staged.is_file() or not os.access(staged, os.X_OK):
            raise RuntimeError("appimagetool did not create an executable AppImage")

        # Exercise the final runtime and AppRun from outside the payload.
        run(staged, "--appimage-extract-and-run", "--skin-check", cwd=work)
        # Exercise the adjacent helper/shared-library layout without needing FUSE.
        extract = work / "smoke"
        extract.mkdir()
        run(staged, "--appimage-extract", cwd=extract, stdout=subprocess.DEVNULL)
        helper = extract / "squashfs-root" / "bin" / "winampfy-milkdrop"
        run(helper, "--self-test-follow", cwd=extract)
        staged.replace(output)
    print(f"Verified {output}", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package_dir", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    package_appimage(args.package_dir.resolve(strict=True), args.output.absolute())


if __name__ == "__main__":
    main()
