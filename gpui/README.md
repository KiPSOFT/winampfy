# Winampfy GPUI 0.5
Native Rust/GPUI desktop player. The existing Tauri/Webamp project remains in
the repository root; this preview is built independently from `gpui/`.

## CI builds
Pushes and PRs affecting GPUI run [.github/workflows/gpui.yml](../.github/workflows/gpui.yml).
Download the portable archive for macOS arm64, Windows x64, or Linux x64
from the run's **Artifacts**. The macOS bundle is ad-hoc signed, not notarized.
On Windows/Linux launch `bin/winampfy-gpui` and leave the sibling `Resources/`
folder in place. Linux needs a desktop (X11 or Wayland), Vulkan drivers,
ALSA/OpenSSL and the system libraries used by GPUI/SDL2. The archive is built
on Ubuntu 24.04, not a distribution-independent installer.

These are CI artifacts, not a tag, a GitHub Release, or an in-app update.
CI verifies Rust tests, native compilation, skin loading from the archive
layout and the MilkDrop position protocol. It does not sign into Spotify or
certify hardware-specific visualizer behavior.

## Build
With Rust 1.99 and a host toolchain matching the workflow:

```sh
cargo test --locked --release
cargo build --locked --release
python3 scripts/package-ci.py
```

The two executables are the GPUI player and a native projectM/SDL2 helper.
The latter is built from pinned upstream source; CI includes its replaceable
shared library, notices and matching source archives. Only two original
presets and the original, generated Starter skin and mark ship with this
preview. The original Winamp graphics and third-party preset packs are not
added to this public distribution. Local .wsz and .milk imports remain
available; `WINAMPFY_SKIN_BASE` can also specify a local base skin.

Starter artwork is regenerated with `python3 scripts/starter-skin.py`.

Spotify playback uses the third-party librespot library, not an official
Spotify integration. Playback requires a compatible account and is not
guaranteed across accounts or service changes.
