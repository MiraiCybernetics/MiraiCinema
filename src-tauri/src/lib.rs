use libloading::{Library, Symbol};
use rusqlite::{params_from_iter, Connection};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    env,
    ffi::{c_char, c_int, c_ulong, c_void, CStr, CString},
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{Mutex, OnceLock},
    time::{SystemTime, UNIX_EPOCH},
};

#[cfg(windows)]
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::HWND,
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, MoveWindow, SetWindowPos, ShowWindow, HWND_TOP,
            SWP_NOACTIVATE, SWP_NOOWNERZORDER, SW_HIDE, SW_SHOWNA, WINDOW_EX_STYLE, WS_CHILD,
            WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_VISIBLE,
        },
    },
};

#[derive(Serialize)]
struct Probe {
    ok: bool,
    label: String,
    path: Option<String>,
    detail: String,
}

#[derive(Serialize)]
struct DesktopStatus {
    app_name: String,
    version: String,
    project_dir: String,
    data_dir: String,
    libmpv: Probe,
    rclone: Probe,
    go: Probe,
    notes: Vec<String>,
}

#[derive(Serialize)]
struct VideoList {
    database: String,
    total: i64,
    items: Vec<VideoItem>,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
struct AppSettings {
    config_path: String,
    remote_path: String,
    llm_api_key: String,
    llm_base_url: String,
    llm_model: String,
    llm_rpm: String,
    tmdb_api_key: String,
    tmdb_language: String,
    metadata_workers: String,
    vfs_cache_dir: String,
    vfs_cache_max_size: String,
    vfs_cache_max_age: String,
}

#[derive(Serialize)]
struct ScanResult {
    remote_path: String,
    scanned: usize,
    indexed: usize,
    skipped: usize,
    removed: usize,
    truncated: bool,
}

#[derive(Serialize)]
struct PlayResult {
    id: i64,
    title: String,
    url: String,
}

#[derive(Serialize)]
struct PlayerCommandResult {
    status: String,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlayerSurfaceBounds {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    visible: bool,
}

#[derive(Deserialize)]
struct StreamServerResponse {
    base_url: String,
}

#[derive(Deserialize)]
struct RcloneListResponse {
    #[serde(default)]
    count: usize,
    #[serde(default)]
    truncated: bool,
    #[serde(default)]
    items: Vec<RcloneListItem>,
}

#[derive(Deserialize)]
struct RcloneListItem {
    remote: String,
    size: i64,
    mod_time: String,
}

#[derive(Serialize)]
struct VideoItem {
    id: i64,
    title: String,
    name: String,
    rel_path: String,
    media_type: String,
    release_year: Option<i64>,
    season_number: Option<i64>,
    episode_number: Option<i64>,
    episode_title: String,
    poster_url: String,
    overview: String,
    metadata_status: String,
    size: i64,
}

struct PlaybackVideo {
    id: i64,
    title: String,
    rel_path: String,
}

const VIDEO_EXTENSIONS: &[&str] = &[
    ".3g2", ".3gp", ".avi", ".flv", ".m2ts", ".m4v", ".mkv", ".mov", ".mp4", ".mpeg", ".mpg",
    ".mts", ".ogm", ".ogv", ".rmvb", ".ts", ".vob", ".webm", ".wmv",
];

type BridgeListJson = unsafe extern "C" fn(*const c_char, *const c_char, c_int) -> *mut c_char;
type BridgeStartStreamServer = unsafe extern "C" fn(*const c_char, *const c_char) -> *mut c_char;
type BridgeFreeString = unsafe extern "C" fn(*mut c_char);

type MpvCreate = unsafe extern "C" fn() -> *mut c_void;
type MpvInitialize = unsafe extern "C" fn(*mut c_void) -> c_int;
type MpvTerminateDestroy = unsafe extern "C" fn(*mut c_void);
type MpvSetOptionString = unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char) -> c_int;
type MpvCommand = unsafe extern "C" fn(*mut c_void, *const *const c_char) -> c_int;
type MpvErrorString = unsafe extern "C" fn(c_int) -> *const c_char;

static RCLONE_BRIDGE: OnceLock<Mutex<Option<RcloneBridgeRuntime>>> = OnceLock::new();
static MPV_PLAYER: OnceLock<Mutex<Option<MpvPlayer>>> = OnceLock::new();
#[cfg(windows)]
static PLAYBACK_SURFACE: OnceLock<Mutex<Option<PlaybackSurface>>> = OnceLock::new();

#[tauri::command]
fn desktop_status() -> DesktopStatus {
    let project_dir = project_dir();
    let data_dir = project_dir.join("data");
    let libmpv = probe_libmpv(&project_dir);
    let rclone = probe_rclone_bridge(&project_dir);
    let go = probe_command("go", &["version"]);

    DesktopStatus {
        app_name: "MiraiCinema".to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        project_dir: display_path(&project_dir),
        data_dir: display_path(&data_dir),
        libmpv,
        rclone,
        go,
        notes: vec![
            "Tauri now owns the desktop shell; this path does not start the Python HTTP server."
                .to_string(),
            "libmpv is loaded dynamically so the bundled DLL can provide codec coverage."
                .to_string(),
            "rclone is loaded through a Go c-shared bridge instead of shelling out to rclone.exe."
                .to_string(),
        ],
    }
}

#[tauri::command]
fn get_settings() -> Result<AppSettings, String> {
    let conn = open_database()?;
    load_settings(&conn).map_err(|error| error.to_string())
}

#[tauri::command]
fn save_settings(settings: AppSettings) -> Result<AppSettings, String> {
    let conn = open_database()?;
    save_settings_to_db(&conn, &settings).map_err(|error| error.to_string())?;
    Ok(settings)
}

#[tauri::command]
fn list_videos(query: Option<String>, limit: Option<i64>) -> Result<VideoList, String> {
    let database = database_path();
    let conn = open_database()?;
    let query = query.unwrap_or_default();
    let query = query.trim();
    let limit = limit.unwrap_or(300).clamp(1, 1000);
    let searchable_fields = [
        "name",
        "rel_path",
        "media_type",
        "parsed_title",
        "display_title",
        "chinese_title",
        "original_title",
        "episode_title",
        "overview",
        "cast_json",
        "metadata_id",
        "metadata_source",
        "metadata_status",
        "metadata_error",
        "CAST(release_year AS TEXT)",
        "CAST(season_number AS TEXT)",
        "CAST(episode_number AS TEXT)",
    ];
    let (where_clause, bind_values) = if query.is_empty() {
        (String::new(), Vec::new())
    } else {
        let pattern = format!("%{}%", query);
        let filters = searchable_fields
            .iter()
            .map(|field| format!("{field} LIKE ? COLLATE NOCASE"))
            .collect::<Vec<_>>()
            .join(" OR ");
        (
            format!(" WHERE {filters}"),
            vec![pattern; searchable_fields.len()],
        )
    };

    let total_sql = format!("SELECT COUNT(*) FROM videos{where_clause}");
    let total = conn
        .query_row(&total_sql, params_from_iter(bind_values.iter()), |row| {
            row.get::<_, i64>(0)
        })
        .map_err(|error| error.to_string())?;

    let list_sql = format!(
        r#"
        SELECT id, name, rel_path, media_type, parsed_title, display_title,
               chinese_title, original_title, release_year, season_number,
               episode_number, episode_title, poster_url, overview,
               metadata_status, size
        FROM videos
        {where_clause}
        ORDER BY
          CASE media_type WHEN 'tv' THEN 0 WHEN 'movie' THEN 1 ELSE 2 END,
          COALESCE(chinese_title, display_title, original_title, parsed_title, name),
          COALESCE(season_number, 0),
          COALESCE(episode_number, 0),
          name
        LIMIT {limit}
        "#
    );
    let mut statement = conn.prepare(&list_sql).map_err(|error| error.to_string())?;
    let rows = statement
        .query_map(params_from_iter(bind_values.iter()), |row| {
            let name: String = row.get("name")?;
            let parsed_title: String = row.get("parsed_title")?;
            let display_title: String = row.get("display_title")?;
            let chinese_title: String = row.get("chinese_title")?;
            let original_title: String = row.get("original_title")?;
            let title = first_text([
                display_title.as_str(),
                chinese_title.as_str(),
                original_title.as_str(),
                parsed_title.as_str(),
                name.as_str(),
            ]);
            Ok(VideoItem {
                id: row.get("id")?,
                title,
                name,
                rel_path: row.get("rel_path")?,
                media_type: row.get("media_type")?,
                release_year: row.get("release_year")?,
                season_number: row.get("season_number")?,
                episode_number: row.get("episode_number")?,
                episode_title: row.get("episode_title")?,
                poster_url: row.get("poster_url")?,
                overview: row.get("overview")?,
                metadata_status: row.get("metadata_status")?,
                size: row.get("size")?,
            })
        })
        .map_err(|error| error.to_string())?;

    let mut items = Vec::new();
    for row in rows {
        items.push(row.map_err(|error| error.to_string())?);
    }

    Ok(VideoList {
        database: display_path(&database),
        total,
        items,
    })
}

#[tauri::command]
fn scan_videos(settings: AppSettings) -> Result<ScanResult, String> {
    let conn = open_database()?;
    save_settings_to_db(&conn, &settings).map_err(|error| error.to_string())?;
    let bridge_path = find_rclone_bridge(&project_dir()).ok_or_else(|| {
        "rclone_bridge.dll was not found. Run scripts/build-rclone-bridge.ps1.".to_string()
    })?;
    let config_path =
        CString::new(settings.config_path.clone()).map_err(|error| error.to_string())?;
    let remote_path =
        CString::new(settings.remote_path.clone()).map_err(|error| error.to_string())?;
    let raw = call_rclone_list(
        &bridge_path,
        config_path.as_ptr(),
        remote_path.as_ptr(),
        10000,
    )?;
    let value: serde_json::Value = serde_json::from_str(&raw).map_err(|error| error.to_string())?;
    if let Some(error) = value.get("error").and_then(serde_json::Value::as_str) {
        return Err(error.to_string());
    }
    let listing: RcloneListResponse =
        serde_json::from_value(value).map_err(|error| error.to_string())?;
    replace_scanned_videos(&conn, &settings.remote_path, listing).map_err(|error| error.to_string())
}

#[tauri::command]
fn rclone_list(
    config_path: String,
    remote_path: String,
    limit: Option<i32>,
) -> Result<serde_json::Value, String> {
    let project_dir = project_dir();
    let bridge_path = find_rclone_bridge(&project_dir).ok_or_else(|| {
        "rclone_bridge.dll was not found. Run scripts/build-rclone-bridge.ps1.".to_string()
    })?;
    let config_path = CString::new(config_path).map_err(|error| error.to_string())?;
    let remote_path = CString::new(remote_path).map_err(|error| error.to_string())?;
    let raw = call_rclone_list(
        &bridge_path,
        config_path.as_ptr(),
        remote_path.as_ptr(),
        limit.unwrap_or(1000).clamp(1, 10000),
    )?;
    let value: serde_json::Value = serde_json::from_str(&raw).map_err(|error| error.to_string())?;
    if let Some(error) = value.get("error").and_then(serde_json::Value::as_str) {
        return Err(error.to_string());
    }
    Ok(value)
}

#[tauri::command]
fn play_video(id: i64) -> Result<PlayResult, String> {
    let conn = open_database()?;
    let settings = load_settings(&conn).map_err(|error| error.to_string())?;
    if settings.remote_path.trim().is_empty() {
        return Err("remote path is required before playback".to_string());
    }
    let video = video_for_playback(&conn, id)?;
    let bridge_path = find_rclone_bridge(&project_dir()).ok_or_else(|| {
        "rclone_bridge.dll was not found. Run scripts/build-rclone-bridge.ps1.".to_string()
    })?;
    let config_path = CString::new(settings.config_path).map_err(|error| error.to_string())?;
    let remote_path = CString::new(settings.remote_path).map_err(|error| error.to_string())?;
    let raw =
        call_rclone_start_stream_server(&bridge_path, config_path.as_ptr(), remote_path.as_ptr())?;
    let value: serde_json::Value = serde_json::from_str(&raw).map_err(|error| error.to_string())?;
    if let Some(error) = value.get("error").and_then(serde_json::Value::as_str) {
        return Err(error.to_string());
    }
    let stream: StreamServerResponse =
        serde_json::from_value(value).map_err(|error| error.to_string())?;
    let url = format!(
        "{}/stream?path={}",
        stream.base_url.trim_end_matches('/'),
        encode_query_component(&video.rel_path)
    );
    play_url_with_mpv(&url)?;
    Ok(PlayResult {
        id: video.id,
        title: video.title,
        url,
    })
}

#[tauri::command]
fn player_pause(paused: bool) -> Result<PlayerCommandResult, String> {
    with_current_mpv_player(|player| {
        player.run_command(&["set", "pause", if paused { "yes" } else { "no" }])
    })?;
    Ok(PlayerCommandResult {
        status: if paused { "paused" } else { "playing" }.to_string(),
    })
}

#[tauri::command]
fn player_seek(seconds: f64) -> Result<PlayerCommandResult, String> {
    if !seconds.is_finite() {
        return Err("seek seconds must be finite".to_string());
    }
    let seconds = format!("{seconds:.3}");
    with_current_mpv_player(|player| {
        player.run_command(&["seek", seconds.as_str(), "relative+exact"])
    })?;
    Ok(PlayerCommandResult {
        status: "seeked".to_string(),
    })
}

#[tauri::command]
fn player_set_volume(volume: f64) -> Result<PlayerCommandResult, String> {
    if !volume.is_finite() {
        return Err("volume must be finite".to_string());
    }
    let volume = volume.clamp(0.0, 150.0);
    let volume = format!("{volume:.0}");
    with_current_mpv_player(|player| player.run_command(&["set", "volume", volume.as_str()]))?;
    Ok(PlayerCommandResult {
        status: "volume_changed".to_string(),
    })
}

#[tauri::command]
fn player_stop() -> Result<PlayerCommandResult, String> {
    let mut guard = MPV_PLAYER
        .get_or_init(|| Mutex::new(None))
        .lock()
        .map_err(|_| "mpv player lock was poisoned".to_string())?;
    if guard.is_none() {
        return Err("no active playback".to_string());
    }
    *guard = None;
    hide_playback_surface()?;
    Ok(PlayerCommandResult {
        status: "stopped".to_string(),
    })
}

#[tauri::command]
fn set_player_surface(
    window: tauri::Window,
    bounds: PlayerSurfaceBounds,
) -> Result<PlayerCommandResult, String> {
    #[cfg(windows)]
    {
        let parent = window.hwnd().map_err(|error| error.to_string())?.0 as isize;
        set_playback_surface(parent, bounds)?;
        Ok(PlayerCommandResult {
            status: "surface_updated".to_string(),
        })
    }

    #[cfg(not(windows))]
    {
        let _ = window;
        let _ = bounds;
        Err("embedded playback surface is only implemented on Windows".to_string())
    }
}

fn open_database() -> Result<Connection, String> {
    let data_dir = project_dir().join("data");
    fs::create_dir_all(&data_dir).map_err(|error| error.to_string())?;
    let conn =
        Connection::open(data_dir.join("miraicinema.db")).map_err(|error| error.to_string())?;
    init_database(&conn).map_err(|error| error.to_string())?;
    Ok(conn)
}

fn init_database(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute(
        "CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL)",
        [],
    )?;
    conn.execute(
        r#"
        CREATE TABLE IF NOT EXISTS videos (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            remote_path TEXT NOT NULL,
            rel_path TEXT NOT NULL,
            name TEXT NOT NULL,
            size INTEGER NOT NULL,
            mime_type TEXT NOT NULL,
            mod_time TEXT NOT NULL,
            scanned_at TEXT NOT NULL,
            UNIQUE(remote_path, rel_path)
        )
        "#,
        [],
    )?;
    conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_videos_remote_name ON videos(remote_path, name)",
        [],
    )?;
    let existing = conn
        .prepare("PRAGMA table_info(videos)")?
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<HashSet<_>>>()?;
    let columns = [
        ("media_type", "TEXT NOT NULL DEFAULT ''"),
        ("parsed_title", "TEXT NOT NULL DEFAULT ''"),
        ("parsed_year", "INTEGER"),
        ("season_number", "INTEGER"),
        ("episode_number", "INTEGER"),
        ("episode_title", "TEXT NOT NULL DEFAULT ''"),
        ("display_title", "TEXT NOT NULL DEFAULT ''"),
        ("chinese_title", "TEXT NOT NULL DEFAULT ''"),
        ("original_title", "TEXT NOT NULL DEFAULT ''"),
        ("release_year", "INTEGER"),
        ("poster_url", "TEXT NOT NULL DEFAULT ''"),
        ("overview", "TEXT NOT NULL DEFAULT ''"),
        ("cast_json", "TEXT NOT NULL DEFAULT '[]'"),
        ("metadata_source", "TEXT NOT NULL DEFAULT ''"),
        ("metadata_id", "TEXT NOT NULL DEFAULT ''"),
        ("metadata_status", "TEXT NOT NULL DEFAULT 'pending'"),
        ("metadata_error", "TEXT NOT NULL DEFAULT ''"),
        ("metadata_json", "TEXT NOT NULL DEFAULT '{}'"),
        ("enriched_at", "TEXT NOT NULL DEFAULT ''"),
    ];
    for (name, declaration) in columns {
        if !existing.contains(name) {
            conn.execute(
                &format!("ALTER TABLE videos ADD COLUMN {name} {declaration}"),
                [],
            )?;
        }
    }
    Ok(())
}

fn load_settings(conn: &Connection) -> rusqlite::Result<AppSettings> {
    Ok(AppSettings {
        config_path: setting_with_default(conn, "config_path")?,
        remote_path: setting_with_default(conn, "remote_path")?,
        llm_api_key: setting_with_default(conn, "llm_api_key")?,
        llm_base_url: setting_with_default(conn, "llm_base_url")?,
        llm_model: setting_with_default(conn, "llm_model")?,
        llm_rpm: setting_with_default(conn, "llm_rpm")?,
        tmdb_api_key: setting_with_default(conn, "tmdb_api_key")?,
        tmdb_language: setting_with_default(conn, "tmdb_language")?,
        metadata_workers: setting_with_default(conn, "metadata_workers")?,
        vfs_cache_dir: setting_with_default(conn, "vfs_cache_dir")?,
        vfs_cache_max_size: setting_with_default(conn, "vfs_cache_max_size")?,
        vfs_cache_max_age: setting_with_default(conn, "vfs_cache_max_age")?,
    })
}

fn setting_with_default(conn: &Connection, key: &str) -> rusqlite::Result<String> {
    Ok(setting_value(conn, key)?.unwrap_or_else(|| default_setting_value(key)))
}

fn default_setting_value(key: &str) -> String {
    match key {
        "llm_base_url" => "https://dashscope.aliyuncs.com/compatible-mode/v1",
        "llm_model" => "qwen3.6-plus",
        "llm_rpm" => "60",
        "tmdb_language" => "zh-CN",
        "metadata_workers" => "16",
        "vfs_cache_dir" => "data/vfs-cache",
        "vfs_cache_max_size" => "10G",
        "vfs_cache_max_age" => "2h",
        _ => "",
    }
    .to_string()
}

fn setting_value(conn: &Connection, key: &str) -> rusqlite::Result<Option<String>> {
    let mut statement = conn.prepare("SELECT value FROM settings WHERE key = ?")?;
    let mut rows = statement.query([key])?;
    if let Some(row) = rows.next()? {
        Ok(Some(row.get(0)?))
    } else {
        Ok(None)
    }
}

fn save_settings_to_db(conn: &Connection, settings: &AppSettings) -> rusqlite::Result<()> {
    for (key, value) in [
        ("config_path", settings.config_path.trim()),
        ("remote_path", settings.remote_path.trim()),
        ("llm_api_key", settings.llm_api_key.trim()),
        ("llm_base_url", settings.llm_base_url.trim()),
        ("llm_model", settings.llm_model.trim()),
        ("llm_rpm", settings.llm_rpm.trim()),
        ("tmdb_api_key", settings.tmdb_api_key.trim()),
        ("tmdb_language", settings.tmdb_language.trim()),
        ("metadata_workers", settings.metadata_workers.trim()),
        ("vfs_cache_dir", settings.vfs_cache_dir.trim()),
        ("vfs_cache_max_size", settings.vfs_cache_max_size.trim()),
        ("vfs_cache_max_age", settings.vfs_cache_max_age.trim()),
    ] {
        conn.execute(
            r#"
            INSERT INTO settings(key, value) VALUES(?, ?)
            ON CONFLICT(key) DO UPDATE SET value = excluded.value
            "#,
            (key, value),
        )?;
    }
    Ok(())
}

fn replace_scanned_videos(
    conn: &Connection,
    remote_path: &str,
    listing: RcloneListResponse,
) -> rusqlite::Result<ScanResult> {
    let scanned_at = scan_marker();
    let mut indexed = 0;
    let mut skipped = 0;
    for item in listing.items {
        if !is_video_path(&item.remote) {
            skipped += 1;
            continue;
        }
        let name = file_name(&item.remote);
        let mime_type = video_mime_type(&item.remote);
        conn.execute(
            r#"
            INSERT INTO videos(remote_path, rel_path, name, size, mime_type, mod_time, scanned_at)
            VALUES(?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(remote_path, rel_path) DO UPDATE SET
                name = excluded.name,
                size = excluded.size,
                mime_type = excluded.mime_type,
                mod_time = excluded.mod_time,
                scanned_at = excluded.scanned_at
            "#,
            (
                remote_path,
                item.remote,
                name,
                item.size,
                mime_type,
                item.mod_time,
                &scanned_at,
            ),
        )?;
        indexed += 1;
    }
    let removed = if listing.truncated {
        0
    } else {
        conn.execute(
            "DELETE FROM videos WHERE remote_path = ? AND scanned_at <> ?",
            (remote_path, &scanned_at),
        )?
    };
    Ok(ScanResult {
        remote_path: remote_path.to_string(),
        scanned: listing.count,
        indexed,
        skipped,
        removed,
        truncated: listing.truncated,
    })
}

fn video_for_playback(conn: &Connection, id: i64) -> Result<PlaybackVideo, String> {
    conn.query_row(
        r#"
        SELECT id, rel_path, name, parsed_title, display_title, chinese_title, original_title
        FROM videos
        WHERE id = ?
        "#,
        [id],
        |row| {
            let name: String = row.get("name")?;
            let parsed_title: String = row.get("parsed_title")?;
            let display_title: String = row.get("display_title")?;
            let chinese_title: String = row.get("chinese_title")?;
            let original_title: String = row.get("original_title")?;
            Ok(PlaybackVideo {
                id: row.get("id")?,
                title: first_text([
                    display_title.as_str(),
                    chinese_title.as_str(),
                    original_title.as_str(),
                    parsed_title.as_str(),
                    name.as_str(),
                ]),
                rel_path: row.get("rel_path")?,
            })
        },
    )
    .map_err(|error| match error {
        rusqlite::Error::QueryReturnedNoRows => "video was not found".to_string(),
        other => other.to_string(),
    })
}

fn is_video_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    VIDEO_EXTENSIONS
        .iter()
        .any(|extension| lower.ends_with(extension))
}

fn file_name(path: &str) -> String {
    path.rsplit(|value| value == '/' || value == '\\')
        .next()
        .filter(|value| !value.is_empty())
        .unwrap_or(path)
        .to_string()
}

fn video_mime_type(path: &str) -> &'static str {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".mkv") {
        "video/x-matroska"
    } else if lower.ends_with(".mp4") || lower.ends_with(".m4v") {
        "video/mp4"
    } else if lower.ends_with(".webm") {
        "video/webm"
    } else if lower.ends_with(".avi") {
        "video/x-msvideo"
    } else {
        "application/octet-stream"
    }
}

fn scan_marker() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_secs())
        .unwrap_or_default();
    format!("tauri:{seconds}")
}

fn probe_libmpv(project_dir: &Path) -> Probe {
    let Some(path) = find_libmpv(project_dir) else {
        return Probe {
            ok: false,
            label: "libmpv".to_string(),
            path: None,
            detail: "libmpv-2.dll was not found. Put mpv-dev-* in the project root or set MIRAICINEMA_LIBMPV_PATH.".to_string(),
        };
    };

    let result: Result<c_ulong, String> = (|| unsafe {
        type ApiVersion = unsafe extern "C" fn() -> c_ulong;
        type Create = unsafe extern "C" fn() -> *mut c_void;
        type Initialize = unsafe extern "C" fn(*mut c_void) -> c_int;
        type TerminateDestroy = unsafe extern "C" fn(*mut c_void);
        type ErrorString = unsafe extern "C" fn(c_int) -> *const c_char;

        let library = Library::new(&path).map_err(|error| error.to_string())?;
        let api_version: Symbol<ApiVersion> = library
            .get(b"mpv_client_api_version\0")
            .map_err(|error| error.to_string())?;
        let create: Symbol<Create> = library
            .get(b"mpv_create\0")
            .map_err(|error| error.to_string())?;
        let initialize: Symbol<Initialize> = library
            .get(b"mpv_initialize\0")
            .map_err(|error| error.to_string())?;
        let terminate_destroy: Symbol<TerminateDestroy> = library
            .get(b"mpv_terminate_destroy\0")
            .map_err(|error| error.to_string())?;
        let error_string: Symbol<ErrorString> = library
            .get(b"mpv_error_string\0")
            .map_err(|error| error.to_string())?;

        let version = api_version();
        let handle = create();
        if handle.is_null() {
            Err("mpv_create returned null".to_string())
        } else {
            let code = initialize(handle);
            terminate_destroy(handle);
            if code == 0 {
                Ok(version)
            } else {
                let text = CStr::from_ptr(error_string(code))
                    .to_string_lossy()
                    .into_owned();
                Err(format!("mpv_initialize failed: {text} ({code})"))
            }
        }
    })();

    match result {
        Ok(version) => Probe {
            ok: true,
            label: "libmpv".to_string(),
            path: Some(display_path(&path)),
            detail: format!("mpv client API version {}; core initialized", version),
        },
        Err(error) => Probe {
            ok: false,
            label: "libmpv".to_string(),
            path: Some(display_path(&path)),
            detail: error.to_string(),
        },
    }
}

fn find_libmpv(project_dir: &Path) -> Option<PathBuf> {
    if let Ok(value) = env::var("MIRAICINEMA_LIBMPV_PATH") {
        let path = PathBuf::from(value);
        if path.is_file() {
            return Some(path);
        }
    }

    let direct_candidates = [
        project_dir.join("libmpv-2.dll"),
        project_dir
            .join("src-tauri")
            .join("resources")
            .join("libmpv-2.dll"),
        env::current_exe()
            .ok()
            .and_then(|path| path.parent().map(|parent| parent.join("libmpv-2.dll")))
            .unwrap_or_default(),
    ];
    for candidate in direct_candidates {
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    let entries = fs::read_dir(project_dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if path.is_dir() && name.starts_with("mpv-dev-") {
            let candidate = path.join("libmpv-2.dll");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    find_command_path("libmpv-2.dll")
}

#[cfg(windows)]
struct PlaybackSurface {
    hwnd: isize,
    parent: isize,
}

#[cfg(windows)]
impl Drop for PlaybackSurface {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(HWND(self.hwnd as *mut c_void));
        }
    }
}

#[cfg(windows)]
fn set_playback_surface(parent: isize, bounds: PlayerSurfaceBounds) -> Result<(), String> {
    let mut guard = PLAYBACK_SURFACE
        .get_or_init(|| Mutex::new(None))
        .lock()
        .map_err(|_| "playback surface lock was poisoned".to_string())?;

    let recreate = guard
        .as_ref()
        .map(|surface| surface.parent != parent)
        .unwrap_or(true);
    if recreate {
        *guard = None;
        let hwnd = create_playback_surface(parent)?;
        *guard = Some(PlaybackSurface { hwnd, parent });
    }

    let surface = guard
        .as_ref()
        .ok_or_else(|| "playback surface was not created".to_string())?;
    move_playback_surface(surface.hwnd, bounds)
}

#[cfg(windows)]
fn create_playback_surface(parent: isize) -> Result<isize, String> {
    let parent_hwnd = HWND(parent as *mut c_void);
    let instance = unsafe { GetModuleHandleW(PCWSTR::null()).map(Into::into).ok() };
    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("STATIC"),
            w!(""),
            WS_CHILD | WS_CLIPSIBLINGS | WS_CLIPCHILDREN | WS_VISIBLE,
            0,
            0,
            16,
            16,
            Some(parent_hwnd),
            None,
            instance,
            None,
        )
        .map_err(|error| error.to_string())?
    };
    Ok(hwnd.0 as isize)
}

#[cfg(windows)]
fn move_playback_surface(hwnd: isize, bounds: PlayerSurfaceBounds) -> Result<(), String> {
    let hwnd = HWND(hwnd as *mut c_void);
    if !bounds.visible || bounds.width < 2.0 || bounds.height < 2.0 {
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
        return Ok(());
    }

    let x = clamp_window_i32(bounds.x);
    let y = clamp_window_i32(bounds.y);
    let width = clamp_window_i32(bounds.width).max(2);
    let height = clamp_window_i32(bounds.height).max(2);
    unsafe {
        MoveWindow(hwnd, x, y, width, height, true).map_err(|error| error.to_string())?;
        SetWindowPos(
            hwnd,
            Some(HWND_TOP),
            x,
            y,
            width,
            height,
            SWP_NOACTIVATE | SWP_NOOWNERZORDER,
        )
        .map_err(|error| error.to_string())?;
        let _ = ShowWindow(hwnd, SW_SHOWNA);
    }
    Ok(())
}

#[cfg(windows)]
fn current_playback_surface_wid() -> Result<isize, String> {
    let guard = PLAYBACK_SURFACE
        .get_or_init(|| Mutex::new(None))
        .lock()
        .map_err(|_| "playback surface lock was poisoned".to_string())?;
    guard
        .as_ref()
        .map(|surface| surface.hwnd)
        .ok_or_else(|| "playback surface is not ready".to_string())
}

#[cfg(not(windows))]
fn current_playback_surface_wid() -> Result<isize, String> {
    Err("embedded playback surface is only implemented on Windows".to_string())
}

#[cfg(windows)]
fn hide_playback_surface() -> Result<(), String> {
    let guard = PLAYBACK_SURFACE
        .get_or_init(|| Mutex::new(None))
        .lock()
        .map_err(|_| "playback surface lock was poisoned".to_string())?;
    if let Some(surface) = guard.as_ref() {
        unsafe {
            let _ = ShowWindow(HWND(surface.hwnd as *mut c_void), SW_HIDE);
        }
    }
    Ok(())
}

#[cfg(not(windows))]
fn hide_playback_surface() -> Result<(), String> {
    Ok(())
}

#[cfg(windows)]
fn clamp_window_i32(value: f64) -> i32 {
    if !value.is_finite() {
        return 0;
    }
    value.round().clamp(i32::MIN as f64, i32::MAX as f64) as i32
}

fn play_url_with_mpv(url: &str) -> Result<(), String> {
    let path = find_libmpv(&project_dir())
        .ok_or_else(|| "libmpv-2.dll was not found for playback".to_string())?;
    let path = fs::canonicalize(&path).unwrap_or(path);
    let wid = current_playback_surface_wid()?;
    let mut guard = MPV_PLAYER
        .get_or_init(|| Mutex::new(None))
        .lock()
        .map_err(|_| "mpv player lock was poisoned".to_string())?;
    let should_reload = guard
        .as_ref()
        .map(|player| player.path != path || player.wid != wid)
        .unwrap_or(true);
    if should_reload {
        *guard = Some(MpvPlayer::new(path, wid)?);
    }
    guard
        .as_mut()
        .ok_or_else(|| "mpv player failed to initialize".to_string())?
        .load_url(url)
}

fn with_current_mpv_player<F>(action: F) -> Result<(), String>
where
    F: FnOnce(&mut MpvPlayer) -> Result<(), String>,
{
    let mut guard = MPV_PLAYER
        .get_or_init(|| Mutex::new(None))
        .lock()
        .map_err(|_| "mpv player lock was poisoned".to_string())?;
    let player = guard
        .as_mut()
        .ok_or_else(|| "no active playback".to_string())?;
    action(player)
}

struct MpvPlayer {
    path: PathBuf,
    wid: isize,
    _library: Library,
    handle: *mut c_void,
    command: MpvCommand,
    terminate_destroy: MpvTerminateDestroy,
    error_string: MpvErrorString,
}

unsafe impl Send for MpvPlayer {}

impl MpvPlayer {
    fn new(path: PathBuf, wid: isize) -> Result<Self, String> {
        unsafe {
            let library = Library::new(&path).map_err(|error| error.to_string())?;
            let create = *library
                .get::<MpvCreate>(b"mpv_create\0")
                .map_err(|error| error.to_string())?;
            let initialize = *library
                .get::<MpvInitialize>(b"mpv_initialize\0")
                .map_err(|error| error.to_string())?;
            let terminate_destroy = *library
                .get::<MpvTerminateDestroy>(b"mpv_terminate_destroy\0")
                .map_err(|error| error.to_string())?;
            let set_option_string = *library
                .get::<MpvSetOptionString>(b"mpv_set_option_string\0")
                .map_err(|error| error.to_string())?;
            let command = *library
                .get::<MpvCommand>(b"mpv_command\0")
                .map_err(|error| error.to_string())?;
            let error_string = *library
                .get::<MpvErrorString>(b"mpv_error_string\0")
                .map_err(|error| error.to_string())?;

            let handle = create();
            if handle.is_null() {
                return Err("mpv_create returned null".to_string());
            }
            let wid_value = wid.to_string();
            for (name, value) in [
                ("terminal", "no"),
                ("idle", "yes"),
                ("wid", wid_value.as_str()),
                ("force-window", "yes"),
                ("input-default-bindings", "yes"),
                ("input-vo-keyboard", "yes"),
                ("osc", "yes"),
            ] {
                if let Err(error) =
                    set_mpv_option(handle, set_option_string, error_string, name, value)
                {
                    terminate_destroy(handle);
                    return Err(error);
                }
            }
            let code = initialize(handle);
            if code < 0 {
                let error = mpv_error(error_string, code);
                terminate_destroy(handle);
                return Err(format!("mpv_initialize failed: {error} ({code})"));
            }
            Ok(Self {
                path,
                wid,
                _library: library,
                handle,
                command,
                terminate_destroy,
                error_string,
            })
        }
    }

    fn load_url(&mut self, url: &str) -> Result<(), String> {
        self.run_command(&["loadfile", url, "replace"])
    }

    fn run_command(&mut self, args: &[&str]) -> Result<(), String> {
        let strings = args
            .iter()
            .map(|value| CString::new(*value).map_err(|error| error.to_string()))
            .collect::<Result<Vec<_>, _>>()?;
        let mut pointers = strings
            .iter()
            .map(|value| value.as_ptr())
            .collect::<Vec<_>>();
        pointers.push(std::ptr::null());
        let code = unsafe { (self.command)(self.handle, pointers.as_ptr()) };
        if code < 0 {
            Err(format!(
                "mpv command failed: {} ({code})",
                self.error_text(code)
            ))
        } else {
            Ok(())
        }
    }

    fn error_text(&self, code: c_int) -> String {
        unsafe { mpv_error(self.error_string, code) }
    }
}

impl Drop for MpvPlayer {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                (self.terminate_destroy)(self.handle);
            }
            self.handle = std::ptr::null_mut();
        }
    }
}

unsafe fn set_mpv_option(
    handle: *mut c_void,
    set_option_string: MpvSetOptionString,
    error_string: MpvErrorString,
    name: &str,
    value: &str,
) -> Result<(), String> {
    let name = CString::new(name).map_err(|error| error.to_string())?;
    let value = CString::new(value).map_err(|error| error.to_string())?;
    let code = set_option_string(handle, name.as_ptr(), value.as_ptr());
    if code < 0 {
        Err(format!(
            "mpv option failed: {} ({code})",
            mpv_error(error_string, code)
        ))
    } else {
        Ok(())
    }
}

unsafe fn mpv_error(error_string: MpvErrorString, code: c_int) -> String {
    let value = error_string(code);
    if value.is_null() {
        return "unknown mpv error".to_string();
    }
    CStr::from_ptr(value).to_string_lossy().into_owned()
}

fn probe_rclone_bridge(project_dir: &Path) -> Probe {
    let Some(path) = find_rclone_bridge(project_dir) else {
        return Probe {
            ok: false,
            label: "rclone bridge".to_string(),
            path: None,
            detail: "rclone_bridge.dll was not found. Run scripts/build-rclone-bridge.ps1."
                .to_string(),
        };
    };

    let result: Result<String, String> = (|| unsafe {
        type Status = unsafe extern "C" fn() -> *mut c_char;
        type FreeString = unsafe extern "C" fn(*mut c_char);

        let library = Library::new(&path).map_err(|error| error.to_string())?;
        let status: Symbol<Status> = library
            .get(b"MiraiRcloneBridgeStatus\0")
            .map_err(|error| error.to_string())?;
        let free_string: Symbol<FreeString> = library
            .get(b"MiraiRcloneBridgeFreeString\0")
            .map_err(|error| error.to_string())?;

        let value = status();
        if value.is_null() {
            return Err("MiraiRcloneBridgeStatus returned null".to_string());
        }
        let raw = CStr::from_ptr(value).to_string_lossy().into_owned();
        free_string(value);
        Ok(rclone_bridge_detail(&raw))
    })();

    match result {
        Ok(detail) => Probe {
            ok: true,
            label: "rclone bridge".to_string(),
            path: Some(display_path(&path)),
            detail,
        },
        Err(error) => Probe {
            ok: false,
            label: "rclone bridge".to_string(),
            path: Some(display_path(&path)),
            detail: error,
        },
    }
}

fn call_rclone_list(
    bridge_path: &Path,
    config_path: *const c_char,
    remote_path: *const c_char,
    limit: i32,
) -> Result<String, String> {
    with_rclone_bridge(bridge_path, |bridge| unsafe {
        bridge.call_list(config_path, remote_path, limit)
    })
}

fn call_rclone_start_stream_server(
    bridge_path: &Path,
    config_path: *const c_char,
    remote_path: *const c_char,
) -> Result<String, String> {
    with_rclone_bridge(bridge_path, |bridge| unsafe {
        bridge.call_start_stream_server(config_path, remote_path)
    })
}

struct RcloneBridgeRuntime {
    path: PathBuf,
    _library: Library,
    list_json: BridgeListJson,
    start_stream_server: BridgeStartStreamServer,
    free_string: BridgeFreeString,
}

unsafe impl Send for RcloneBridgeRuntime {}

impl RcloneBridgeRuntime {
    unsafe fn load(path: PathBuf) -> Result<Self, String> {
        let library = Library::new(&path).map_err(|error| error.to_string())?;
        let list_json = *library
            .get::<BridgeListJson>(b"MiraiRcloneListJson\0")
            .map_err(|error| error.to_string())?;
        let start_stream_server = *library
            .get::<BridgeStartStreamServer>(b"MiraiRcloneStartStreamServerJson\0")
            .map_err(|error| error.to_string())?;
        let free_string = *library
            .get::<BridgeFreeString>(b"MiraiRcloneBridgeFreeString\0")
            .map_err(|error| error.to_string())?;
        Ok(Self {
            path,
            _library: library,
            list_json,
            start_stream_server,
            free_string,
        })
    }

    unsafe fn call_list(
        &self,
        config_path: *const c_char,
        remote_path: *const c_char,
        limit: i32,
    ) -> Result<String, String> {
        self.call_string((self.list_json)(config_path, remote_path, limit as c_int))
    }

    unsafe fn call_start_stream_server(
        &self,
        config_path: *const c_char,
        remote_path: *const c_char,
    ) -> Result<String, String> {
        self.call_string((self.start_stream_server)(config_path, remote_path))
    }

    unsafe fn call_string(&self, value: *mut c_char) -> Result<String, String> {
        if value.is_null() {
            return Err("rclone bridge returned null".to_string());
        }
        let raw = CStr::from_ptr(value).to_string_lossy().into_owned();
        (self.free_string)(value);
        Ok(raw)
    }
}

fn with_rclone_bridge<F, R>(bridge_path: &Path, action: F) -> Result<R, String>
where
    F: FnOnce(&RcloneBridgeRuntime) -> Result<R, String>,
{
    let path = fs::canonicalize(bridge_path).unwrap_or_else(|_| bridge_path.to_path_buf());
    let mut guard = RCLONE_BRIDGE
        .get_or_init(|| Mutex::new(None))
        .lock()
        .map_err(|_| "rclone bridge lock was poisoned".to_string())?;
    let should_reload = guard
        .as_ref()
        .map(|runtime| runtime.path != path)
        .unwrap_or(true);
    if should_reload {
        *guard = Some(unsafe { RcloneBridgeRuntime::load(path)? });
    }
    let runtime = guard
        .as_ref()
        .ok_or_else(|| "rclone bridge failed to load".to_string())?;
    action(runtime)
}

fn rclone_bridge_detail(raw: &str) -> String {
    let parsed: serde_json::Value = match serde_json::from_str(raw) {
        Ok(value) => value,
        Err(_) => return raw.to_string(),
    };
    if let Some(error) = parsed.get("error").and_then(serde_json::Value::as_str) {
        return error.to_string();
    }
    let rclone_version = parsed
        .get("rclone_version")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("unknown rclone");
    let bridge_version = parsed
        .get("bridge_version")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("unknown bridge");
    let go_version = parsed
        .get("go_version")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("unknown Go");
    let go_os = parsed
        .get("go_os")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("unknown-os");
    let go_arch = parsed
        .get("go_arch")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("unknown-arch");
    format!("{rclone_version}; bridge {bridge_version}; {go_version} {go_os}/{go_arch}")
}

fn find_rclone_bridge(project_dir: &Path) -> Option<PathBuf> {
    if let Ok(value) = env::var("MIRAICINEMA_RCLONE_BRIDGE_PATH") {
        let path = PathBuf::from(value);
        if path.is_file() {
            return Some(path);
        }
    }

    let direct_candidates = [
        project_dir.join("rclone_bridge.dll"),
        project_dir
            .join("native")
            .join("rclone-bridge")
            .join("build")
            .join("rclone_bridge.dll"),
        project_dir
            .join("src-tauri")
            .join("resources")
            .join("rclone_bridge.dll"),
        env::current_exe()
            .ok()
            .and_then(|path| path.parent().map(|parent| parent.join("rclone_bridge.dll")))
            .unwrap_or_default(),
    ];
    direct_candidates
        .into_iter()
        .find(|candidate| candidate.is_file())
}

fn probe_command(name: &str, args: &[&str]) -> Probe {
    let path = find_command_path(name);
    let executable = path
        .as_ref()
        .map(|path| display_path(path))
        .unwrap_or_else(|| name.to_string());
    let command_path = path.clone().unwrap_or_else(|| PathBuf::from(name));
    let output = Command::new(&command_path).args(args).output();

    match output {
        Ok(output) if output.status.success() => {
            let text = String::from_utf8_lossy(&output.stdout);
            Probe {
                ok: true,
                label: name.to_string(),
                path: Some(executable),
                detail: first_non_empty_line(&text).unwrap_or_else(|| "available".to_string()),
            }
        }
        Ok(output) => {
            let text = String::from_utf8_lossy(&output.stderr);
            Probe {
                ok: false,
                label: name.to_string(),
                path: Some(executable),
                detail: first_non_empty_line(&text)
                    .unwrap_or_else(|| format!("exited with {}", output.status)),
            }
        }
        Err(error) => Probe {
            ok: false,
            label: name.to_string(),
            path: path.map(|path| display_path(&path)),
            detail: error.to_string(),
        },
    }
}

fn find_command_path(name: &str) -> Option<PathBuf> {
    let raw = PathBuf::from(name);
    if raw.is_file() {
        return Some(raw);
    }

    let path_env = env::var_os("PATH")?;
    let extensions: Vec<String> = if cfg!(windows) && Path::new(name).extension().is_none() {
        env::var("PATHEXT")
            .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD;.DLL".to_string())
            .split(';')
            .map(|ext| ext.to_string())
            .collect()
    } else {
        vec![String::new()]
    };

    for dir in env::split_paths(&path_env) {
        for ext in &extensions {
            let candidate = dir.join(format!("{}{}", name, ext.to_ascii_lowercase()));
            if candidate.is_file() {
                return Some(candidate);
            }
            let candidate = dir.join(format!("{}{}", name, ext.to_ascii_uppercase()));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn first_non_empty_line(text: &str) -> Option<String> {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(ToOwned::to_owned)
}

fn first_text<const N: usize>(values: [&str; N]) -> String {
    values
        .into_iter()
        .map(str::trim)
        .find(|value| !value.is_empty())
        .unwrap_or("")
        .to_string()
}

fn encode_query_component(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.as_bytes() {
        match *byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                encoded.push(*byte as char);
            }
            byte => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

fn project_dir() -> PathBuf {
    let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    if cwd.join("src-tauri").is_dir() || cwd.join("data").join("miraicinema.db").is_file() {
        return cwd;
    }
    env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(Path::to_path_buf))
        .unwrap_or(cwd)
}

fn database_path() -> PathBuf {
    project_dir().join("data").join("miraicinema.db")
}

fn display_path(path: &Path) -> String {
    path.display().to_string()
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_log::Builder::default().build())
        .invoke_handler(tauri::generate_handler![
            desktop_status,
            get_settings,
            save_settings,
            list_videos,
            scan_videos,
            rclone_list,
            play_video,
            player_pause,
            player_seek,
            player_set_volume,
            player_stop,
            set_player_surface
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
