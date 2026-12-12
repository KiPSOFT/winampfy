# Winampfy · 0.5.1

Winampfy's primary desktop version is now the native Rust/GPUI player in
[`gpui/`](gpui/README.md). It uses one shared player, skin engine, Spotify
integration and MilkDrop helper across macOS, Windows, and Linux. OS-specific
window integration and packaging stay at the platform boundaries.

## Builds

Download stable versions from [GitHub Releases](https://github.com/KiPSOFT/winampfy/releases).

[Open the latest GPUI build on main](https://github.com/KiPSOFT/winampfy/actions/workflows/gpui.yml?query=branch%3Amain)
and download the matching package under **Artifacts**:

| Platform | Package |
| --- | --- |
| macOS | Apple Silicon (arm64), ad-hoc-signed .app |
| Windows | x64 portable ZIP |
| Linux | x64 portable tar.gz, built on Ubuntu 24.04 |

These are CI test packages, not notarized installers or in-app updates.
Spotify playback is unofficial and requires a compatible account. The portable
archives include an original starter skin and two original MilkDrop presets;
local skin and preset imports are supported.

For setup and development, see the [GPUI guide](gpui/README.md).

## Legacy Tauri/Webamp

The old implementation is retained for reference in the root source tree.
See [its original guide](README-TAURI.md). Its release workflow is manual
only; pushes and version tags no longer auto-publish Tauri instead of GPUI.
