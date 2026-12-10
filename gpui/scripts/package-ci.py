"""Build and package GPUI + native MilkDrop on the host operating system."""
import os
from pathlib import Path
import platform
import shutil
import subprocess
import sys
import tarfile
import tomllib

ROOT = Path(__file__).resolve().parents[1]
BUILD = ROOT / "target" / "portable"
DIST = ROOT / "dist"
PROFILE = ROOT / "target" / "release"
VERSION = tomllib.loads((ROOT / "Cargo.toml").read_text())["package"]["version"]
HOST = {"Darwin": "macos", "Windows": "windows", "Linux": "linux"}[platform.system()]
ARCH = {"arm64": "arm64", "aarch64": "arm64", "x86_64": "x64", "amd64": "x64"}[platform.machine().lower()]
SDL2_REV = "79ec168f3c1e2fe27335cb8886439f7ef676fb49"
PROJECTM_REV = "4967dc003e5206d7df3ff447287f7609c47d2343"
PROJECTM_EVAL_REV = "e8c311e86f4d8c082e96e02b6a33525034eee6d4"
ARCHIVE = f"winampfy-{VERSION}-{HOST}-{ARCH}"
JOBS = str(min(4, os.cpu_count() or 2))


def run(*args, **kwargs):
    args = [str(v) for v in args]
    print("+", " ".join(args), flush=True)
    return subprocess.run(args, check=True, **kwargs)


def git_rev(path):
    return subprocess.check_output(["git", "-C", path, "rev-parse", "HEAD"], text=True).strip()


def source(url, tag, rev, dest, submodules=False):
    if not dest.exists():
        extra = ["--recurse-submodules", "--shallow-submodules"] if submodules else []
        run("git", "clone", "--depth", "1", "--branch", tag, *extra, url, dest)
    if git_rev(dest) != rev:
        raise RuntimeError(f"Unexpected source revision: {dest}")
    return dest


def cmake(src, out, *flags, install=None):
    run("cmake", "-S", src, "-B", out, "-DCMAKE_BUILD_TYPE=Release",
        *([f"-DCMAKE_INSTALL_PREFIX={install}", "-DCMAKE_INSTALL_LIBDIR=lib"] if install else []), *flags)
    run("cmake", "--build", out, "--config", "Release", "--parallel", JOBS)
    if install:
        run("cmake", "--install", out, "--config", "Release")


def cmake_config_dir(prefix, *names):
    # SDL2 installs under cmake/ on Windows and lib/cmake/SDL2 elsewhere.
    matches = {
        p.parent for name in names for p in prefix.rglob(name) if p.is_file()
    }
    if len(matches) != 1:
        raise RuntimeError(f"Expected one CMake config for {names} under {prefix}, found {sorted(matches)}")
    return matches.pop()


def pack_resources(resources):
    resources.mkdir(parents=True, exist_ok=True)
    shutil.copy2(ROOT / "assets" / "Starter.wsz", resources)
    presets = resources / "MilkDrop"
    presets.mkdir()
    for p in sorted((ROOT / "visualizer" / "presets").glob("*.milk")):
        shutil.copy2(p, presets)


def copy_runtime(pm_install, sdl_install, binaries):
    if HOST == "windows":
        matches = sorted((pm_install / "bin").glob("*.dll"))
        if not matches:
            raise RuntimeError("No projectM runtime DLLs installed")
        for p in matches:
            shutil.copy2(p, binaries)
        return
    lib = "libprojectM*.dylib" if HOST == "macos" else "libprojectM*.so*"
    matches = sorted((pm_install / "lib").glob(lib))
    if not matches:
        raise RuntimeError("No shared projectM runtime installed")
    for p in matches:
        shutil.copy2(p, binaries, follow_symlinks=False)


def licenses(dest, projectm, sdl, vcpkg):
    dest.mkdir()
    shutil.copy2(projectm / "LICENSE.txt", dest / "projectM-LGPL-2.1.txt")
    candidates = list((projectm / "vendor" / "projectm-eval").glob("LICENSE*"))
    candidates += list((projectm / "vendor" / "hlslparser").glob("LICENSE*"))
    for p in candidates:
        if p.is_file():
            shutil.copy2(p, dest / (p.parent.name + "-" + p.name))
    shutil.copy2(sdl / "LICENSE.txt", dest / "SDL2.txt")
    if vcpkg:
        shutil.copy2(vcpkg / "installed" / "x64-windows-static-md" / "share" / "glew" / "copyright",
                     dest / "GLEW.txt")
    for p in (ROOT / "vendor").glob("*/LICENSE*"):
        if p.is_file():
            shutil.copy2(p, dest / (p.parent.name + "-" + p.name))


def corresponding_source(projectm):
    # Preserve the exact upstream source of the distributed shared library, including
    # its pinned submodule. The package contains no patched projectM objects.
    for name, path in [("projectM-4.1.8", projectm), ("projectM-eval", projectm / "vendor" / "projectm-eval")]:
        run("git", "-C", path, "archive", "--format=tar.gz", f"--prefix={name}/",
            "-o", DIST / f"{name}-source.tar.gz", "HEAD")


def main():
    os.chdir(ROOT)
    BUILD.mkdir(parents=True, exist_ok=True)
    DIST.mkdir(exist_ok=True)
    projectm = source("https://github.com/projectM-visualizer/projectm.git", "v4.1.8",
                      PROJECTM_REV, BUILD / "projectm", submodules=True)
    if git_rev(projectm / "vendor" / "projectm-eval") != PROJECTM_EVAL_REV:
        raise RuntimeError("Unexpected projectM-eval revision")
    sdl = source("https://github.com/libsdl-org/SDL.git", "release-2.30.8", SDL2_REV, BUILD / "sdl2")
    pm_install = BUILD / "projectm-install"
    sdl_install = BUILD / "sdl2-install"

    vcpkg = None
    system = []
    if HOST == "windows":
        vcpkg = Path(os.environ.get("VCPKG_INSTALLATION_ROOT") or os.environ["VCPKG_ROOT"])
        triplet = "x64-windows-static-md"
        run(vcpkg / "vcpkg.exe", "install", f"glew:{triplet}", "--clean-after-build")
        system = [f"-DCMAKE_TOOLCHAIN_FILE={vcpkg / 'scripts/buildsystems/vcpkg.cmake'}",
                  f"-DVCPKG_TARGET_TRIPLET={triplet}", "-DVCPKG_MANIFEST_MODE=OFF",
                  "-DGLEW_USE_STATIC_LIBS=ON"]
    cmake(sdl, BUILD / "sdl2-build", "-DSDL_SHARED=OFF", "-DSDL_STATIC=ON",
          "-DSDL_TEST=OFF", install=sdl_install)
    cmake(projectm, BUILD / "projectm-build", *system,
          "-DBUILD_SHARED_LIBS=ON", "-DBUILD_TESTING=OFF", "-DENABLE_PLAYLIST=OFF",
          "-DENABLE_SYSTEM_PROJECTM_EVAL=OFF", "-DENABLE_SYSTEM_GLM=OFF", "-DENABLE_INSTALL=ON",
          # Keep the dylibs replaceable on both Apple Silicon and Intel.
          "-DENABLE_MACOS_FRAMEWORK=OFF", install=pm_install)
    helper_out = BUILD / "helper"
    rpath = {
        "macos": ["-DCMAKE_BUILD_WITH_INSTALL_RPATH=ON", "-DCMAKE_INSTALL_RPATH=@loader_path"],
        "linux": ["-DCMAKE_BUILD_WITH_INSTALL_RPATH=ON", "-DCMAKE_INSTALL_RPATH=$ORIGIN"],
        "windows": [],
    }[HOST]
    cmake(ROOT / "visualizer", helper_out, *system, *rpath,
          f"-DprojectM4_DIR={cmake_config_dir(pm_install, 'projectM4Config.cmake')}",
          f"-DSDL2_DIR={cmake_config_dir(sdl_install, 'SDL2Config.cmake', 'sdl2-config.cmake')}")

    pkg = BUILD / ARCHIVE
    if pkg.exists():
        shutil.rmtree(pkg)
    pkg.mkdir()
    if HOST == "macos":
        content = pkg / "Winampfy.app" / "Contents"
        binaries = content / "MacOS"
        resources = content / "Resources"
        import plistlib
        plist = {
            "CFBundleIdentifier": "com.kipsoft.winampfy.gpui",
            "CFBundleExecutable": "winampfy",
            "CFBundleName": "Winampfy",
            "CFBundleDisplayName": "Winampfy",
            "CFBundlePackageType": "APPL",
            "CFBundleShortVersionString": VERSION,
            "CFBundleVersion": VERSION,
            "NSHighResolutionCapable": True,
        }
        content.mkdir(parents=True)
        (content / "Info.plist").write_bytes(plistlib.dumps(plist))
    else:
        binaries = pkg / "bin"
        resources = pkg / "Resources"
    binaries.mkdir()
    suffix = ".exe" if HOST == "windows" else ""
    helper_candidates = [helper_out / f"winampfy-milkdrop{suffix}",
                         helper_out / "Release" / f"winampfy-milkdrop{suffix}"]
    helper = next(p for p in helper_candidates if p.is_file())
    player = binaries / f"winampfy{suffix}"
    shutil.copy2(PROFILE / f"winampfy-gpui{suffix}", player)
    shutil.copy2(helper, binaries)
    copy_runtime(pm_install, sdl_install, binaries)
    pack_resources(resources)
    licenses(resources / "Licenses", projectm, sdl, vcpkg)
    (pkg / "README.txt").write_text(
        "Open the .app on macOS, or run winampfy inside bin/ on Linux or Windows.\n"
        "Leave bin/ and Resources/ beside each other. The portable build includes an original starter skin.\n"
        "MilkDrop uses the replaceable shared projectM runtime next to the helper; upstream source archives accompany this build.\n"
        "Spotify connection is unofficial and requires a compatible account; it is not tested by CI.\n",
        encoding="utf-8",
    )
    if HOST == "macos":
        for dylib in binaries.glob("*.dylib"):
            if not dylib.is_symlink():
                run("codesign", "--force", "--sign", "-", dylib)
        run("codesign", "--force", "--sign", "-", binaries / helper.name)
        run("codesign", "--force", "--sign", "-", pkg / "Winampfy.app")
        run("codesign", "--verify", "--strict", pkg / "Winampfy.app")

    run(player, "--skin-check", cwd=pkg)
    run(binaries / helper.name, "--self-test-follow", cwd=pkg)
    corresponding_source(projectm)

    if HOST == "windows":
        shutil.make_archive(str(DIST / ARCHIVE), "zip", pkg.parent, pkg.name)
    else:
        # Preserve entry permissions and versioned dynamic-library symlinks.
        with tarfile.open(DIST / f"{ARCHIVE}.tar.gz", "w:gz") as tar:
            tar.add(pkg, arcname=pkg.name)


if __name__ == "__main__":
    main()
