# MiraiCinema

MiraiCinema is a Tauri desktop media library and player for cloud-hosted video files. The current main application is the Rust/Tauri implementation in `src-tauri/` and `src/`.

## Current Status

- The Tauri app starts directly as a desktop application; it does not open an external browser.
- The Rust backend reads the existing SQLite library at `data/miraicinema.db`.
- The UI lists and searches videos through Tauri `invoke`, not through the legacy Python HTTP API.
- `libmpv-2.dll` is loaded dynamically and its core initialization is validated at startup.
- rclone is loaded through a Go `c-shared` bridge at `native/rclone-bridge`.
- The desktop scan workflow uses the rclone bridge to list local/Google Drive remotes and updates SQLite directly.
- On Windows, playback renders libmpv into a native child surface inside the Tauri window.
- Runtime configuration is stored in SQLite through the desktop configuration page, not in `.env`.

## Repository Layout

```text
src/                 Tauri frontend assets
src-tauri/           Rust/Tauri desktop backend
native/rclone-bridge/ Go c-shared bridge around rclone source
legacy/python/       Previous Python HTTP implementation kept for reference
data/                Local runtime data, ignored by git
dist/                Local release output, ignored by git
```

Local development packages such as `mpv-dev-*` are ignored and should not be committed.

## Development

Commit and handoff rules are documented in `docs/COMMIT_PROMPT.md`.

```powershell
cargo check --manifest-path src-tauri\Cargo.toml
.\scripts\build-rclone-bridge.ps1
cargo tauri build --debug --no-bundle
```

The debug executable is written under the shared Cargo target directory, currently:

```text
D:\Software\RustC\target\debug\miraicinema.exe
```

## Release

Create a local portable release with:

```powershell
.\scripts\package-release.ps1
```

For a local package that includes your current SQLite library:

```powershell
.\scripts\package-release.ps1 -IncludeData
```

The release folder is written under `dist/`, for example:

```text
dist/MiraiCinema-0.1.0-windows-x64/
  MiraiCinema.exe
  libmpv-2.dll
  rclone_bridge.dll
  data/miraicinema.db   optional, only with -IncludeData
```

`dist/` is ignored because release binaries should be published through GitHub Releases, not committed to the repository.

## Legacy Python App

The previous Python implementation is preserved under `legacy/python/` while the Tauri migration continues. It still uses the repository root `data/` directory.

```powershell
python legacy\python\app.py --host 127.0.0.1 --port 8750
```
