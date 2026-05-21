# Release Notes

## 0.1.0

This is the first local Tauri desktop release of MiraiCinema.

- Starts as a native Tauri desktop window.
- Reads the existing `data/miraicinema.db` library directly from Rust.
- Displays and searches the video library without the legacy Python HTTP server.
- Dynamically loads `libmpv-2.dll` and validates that the mpv core can initialize.
- Keeps the legacy Python implementation under `legacy/python/` for reference during migration.

Known limitations:

- Playback is not wired to the libmpv rendering surface yet.
- rclone is not embedded as a Go/Rust library yet; the app currently probes the installed rclone boundary.
- The portable release folder expects `libmpv-2.dll` next to `MiraiCinema.exe`.
