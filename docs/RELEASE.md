# Release Notes

## 0.1.0

This is the first local Tauri desktop release of MiraiCinema.

- Starts as a native Tauri desktop window.
- Reads the existing `data/miraicinema.db` library directly from Rust.
- Displays and searches the video library without the legacy Python HTTP server.
- Dynamically loads `libmpv-2.dll` and validates that the mpv core can initialize.
- Dynamically loads `rclone_bridge.dll`, a Go `c-shared` bridge that imports rclone source.
- Exposes a Tauri `rclone_list` command backed by the bridge for read-only remote listing.
- Adds desktop settings and scanning that write scanned videos directly into SQLite.
- Streams video through the rclone bridge with HTTP Range support.
- Starts playback through the dynamically loaded libmpv client API.
- Renders playback into a Windows native child surface inside the Tauri window.
- Stores runtime configuration in SQLite and exposes it through a dedicated configuration page.
- Keeps the legacy Python implementation under `legacy/python/` for reference during migration.

Known limitations:

- Embedded video rendering is currently implemented for Windows only.
- The portable release folder expects `libmpv-2.dll` next to `MiraiCinema.exe`.
- The portable release folder expects `rclone_bridge.dll` next to `MiraiCinema.exe`.
