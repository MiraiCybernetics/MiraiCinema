use libloading::Library;
use regex::Regex;
use reqwest::blocking::Client;
use rusqlite::{params_from_iter, Connection};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashSet, VecDeque},
    env,
    ffi::{c_char, c_int, c_void, CStr, CString},
    fs,
    path::{Component, Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicIsize, Ordering},
        mpsc, Arc, Mutex, OnceLock,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tauri::Emitter;
use tauri_plugin_log::{Target, TargetKind};

#[cfg(windows)]
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::{
            CallWindowProcW, CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos,
            KillTimer, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, GWLP_WNDPROC,
            HWND_TOP, SWP_NOACTIVATE, SWP_NOCOPYBITS, SWP_NOOWNERZORDER, SWP_SHOWWINDOW, SW_HIDE,
            WINDOW_EX_STYLE, WM_CONTEXTMENU, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDBLCLK,
            WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_RBUTTONDOWN, WM_RBUTTONUP,
            WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMER, WNDPROC, WS_CHILD, WS_CLIPCHILDREN,
            WS_CLIPSIBLINGS,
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
struct PointerPosition {
    x: i32,
    y: i32,
}

#[derive(Serialize)]
struct VideoList {
    database: String,
    total: i64,
    items: Vec<VideoItem>,
}

#[derive(Clone, Default, Deserialize, Serialize)]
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
    system_proxy_enabled: String,
    manual_proxy_url: String,
    vfs_cache_dir: String,
    vfs_cache_max_size: String,
    vfs_cache_max_age: String,
}

#[derive(Clone, Serialize)]
struct ScanResult {
    remote_path: String,
    scanned: usize,
    indexed: usize,
    skipped: usize,
    removed: usize,
    truncated: bool,
    metadata_total: usize,
    metadata_done: usize,
    metadata_failed: usize,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MetadataRefreshOptions {
    full: bool,
    missing_only: bool,
}

#[derive(Clone, Serialize)]
struct ScanJob {
    id: String,
    kind: String,
    title: String,
    status: String,
    phase: String,
    message: String,
    done: usize,
    total: usize,
    percent: usize,
    summary: Option<ScanResult>,
    logs: Vec<String>,
    started_at: String,
    finished_at: String,
    bridge_task_id: Option<String>,
}

#[derive(Serialize)]
struct ScanJobSnapshot {
    running: bool,
    job: Option<ScanJob>,
}

#[derive(Serialize)]
struct PlayResult {
    id: i64,
    title: String,
    url: String,
    last_position: f64,
    last_duration: f64,
}

#[derive(Serialize)]
struct PlayerCommandResult {
    status: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PlayerState {
    active: bool,
    position: f64,
    duration: f64,
    percent: f64,
    paused: bool,
    volume: f64,
    audio_track_id: String,
    subtitle_track_id: String,
    audio_tracks: Vec<PlayerTrack>,
    subtitle_tracks: Vec<PlayerTrack>,
    rclone_active: bool,
    rclone_remote_path: String,
    rclone_speed_bps: f64,
    rclone_average_bps: f64,
    rclone_bytes: i64,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct PlayerTrack {
    id: String,
    kind: String,
    label: String,
    lang: String,
    title: String,
    codec: String,
    selected: bool,
    external: bool,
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
struct RcloneListTaskStartResponse {
    task_id: String,
}

#[derive(Deserialize)]
struct RcloneListTaskProgressResponse {
    status: String,
    #[serde(default)]
    discovered: usize,
    #[serde(default)]
    matched: usize,
    #[serde(default)]
    truncated: bool,
    #[serde(default)]
    error: String,
}

#[derive(Deserialize)]
struct RcloneListItem {
    remote: String,
    size: i64,
    mod_time: String,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RcloneTransferStats {
    active: bool,
    remote_path: String,
    bytes: i64,
    speed_bps: f64,
    average_bps: f64,
}

#[derive(Serialize)]
struct VideoItem {
    id: i64,
    title: String,
    name: String,
    remote_path: String,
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
    last_played_at: String,
    last_position: f64,
    last_duration: f64,
    play_count: i64,
}

struct PlaybackVideo {
    id: i64,
    title: String,
    remote_path: String,
    rel_path: String,
    last_position: f64,
    last_duration: f64,
}

#[derive(Clone)]
struct MetadataVideo {
    id: i64,
    name: String,
    remote_path: String,
    rel_path: String,
}

#[derive(Default, Clone, Serialize, Deserialize)]
struct ParsedMetadata {
    media_type: String,
    title: String,
    original_title: String,
    chinese_title: String,
    year: Option<i64>,
    season: Option<i64>,
    episode: Option<i64>,
    episode_title: String,
    confidence: serde_json::Value,
    parser: String,
    parser_error: String,
}

struct SourceMetadata {
    source: String,
    source_id: String,
    title: String,
    chinese_title: String,
    original_title: String,
    release_year: Option<i64>,
    poster_url: String,
    overview: String,
    cast: Vec<String>,
    raw: serde_json::Value,
}

struct TmdbLookup {
    source: Option<SourceMetadata>,
    diagnostics: serde_json::Value,
}

struct TmdbSearchResult {
    candidates: Vec<serde_json::Value>,
    log: serde_json::Value,
    error: Option<String>,
}

struct TmdbSelection {
    candidate: Option<serde_json::Value>,
    diagnostics: serde_json::Value,
}

struct LlmToolCall {
    call_id: String,
    name: String,
    arguments: serde_json::Value,
    raw: serde_json::Value,
}

struct MetadataUpdate {
    media_type: String,
    parsed_title: String,
    parsed_year: Option<i64>,
    season_number: Option<i64>,
    episode_number: Option<i64>,
    episode_title: String,
    display_title: String,
    chinese_title: String,
    original_title: String,
    release_year: Option<i64>,
    poster_url: String,
    overview: String,
    cast_json: String,
    metadata_source: String,
    metadata_id: String,
    metadata_status: String,
    metadata_error: String,
    metadata_json: String,
    enriched_at: String,
}

struct MetadataConfig {
    llm_api_key: String,
    llm_base_url: String,
    llm_model: String,
    llm_rpm: u64,
    tmdb_api_key: String,
    tmdb_language: String,
    metadata_workers: usize,
}

struct RpmLimiter {
    interval: Duration,
    next_at: Mutex<Instant>,
}

struct MetadataWorkerResult {
    video: MetadataVideo,
    result: Result<MetadataUpdate, String>,
}

const VIDEO_EXTENSIONS: &[&str] = &[
    ".3g2", ".3gp", ".avi", ".flv", ".m2ts", ".m4v", ".mkv", ".mov", ".mp4", ".mpeg", ".mpg",
    ".mts", ".ogm", ".ogv", ".rmvb", ".ts", ".vob", ".webm", ".wmv",
];
const SETTING_KEYS: &[&str] = &[
    "config_path",
    "remote_path",
    "llm_api_key",
    "llm_base_url",
    "llm_model",
    "llm_rpm",
    "tmdb_api_key",
    "tmdb_language",
    "metadata_workers",
    "system_proxy_enabled",
    "manual_proxy_url",
    "vfs_cache_dir",
    "vfs_cache_max_size",
    "vfs_cache_max_age",
];
const DEFAULT_VFS_CACHE_DIR: &str = "vfs-cache";
const DEFAULT_VFS_CACHE_MAX_SIZE: &str = "64G";
const DEFAULT_VFS_CACHE_MAX_AGE: &str = "24h";
const LEGACY_VFS_CACHE_MAX_SIZE: &str = "10G";
const LEGACY_VFS_CACHE_MAX_AGE: &str = "2h";

type BridgeListJson = unsafe extern "C" fn(*const c_char, *const c_char, c_int) -> *mut c_char;
type BridgeStartListTaskJson =
    unsafe extern "C" fn(*const c_char, *const c_char, c_int) -> *mut c_char;
type BridgeListTaskProgressJson = unsafe extern "C" fn(*const c_char) -> *mut c_char;
type BridgeListTaskResultJson = unsafe extern "C" fn(*const c_char) -> *mut c_char;
type BridgeCancelListTaskJson = unsafe extern "C" fn(*const c_char) -> *mut c_char;
type BridgeStartStreamServer = unsafe extern "C" fn(
    *const c_char,
    *const c_char,
    *const c_char,
    *const c_char,
    *const c_char,
) -> *mut c_char;
type BridgeResetJson = unsafe extern "C" fn() -> *mut c_char;
type BridgeTransferStatsJson = unsafe extern "C" fn() -> *mut c_char;
type BridgeFreeString = unsafe extern "C" fn(*mut c_char);

type MpvCreate = unsafe extern "C" fn() -> *mut c_void;
type MpvInitialize = unsafe extern "C" fn(*mut c_void) -> c_int;
type MpvTerminateDestroy = unsafe extern "C" fn(*mut c_void);
type MpvSetOptionString = unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char) -> c_int;
type MpvCommand = unsafe extern "C" fn(*mut c_void, *const *const c_char) -> c_int;
type MpvGetPropertyString = unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_char;
type MpvFree = unsafe extern "C" fn(*mut c_void);
type MpvErrorString = unsafe extern "C" fn(c_int) -> *const c_char;

static RCLONE_BRIDGE: OnceLock<Mutex<Option<RcloneBridgeRuntime>>> = OnceLock::new();
static MPV_PLAYER: OnceLock<Mutex<Option<MpvPlayer>>> = OnceLock::new();
static SCAN_JOB: OnceLock<Mutex<Option<ScanJob>>> = OnceLock::new();
static APPLIED_PROXY_ENV: OnceLock<Mutex<Option<ProxyEnv>>> = OnceLock::new();
static CURRENT_PLAYBACK_VIDEO_ID: OnceLock<Mutex<Option<i64>>> = OnceLock::new();
static LAST_HISTORY_SAVE: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();
#[cfg(windows)]
static APP_WEBVIEW_WINDOW: OnceLock<Mutex<Option<tauri::WebviewWindow>>> = OnceLock::new();
#[cfg(windows)]
static PLAYBACK_SURFACE: OnceLock<Mutex<Option<PlaybackSurface>>> = OnceLock::new();
#[cfg(windows)]
static SURFACE_INPUT: OnceLock<Mutex<SurfaceInputState>> = OnceLock::new();
#[cfg(windows)]
static SURFACE_OLD_WNDPROC: AtomicIsize = AtomicIsize::new(0);

#[tauri::command]
async fn desktop_status() -> Result<DesktopStatus, String> {
    tauri::async_runtime::spawn_blocking(desktop_status_blocking)
        .await
        .map_err(|error| error.to_string())
}

fn desktop_status_blocking() -> DesktopStatus {
    let project_dir = project_dir();
    let data_dir = runtime_data_dir();
    let libmpv = probe_libmpv(&project_dir);
    let rclone = probe_rclone_bridge(&project_dir);
    let go = probe_command("go");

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
            "Runtime probes avoid initializing libmpv or rclone during startup.".to_string(),
            "libmpv is initialized lazily so the bundled DLL can provide codec coverage."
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
    save_and_apply_settings(settings, false)
}

fn save_and_apply_settings(
    settings: AppSettings,
    force_network_reset: bool,
) -> Result<AppSettings, String> {
    let conn = open_database()?;
    let previous = load_settings(&conn).ok();
    save_settings_to_db(&conn, &settings).map_err(|error| error.to_string())?;
    let settings = load_settings(&conn).map_err(|error| error.to_string())?;
    let proxy_env_changed = apply_external_proxy_settings(&settings);
    if force_network_reset
        || previous
            .as_ref()
            .map(|previous| proxy_settings_changed(previous, &settings))
            .unwrap_or(false)
        || proxy_env_changed
    {
        reset_external_network_runtime()?;
    }
    Ok(settings)
}

#[tauri::command]
async fn reload_proxy(settings: AppSettings) -> Result<AppSettings, String> {
    tauri::async_runtime::spawn_blocking(move || reload_proxy_blocking(settings))
        .await
        .map_err(|error| error.to_string())?
}

fn reload_proxy_blocking(settings: AppSettings) -> Result<AppSettings, String> {
    save_and_apply_settings(settings, true)
}

#[tauri::command]
async fn list_videos(query: Option<String>, limit: Option<i64>) -> Result<VideoList, String> {
    tauri::async_runtime::spawn_blocking(move || list_videos_blocking(query, limit))
        .await
        .map_err(|error| error.to_string())?
}

fn list_videos_blocking(query: Option<String>, limit: Option<i64>) -> Result<VideoList, String> {
    let database = database_path();
    let conn = open_database()?;
    let settings = load_settings(&conn).map_err(|error| error.to_string())?;
    let remote_paths = configured_remote_paths(&settings);
    let query = query.unwrap_or_default();
    let query = query.trim();
    let limit = limit.unwrap_or(300).clamp(1, 1000);
    let searchable_fields = [
        "remote_path",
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
    let mut filters = Vec::new();
    let mut bind_values = Vec::new();
    if !remote_paths.is_empty() {
        let placeholders = std::iter::repeat("?")
            .take(remote_paths.len())
            .collect::<Vec<_>>()
            .join(", ");
        filters.push(format!("remote_path IN ({placeholders})"));
        bind_values.extend(remote_paths.iter().cloned());
    }
    if !query.is_empty() {
        let pattern = format!("%{}%", query);
        let search_filter = searchable_fields
            .iter()
            .map(|field| format!("{field} LIKE ? COLLATE NOCASE"))
            .collect::<Vec<_>>()
            .join(" OR ");
        filters.push(format!("({search_filter})"));
        bind_values.extend(vec![pattern; searchable_fields.len()]);
    }
    let where_clause = if filters.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", filters.join(" AND "))
    };

    let total_sql = format!("SELECT COUNT(*) FROM videos{where_clause}");
    let total = conn
        .query_row(&total_sql, params_from_iter(bind_values.iter()), |row| {
            row.get::<_, i64>(0)
        })
        .map_err(|error| error.to_string())?;

    let list_sql = format!(
        r#"
        SELECT id, name, remote_path, rel_path, media_type, parsed_title, display_title,
               chinese_title, original_title, release_year, season_number,
               episode_number, episode_title, poster_url, overview,
               metadata_status, size, last_played_at, last_position,
               last_duration, play_count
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
                remote_path: row.get("remote_path")?,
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
                last_played_at: row.get("last_played_at")?,
                last_position: row.get("last_position")?,
                last_duration: row.get("last_duration")?,
                play_count: row.get("play_count")?,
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
async fn scan_videos(settings: AppSettings) -> Result<ScanResult, String> {
    tauri::async_runtime::spawn_blocking(move || scan_videos_blocking(settings))
        .await
        .map_err(|error| error.to_string())?
}

fn scan_videos_blocking(settings: AppSettings) -> Result<ScanResult, String> {
    let conn = open_database()?;
    save_settings_to_db(&conn, &settings).map_err(|error| error.to_string())?;
    apply_external_proxy_settings_for_rclone(&settings)?;
    let remote_paths = configured_remote_paths(&settings);
    if remote_paths.is_empty() {
        return Err("at least one remote path is required".to_string());
    }
    let bridge_path = find_rclone_bridge(&project_dir()).ok_or_else(|| {
        "rclone_bridge.dll was not found. Run scripts/build-rclone-bridge.ps1.".to_string()
    })?;
    let config_path =
        CString::new(settings.config_path.clone()).map_err(|error| error.to_string())?;
    let mut summary = empty_scan_result(remote_paths_summary(&remote_paths));
    for remote_path in &remote_paths {
        let remote_path_c =
            CString::new(remote_path.as_str()).map_err(|error| error.to_string())?;
        let raw = call_rclone_list(
            &bridge_path,
            config_path.as_ptr(),
            remote_path_c.as_ptr(),
            10000,
        )?;
        let value: serde_json::Value =
            serde_json::from_str(&raw).map_err(|error| error.to_string())?;
        if let Some(error) = value.get("error").and_then(serde_json::Value::as_str) {
            return Err(format!("{remote_path}: {error}"));
        }
        let listing: RcloneListResponse =
            serde_json::from_value(value).map_err(|error| error.to_string())?;
        let result = replace_scanned_videos(&conn, remote_path, listing)?;
        merge_scan_result(&mut summary, result);
    }
    Ok(summary)
}

#[tauri::command]
fn start_scan_videos(settings: AppSettings) -> Result<ScanJobSnapshot, String> {
    let job_id = scan_marker();
    let job = ScanJob {
        id: job_id.clone(),
        kind: "scan".to_string(),
        title: "扫描视频".to_string(),
        status: "running".to_string(),
        phase: "starting".to_string(),
        message: "扫描任务已启动".to_string(),
        done: 0,
        total: 0,
        percent: 0,
        summary: None,
        logs: vec!["扫描任务已启动".to_string()],
        started_at: job_id.clone(),
        finished_at: String::new(),
        bridge_task_id: None,
    };
    {
        let mut guard = scan_job_lock()?;
        if guard
            .as_ref()
            .is_some_and(|current| matches!(current.status.as_str(), "running" | "canceling"))
        {
            return Err("已有扫描任务正在运行，请等待完成。".to_string());
        }
        *guard = Some(job);
    }

    let worker_id = job_id.clone();
    tauri::async_runtime::spawn_blocking(move || run_scan_job(worker_id, settings));
    scan_job_status()
}

#[tauri::command]
fn start_metadata_refresh(
    settings: AppSettings,
    options: MetadataRefreshOptions,
) -> Result<ScanJobSnapshot, String> {
    let job_id = scan_marker();
    let full = options.full || !options.missing_only;
    let title = if full {
        "刷新全部元数据"
    } else {
        "刷新缺失/错误元数据"
    };
    let job = ScanJob {
        id: job_id.clone(),
        kind: "metadata".to_string(),
        title: title.to_string(),
        status: "running".to_string(),
        phase: "starting".to_string(),
        message: "元数据任务已启动".to_string(),
        done: 0,
        total: 0,
        percent: 0,
        summary: None,
        logs: vec!["元数据任务已启动".to_string()],
        started_at: job_id.clone(),
        finished_at: String::new(),
        bridge_task_id: None,
    };
    {
        let mut guard = scan_job_lock()?;
        if guard
            .as_ref()
            .is_some_and(|current| matches!(current.status.as_str(), "running" | "canceling"))
        {
            return Err("已有后台任务正在运行，请等待完成或终止。".to_string());
        }
        *guard = Some(job);
    }

    let worker_id = job_id.clone();
    tauri::async_runtime::spawn_blocking(move || run_metadata_job(worker_id, settings, full));
    scan_job_status()
}

#[tauri::command]
fn scan_job_status() -> Result<ScanJobSnapshot, String> {
    let guard = scan_job_lock()?;
    Ok(snapshot_from_job(guard.as_ref()))
}

#[tauri::command]
fn cancel_scan_job() -> Result<ScanJobSnapshot, String> {
    let bridge_task_id = {
        let mut guard = scan_job_lock()?;
        if let Some(job) = guard.as_mut() {
            if matches!(job.status.as_str(), "running" | "canceling") {
                let is_metadata = job.kind == "metadata";
                job.status = "canceled".to_string();
                job.phase = "canceled".to_string();
                job.message = if is_metadata {
                    "元数据任务已终止"
                } else {
                    "扫描任务已终止"
                }
                .to_string();
                job.finished_at = scan_marker();
                append_scan_log(
                    job,
                    if is_metadata {
                        "用户请求终止元数据任务"
                    } else {
                        "用户请求终止扫描"
                    },
                );
                job.bridge_task_id.clone()
            } else {
                None
            }
        } else {
            None
        }
    };
    if let Some(task_id) = bridge_task_id {
        let _ = cancel_rclone_list_task(&task_id);
    }
    scan_job_status()
}

fn run_scan_job(job_id: String, settings: AppSettings) {
    let result = scan_videos_job_blocking(&job_id, settings);
    match result {
        Ok(summary) => {
            let _ = update_scan_job(&job_id, |job| {
                if job.status == "canceled" {
                    return;
                }
                if job.status == "canceling" {
                    job.status = "canceled".to_string();
                    job.phase = "canceled".to_string();
                    job.message = "扫描任务已终止".to_string();
                    job.finished_at = scan_marker();
                    append_scan_log(job, "扫描任务已终止");
                } else {
                    job.status = "done".to_string();
                    job.phase = "done".to_string();
                    job.message = "扫描任务完成".to_string();
                    job.done = job.total;
                    job.percent = 100;
                    job.summary = Some(summary);
                    job.finished_at = scan_marker();
                    append_scan_log(job, "扫描任务完成");
                }
            });
        }
        Err(error) if error == "scan canceled" => {
            let _ = update_scan_job(&job_id, |job| {
                if job.status == "canceled" {
                    return;
                }
                job.status = "canceled".to_string();
                job.phase = "canceled".to_string();
                job.message = "扫描任务已终止".to_string();
                job.finished_at = scan_marker();
                append_scan_log(job, "扫描任务已终止");
            });
        }
        Err(error) => {
            let _ = update_scan_job(&job_id, |job| {
                if job.status == "canceled" {
                    return;
                }
                job.status = "error".to_string();
                job.phase = "error".to_string();
                job.message = error.clone();
                job.finished_at = scan_marker();
                append_scan_log(job, &format!("失败：{error}"));
            });
        }
    }
}

fn run_metadata_job(job_id: String, settings: AppSettings, full: bool) {
    let result = metadata_job_blocking(&job_id, settings, full);
    match result {
        Ok(summary) => {
            let _ = update_scan_job(&job_id, |job| {
                if job.status == "canceled" {
                    return;
                }
                job.status = "done".to_string();
                job.phase = "done".to_string();
                job.message = "元数据任务完成".to_string();
                job.done = job.total;
                job.percent = 100;
                job.summary = Some(summary);
                job.finished_at = scan_marker();
                append_scan_log(job, "元数据任务完成");
            });
        }
        Err(error) if error == "scan canceled" => {
            let _ = update_scan_job(&job_id, |job| {
                if job.status == "canceled" {
                    return;
                }
                job.status = "canceled".to_string();
                job.phase = "canceled".to_string();
                job.message = "元数据任务已终止".to_string();
                job.finished_at = scan_marker();
                append_scan_log(job, "元数据任务已终止");
            });
        }
        Err(error) => {
            let _ = update_scan_job(&job_id, |job| {
                if job.status == "canceled" {
                    return;
                }
                job.status = "error".to_string();
                job.phase = "error".to_string();
                job.message = error.clone();
                job.finished_at = scan_marker();
                append_scan_log(job, &format!("失败：{error}"));
            });
        }
    }
}

fn scan_videos_job_blocking(job_id: &str, settings: AppSettings) -> Result<ScanResult, String> {
    let conn = open_database()?;
    save_settings_to_db(&conn, &settings).map_err(|error| error.to_string())?;
    apply_external_proxy_settings_for_rclone(&settings)?;
    let remote_paths = configured_remote_paths(&settings);
    if remote_paths.is_empty() {
        return Err("at least one remote path is required".to_string());
    }

    let bridge_path = find_rclone_bridge(&project_dir()).ok_or_else(|| {
        "rclone_bridge.dll was not found. Run scripts/build-rclone-bridge.ps1.".to_string()
    })?;
    let config_path =
        CString::new(settings.config_path.clone()).map_err(|error| error.to_string())?;
    let total_paths = remote_paths.len();
    let mut summary = empty_scan_result(remote_paths_summary(&remote_paths));

    for (path_index, remote_path) in remote_paths.iter().enumerate() {
        let path_number = path_index + 1;
        ensure_scan_not_canceled(job_id)?;
        update_scan_job(job_id, |job| {
            job.phase = "rclone".to_string();
            job.done = path_index;
            job.total = total_paths;
            job.percent = percent(path_index, total_paths);
            job.message =
                format!("正在调用 rclone 扫描 [{path_number}/{total_paths}]：{remote_path}");
            append_scan_log(job, &format!("rclone list {remote_path}"));
        })?;

        let remote_path_c =
            CString::new(remote_path.as_str()).map_err(|error| error.to_string())?;
        let task_id = start_rclone_list_task(
            &bridge_path,
            config_path.as_ptr(),
            remote_path_c.as_ptr(),
            10000,
        )?;
        update_scan_job(job_id, |job| {
            job.bridge_task_id = Some(task_id.clone());
        })?;
        loop {
            ensure_scan_not_canceled(job_id)?;
            let progress = rclone_list_task_progress(&task_id)?;
            update_scan_job(job_id, |job| {
                if job.status == "canceled" {
                    return;
                }
                job.phase = "rclone".to_string();
                job.done = progress.discovered;
                job.total = 0;
                job.percent = 0;
                let truncated = if progress.truncated {
                    "，结果已截断"
                } else {
                    ""
                };
                job.message = format!(
                    "[{path_number}/{total_paths}] rclone 正在扫描：{}，已发现 {} 个文件，已接收 {} 项{}",
                    remote_path, progress.discovered, progress.matched, truncated
                );
            })?;
            match progress.status.as_str() {
                "done" => break,
                "error" => {
                    return Err(if progress.error.is_empty() {
                        format!("rclone scan failed: {remote_path}")
                    } else {
                        format!("{remote_path}: {}", progress.error)
                    });
                }
                "canceled" | "canceling" => return Err("scan canceled".to_string()),
                _ => thread::sleep(Duration::from_millis(300)),
            }
        }
        let raw = rclone_list_task_result(&task_id)?;
        update_scan_job(job_id, |job| {
            job.bridge_task_id = None;
        })?;
        ensure_scan_not_canceled(job_id)?;
        let value: serde_json::Value =
            serde_json::from_str(&raw).map_err(|error| error.to_string())?;
        if let Some(error) = value.get("error").and_then(serde_json::Value::as_str) {
            return Err(format!("{remote_path}: {error}"));
        }
        let listing: RcloneListResponse =
            serde_json::from_value(value).map_err(|error| error.to_string())?;
        update_scan_job(job_id, |job| {
            job.phase = "index".to_string();
            job.message = format!(
                "[{path_number}/{total_paths}] rclone 返回 {} 个文件，正在写入 SQLite：{}",
                listing.count, remote_path
            );
            job.done = 0;
            job.total = listing.count;
            job.percent = 0;
            append_scan_log(
                job,
                &format!(
                    "[{path_number}/{total_paths}] rclone 返回 {} 个文件：{remote_path}",
                    listing.count
                ),
            );
        })?;
        let result = replace_scanned_videos_with_progress(
            &conn,
            remote_path,
            listing,
            || is_scan_canceled(job_id),
            |done, total| {
                let _ = update_scan_job(job_id, |job| {
                    job.phase = "index".to_string();
                    job.message = format!(
                        "[{path_number}/{total_paths}] 正在更新视频索引 {done}/{total}：{remote_path}"
                    );
                    job.done = done;
                    job.total = total;
                    job.percent = percent(done, total);
                });
            },
        )?;
        update_scan_job(job_id, |job| {
            append_scan_log(
                job,
                &format!(
                    "[{path_number}/{total_paths}] 完成：{}，索引 {}，跳过 {}，移除 {}",
                    remote_path, result.indexed, result.skipped, result.removed
                ),
            );
        })?;
        merge_scan_result(&mut summary, result);
    }

    update_scan_job(job_id, |job| {
        job.phase = "index".to_string();
        job.done = total_paths;
        job.total = total_paths;
        job.percent = 100;
        job.bridge_task_id = None;
        job.message = format!(
            "扫描完成：{} 个媒体库，索引 {} 个视频，跳过 {} 项",
            total_paths, summary.indexed, summary.skipped
        );
    })?;
    Ok(summary)
}

fn metadata_job_blocking(
    job_id: &str,
    settings: AppSettings,
    full: bool,
) -> Result<ScanResult, String> {
    let conn = open_database()?;
    save_settings_to_db(&conn, &settings).map_err(|error| error.to_string())?;
    apply_external_proxy_settings(&settings);
    let remote_paths = configured_remote_paths(&settings);
    if remote_paths.is_empty() {
        return Err("at least one remote path is required".to_string());
    }

    let videos = videos_for_metadata_paths(&conn, &remote_paths, full)?;
    let total = videos.len();
    let config = metadata_config_from_settings(&settings);
    let worker_count = if total == 0 {
        0
    } else {
        config.metadata_workers.min(total)
    };
    let client = Arc::new(
        Client::builder()
            .timeout(Duration::from_secs(25))
            .user_agent("MiraiCinema/0.1 local metadata indexer")
            .build()
            .map_err(|error| error.to_string())?,
    );
    let config = Arc::new(config);
    let limiter = Arc::new(RpmLimiter::new(config.llm_rpm));
    let queue = Arc::new(Mutex::new(VecDeque::from(videos)));
    let stop = Arc::new(AtomicBool::new(false));
    let (sender, receiver) = mpsc::channel::<MetadataWorkerResult>();
    let mut handles = Vec::new();
    let mut done = 0;
    let mut failed = 0;
    let mut processed = 0;

    update_scan_job(job_id, |job| {
        job.phase = "metadata".to_string();
        job.total = total;
        job.done = 0;
        job.percent = 0;
        job.message = if full {
            format!("准备并发刷新全部 {total} 个视频的元数据，workers={worker_count}")
        } else {
            format!("准备并发刷新缺失/错误的 {total} 个视频元数据，workers={worker_count}")
        };
        append_scan_log(job, &job.message.clone());
    })?;

    for _ in 0..worker_count {
        let worker_job_id = job_id.to_string();
        let worker_queue = Arc::clone(&queue);
        let worker_config = Arc::clone(&config);
        let worker_client = Arc::clone(&client);
        let worker_limiter = Arc::clone(&limiter);
        let worker_stop = Arc::clone(&stop);
        let worker_sender = sender.clone();
        handles.push(thread::spawn(move || loop {
            if worker_stop.load(Ordering::Relaxed) || is_scan_canceled(&worker_job_id) {
                break;
            }
            let Some(video) = worker_queue
                .lock()
                .expect("metadata queue lock poisoned")
                .pop_front()
            else {
                break;
            };
            if worker_stop.load(Ordering::Relaxed) || is_scan_canceled(&worker_job_id) {
                break;
            }
            let result = enrich_video_metadata(
                &video,
                worker_config.as_ref(),
                worker_client.as_ref(),
                worker_limiter.as_ref(),
            );
            if worker_sender
                .send(MetadataWorkerResult { video, result })
                .is_err()
            {
                break;
            }
        }));
    }
    drop(sender);

    let mut write_error = None;
    while processed < total {
        if is_scan_canceled(job_id) {
            stop.store(true, Ordering::Relaxed);
            break;
        }
        let outcome = match receiver.recv_timeout(Duration::from_millis(200)) {
            Ok(outcome) => outcome,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        };
        processed += 1;
        let video_name = outcome.video.name.clone();
        match outcome.result {
            Ok(update) => {
                let status = update.metadata_status.clone();
                let metadata_error = update.metadata_error.clone();
                if let Err(error) = update_video_metadata(&conn, outcome.video.id, &update) {
                    write_error = Some(error);
                    stop.store(true, Ordering::Relaxed);
                    break;
                }
                if status == "done" {
                    done += 1;
                } else {
                    failed += 1;
                    if let Err(job_error) = update_scan_job(job_id, |job| {
                        append_scan_log(
                            job,
                            &format!(
                                "{}：{}：{}",
                                status,
                                video_name,
                                first_text([metadata_error.as_str(), "未找到匹配元数据"])
                            ),
                        );
                    }) {
                        write_error = Some(job_error);
                        stop.store(true, Ordering::Relaxed);
                        break;
                    }
                }
            }
            Err(error) => {
                failed += 1;
                if let Err(db_error) = update_video_metadata_error(&conn, outcome.video.id, &error)
                {
                    write_error = Some(db_error);
                    stop.store(true, Ordering::Relaxed);
                    break;
                }
                if let Err(job_error) = update_scan_job(job_id, |job| {
                    append_scan_log(job, &format!("失败：{}：{error}", video_name));
                }) {
                    write_error = Some(job_error);
                    stop.store(true, Ordering::Relaxed);
                    break;
                }
            }
        }
        if let Err(error) = update_scan_job(job_id, |job| {
            job.phase = "metadata".to_string();
            job.done = processed;
            job.total = total;
            job.percent = percent(processed, total);
            job.message = format!("正在刷新元数据 {processed}/{total}：{video_name}");
        }) {
            write_error = Some(error);
            stop.store(true, Ordering::Relaxed);
            break;
        }
    }

    stop.store(true, Ordering::Relaxed);
    drop(receiver);
    let mut thread_error = None;
    for handle in handles {
        if handle.join().is_err() {
            thread_error = Some("metadata worker panicked".to_string());
        }
    }
    if let Some(error) = write_error {
        return Err(error);
    }
    if let Some(error) = thread_error {
        return Err(error);
    }
    if is_scan_canceled(job_id) {
        return Err("scan canceled".to_string());
    }
    if processed < total {
        return Err(format!(
            "metadata workers stopped before completion: {processed}/{total}"
        ));
    }

    update_scan_job(job_id, |job| {
        job.done = total;
        job.total = total;
        job.percent = 100;
        job.message = format!("元数据完成 {done}/{total} 个，失败 {failed} 个");
    })?;

    Ok(ScanResult {
        remote_path: remote_paths_summary(&remote_paths),
        scanned: 0,
        indexed: 0,
        skipped: 0,
        removed: 0,
        truncated: false,
        metadata_total: total,
        metadata_done: done,
        metadata_failed: failed,
    })
}

fn scan_job_lock() -> Result<std::sync::MutexGuard<'static, Option<ScanJob>>, String> {
    SCAN_JOB
        .get_or_init(|| Mutex::new(None))
        .lock()
        .map_err(|_| "scan job lock was poisoned".to_string())
}

fn snapshot_from_job(job: Option<&ScanJob>) -> ScanJobSnapshot {
    ScanJobSnapshot {
        running: job
            .is_some_and(|current| matches!(current.status.as_str(), "running" | "canceling")),
        job: job.cloned(),
    }
}

fn update_scan_job<F>(job_id: &str, update: F) -> Result<(), String>
where
    F: FnOnce(&mut ScanJob),
{
    let mut guard = scan_job_lock()?;
    if let Some(job) = guard.as_mut().filter(|job| job.id == job_id) {
        update(job);
    }
    Ok(())
}

fn is_scan_canceled(job_id: &str) -> bool {
    scan_job_lock()
        .ok()
        .and_then(|guard| {
            guard.as_ref().map(|job| {
                job.id == job_id && matches!(job.status.as_str(), "canceling" | "canceled")
            })
        })
        .unwrap_or(false)
}

fn ensure_scan_not_canceled(job_id: &str) -> Result<(), String> {
    if is_scan_canceled(job_id) {
        Err("scan canceled".to_string())
    } else {
        Ok(())
    }
}

fn append_scan_log(job: &mut ScanJob, message: &str) {
    job.logs.push(message.to_string());
    if job.logs.len() > 300 {
        let extra = job.logs.len() - 300;
        job.logs.drain(0..extra);
    }
}

fn percent(done: usize, total: usize) -> usize {
    if total == 0 {
        0
    } else {
        ((done.saturating_mul(100)) / total).min(100)
    }
}

#[tauri::command]
async fn rclone_list(
    config_path: String,
    remote_path: String,
    limit: Option<i32>,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        rclone_list_blocking(config_path, remote_path, limit)
    })
    .await
    .map_err(|error| error.to_string())?
}

fn rclone_list_blocking(
    config_path: String,
    remote_path: String,
    limit: Option<i32>,
) -> Result<serde_json::Value, String> {
    let conn = open_database()?;
    let settings = load_settings(&conn).map_err(|error| error.to_string())?;
    apply_external_proxy_settings_for_rclone(&settings)?;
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
async fn play_video(id: i64) -> Result<PlayResult, String> {
    tauri::async_runtime::spawn_blocking(move || play_video_blocking(id))
        .await
        .map_err(|error| error.to_string())?
}

fn play_video_blocking(id: i64) -> Result<PlayResult, String> {
    let conn = open_database()?;
    let settings = load_settings(&conn).map_err(|error| error.to_string())?;
    apply_external_proxy_settings_for_rclone(&settings)?;
    let _ = save_current_playback_history(true);
    let video = video_for_playback(&conn, id)?;
    let stream = start_stream_server_for_remote(&settings, &video.remote_path)?;
    let url = format!(
        "{}/stream?path={}",
        stream.base_url.trim_end_matches('/'),
        encode_query_component(&video.rel_path)
    );
    play_url_with_mpv(&url)?;
    mark_video_play_started(&conn, video.id)?;
    set_current_playback_video_id(Some(video.id));
    Ok(PlayResult {
        id: video.id,
        title: video.title,
        url,
        last_position: video.last_position,
        last_duration: video.last_duration,
    })
}

#[tauri::command]
async fn prepare_playback() -> Result<PlayerCommandResult, String> {
    tauri::async_runtime::spawn_blocking(prepare_playback_blocking)
        .await
        .map_err(|error| error.to_string())?
}

fn prepare_playback_blocking() -> Result<PlayerCommandResult, String> {
    let conn = open_database()?;
    let settings = load_settings(&conn).map_err(|error| error.to_string())?;
    apply_external_proxy_settings_for_rclone(&settings)?;
    if let Some(remote_path) = configured_remote_paths(&settings).first() {
        start_stream_server_for_remote(&settings, remote_path)?;
    }
    prepare_mpv_player()?;
    Ok(PlayerCommandResult {
        status: "prepared".to_string(),
    })
}

fn start_stream_server_for_remote(
    settings: &AppSettings,
    remote_path: &str,
) -> Result<StreamServerResponse, String> {
    if remote_path.trim().is_empty() {
        return Err("remote path is required before playback".to_string());
    }
    let bridge_path = find_rclone_bridge(&project_dir()).ok_or_else(|| {
        "rclone_bridge.dll was not found. Run scripts/build-rclone-bridge.ps1.".to_string()
    })?;
    let config_path =
        CString::new(settings.config_path.clone()).map_err(|error| error.to_string())?;
    let remote_path = CString::new(remote_path.trim()).map_err(|error| error.to_string())?;
    let cache_dir = runtime_setting_path(&settings.vfs_cache_dir, DEFAULT_VFS_CACHE_DIR);
    let cache_dir = CString::new(display_path(&cache_dir)).map_err(|error| error.to_string())?;
    let cache_max_size =
        non_empty_setting(settings.vfs_cache_max_size.as_str(), "vfs_cache_max_size");
    let cache_max_age = non_empty_setting(settings.vfs_cache_max_age.as_str(), "vfs_cache_max_age");
    let cache_max_size = CString::new(cache_max_size).map_err(|error| error.to_string())?;
    let cache_max_age = CString::new(cache_max_age).map_err(|error| error.to_string())?;
    let raw = call_rclone_start_stream_server(
        &bridge_path,
        config_path.as_ptr(),
        remote_path.as_ptr(),
        cache_dir.as_ptr(),
        cache_max_size.as_ptr(),
        cache_max_age.as_ptr(),
    )?;
    let value: serde_json::Value = serde_json::from_str(&raw).map_err(|error| error.to_string())?;
    if let Some(error) = value.get("error").and_then(serde_json::Value::as_str) {
        return Err(error.to_string());
    }
    serde_json::from_value(value).map_err(|error| error.to_string())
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
    seek_current_player(seconds)?;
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
fn player_set_speed(speed: f64) -> Result<PlayerCommandResult, String> {
    if !speed.is_finite() {
        return Err("speed must be finite".to_string());
    }
    set_current_player_speed(speed)?;
    Ok(PlayerCommandResult {
        status: "speed_changed".to_string(),
    })
}

#[tauri::command]
fn player_seek_to(position: f64) -> Result<PlayerCommandResult, String> {
    if !position.is_finite() {
        return Err("seek position must be finite".to_string());
    }
    let position = format!("{:.3}", position.max(0.0));
    with_current_mpv_player(|player| {
        player.run_command(&["seek", position.as_str(), "absolute+exact"])
    })?;
    Ok(PlayerCommandResult {
        status: "seeked".to_string(),
    })
}

#[tauri::command]
fn player_select_audio(track_id: String) -> Result<PlayerCommandResult, String> {
    let track_id = clean_track_selector(&track_id)?;
    with_current_mpv_player(|player| player.run_command(&["set", "aid", track_id.as_str()]))?;
    Ok(PlayerCommandResult {
        status: "audio_changed".to_string(),
    })
}

#[tauri::command]
fn player_select_subtitle(track_id: String) -> Result<PlayerCommandResult, String> {
    let track_id = clean_track_selector(&track_id)?;
    with_current_mpv_player(|player| player.run_command(&["set", "sid", track_id.as_str()]))?;
    Ok(PlayerCommandResult {
        status: "subtitle_changed".to_string(),
    })
}

#[tauri::command]
fn player_load_subtitle(path: String) -> Result<PlayerCommandResult, String> {
    let path = path.trim();
    if path.is_empty() {
        return Err("subtitle path is required".to_string());
    }
    with_current_mpv_player(|player| player.run_command(&["sub-add", path, "select"]))?;
    Ok(PlayerCommandResult {
        status: "subtitle_loaded".to_string(),
    })
}

#[tauri::command]
fn player_state() -> Result<PlayerState, String> {
    let mut state = {
        let mut guard = MPV_PLAYER
            .get_or_init(|| Mutex::new(None))
            .lock()
            .map_err(|_| "mpv player lock was poisoned".to_string())?;
        let Some(player) = guard.as_mut() else {
            return Ok(PlayerState::inactive());
        };
        player.state()?
    };
    apply_rclone_transfer_stats(&mut state);
    let _ = save_playback_history_from_state(&state, false);
    Ok(state)
}

#[tauri::command]
fn player_stop() -> Result<PlayerCommandResult, String> {
    let _ = save_current_playback_history(true);
    let mut guard = MPV_PLAYER
        .get_or_init(|| Mutex::new(None))
        .lock()
        .map_err(|_| "mpv player lock was poisoned".to_string())?;
    if guard.is_none() {
        return Err("no active playback".to_string());
    }
    *guard = None;
    set_current_playback_video_id(None);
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
        set_player_surface_on_main_thread(window, bounds)?;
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

#[cfg(windows)]
fn set_player_surface_on_main_thread(
    window: tauri::Window,
    bounds: PlayerSurfaceBounds,
) -> Result<(), String> {
    let (sender, receiver) = std::sync::mpsc::channel();
    let window_for_task = window.clone();
    window
        .run_on_main_thread(move || {
            let result = window_for_task
                .hwnd()
                .map_err(|error| error.to_string())
                .and_then(|hwnd| set_playback_surface(hwnd.0 as isize, bounds));
            let _ = sender.send(result);
        })
        .map_err(|error| error.to_string())?;
    receiver
        .recv_timeout(Duration::from_secs(3))
        .map_err(|_| "timed out while updating playback surface".to_string())?
}

#[tauri::command]
fn player_set_fullscreen(
    window: tauri::Window,
    fullscreen: bool,
) -> Result<PlayerCommandResult, String> {
    window
        .set_fullscreen(fullscreen)
        .map_err(|error| error.to_string())?;
    Ok(PlayerCommandResult {
        status: if fullscreen { "fullscreen" } else { "windowed" }.to_string(),
    })
}

#[tauri::command]
fn toggle_window_fullscreen(window: tauri::Window) -> Result<PlayerCommandResult, String> {
    let fullscreen = window.is_fullscreen().map_err(|error| error.to_string())?;
    window
        .set_fullscreen(!fullscreen)
        .map_err(|error| error.to_string())?;
    Ok(PlayerCommandResult {
        status: "fullscreen_toggled".to_string(),
    })
}

#[tauri::command]
fn pointer_position() -> Option<PointerPosition> {
    current_pointer_position()
}

#[cfg(windows)]
fn current_pointer_position() -> Option<PointerPosition> {
    let mut point = POINT::default();
    unsafe {
        GetCursorPos(&mut point).ok()?;
    }
    Some(PointerPosition {
        x: point.x,
        y: point.y,
    })
}

#[cfg(not(windows))]
fn current_pointer_position() -> Option<PointerPosition> {
    None
}

fn open_database() -> Result<Connection, String> {
    let data_dir = runtime_data_dir();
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
        ("last_played_at", "TEXT NOT NULL DEFAULT ''"),
        ("last_position", "REAL NOT NULL DEFAULT 0"),
        ("last_duration", "REAL NOT NULL DEFAULT 0"),
        ("play_count", "INTEGER NOT NULL DEFAULT 0"),
    ];
    for (name, declaration) in columns {
        if !existing.contains(name) {
            conn.execute(
                &format!("ALTER TABLE videos ADD COLUMN {name} {declaration}"),
                [],
            )?;
        }
    }
    insert_default_settings(conn)?;
    migrate_runtime_settings(conn)?;
    Ok(())
}

fn insert_default_settings(conn: &Connection) -> rusqlite::Result<()> {
    for key in SETTING_KEYS {
        conn.execute(
            r#"
            INSERT INTO settings(key, value) VALUES(?, ?)
            ON CONFLICT(key) DO NOTHING
            "#,
            (*key, default_setting_value(key)),
        )?;
    }
    Ok(())
}

fn migrate_runtime_settings(conn: &Connection) -> rusqlite::Result<()> {
    normalize_relative_runtime_setting(conn, "vfs_cache_dir", DEFAULT_VFS_CACHE_DIR)?;
    upgrade_legacy_default_setting(
        conn,
        "vfs_cache_max_size",
        LEGACY_VFS_CACHE_MAX_SIZE,
        DEFAULT_VFS_CACHE_MAX_SIZE,
    )?;
    upgrade_legacy_default_setting(
        conn,
        "vfs_cache_max_age",
        LEGACY_VFS_CACHE_MAX_AGE,
        DEFAULT_VFS_CACHE_MAX_AGE,
    )
}

fn normalize_relative_runtime_setting(
    conn: &Connection,
    key: &str,
    fallback: &str,
) -> rusqlite::Result<()> {
    let value = setting_value(conn, key)?.unwrap_or_default();
    let normalized = relative_runtime_setting_value(&value, fallback);
    if normalized != value.trim() {
        conn.execute(
            "UPDATE settings SET value = ? WHERE key = ?",
            (normalized.as_str(), key),
        )?;
    }
    Ok(())
}

fn upgrade_legacy_default_setting(
    conn: &Connection,
    key: &str,
    legacy: &str,
    replacement: &str,
) -> rusqlite::Result<()> {
    let value = setting_value(conn, key)?.unwrap_or_default();
    if value.trim().eq_ignore_ascii_case(legacy) {
        conn.execute(
            "UPDATE settings SET value = ? WHERE key = ?",
            (replacement, key),
        )?;
    }
    Ok(())
}

fn relative_runtime_setting_value(value: &str, fallback: &str) -> String {
    let value = value.trim();
    if value.is_empty() {
        return fallback.to_string();
    }
    let path = PathBuf::from(value);
    if !path.is_absolute() {
        if path.components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        }) {
            return fallback.to_string();
        }
        return display_path(&path);
    }

    let data_dir = runtime_data_dir();
    let full_path = fs::canonicalize(&path).unwrap_or(path);
    let data_dir = fs::canonicalize(&data_dir).unwrap_or(data_dir);
    if let Ok(relative) = full_path.strip_prefix(&data_dir) {
        if !relative.as_os_str().is_empty() {
            return display_path(relative);
        }
    }

    let project = project_dir();
    let project = fs::canonicalize(&project).unwrap_or(project);
    if let Ok(relative) = full_path.strip_prefix(&project) {
        if !relative.as_os_str().is_empty() {
            return display_path(relative);
        }
    }

    fallback.to_string()
}

fn runtime_setting_path(value: &str, fallback: &str) -> PathBuf {
    let value = relative_runtime_setting_value(value, fallback);
    let path = PathBuf::from(value);
    if path.is_absolute() {
        path
    } else {
        runtime_data_dir().join(path)
    }
}

fn non_empty_setting(value: &str, key: &str) -> String {
    let value = value.trim();
    if value.is_empty() {
        default_setting_value(key)
    } else {
        value.to_string()
    }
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
        system_proxy_enabled: setting_with_default(conn, "system_proxy_enabled")?,
        manual_proxy_url: setting_with_default(conn, "manual_proxy_url")?,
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
        "system_proxy_enabled" => "0",
        "manual_proxy_url" => "",
        "vfs_cache_dir" => DEFAULT_VFS_CACHE_DIR,
        "vfs_cache_max_size" => DEFAULT_VFS_CACHE_MAX_SIZE,
        "vfs_cache_max_age" => DEFAULT_VFS_CACHE_MAX_AGE,
        _ => "",
    }
    .to_string()
}

fn configured_remote_paths(settings: &AppSettings) -> Vec<String> {
    parse_remote_paths(&settings.remote_path)
}

fn parse_remote_paths(value: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut paths = Vec::new();
    for line in value.lines() {
        let path = unquote_setting(line).trim();
        if path.is_empty() || !seen.insert(path.to_string()) {
            continue;
        }
        paths.push(path.to_string());
    }
    paths
}

fn remote_paths_summary(remote_paths: &[String]) -> String {
    match remote_paths {
        [] => String::new(),
        [single] => single.clone(),
        many => format!("{} paths: {}", many.len(), many.join(", ")),
    }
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
        ("config_path", unquote_setting(settings.config_path.trim())),
        ("remote_path", settings.remote_path.trim()),
        ("llm_api_key", settings.llm_api_key.trim()),
        ("llm_base_url", settings.llm_base_url.trim()),
        ("llm_model", settings.llm_model.trim()),
        ("llm_rpm", settings.llm_rpm.trim()),
        ("tmdb_api_key", settings.tmdb_api_key.trim()),
        ("tmdb_language", settings.tmdb_language.trim()),
        ("metadata_workers", settings.metadata_workers.trim()),
        ("system_proxy_enabled", settings.system_proxy_enabled.trim()),
        ("manual_proxy_url", settings.manual_proxy_url.trim()),
        ("vfs_cache_dir", settings.vfs_cache_dir.trim()),
        ("vfs_cache_max_size", settings.vfs_cache_max_size.trim()),
        ("vfs_cache_max_age", settings.vfs_cache_max_age.trim()),
    ] {
        let value = saved_setting_value(key, value);
        conn.execute(
            r#"
            INSERT INTO settings(key, value) VALUES(?, ?)
            ON CONFLICT(key) DO UPDATE SET value = excluded.value
            "#,
            (key, value.as_str()),
        )?;
    }
    Ok(())
}

fn saved_setting_value(key: &str, value: &str) -> String {
    match key {
        "remote_path" => parse_remote_paths(value).join("\n"),
        "vfs_cache_dir" => relative_runtime_setting_value(value, DEFAULT_VFS_CACHE_DIR),
        _ => value.trim().to_string(),
    }
}

fn unquote_setting(value: &str) -> &str {
    let value = value.trim();
    if value.len() >= 2 {
        let bytes = value.as_bytes();
        let first = bytes[0];
        let last = bytes[bytes.len() - 1];
        if (first == b'"' && last == b'"') || (first == b'\'' && last == b'\'') {
            return value[1..value.len() - 1].trim();
        }
    }
    value
}

#[derive(Clone, Default, PartialEq, Eq)]
struct ProxyEnv {
    http: Option<String>,
    https: Option<String>,
    all: Option<String>,
}

fn apply_saved_external_proxy_settings() {
    if let Ok(conn) = open_database() {
        if let Ok(settings) = load_settings(&conn) {
            let _ = apply_external_proxy_settings(&settings);
        }
    }
}

fn apply_external_proxy_settings_for_rclone(settings: &AppSettings) -> Result<(), String> {
    if apply_external_proxy_settings(settings) {
        reset_external_network_runtime()?;
    }
    Ok(())
}

fn apply_external_proxy_settings(settings: &AppSettings) -> bool {
    let proxy = effective_proxy_env(settings);
    let changed = APPLIED_PROXY_ENV
        .get_or_init(|| Mutex::new(None))
        .lock()
        .map(|mut previous| {
            let changed = *previous != proxy;
            *previous = proxy.clone();
            changed
        })
        .unwrap_or(true);
    if let Some(proxy) = proxy {
        set_proxy_env(proxy);
    } else {
        clear_proxy_env();
    }
    changed
}

fn effective_proxy_env(settings: &AppSettings) -> Option<ProxyEnv> {
    if let Some(proxy) = proxy_env_from_server(&settings.manual_proxy_url) {
        return Some(proxy);
    }

    if !setting_enabled(&settings.system_proxy_enabled) {
        return None;
    }

    system_proxy_env()
}

fn proxy_settings_changed(previous: &AppSettings, current: &AppSettings) -> bool {
    previous.manual_proxy_url.trim() != current.manual_proxy_url.trim()
        || setting_enabled(&previous.system_proxy_enabled)
            != setting_enabled(&current.system_proxy_enabled)
}

fn setting_enabled(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

fn set_proxy_env(proxy: ProxyEnv) {
    clear_proxy_env();
    if let Some(value) = proxy.http {
        env::set_var("HTTP_PROXY", &value);
        env::set_var("http_proxy", &value);
    }
    if let Some(value) = proxy.https {
        env::set_var("HTTPS_PROXY", &value);
        env::set_var("https_proxy", &value);
    }
    if let Some(value) = proxy.all {
        env::set_var("ALL_PROXY", &value);
        env::set_var("all_proxy", &value);
    }
    let no_proxy = merge_no_proxy(["127.0.0.1", "localhost", "::1"]);
    env::set_var("NO_PROXY", &no_proxy);
    env::set_var("no_proxy", no_proxy);
}

fn clear_proxy_env() {
    for key in [
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
    ] {
        env::remove_var(key);
    }
}

fn merge_no_proxy(required: [&str; 3]) -> String {
    let mut entries = env::var("NO_PROXY")
        .or_else(|_| env::var("no_proxy"))
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(str::to_string)
        .collect::<Vec<_>>();
    for required_entry in required {
        if !entries
            .iter()
            .any(|entry| entry.eq_ignore_ascii_case(required_entry))
        {
            entries.push(required_entry.to_string());
        }
    }
    entries.join(",")
}

fn system_proxy_env() -> Option<ProxyEnv> {
    #[cfg(windows)]
    {
        windows_system_proxy_env()
    }

    #[cfg(not(windows))]
    {
        None
    }
}

#[cfg(windows)]
fn windows_system_proxy_env() -> Option<ProxyEnv> {
    let key = windows_registry::CURRENT_USER
        .open(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings")
        .ok()?;
    if key.get_u32("ProxyEnable").unwrap_or_default() == 0 {
        return None;
    }
    proxy_env_from_server(&key.get_string("ProxyServer").ok()?)
}

fn proxy_env_from_server(server: &str) -> Option<ProxyEnv> {
    let server = server.trim();
    if server.is_empty() {
        return None;
    }
    if !server.contains('=') {
        let proxy = proxy_url(server, "http");
        return Some(ProxyEnv {
            http: Some(proxy.clone()),
            https: Some(proxy),
            all: None,
        });
    }

    let mut env = ProxyEnv::default();
    for segment in server.split(';') {
        let Some((kind, value)) = segment.split_once('=') else {
            continue;
        };
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        match kind.trim().to_ascii_lowercase().as_str() {
            "http" => env.http = Some(proxy_url(value, "http")),
            "https" => env.https = Some(proxy_url(value, "http")),
            "socks" | "socks5" => {
                let proxy = proxy_url(value, "socks5");
                env.http.get_or_insert_with(|| proxy.clone());
                env.https.get_or_insert_with(|| proxy.clone());
                env.all = Some(proxy);
            }
            _ => {}
        }
    }
    if env.http.is_none() && env.https.is_none() && env.all.is_none() {
        None
    } else {
        Some(env)
    }
}

fn proxy_url(value: &str, default_scheme: &str) -> String {
    let value = value.trim();
    if value.contains("://") {
        value.to_string()
    } else {
        format!("{default_scheme}://{value}")
    }
}

fn empty_scan_result(remote_path: String) -> ScanResult {
    ScanResult {
        remote_path,
        scanned: 0,
        indexed: 0,
        skipped: 0,
        removed: 0,
        truncated: false,
        metadata_total: 0,
        metadata_done: 0,
        metadata_failed: 0,
    }
}

fn merge_scan_result(summary: &mut ScanResult, result: ScanResult) {
    summary.scanned += result.scanned;
    summary.indexed += result.indexed;
    summary.skipped += result.skipped;
    summary.removed += result.removed;
    summary.truncated |= result.truncated;
    summary.metadata_total += result.metadata_total;
    summary.metadata_done += result.metadata_done;
    summary.metadata_failed += result.metadata_failed;
}

fn replace_scanned_videos(
    conn: &Connection,
    remote_path: &str,
    listing: RcloneListResponse,
) -> Result<ScanResult, String> {
    replace_scanned_videos_with_progress(conn, remote_path, listing, || false, |_, _| {})
}

fn replace_scanned_videos_with_progress<C, P>(
    conn: &Connection,
    remote_path: &str,
    listing: RcloneListResponse,
    canceled: C,
    mut progress: P,
) -> Result<ScanResult, String>
where
    C: Fn() -> bool,
    P: FnMut(usize, usize),
{
    let scanned_at = scan_marker();
    let mut indexed = 0;
    let mut skipped = 0;
    let total = listing.count;
    for (index, item) in listing.items.into_iter().enumerate() {
        if canceled() {
            return Err("scan canceled".to_string());
        }
        let done = index + 1;
        if done == 1 || done % 50 == 0 || done == total {
            progress(done, total);
        }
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
        )
        .map_err(|error| error.to_string())?;
        indexed += 1;
    }
    progress(total, total);
    let removed = if listing.truncated {
        0
    } else {
        conn.execute(
            "DELETE FROM videos WHERE remote_path = ? AND scanned_at <> ?",
            (remote_path, &scanned_at),
        )
        .map_err(|error| error.to_string())?
    };
    Ok(ScanResult {
        remote_path: remote_path.to_string(),
        scanned: listing.count,
        indexed,
        skipped,
        removed,
        truncated: listing.truncated,
        metadata_total: 0,
        metadata_done: 0,
        metadata_failed: 0,
    })
}

fn videos_for_metadata(
    conn: &Connection,
    remote_path: &str,
    full: bool,
) -> Result<Vec<MetadataVideo>, String> {
    let where_status = if full {
        ""
    } else {
        "AND (metadata_status = '' OR metadata_status IN ('pending', 'error', 'not_found'))"
    };
    let sql = format!(
        r#"
        SELECT id, name, remote_path, rel_path
        FROM videos
        WHERE remote_path = ? {where_status}
        ORDER BY rel_path
        "#
    );
    let mut statement = conn.prepare(&sql).map_err(|error| error.to_string())?;
    let rows = statement
        .query_map([remote_path], |row| {
            Ok(MetadataVideo {
                id: row.get("id")?,
                name: row.get("name")?,
                remote_path: row.get("remote_path")?,
                rel_path: row.get("rel_path")?,
            })
        })
        .map_err(|error| error.to_string())?;
    let mut videos = Vec::new();
    for row in rows {
        videos.push(row.map_err(|error| error.to_string())?);
    }
    Ok(videos)
}

fn videos_for_metadata_paths(
    conn: &Connection,
    remote_paths: &[String],
    full: bool,
) -> Result<Vec<MetadataVideo>, String> {
    let mut videos = Vec::new();
    for remote_path in remote_paths {
        videos.extend(videos_for_metadata(conn, remote_path, full)?);
    }
    videos.sort_by(|a, b| {
        a.remote_path
            .cmp(&b.remote_path)
            .then_with(|| a.rel_path.cmp(&b.rel_path))
    });
    Ok(videos)
}

fn metadata_config_from_settings(settings: &AppSettings) -> MetadataConfig {
    MetadataConfig {
        llm_api_key: settings.llm_api_key.trim().to_string(),
        llm_base_url: if settings.llm_base_url.trim().is_empty() {
            "https://dashscope.aliyuncs.com/compatible-mode/v1".to_string()
        } else {
            settings
                .llm_base_url
                .trim()
                .trim_end_matches('/')
                .to_string()
        },
        llm_model: if settings.llm_model.trim().is_empty() {
            "qwen3.6-plus".to_string()
        } else {
            settings.llm_model.trim().to_string()
        },
        llm_rpm: settings.llm_rpm.trim().parse::<u64>().unwrap_or(60).max(1),
        tmdb_api_key: settings.tmdb_api_key.trim().to_string(),
        tmdb_language: if settings.tmdb_language.trim().is_empty() {
            "zh-CN".to_string()
        } else {
            settings.tmdb_language.trim().to_string()
        },
        metadata_workers: settings
            .metadata_workers
            .trim()
            .parse::<usize>()
            .unwrap_or(16)
            .clamp(1, 64),
    }
}

fn enrich_video_metadata(
    video: &MetadataVideo,
    config: &MetadataConfig,
    client: &Client,
    limiter: &RpmLimiter,
) -> Result<MetadataUpdate, String> {
    let parsed = parse_with_llm(video, config, client, limiter);
    let tmdb = if config.tmdb_api_key.trim().is_empty() {
        TmdbLookup {
            source: None,
            diagnostics: serde_json::json!({
                "status": "skipped",
                "reason": "TMDB API key is empty",
            }),
        }
    } else {
        search_tmdb(video, &parsed, config, client, limiter)
    };
    Ok(metadata_update_from_parts(video, parsed, tmdb))
}

fn metadata_update_from_parts(
    video: &MetadataVideo,
    parsed: ParsedMetadata,
    tmdb: TmdbLookup,
) -> MetadataUpdate {
    let now = scan_marker();
    let mut media_type = parsed.media_type.clone();
    if media_type == "other" && (parsed.season.is_some() || parsed.episode.is_some()) {
        media_type = "tv".to_string();
    }
    let mut metadata_json = serde_json::json!({ "parsed": parsed });
    metadata_json["tmdb"] = tmdb.diagnostics.clone();
    let mut update = MetadataUpdate {
        media_type,
        parsed_title: metadata_json["parsed"]["title"]
            .as_str()
            .unwrap_or_default()
            .to_string(),
        parsed_year: metadata_json["parsed"]["year"].as_i64(),
        season_number: metadata_json["parsed"]["season"].as_i64(),
        episode_number: metadata_json["parsed"]["episode"].as_i64(),
        episode_title: metadata_json["parsed"]["episode_title"]
            .as_str()
            .unwrap_or_default()
            .to_string(),
        display_title: first_text([
            metadata_json["parsed"]["title"]
                .as_str()
                .unwrap_or_default(),
            video.name.as_str(),
        ]),
        chinese_title: metadata_json["parsed"]["chinese_title"]
            .as_str()
            .unwrap_or_default()
            .to_string(),
        original_title: metadata_json["parsed"]["original_title"]
            .as_str()
            .unwrap_or_default()
            .to_string(),
        release_year: metadata_json["parsed"]["year"].as_i64(),
        poster_url: String::new(),
        overview: String::new(),
        cast_json: "[]".to_string(),
        metadata_source: String::new(),
        metadata_id: String::new(),
        metadata_status: "not_found".to_string(),
        metadata_error: tmdb_not_found_message(&tmdb.diagnostics),
        metadata_json: String::new(),
        enriched_at: now,
    };

    if let Some(source) = tmdb.source {
        metadata_json["source"] = source.raw.clone();
        update.display_title = first_text([source.title.as_str(), update.display_title.as_str()]);
        update.chinese_title =
            first_text([source.chinese_title.as_str(), update.chinese_title.as_str()]);
        update.original_title = first_text([
            source.original_title.as_str(),
            update.original_title.as_str(),
        ]);
        update.release_year = source.release_year.or(update.release_year);
        update.poster_url = source.poster_url;
        update.overview = source.overview;
        update.cast_json = serde_json::to_string(&source.cast).unwrap_or_else(|_| "[]".to_string());
        update.metadata_source = source.source;
        update.metadata_id = source.source_id;
        update.metadata_status = "done".to_string();
        update.metadata_error = String::new();
    }
    update.metadata_json = metadata_json.to_string();
    update
}

fn update_video_metadata(
    conn: &Connection,
    id: i64,
    update: &MetadataUpdate,
) -> Result<(), String> {
    conn.execute(
        r#"
        UPDATE videos SET
            media_type = ?,
            parsed_title = ?,
            parsed_year = ?,
            season_number = ?,
            episode_number = ?,
            episode_title = ?,
            display_title = ?,
            chinese_title = ?,
            original_title = ?,
            release_year = ?,
            poster_url = ?,
            overview = ?,
            cast_json = ?,
            metadata_source = ?,
            metadata_id = ?,
            metadata_status = ?,
            metadata_error = ?,
            metadata_json = ?,
            enriched_at = ?
        WHERE id = ?
        "#,
        rusqlite::params![
            &update.media_type,
            &update.parsed_title,
            update.parsed_year,
            update.season_number,
            update.episode_number,
            &update.episode_title,
            &update.display_title,
            &update.chinese_title,
            &update.original_title,
            update.release_year,
            &update.poster_url,
            &update.overview,
            &update.cast_json,
            &update.metadata_source,
            &update.metadata_id,
            &update.metadata_status,
            &update.metadata_error,
            &update.metadata_json,
            &update.enriched_at,
            id,
        ],
    )
    .map_err(|error| error.to_string())?;
    Ok(())
}

fn update_video_metadata_error(conn: &Connection, id: i64, error: &str) -> Result<(), String> {
    conn.execute(
        "UPDATE videos SET metadata_status = 'error', metadata_error = ?, enriched_at = ? WHERE id = ?",
        (error, scan_marker(), id),
    )
    .map_err(|error| error.to_string())?;
    Ok(())
}

fn parse_with_llm(
    video: &MetadataVideo,
    config: &MetadataConfig,
    client: &Client,
    limiter: &RpmLimiter,
) -> ParsedMetadata {
    let fallback = parse_with_regex(video);
    if config.llm_api_key.trim().is_empty() {
        return fallback;
    }
    let prompt = serde_json::json!({
        "file_name": video.name,
        "library_path": video.remote_path,
        "relative_path": video.rel_path,
        "path_title_candidates": path_title_candidates(video),
        "fallback_parse": fallback.clone(),
    });
    let body = serde_json::json!({
        "model": config.llm_model,
        "input": [
            {
                "role": "system",
                "content": "你是影视文件名解析器。只返回一个 JSON 对象，不要解释。字段：media_type(movie/tv/other), title, original_title, chinese_title, year, season, episode, episode_title, confidence。无法判断的字段用 null 或空字符串。不要把清晰度、字幕组、编码、网站名当作标题。"
            },
            {
                "role": "user",
                "content": prompt.to_string()
            }
        ]
    });
    match post_llm_response(config, client, limiter, &body, "parse filename") {
        Ok(value) => {
            let text = llm_response_text(&value);
            if let Some(parsed) = parse_json_object(&text).map(parsed_from_value) {
                let mut parsed = normalize_parse(parsed);
                parsed.parser = "llm".to_string();
                parsed
            } else {
                ParsedMetadata {
                    parser_error: format!(
                        "LLM parse returned non-JSON output: {}",
                        truncate_text(&text, 300)
                    ),
                    ..fallback
                }
            }
        }
        Err(error) => ParsedMetadata {
            parser_error: error,
            ..fallback
        },
    }
}

fn parse_with_regex(video: &MetadataVideo) -> ParsedMetadata {
    let stem = file_stem(&video.name);
    let bracket_re = Regex::new(r"[\[\(【（].*?[\]\)】）]").expect("valid bracket regex");
    let space_re = Regex::new(r"\s+").expect("valid whitespace regex");
    let year_re = Regex::new(r"\b(19\d{2}|20\d{2})\b").expect("valid year regex");
    let se_re = Regex::new(r"(?i)s(\d{1,2})[\s._-]*e(\d{1,3})|(\d{1,2})x(\d{1,3})")
        .expect("valid season episode regex");
    let ep_re = Regex::new(r"(?i)(?:^|[\s._-])(?:e|ep|episode)?(\d{1,3})(?:$|[\s._-])")
        .expect("valid episode regex");
    let mut cleaned = bracket_re.replace_all(&stem, " ").to_string();
    cleaned = cleaned.replace('_', " ").replace('.', " ");
    cleaned = space_re.replace_all(&cleaned, " ").trim().to_string();

    let year_match = year_re.find(&cleaned);
    let year = year_match.and_then(|m| m.as_str().parse::<i64>().ok());
    let se_caps = se_re.captures(&cleaned);
    let (season, episode, se_start, se_end) = if let Some(caps) = se_caps {
        let season = caps
            .get(1)
            .or_else(|| caps.get(3))
            .and_then(|m| m.as_str().parse::<i64>().ok());
        let episode = caps
            .get(2)
            .or_else(|| caps.get(4))
            .and_then(|m| m.as_str().parse::<i64>().ok());
        let whole = caps.get(0);
        (
            season,
            episode,
            whole.map(|m| m.start()).unwrap_or(cleaned.len()),
            whole.map(|m| m.end()).unwrap_or(cleaned.len()),
        )
    } else {
        (None, None, cleaned.len(), cleaned.len())
    };
    let series_hint = has_series_hint(&video.rel_path);
    let episode = episode.or_else(|| {
        if series_hint {
            ep_re
                .captures(&cleaned)
                .and_then(|caps| caps.get(1))
                .and_then(|m| m.as_str().parse::<i64>().ok())
        } else {
            None
        }
    });
    let season = season.or_else(|| if episode.is_some() { Some(1) } else { None });

    let split_at = [year_match.map(|m| m.start()), Some(se_start)]
        .into_iter()
        .flatten()
        .min()
        .unwrap_or(cleaned.len());
    let mut title = remove_noise(cleaned[..split_at].trim_matches([' ', '-', '.', '_']));
    if title.is_empty() && (series_hint || season.is_some() || episode.is_some()) {
        title = series_title_from_path(&video.rel_path);
    }
    if is_bare_episode_title(&title) {
        let path_title = series_title_from_path(&video.rel_path);
        if !path_title.is_empty() {
            title = path_title;
        }
    }
    if title.is_empty() {
        title = stem;
    }
    let episode_title = if se_end < cleaned.len() {
        cleaned[se_end..]
            .trim_matches([' ', '-', '.', '_'])
            .to_string()
    } else {
        String::new()
    };
    normalize_parse(ParsedMetadata {
        media_type: if season.is_some() || episode.is_some() || series_hint {
            "tv".to_string()
        } else {
            "movie".to_string()
        },
        title: title.clone(),
        original_title: String::new(),
        chinese_title: if contains_cjk(&title) {
            title
        } else {
            String::new()
        },
        year,
        season,
        episode,
        episode_title,
        confidence: serde_json::json!(0.45),
        parser: "regex".to_string(),
        parser_error: String::new(),
    })
}

fn normalize_parse(value: ParsedMetadata) -> ParsedMetadata {
    let media_type = match value.media_type.trim().to_ascii_lowercase().as_str() {
        "movie" => "movie",
        "tv" => "tv",
        _ => "other",
    };
    ParsedMetadata {
        media_type: media_type.to_string(),
        title: value.title.trim().to_string(),
        original_title: value.original_title.trim().to_string(),
        chinese_title: value.chinese_title.trim().to_string(),
        year: value.year,
        season: value.season,
        episode: value.episode,
        episode_title: value.episode_title.trim().to_string(),
        confidence: value.confidence,
        parser: value.parser,
        parser_error: value.parser_error,
    }
}

fn parsed_from_value(value: serde_json::Value) -> ParsedMetadata {
    let object = value.as_object();
    let text = |key: &str| {
        object
            .and_then(|map| map.get(key))
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let integer = |key: &str| {
        object.and_then(|map| map.get(key)).and_then(|value| {
            value.as_i64().or_else(|| {
                value
                    .as_str()
                    .and_then(|text| text.trim().parse::<i64>().ok())
            })
        })
    };
    ParsedMetadata {
        media_type: text("media_type"),
        title: text("title"),
        original_title: text("original_title"),
        chinese_title: text("chinese_title"),
        year: integer("year"),
        season: integer("season"),
        episode: integer("episode"),
        episode_title: text("episode_title"),
        confidence: object
            .and_then(|map| map.get("confidence"))
            .cloned()
            .unwrap_or_else(|| serde_json::json!(0)),
        parser: text("parser"),
        parser_error: text("parser_error"),
    }
}

fn parse_json_object(text: &str) -> Option<serde_json::Value> {
    let mut text = text.trim();
    if text.starts_with("```") {
        text = text
            .trim_start_matches("```json")
            .trim_start_matches("```")
            .trim();
        text = text.trim_end_matches("```").trim();
    }
    serde_json::from_str::<serde_json::Value>(text)
        .ok()
        .or_else(|| {
            let start = text.find('{')?;
            let end = text.rfind('}')?;
            serde_json::from_str::<serde_json::Value>(&text[start..=end]).ok()
        })
}

fn extract_response_text(value: &serde_json::Value) -> Option<String> {
    let output = value.get("output")?.as_array()?;
    for item in output {
        let content = item.get("content")?.as_array()?;
        for part in content {
            if let Some(text) = part.get("text").and_then(serde_json::Value::as_str) {
                return Some(text.to_string());
            }
        }
    }
    None
}

fn llm_response_text(value: &serde_json::Value) -> String {
    value
        .get("output_text")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
        .or_else(|| extract_response_text(value))
        .unwrap_or_default()
}

fn post_llm_response(
    config: &MetadataConfig,
    client: &Client,
    limiter: &RpmLimiter,
    body: &serde_json::Value,
    purpose: &str,
) -> Result<serde_json::Value, String> {
    let endpoint = format!("{}/responses", config.llm_base_url.trim_end_matches('/'));
    let mut last_error = String::new();
    for attempt in 1..=3 {
        limiter.wait();
        match client
            .post(&endpoint)
            .bearer_auth(&config.llm_api_key)
            .json(body)
            .send()
        {
            Ok(response) => {
                let status = response.status();
                match response.text() {
                    Ok(text) if status.is_success() => {
                        return serde_json::from_str::<serde_json::Value>(&text).map_err(|error| {
                            format!(
                                "{purpose} invalid JSON response: {error}; body={}",
                                truncate_text(&text, 300)
                            )
                        });
                    }
                    Ok(text) => {
                        last_error = format!("HTTP {status}: {}", truncate_text(&text, 300));
                    }
                    Err(error) => {
                        last_error =
                            format!("read response error: {}", format_reqwest_error(&error));
                    }
                }
            }
            Err(error) => {
                last_error = format_reqwest_error(&error);
            }
        }
        if attempt < 3 {
            thread::sleep(Duration::from_millis(400 * attempt));
        }
    }
    Err(format!("{purpose} failed after 3 attempts: {last_error}"))
}

fn search_tmdb(
    video: &MetadataVideo,
    parsed: &ParsedMetadata,
    config: &MetadataConfig,
    client: &Client,
    limiter: &RpmLimiter,
) -> TmdbLookup {
    let tool_selection =
        select_tmdb_candidate_with_tool_calls(video, parsed, config, client, limiter);
    let fallback_selection = if tool_selection.candidate.is_none() {
        search_tmdb_with_heuristics(video, parsed, config, client)
    } else {
        TmdbSelection {
            candidate: None,
            diagnostics: serde_json::json!({
                "method": "heuristic",
                "skipped": true,
                "reason": "LLM tool call selected candidate",
            }),
        }
    };
    let best = tool_selection
        .candidate
        .clone()
        .or_else(|| fallback_selection.candidate.clone());
    let mut diagnostics = serde_json::json!({
        "status": "not_found",
        "selection": {
            "llm_tool_call": tool_selection.diagnostics,
            "fallback": fallback_selection.diagnostics,
        },
    });
    let Some(best) = best else {
        return TmdbLookup {
            source: None,
            diagnostics,
        };
    };
    let kind = best
        .get("media_type")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("movie");
    let Some(id) = best.get("id").and_then(serde_json::Value::as_i64) else {
        diagnostics["status"] = serde_json::Value::String("error".to_string());
        diagnostics["detail_error"] =
            serde_json::Value::String("selected TMDB candidate has no numeric id".to_string());
        return TmdbLookup {
            source: None,
            diagnostics,
        };
    };
    let detail = match tmdb_get(
        &format!("/{kind}/{id}"),
        &[("append_to_response", "credits".to_string())],
        config,
        client,
    ) {
        Ok(detail) => detail,
        Err(error) => {
            diagnostics["status"] = serde_json::Value::String("error".to_string());
            diagnostics["detail_error"] = serde_json::Value::String(error);
            return TmdbLookup {
                source: None,
                diagnostics,
            };
        }
    };
    diagnostics["status"] = serde_json::Value::String("done".to_string());
    diagnostics["selected"] = slim_tmdb_candidate(&best);
    let (title, original_title, date) = if kind == "tv" {
        (
            json_string(&detail, "name"),
            json_string(&detail, "original_name"),
            json_string(&detail, "first_air_date"),
        )
    } else {
        (
            json_string(&detail, "title"),
            json_string(&detail, "original_title"),
            json_string(&detail, "release_date"),
        )
    };
    let poster_path = json_string(&detail, "poster_path");
    let cast = detail
        .get("credits")
        .and_then(|value| value.get("cast"))
        .and_then(serde_json::Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.get("name").and_then(serde_json::Value::as_str))
                .take(12)
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let source = SourceMetadata {
        source: "tmdb".to_string(),
        source_id: format!("tmdb:{kind}:{id}"),
        title: title.clone(),
        chinese_title: if contains_cjk(&title) {
            title.clone()
        } else {
            String::new()
        },
        original_title,
        release_year: year_from_date(&date),
        poster_url: if poster_path.is_empty() {
            String::new()
        } else {
            format!("https://image.tmdb.org/t/p/w500{poster_path}")
        },
        overview: json_string(&detail, "overview"),
        cast,
        raw: detail,
    };
    TmdbLookup {
        source: Some(source),
        diagnostics,
    }
}

fn search_tmdb_with_heuristics(
    video: &MetadataVideo,
    parsed: &ParsedMetadata,
    config: &MetadataConfig,
    client: &Client,
) -> TmdbSelection {
    let queries = tmdb_query_terms(video, parsed);
    if queries.is_empty() {
        return TmdbSelection {
            candidate: None,
            diagnostics: serde_json::json!({
                "method": "heuristic",
                "reason": "no usable search query",
                "queries": [],
                "candidate_count": 0,
                "candidates": [],
                "errors": [],
            }),
        };
    }
    let mut candidates = Vec::new();
    let mut search_logs = Vec::new();
    let mut errors = Vec::new();
    for query in &queries {
        for (kind, year) in tmdb_search_plan(parsed) {
            let result = tmdb_search(kind, query, year, config, client);
            if let Some(error) = result.error.clone() {
                errors.push(error);
            }
            candidates.extend(result.candidates);
            search_logs.push(result.log);
        }
    }
    candidates = dedupe_tmdb_candidates(candidates);
    let selected = pick_tmdb_candidate(&candidates, parsed);
    TmdbSelection {
        candidate: selected.clone(),
        diagnostics: serde_json::json!({
            "method": "heuristic",
            "queries": queries,
            "searches": search_logs,
            "candidate_count": candidates.len(),
            "candidates": candidates.iter().take(24).map(slim_tmdb_candidate).collect::<Vec<_>>(),
            "selected": selected.as_ref().map(slim_tmdb_candidate),
            "reason": if selected.is_some() { "heuristic accepted candidate" } else { "heuristic found no safe candidate" },
            "errors": errors,
        }),
    }
}

fn tmdb_query_terms(video: &MetadataVideo, parsed: &ParsedMetadata) -> Vec<String> {
    let mut terms = Vec::new();
    add_query_term(&mut terms, &parsed.chinese_title);
    add_query_term(&mut terms, &parsed.title);
    add_query_term(&mut terms, &parsed.original_title);
    for value in path_title_candidates(video) {
        add_query_term(&mut terms, &value);
    }
    for value in [
        parsed.chinese_title.as_str(),
        parsed.title.as_str(),
        parsed.original_title.as_str(),
    ] {
        for part in split_mixed_title_terms(value) {
            add_query_term(&mut terms, &part);
        }
    }
    terms.truncate(10);
    terms
}

fn add_query_term(terms: &mut Vec<String>, value: &str) {
    let value = normalize_query_text(value);
    if value.len() < 2 || is_bare_episode_title(&value) {
        return;
    }
    if !terms.iter().any(|item| item.eq_ignore_ascii_case(&value)) {
        terms.push(value);
    }
}

fn normalize_query_text(value: &str) -> String {
    let bracket_re = Regex::new(r"[\[\]【】()（）]").expect("valid bracket cleanup regex");
    let space_re = Regex::new(r"\s+").expect("valid whitespace regex");
    let value = bracket_re.replace_all(value, " ");
    let value = value.replace(['.', '_'], " ");
    remove_noise(space_re.replace_all(&value, " ").trim())
}

fn tmdb_search_plan(parsed: &ParsedMetadata) -> Vec<(&'static str, Option<i64>)> {
    let mut plan = Vec::new();
    match parsed.media_type.as_str() {
        "tv" => {
            plan.push(("tv", None));
            plan.push(("movie", parsed.year));
            plan.push(("movie", None));
        }
        "movie" => {
            plan.push(("movie", parsed.year));
            plan.push(("movie", None));
            plan.push(("tv", None));
        }
        _ => {
            plan.push(("movie", parsed.year));
            plan.push(("movie", None));
            plan.push(("tv", None));
        }
    }
    plan.dedup();
    plan
}

fn dedupe_tmdb_candidates(candidates: Vec<serde_json::Value>) -> Vec<serde_json::Value> {
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for candidate in candidates {
        let kind = candidate
            .get("media_type")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        let id = candidate
            .get("id")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or_default();
        let key = format!("{kind}:{id}");
        if id != 0 && seen.insert(key) {
            result.push(candidate);
        }
    }
    result
}

fn select_tmdb_candidate_with_tool_calls(
    video: &MetadataVideo,
    parsed: &ParsedMetadata,
    config: &MetadataConfig,
    client: &Client,
    limiter: &RpmLimiter,
) -> TmdbSelection {
    if config.llm_api_key.trim().is_empty() {
        return TmdbSelection {
            candidate: None,
            diagnostics: serde_json::json!({
                "method": "responses_tool_call",
                "skipped": true,
                "reason": "LLM API key is empty",
            }),
        };
    }
    let mut input = vec![
        serde_json::json!({
            "role": "system",
            "content": "你是影视元数据匹配器。你必须通过 tmdb_search 工具搜索 TMDB，再只从工具返回的候选中选择最终条目。最终只返回 JSON 对象，不要解释。字段：selected_media_type(movie/tv/null), selected_id(number/null), confidence(0-1), reason。无法确认时 selected_id 为 null；如果候选和文件名、路径、剧集/电影类型、年份明显不匹配，不要强制选择，必须返回 selected_id 为 null。优先匹配文件名、路径、剧集/电影类型、年份；不要被清晰度、字幕组、编码、发布组误导。"
        }),
        serde_json::json!({
            "role": "user",
            "content": serde_json::json!({
                "file_name": video.name,
                "library_path": video.remote_path,
                "relative_path": video.rel_path,
                "parsed": parsed,
                "path_title_candidates": path_title_candidates(video),
                "suggested_queries": tmdb_query_terms(video, parsed),
            }).to_string()
        }),
    ];
    let tools = vec![tmdb_search_tool_definition()];
    let mut tool_candidates = Vec::new();
    let mut turns = Vec::new();
    for turn in 0..=4 {
        let body = serde_json::json!({
            "model": config.llm_model,
            "input": input,
            "tools": tools,
            "tool_choice": "auto",
        });
        let response = match post_llm_response(
            config,
            client,
            limiter,
            &body,
            "select TMDB candidate",
        ) {
            Ok(value) => value,
            Err(error) => {
                return TmdbSelection {
                    candidate: None,
                    diagnostics: serde_json::json!({
                        "method": "responses_tool_call",
                        "error": error,
                        "turns": turns,
                        "candidates": dedupe_tmdb_candidates(tool_candidates).iter().take(24).map(slim_tmdb_candidate).collect::<Vec<_>>(),
                    }),
                };
            }
        };
        let calls = response_function_calls(&response);
        turns.push(serde_json::json!({
            "turn": turn,
            "tool_call_count": calls.len(),
            "output_text": truncate_text(&llm_response_text(&response), 500),
        }));
        if calls.is_empty() {
            return selection_from_llm_final_response(response, tool_candidates, turns);
        }
        append_response_output_items(&mut input, &response);
        for call in calls {
            let (new_candidates, output) =
                execute_tmdb_search_tool(&call.arguments, config, client);
            tool_candidates.extend(new_candidates);
            turns.push(serde_json::json!({
                "tool": call.name,
                "call_id": call.call_id,
                "arguments": call.arguments,
                "raw": call.raw,
                "output": output,
            }));
            input.push(serde_json::json!({
                "type": "function_call_output",
                "call_id": call.call_id,
                "output": output.to_string(),
            }));
        }
    }
    TmdbSelection {
        candidate: None,
        diagnostics: serde_json::json!({
            "method": "responses_tool_call",
            "error": "tool-call loop exceeded max turns",
            "turns": turns,
            "candidates": dedupe_tmdb_candidates(tool_candidates).iter().take(24).map(slim_tmdb_candidate).collect::<Vec<_>>(),
        }),
    }
}

fn selection_from_llm_final_response(
    response: serde_json::Value,
    candidates: Vec<serde_json::Value>,
    turns: Vec<serde_json::Value>,
) -> TmdbSelection {
    let candidates = dedupe_tmdb_candidates(candidates);
    let text = llm_response_text(&response);
    let Some(selection) = parse_json_object(&text) else {
        return TmdbSelection {
            candidate: None,
            diagnostics: serde_json::json!({
                "method": "responses_tool_call",
                "error": format!("LLM final response was not JSON: {}", truncate_text(&text, 500)),
                "turns": turns,
                "candidates": candidates.iter().take(24).map(slim_tmdb_candidate).collect::<Vec<_>>(),
            }),
        };
    };
    let selected = selected_tmdb_candidate_from_value(&selection, &candidates);
    let confidence = selection
        .get("confidence")
        .and_then(serde_json::Value::as_f64)
        .unwrap_or(0.0);
    TmdbSelection {
        candidate: selected.clone(),
        diagnostics: serde_json::json!({
            "method": "responses_tool_call",
            "raw": selection,
            "accepted": selected.is_some(),
            "confidence": confidence,
            "matched_candidate": selected.as_ref().map(slim_tmdb_candidate),
            "turns": turns,
            "candidate_count": candidates.len(),
            "candidates": candidates.iter().take(24).map(slim_tmdb_candidate).collect::<Vec<_>>(),
        }),
    }
}

fn selected_tmdb_candidate_from_value(
    selection: &serde_json::Value,
    candidates: &[serde_json::Value],
) -> Option<serde_json::Value> {
    let selected_id = selection.get("selected_id").and_then(|value| {
        value
            .as_i64()
            .or_else(|| value.as_str()?.parse::<i64>().ok())
    })?;
    let selected_kind = selection
        .get("selected_media_type")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    candidates
        .iter()
        .find(|candidate| {
            candidate.get("id").and_then(serde_json::Value::as_i64) == Some(selected_id)
                && (selected_kind.is_empty()
                    || candidate
                        .get("media_type")
                        .and_then(serde_json::Value::as_str)
                        == Some(selected_kind))
        })
        .cloned()
}

fn tmdb_search_tool_definition() -> serde_json::Value {
    serde_json::json!({
        "type": "function",
        "name": "tmdb_search",
        "description": "Search TMDB for movie or TV candidates. Use this before selecting metadata for a local media file.",
        "parameters": {
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "Movie or TV title to search. Use clean Chinese, English, original, or path-derived titles only."
                },
                "media_type": {
                    "type": "string",
                    "enum": ["movie", "tv", "multi"],
                    "description": "Which TMDB search endpoint to use. Use multi if unsure."
                },
                "year": {
                    "type": "integer",
                    "description": "Optional release year or first-air year when known."
                },
                "limit": {
                    "type": "integer",
                    "description": "Maximum candidates to return, 1 to 10."
                }
            },
            "required": ["query"]
        }
    })
}

fn response_function_calls(response: &serde_json::Value) -> Vec<LlmToolCall> {
    response
        .get("output")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter(|item| {
            item.get("type").and_then(serde_json::Value::as_str) == Some("function_call")
        })
        .filter_map(|item| {
            let name = item.get("name")?.as_str()?.to_string();
            let call_id = item.get("call_id")?.as_str()?.to_string();
            let arguments = match item.get("arguments") {
                Some(value) if value.is_object() => value.clone(),
                Some(value) => parse_json_object(value.as_str().unwrap_or_default())
                    .unwrap_or_else(|| serde_json::json!({})),
                None => serde_json::json!({}),
            };
            Some(LlmToolCall {
                call_id,
                name,
                arguments,
                raw: item.clone(),
            })
        })
        .collect()
}

fn append_response_output_items(input: &mut Vec<serde_json::Value>, response: &serde_json::Value) {
    if let Some(items) = response.get("output").and_then(serde_json::Value::as_array) {
        input.extend(items.iter().cloned());
    }
}

fn execute_tmdb_search_tool(
    arguments: &serde_json::Value,
    config: &MetadataConfig,
    client: &Client,
) -> (Vec<serde_json::Value>, serde_json::Value) {
    let query = arguments
        .get("query")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    if query.is_empty() {
        return (
            Vec::new(),
            serde_json::json!({
                "status": "error",
                "error": "query is required",
                "candidates": [],
            }),
        );
    }
    let media_type = arguments
        .get("media_type")
        .or_else(|| arguments.get("kind"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or("multi");
    let year = arguments.get("year").and_then(|value| {
        value
            .as_i64()
            .or_else(|| value.as_str()?.trim().parse::<i64>().ok())
    });
    let limit = arguments
        .get("limit")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(8)
        .clamp(1, 10) as usize;
    let plan = match media_type {
        "movie" => vec![("movie", year)],
        "tv" => vec![("tv", year)],
        _ => vec![("movie", year), ("tv", year)],
    };
    let mut candidates = Vec::new();
    let mut searches = Vec::new();
    let mut errors = Vec::new();
    for (kind, year) in plan {
        let result = tmdb_search(kind, &query, year, config, client);
        if let Some(error) = result.error.clone() {
            errors.push(error);
        }
        candidates.extend(result.candidates);
        searches.push(result.log);
    }
    candidates = dedupe_tmdb_candidates(candidates);
    let output_candidates = candidates
        .iter()
        .take(limit)
        .map(slim_tmdb_candidate)
        .collect::<Vec<_>>();
    (
        candidates,
        serde_json::json!({
            "status": if errors.is_empty() { "ok" } else { "partial_error" },
            "query": query,
            "media_type": media_type,
            "year": year,
            "candidate_count": output_candidates.len(),
            "candidates": output_candidates,
            "searches": searches,
            "errors": errors,
        }),
    )
}

fn tmdb_search(
    kind: &str,
    query: &str,
    year: Option<i64>,
    config: &MetadataConfig,
    client: &Client,
) -> TmdbSearchResult {
    let mut params = vec![
        ("query", query.to_string()),
        ("include_adult", "false".to_string()),
    ];
    if let Some(year) = year {
        params.push((
            if kind == "tv" {
                "first_air_date_year"
            } else {
                "year"
            },
            year.to_string(),
        ));
    }
    let data = match tmdb_get(&format!("/search/{kind}"), &params, config, client) {
        Ok(data) => data,
        Err(error) => {
            let message = format!(
                "TMDB search failed: kind={kind}, query={query}, year={}: {}",
                year.map(|value| value.to_string()).unwrap_or_default(),
                error
            );
            return TmdbSearchResult {
                candidates: Vec::new(),
                log: serde_json::json!({
                    "kind": kind,
                    "query": query,
                    "year": year,
                    "count": 0,
                    "error": message,
                }),
                error: Some(message),
            };
        }
    };
    let candidates: Vec<serde_json::Value> = data
        .get("results")
        .and_then(serde_json::Value::as_array)
        .map(|items| {
            items
                .iter()
                .cloned()
                .map(|mut item| {
                    if let Some(object) = item.as_object_mut() {
                        object.insert(
                            "media_type".to_string(),
                            serde_json::Value::String(kind.to_string()),
                        );
                    }
                    item
                })
                .collect()
        })
        .unwrap_or_default();
    TmdbSearchResult {
        log: serde_json::json!({
            "kind": kind,
            "query": query,
            "year": year,
            "count": candidates.len(),
        }),
        candidates,
        error: None,
    }
}

fn tmdb_get(
    path: &str,
    params: &[(&str, String)],
    config: &MetadataConfig,
    client: &Client,
) -> Result<serde_json::Value, String> {
    let url = format!("https://api.themoviedb.org/3{path}");
    let mut request = client
        .get(url)
        .query(&[("language", &config.tmdb_language)]);
    for (key, value) in params {
        request = request.query(&[(*key, value)]);
    }
    if looks_like_bearer(&config.tmdb_api_key) {
        request = request.bearer_auth(&config.tmdb_api_key);
    } else {
        request = request.query(&[("api_key", &config.tmdb_api_key)]);
    }
    let response = request
        .send()
        .map_err(|error| format!("request error: {}", format_reqwest_error(&error)))?;
    let status = response.status();
    let text = response
        .text()
        .map_err(|error| format!("read response error: {}", format_reqwest_error(&error)))?;
    if !status.is_success() {
        return Err(format!("HTTP {status}: {}", truncate_text(&text, 300)));
    }
    serde_json::from_str::<serde_json::Value>(&text).map_err(|error| {
        format!(
            "invalid JSON response: {error}; body={}",
            truncate_text(&text, 300)
        )
    })
}

fn pick_tmdb_candidate(
    candidates: &[serde_json::Value],
    parsed: &ParsedMetadata,
) -> Option<serde_json::Value> {
    if candidates.is_empty() {
        return None;
    }
    candidates
        .iter()
        .cloned()
        .max_by_key(|candidate| tmdb_candidate_score(candidate, parsed, candidates.len()))
        .filter(|candidate| tmdb_candidate_score(candidate, parsed, candidates.len()) >= 30)
}

fn tmdb_candidate_score(
    candidate: &serde_json::Value,
    parsed: &ParsedMetadata,
    candidate_count: usize,
) -> i64 {
    let target_titles = expanded_match_terms([
        parsed.title.as_str(),
        parsed.chinese_title.as_str(),
        parsed.original_title.as_str(),
    ]);
    let candidate_norms = tmdb_candidate_title_norms(candidate);
    let mut score = 0_i64;
    for target in &target_titles {
        if candidate_norms.iter().any(|value| value == target) {
            score += 45;
        } else if candidate_norms
            .iter()
            .any(|value| !target.is_empty() && (value.contains(target) || target.contains(value)))
        {
            score += 20;
        }
    }
    let year = year_from_date(&first_text([
        candidate
            .get("release_date")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default(),
        candidate
            .get("first_air_date")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default(),
    ]));
    if parsed.year.is_some() && parsed.year == year {
        score += 25;
        if candidate_count == 1 {
            score += 20;
        }
    }
    let kind = candidate
        .get("media_type")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    if parsed.media_type == kind {
        score += 12;
    }
    score
}

fn expanded_match_terms<const N: usize>(values: [&str; N]) -> Vec<String> {
    let mut result = Vec::new();
    for value in values {
        add_match_term(&mut result, value);
        for part in split_mixed_title_terms(value) {
            add_match_term(&mut result, &part);
        }
    }
    result
}

fn add_match_term(result: &mut Vec<String>, value: &str) {
    let value = normalize_title(value);
    if value.len() >= 2 && !result.iter().any(|item| item == &value) {
        result.push(value);
    }
}

fn tmdb_candidate_title_norms(candidate: &serde_json::Value) -> Vec<String> {
    expanded_match_terms([
        candidate
            .get("title")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default(),
        candidate
            .get("name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default(),
        candidate
            .get("original_title")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default(),
        candidate
            .get("original_name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default(),
    ])
}

fn slim_tmdb_candidate(candidate: &serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "id": candidate.get("id").cloned().unwrap_or(serde_json::Value::Null),
        "media_type": candidate.get("media_type").cloned().unwrap_or(serde_json::Value::Null),
        "title": candidate.get("title").cloned().unwrap_or(serde_json::Value::Null),
        "name": candidate.get("name").cloned().unwrap_or(serde_json::Value::Null),
        "original_title": candidate.get("original_title").cloned().unwrap_or(serde_json::Value::Null),
        "original_name": candidate.get("original_name").cloned().unwrap_or(serde_json::Value::Null),
        "release_date": candidate.get("release_date").cloned().unwrap_or(serde_json::Value::Null),
        "first_air_date": candidate.get("first_air_date").cloned().unwrap_or(serde_json::Value::Null),
        "overview": candidate
            .get("overview")
            .and_then(serde_json::Value::as_str)
            .map(|value| truncate_text(value, 240))
            .unwrap_or_default(),
        "popularity": candidate.get("popularity").cloned().unwrap_or(serde_json::Value::Null),
        "vote_average": candidate.get("vote_average").cloned().unwrap_or(serde_json::Value::Null),
    })
}

impl RpmLimiter {
    fn new(rpm: u64) -> Self {
        Self {
            interval: Duration::from_secs_f64(60.0 / rpm.max(1) as f64),
            next_at: Mutex::new(Instant::now()),
        }
    }

    fn wait(&self) {
        let delay = {
            let mut next_at = self.next_at.lock().expect("rpm limiter lock poisoned");
            let now = Instant::now();
            let delay = next_at.saturating_duration_since(now);
            *next_at = (*next_at).max(now) + self.interval;
            delay
        };
        if !delay.is_zero() {
            thread::sleep(delay);
        }
    }
}

fn file_stem(name: &str) -> String {
    let file = file_name(name);
    file.rsplit_once('.')
        .map(|(stem, _)| stem)
        .unwrap_or(file.as_str())
        .to_string()
}

fn parent_dir_name(path: &str) -> String {
    let trimmed = path.trim_matches(['/', '\\']);
    trimmed
        .rsplit_once(|value| value == '/' || value == '\\')
        .map(|(parent, _)| file_name(parent))
        .unwrap_or_default()
}

fn path_title_candidates(video: &MetadataVideo) -> Vec<String> {
    let mut result = Vec::new();
    let series_title = series_title_from_path(&video.rel_path);
    if !series_title.is_empty() {
        result.push(series_title);
    }
    let parent = parent_dir_name(&video.rel_path);
    if !parent.is_empty() {
        result.push(parent);
    }
    for value in bracket_terms(&video.name) {
        result.push(value);
    }
    result
}

fn series_title_from_path(path: &str) -> String {
    let parts = path
        .split(['/', '\\'])
        .filter(|value| !value.trim().is_empty())
        .collect::<Vec<_>>();
    if parts.len() < 2 {
        return String::new();
    }
    for part in parts[..parts.len() - 1].iter().rev() {
        if !is_season_segment(part) {
            return normalize_query_text(part);
        }
    }
    String::new()
}

fn is_season_segment(value: &str) -> bool {
    Regex::new(r"(?i)^(season[\s._-]*\d{1,2}|s\d{1,2}|第?[零一二两三四五六七八九十\d]{1,3}[季部])$")
        .expect("valid season segment regex")
        .is_match(value.trim())
}

fn is_bare_episode_title(value: &str) -> bool {
    Regex::new(r"(?i)^(s\d{1,2}e\d{1,3}|e\d{1,3}|episode\s*\d{1,3}|season\s*\d{1,2})$")
        .expect("valid bare episode regex")
        .is_match(value.trim())
}

fn bracket_terms(value: &str) -> Vec<String> {
    Regex::new(r"[\[【（(]([^\]】）)]+)[\]】）)]")
        .expect("valid bracket term regex")
        .captures_iter(value)
        .filter_map(|caps| {
            caps.get(1)
                .map(|matched| normalize_query_text(matched.as_str()))
        })
        .filter(|value| !value.is_empty())
        .collect()
}

fn has_series_hint(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.contains("season")
        || lower.contains("series")
        || Regex::new(r"(?i)(^|[/\\\s._-])s\d{1,2}($|[/\\\s._-])")
            .expect("valid series regex")
            .is_match(path)
}

fn remove_noise(title: &str) -> String {
    const NOISE: &[&str] = &[
        "1080p", "2160p", "720p", "480p", "uhd", "hdr", "hdr10", "dv", "dolby", "bluray",
        "blu-ray", "bdrip", "webrip", "web-dl", "webdl", "hdtv", "x264", "x265", "h264", "h265",
        "hevc", "avc", "aac", "ddp", "dts", "truehd", "atmos", "proper", "repack",
    ];
    title
        .split_whitespace()
        .filter(|part| !NOISE.iter().any(|noise| part.eq_ignore_ascii_case(noise)))
        .collect::<Vec<_>>()
        .join(" ")
        .trim()
        .to_string()
}

fn split_mixed_title_terms(value: &str) -> Vec<String> {
    let mut terms = Vec::new();
    let mut current = String::new();
    let mut current_kind = 0_u8;
    for ch in value.chars() {
        let kind = if ('\u{4e00}'..='\u{9fff}').contains(&ch) {
            1
        } else if ch.is_ascii_alphanumeric() || ch == '\'' || ch == ' ' {
            2
        } else {
            0
        };
        if kind == 0 {
            if !current.trim().is_empty() {
                terms.push(normalize_query_text(&current));
            }
            current.clear();
            current_kind = 0;
            continue;
        }
        if current_kind != 0 && current_kind != kind && !current.trim().is_empty() {
            terms.push(normalize_query_text(&current));
            current.clear();
        }
        current_kind = kind;
        current.push(ch);
    }
    if !current.trim().is_empty() {
        terms.push(normalize_query_text(&current));
    }
    terms
        .into_iter()
        .filter(|term| term.len() >= 2 && !is_bare_episode_title(term))
        .collect()
}

fn contains_cjk(value: &str) -> bool {
    value
        .chars()
        .any(|ch| ('\u{4e00}'..='\u{9fff}').contains(&ch))
}

fn normalize_title(value: &str) -> String {
    value
        .chars()
        .filter(|ch| ch.is_alphanumeric() || contains_cjk(&ch.to_string()))
        .flat_map(char::to_lowercase)
        .collect()
}

fn truncate_text(value: &str, limit: usize) -> String {
    let mut output = value.chars().take(limit).collect::<String>();
    if value.chars().count() > limit {
        output.push_str("...");
    }
    output
}

fn format_reqwest_error(error: &reqwest::Error) -> String {
    let mut parts = vec![error.to_string()];
    let mut source = std::error::Error::source(error);
    while let Some(error) = source {
        parts.push(error.to_string());
        source = error.source();
    }
    parts.join(" | caused by: ")
}

fn tmdb_not_found_message(diagnostics: &serde_json::Value) -> String {
    let status = diagnostics
        .get("status")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("not_found");
    if status == "skipped" {
        return diagnostics
            .get("reason")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("TMDB lookup skipped")
            .to_string();
    }
    if let Some(error) = diagnostics
        .get("detail_error")
        .and_then(serde_json::Value::as_str)
    {
        return format!("TMDB detail request failed: {error}");
    }
    let candidate_count = diagnostics
        .get("candidate_count")
        .and_then(serde_json::Value::as_u64)
        .or_else(|| {
            diagnostics
                .pointer("/selection/llm_tool_call/candidate_count")
                .and_then(serde_json::Value::as_u64)
        })
        .or_else(|| {
            diagnostics
                .pointer("/selection/llm_tool_call/candidates")
                .and_then(serde_json::Value::as_array)
                .map(|items| items.len() as u64)
        })
        .or_else(|| {
            diagnostics
                .pointer("/selection/fallback/candidate_count")
                .and_then(serde_json::Value::as_u64)
        })
        .or_else(|| {
            diagnostics
                .pointer("/selection/fallback/candidates")
                .and_then(serde_json::Value::as_array)
                .map(|items| items.len() as u64)
        })
        .unwrap_or(0);
    let llm_error = first_text([
        diagnostics
            .pointer("/selection/llm_tool_call/error")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default(),
        diagnostics
            .pointer("/selection/llm/error")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default(),
    ]);
    let fallback_reason = diagnostics
        .pointer("/selection/fallback/reason")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let first_error = diagnostics
        .get("errors")
        .and_then(serde_json::Value::as_array)
        .and_then(|items| items.first())
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let tool_first_error = diagnostics
        .pointer("/selection/llm_tool_call/errors")
        .and_then(serde_json::Value::as_array)
        .and_then(|items| items.first())
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    if candidate_count == 0 {
        return first_text([
            first_error,
            tool_first_error,
            "TMDB returned no candidates for generated queries",
        ]);
    }
    first_text([
        llm_error.as_str(),
        fallback_reason,
        "TMDB candidates found but none accepted",
    ])
}

fn year_from_date(value: &str) -> Option<i64> {
    value.get(0..4)?.parse::<i64>().ok()
}

fn json_string(value: &serde_json::Value, key: &str) -> String {
    value
        .get(key)
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn looks_like_bearer(value: &str) -> bool {
    let value = value.trim();
    value.starts_with("eyJ") || (value.len() > 80 && value.matches('.').count() >= 2)
}

fn video_for_playback(conn: &Connection, id: i64) -> Result<PlaybackVideo, String> {
    conn.query_row(
        r#"
        SELECT id, remote_path, rel_path, name, parsed_title, display_title, chinese_title,
               original_title, last_position, last_duration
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
                remote_path: row.get("remote_path")?,
                rel_path: row.get("rel_path")?,
                last_position: row.get("last_position")?,
                last_duration: row.get("last_duration")?,
            })
        },
    )
    .map_err(|error| match error {
        rusqlite::Error::QueryReturnedNoRows => "video was not found".to_string(),
        other => other.to_string(),
    })
}

fn set_current_playback_video_id(id: Option<i64>) {
    if let Ok(mut guard) = CURRENT_PLAYBACK_VIDEO_ID
        .get_or_init(|| Mutex::new(None))
        .lock()
    {
        *guard = id;
    }
    if let Ok(mut guard) = LAST_HISTORY_SAVE.get_or_init(|| Mutex::new(None)).lock() {
        *guard = None;
    }
}

fn current_playback_video_id() -> Option<i64> {
    CURRENT_PLAYBACK_VIDEO_ID
        .get_or_init(|| Mutex::new(None))
        .lock()
        .ok()
        .and_then(|guard| *guard)
}

fn save_current_playback_history(force: bool) -> Result<(), String> {
    let state = {
        let mut guard = MPV_PLAYER
            .get_or_init(|| Mutex::new(None))
            .lock()
            .map_err(|_| "mpv player lock was poisoned".to_string())?;
        let Some(player) = guard.as_mut() else {
            return Ok(());
        };
        player.state()?
    };
    save_playback_history_from_state(&state, force)
}

fn save_playback_history_from_state(state: &PlayerState, force: bool) -> Result<(), String> {
    if !state.active || !should_save_playback_history(force) {
        return Ok(());
    }
    let Some(video_id) = current_playback_video_id() else {
        return Ok(());
    };
    let conn = open_database()?;
    update_video_playback_history(&conn, video_id, state.position, state.duration)
}

fn should_save_playback_history(force: bool) -> bool {
    if force {
        return true;
    }
    let now = Instant::now();
    LAST_HISTORY_SAVE
        .get_or_init(|| Mutex::new(None))
        .lock()
        .map(|mut last| {
            if last.is_some_and(|last| now.duration_since(last) < Duration::from_secs(5)) {
                false
            } else {
                *last = Some(now);
                true
            }
        })
        .unwrap_or(true)
}

fn mark_video_play_started(conn: &Connection, id: i64) -> Result<(), String> {
    conn.execute(
        "UPDATE videos SET last_played_at = ?, play_count = play_count + 1 WHERE id = ?",
        (scan_marker(), id),
    )
    .map_err(|error| error.to_string())?;
    Ok(())
}

fn update_video_playback_history(
    conn: &Connection,
    id: i64,
    position: f64,
    duration: f64,
) -> Result<(), String> {
    let duration = finite_nonnegative(duration);
    let mut position = finite_nonnegative(position);
    if duration > 0.0 {
        position = position.min(duration);
    }
    conn.execute(
        r#"
        UPDATE videos SET
            last_position = ?,
            last_duration = ?,
            last_played_at = ?
        WHERE id = ?
        "#,
        rusqlite::params![position, duration, scan_marker(), id],
    )
    .map_err(|error| error.to_string())?;
    Ok(())
}

fn finite_nonnegative(value: f64) -> f64 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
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

    Probe {
        ok: true,
        label: "libmpv".to_string(),
        path: Some(display_path(&path)),
        detail: "found; initialization is deferred until playback".to_string(),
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
    old_wndproc: isize,
}

#[cfg(windows)]
impl Drop for PlaybackSurface {
    fn drop(&mut self) {
        unsafe {
            if self.old_wndproc != 0 {
                let _ = SetWindowLongPtrW(
                    HWND(self.hwnd as *mut c_void),
                    GWLP_WNDPROC,
                    self.old_wndproc,
                );
                SURFACE_OLD_WNDPROC.store(0, Ordering::SeqCst);
            }
            let _ = DestroyWindow(HWND(self.hwnd as *mut c_void));
        }
    }
}

#[cfg(windows)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum SurfaceArrowKey {
    Left,
    Right,
}

#[cfg(windows)]
impl SurfaceArrowKey {
    fn from_vk(key: u16) -> Option<Self> {
        match key {
            VK_LEFT_CODE => Some(Self::Left),
            VK_RIGHT_CODE => Some(Self::Right),
            _ => None,
        }
    }

    fn seek_seconds(self) -> f64 {
        match self {
            Self::Left => -5.0,
            Self::Right => 5.0,
        }
    }

    fn hold_speed(self) -> f64 {
        match self {
            Self::Left => 0.5,
            Self::Right => 2.0,
        }
    }
}

#[cfg(windows)]
#[derive(Clone, Copy)]
struct SurfaceArrowHold {
    key: SurfaceArrowKey,
    speed_active: bool,
}

#[cfg(windows)]
#[derive(Default)]
struct SurfaceInputState {
    right_hold_started: Option<Instant>,
    left_hold_active: bool,
    last_left_click: Option<Instant>,
    last_pointer_move_emitted: Option<Instant>,
    arrow_hold: Option<SurfaceArrowHold>,
}

#[cfg(windows)]
const SURFACE_SPEED_TIMER: usize = 1;
#[cfg(windows)]
const SURFACE_REWIND_TIMER: usize = 2;
#[cfg(windows)]
const SURFACE_ARROW_HOLD_TIMER: usize = 3;
#[cfg(windows)]
const VK_ESCAPE_CODE: u16 = 0x1b;
#[cfg(windows)]
const VK_SPACE_CODE: u16 = 0x20;
#[cfg(windows)]
const VK_LEFT_CODE: u16 = 0x25;
#[cfg(windows)]
const VK_RIGHT_CODE: u16 = 0x27;
#[cfg(windows)]
const SURFACE_ARROW_HOLD_MS: u32 = 280;

#[cfg(windows)]
fn set_playback_surface(parent: isize, bounds: PlayerSurfaceBounds) -> Result<(), String> {
    let mut guard = PLAYBACK_SURFACE
        .get_or_init(|| Mutex::new(None))
        .lock()
        .map_err(|_| "playback surface lock was poisoned".to_string())?;

    if !bounds.visible || bounds.width < 2.0 || bounds.height < 2.0 {
        if let Some(surface) = guard.as_ref() {
            move_playback_surface(surface.hwnd, bounds)?;
        }
        return Ok(());
    }

    let recreate = guard
        .as_ref()
        .map(|surface| surface.parent != parent)
        .unwrap_or(true);
    if recreate {
        *guard = None;
        let hwnd = create_playback_surface(parent)?;
        let old_wndproc = install_surface_wndproc(hwnd);
        SURFACE_OLD_WNDPROC.store(old_wndproc, Ordering::SeqCst);
        *guard = Some(PlaybackSurface {
            hwnd,
            parent,
            old_wndproc,
        });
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
            WS_CHILD | WS_CLIPSIBLINGS | WS_CLIPCHILDREN,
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
fn install_surface_wndproc(hwnd: isize) -> isize {
    unsafe {
        SetWindowLongPtrW(
            HWND(hwnd as *mut c_void),
            GWLP_WNDPROC,
            surface_wndproc as *const () as isize,
        )
    }
}

#[cfg(windows)]
fn app_webview_window() -> Result<tauri::WebviewWindow, String> {
    APP_WEBVIEW_WINDOW
        .get_or_init(|| Mutex::new(None))
        .lock()
        .map_err(|_| "app window lock was poisoned".to_string())?
        .clone()
        .ok_or_else(|| "app window was not captured".to_string())
}

#[cfg(windows)]
fn set_app_window_fullscreen(fullscreen: bool) -> Result<(), String> {
    let window = app_webview_window()?;
    window
        .set_fullscreen(fullscreen)
        .map_err(|error| error.to_string())?;
    let _ = window.emit("player-native-fullscreen-changed", fullscreen);
    Ok(())
}

#[cfg(windows)]
fn emit_surface_pointer_move() {
    let now = Instant::now();
    let should_emit = SURFACE_INPUT
        .get_or_init(|| Mutex::new(SurfaceInputState::default()))
        .lock()
        .map(|mut state| {
            if state
                .last_pointer_move_emitted
                .is_some_and(|last| now.duration_since(last) < Duration::from_millis(120))
            {
                false
            } else {
                state.last_pointer_move_emitted = Some(now);
                true
            }
        })
        .unwrap_or(false);

    if should_emit {
        if let Ok(window) = app_webview_window() {
            let _ = window.emit("player-surface-pointer-move", ());
        }
    }
}

#[cfg(windows)]
fn surface_keydown_is_repeat(lparam: LPARAM) -> bool {
    ((lparam.0 as usize) & (1usize << 30)) != 0
}

#[cfg(windows)]
fn start_surface_arrow_hold(hwnd: HWND, key: SurfaceArrowKey) {
    let mut restore_speed = false;
    let mut start_timer = false;
    if let Ok(mut state) = SURFACE_INPUT
        .get_or_init(|| Mutex::new(SurfaceInputState::default()))
        .lock()
    {
        if state.arrow_hold.is_some_and(|hold| hold.key == key) {
            return;
        }
        restore_speed = state.arrow_hold.is_some_and(|hold| hold.speed_active);
        state.arrow_hold = Some(SurfaceArrowHold {
            key,
            speed_active: false,
        });
        start_timer = true;
    }
    if restore_speed {
        let _ = set_current_player_speed(1.0);
    }
    if start_timer {
        unsafe {
            let _ = SetTimer(
                Some(hwnd),
                SURFACE_ARROW_HOLD_TIMER,
                SURFACE_ARROW_HOLD_MS,
                None,
            );
        }
    }
}

#[cfg(windows)]
fn activate_surface_arrow_hold(hwnd: HWND) {
    unsafe {
        let _ = KillTimer(Some(hwnd), SURFACE_ARROW_HOLD_TIMER);
    }
    let speed = SURFACE_INPUT
        .get_or_init(|| Mutex::new(SurfaceInputState::default()))
        .lock()
        .ok()
        .and_then(|mut state| {
            let hold = state.arrow_hold.as_mut()?;
            if hold.speed_active {
                None
            } else {
                hold.speed_active = true;
                Some(hold.key.hold_speed())
            }
        });
    if let Some(speed) = speed {
        let _ = set_current_player_speed(speed);
    }
}

#[cfg(windows)]
fn stop_surface_arrow_hold(hwnd: HWND, key: SurfaceArrowKey) {
    let hold = SURFACE_INPUT
        .get_or_init(|| Mutex::new(SurfaceInputState::default()))
        .lock()
        .ok()
        .and_then(|mut state| {
            if state.arrow_hold.is_some_and(|hold| hold.key == key) {
                state.arrow_hold.take()
            } else {
                None
            }
        });
    if let Some(hold) = hold {
        unsafe {
            let _ = KillTimer(Some(hwnd), SURFACE_ARROW_HOLD_TIMER);
        }
        if hold.speed_active {
            let _ = set_current_player_speed(1.0);
        } else {
            let _ = seek_current_player(hold.key.seek_seconds());
        }
    }
}

#[cfg(windows)]
unsafe extern "system" fn surface_wndproc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_MOUSEMOVE => {
            emit_surface_pointer_move();
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let key = wparam.0 as u16;
            if let Some(arrow_key) = SurfaceArrowKey::from_vk(key) {
                if !surface_keydown_is_repeat(lparam) {
                    start_surface_arrow_hold(hwnd, arrow_key);
                }
                return LRESULT(0);
            }
            if key == VK_ESCAPE_CODE {
                if app_webview_window()
                    .and_then(|window| window.is_fullscreen().map_err(|error| error.to_string()))
                    .unwrap_or(false)
                {
                    let _ = set_app_window_fullscreen(false);
                }
                return LRESULT(0);
            }
            if key == VK_SPACE_CODE {
                let _ = toggle_current_player_pause();
                return LRESULT(0);
            }
        }
        WM_KEYUP | WM_SYSKEYUP => {
            if let Some(arrow_key) = SurfaceArrowKey::from_vk(wparam.0 as u16) {
                stop_surface_arrow_hold(hwnd, arrow_key);
                return LRESULT(0);
            }
        }
        WM_RBUTTONDOWN => {
            if let Ok(mut state) = SURFACE_INPUT
                .get_or_init(|| Mutex::new(SurfaceInputState::default()))
                .lock()
            {
                state.right_hold_started = Some(Instant::now());
            }
            let _ = SetTimer(Some(hwnd), SURFACE_SPEED_TIMER, 40, None);
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            let _ = KillTimer(Some(hwnd), SURFACE_SPEED_TIMER);
            if let Ok(mut state) = SURFACE_INPUT
                .get_or_init(|| Mutex::new(SurfaceInputState::default()))
                .lock()
            {
                state.right_hold_started = None;
            }
            let _ = set_current_player_speed(1.0);
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            let now = Instant::now();
            let double_click = SURFACE_INPUT
                .get_or_init(|| Mutex::new(SurfaceInputState::default()))
                .lock()
                .ok()
                .and_then(|mut state| {
                    let double_click = state
                        .last_left_click
                        .is_some_and(|last| now.duration_since(last) <= Duration::from_millis(360));
                    state.last_left_click = Some(now);
                    state.left_hold_active = !double_click;
                    Some(double_click)
                })
                .unwrap_or(false);
            if double_click {
                let _ = KillTimer(Some(hwnd), SURFACE_REWIND_TIMER);
                let _ = toggle_app_window_fullscreen();
                return LRESULT(0);
            }
            let _ = SetTimer(Some(hwnd), SURFACE_REWIND_TIMER, 250, None);
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let _ = KillTimer(Some(hwnd), SURFACE_REWIND_TIMER);
            if let Ok(mut state) = SURFACE_INPUT
                .get_or_init(|| Mutex::new(SurfaceInputState::default()))
                .lock()
            {
                state.left_hold_active = false;
            }
            return LRESULT(0);
        }
        WM_TIMER => {
            if wparam.0 == SURFACE_SPEED_TIMER {
                let speed = SURFACE_INPUT
                    .get_or_init(|| Mutex::new(SurfaceInputState::default()))
                    .lock()
                    .ok()
                    .and_then(|state| state.right_hold_started)
                    .map(|started| {
                        let elapsed = started.elapsed().as_secs_f64();
                        (1.0 + (elapsed / 1.8) * 2.0).clamp(1.0, 3.0)
                    })
                    .unwrap_or(1.0);
                let _ = set_current_player_speed(speed);
                return LRESULT(0);
            }
            if wparam.0 == SURFACE_ARROW_HOLD_TIMER {
                activate_surface_arrow_hold(hwnd);
                return LRESULT(0);
            }
            if wparam.0 == SURFACE_REWIND_TIMER {
                let active = SURFACE_INPUT
                    .get_or_init(|| Mutex::new(SurfaceInputState::default()))
                    .lock()
                    .map(|state| state.left_hold_active)
                    .unwrap_or(false);
                if active {
                    let _ = seek_current_player(-1.0);
                }
                return LRESULT(0);
            }
        }
        WM_CONTEXTMENU => return LRESULT(0),
        WM_LBUTTONDBLCLK => return LRESULT(0),
        _ => {}
    }

    call_old_surface_wndproc(hwnd, message, wparam, lparam)
}

#[cfg(windows)]
fn call_old_surface_wndproc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let old = SURFACE_OLD_WNDPROC.load(Ordering::SeqCst);
    if old == 0 {
        unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
    } else {
        let proc: WNDPROC = unsafe { std::mem::transmute(old) };
        unsafe { CallWindowProcW(proc, hwnd, message, wparam, lparam) }
    }
}

#[cfg(windows)]
fn toggle_app_window_fullscreen() -> Result<(), String> {
    let window = app_webview_window()?;
    let fullscreen = window.is_fullscreen().map_err(|error| error.to_string())?;
    set_app_window_fullscreen(!fullscreen)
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
        SetWindowPos(
            hwnd,
            Some(HWND_TOP),
            x,
            y,
            width,
            height,
            SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_NOCOPYBITS | SWP_SHOWWINDOW,
        )
        .map_err(|error| error.to_string())?;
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
    with_loaded_mpv_player(|player| player.load_url(url))
}

fn prepare_mpv_player() -> Result<(), String> {
    with_loaded_mpv_player(|_| Ok(()))
}

fn with_loaded_mpv_player<F>(action: F) -> Result<(), String>
where
    F: FnOnce(&mut MpvPlayer) -> Result<(), String>,
{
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
    let player = guard
        .as_mut()
        .ok_or_else(|| "mpv player failed to initialize".to_string())?;
    action(player)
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

fn seek_current_player(seconds: f64) -> Result<(), String> {
    let seconds = format!("{seconds:.3}");
    with_current_mpv_player(|player| {
        player.run_command(&["seek", seconds.as_str(), "relative+exact"])
    })
}

fn set_current_player_speed(speed: f64) -> Result<(), String> {
    let speed = speed.clamp(0.1, 3.0);
    let speed = format!("{speed:.3}");
    with_current_mpv_player(|player| player.run_command(&["set", "speed", speed.as_str()]))
}

fn toggle_current_player_pause() -> Result<(), String> {
    with_current_mpv_player(|player| {
        let paused = player.property_bool("pause").unwrap_or(false);
        player.run_command(&["set", "pause", if paused { "no" } else { "yes" }])
    })
}

impl PlayerState {
    fn inactive() -> Self {
        Self {
            active: false,
            position: 0.0,
            duration: 0.0,
            percent: 0.0,
            paused: false,
            volume: 100.0,
            audio_track_id: "auto".to_string(),
            subtitle_track_id: "no".to_string(),
            audio_tracks: Vec::new(),
            subtitle_tracks: Vec::new(),
            rclone_active: false,
            rclone_remote_path: String::new(),
            rclone_speed_bps: 0.0,
            rclone_average_bps: 0.0,
            rclone_bytes: 0,
        }
    }
}

struct MpvPlayer {
    path: PathBuf,
    wid: isize,
    _library: Library,
    handle: *mut c_void,
    command: MpvCommand,
    get_property_string: MpvGetPropertyString,
    free: MpvFree,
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
            let get_property_string = *library
                .get::<MpvGetPropertyString>(b"mpv_get_property_string\0")
                .map_err(|error| error.to_string())?;
            let free = *library
                .get::<MpvFree>(b"mpv_free\0")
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
                ("keepaspect", "yes"),
                ("video-unscaled", "no"),
                ("panscan", "0"),
                ("sub-auto", "fuzzy"),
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
                get_property_string,
                free,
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

    fn state(&mut self) -> Result<PlayerState, String> {
        let position = self.property_f64("time-pos").unwrap_or(0.0).max(0.0);
        let duration = self.property_f64("duration").unwrap_or(0.0).max(0.0);
        let percent = if duration > 0.0 {
            (position / duration * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        };
        let paused = self.property_bool("pause").unwrap_or(false);
        let volume = self.property_f64("volume").unwrap_or(100.0);
        let audio_track_id = self
            .property_string("aid")?
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| "auto".to_string());
        let subtitle_track_id = self
            .property_string("sid")?
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| "no".to_string());
        let tracks = self.tracks()?;
        let audio_tracks = tracks
            .iter()
            .filter(|track| track.kind == "audio")
            .cloned()
            .collect();
        let subtitle_tracks = tracks
            .into_iter()
            .filter(|track| track.kind == "sub")
            .collect();
        Ok(PlayerState {
            active: true,
            position,
            duration,
            percent,
            paused,
            volume,
            audio_track_id,
            subtitle_track_id,
            audio_tracks,
            subtitle_tracks,
            rclone_active: false,
            rclone_remote_path: String::new(),
            rclone_speed_bps: 0.0,
            rclone_average_bps: 0.0,
            rclone_bytes: 0,
        })
    }

    fn tracks(&self) -> Result<Vec<PlayerTrack>, String> {
        let count = self
            .property_string("track-list/count")?
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(0);
        let mut tracks = Vec::new();
        for index in 0..count {
            let kind = self
                .property_string(&format!("track-list/{index}/type"))?
                .unwrap_or_default();
            if kind != "audio" && kind != "sub" {
                continue;
            }
            let id = self
                .property_string(&format!("track-list/{index}/id"))?
                .unwrap_or_default();
            if id.is_empty() {
                continue;
            }
            let lang = self
                .property_string(&format!("track-list/{index}/lang"))?
                .unwrap_or_default();
            let title = self
                .property_string(&format!("track-list/{index}/title"))?
                .unwrap_or_default();
            let codec = self
                .property_string(&format!("track-list/{index}/codec"))?
                .unwrap_or_default();
            let external = self
                .property_bool(&format!("track-list/{index}/external"))
                .unwrap_or(false);
            let selected = self
                .property_bool(&format!("track-list/{index}/selected"))
                .unwrap_or(false);
            tracks.push(PlayerTrack {
                id,
                kind,
                label: track_label(index, &lang, &title, &codec, external),
                lang,
                title,
                codec,
                selected,
                external,
            });
        }
        Ok(tracks)
    }

    fn property_f64(&self, name: &str) -> Option<f64> {
        self.property_string(name)
            .ok()
            .flatten()
            .and_then(|value| value.parse::<f64>().ok())
            .filter(|value| value.is_finite())
    }

    fn property_bool(&self, name: &str) -> Option<bool> {
        self.property_string(name)
            .ok()
            .flatten()
            .map(|value| matches!(value.as_str(), "yes" | "true" | "1"))
    }

    fn property_string(&self, name: &str) -> Result<Option<String>, String> {
        let name = CString::new(name).map_err(|error| error.to_string())?;
        let value = unsafe { (self.get_property_string)(self.handle, name.as_ptr()) };
        if value.is_null() {
            return Ok(None);
        }
        let text = unsafe { CStr::from_ptr(value).to_string_lossy().into_owned() };
        unsafe {
            (self.free)(value as *mut c_void);
        }
        Ok(Some(text))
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

    Probe {
        ok: true,
        label: "rclone bridge".to_string(),
        path: Some(display_path(&path)),
        detail: "found; loading is deferred until scan or playback".to_string(),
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
    cache_dir: *const c_char,
    cache_max_size: *const c_char,
    cache_max_age: *const c_char,
) -> Result<String, String> {
    with_rclone_bridge(bridge_path, |bridge| unsafe {
        bridge.call_start_stream_server(
            config_path,
            remote_path,
            cache_dir,
            cache_max_size,
            cache_max_age,
        )
    })
}

fn start_rclone_list_task(
    bridge_path: &Path,
    config_path: *const c_char,
    remote_path: *const c_char,
    limit: i32,
) -> Result<String, String> {
    let raw = with_rclone_bridge(bridge_path, |bridge| unsafe {
        bridge.call_start_list_task(config_path, remote_path, limit)
    })?;
    let value: serde_json::Value = serde_json::from_str(&raw).map_err(|error| error.to_string())?;
    if let Some(error) = value.get("error").and_then(serde_json::Value::as_str) {
        return Err(error.to_string());
    }
    let response: RcloneListTaskStartResponse =
        serde_json::from_value(value).map_err(|error| error.to_string())?;
    if response.task_id.trim().is_empty() {
        Err("rclone list task did not return a task id".to_string())
    } else {
        Ok(response.task_id)
    }
}

fn rclone_list_task_progress(task_id: &str) -> Result<RcloneListTaskProgressResponse, String> {
    let bridge_path = find_rclone_bridge(&project_dir()).ok_or_else(|| {
        "rclone_bridge.dll was not found. Run scripts/build-rclone-bridge.ps1.".to_string()
    })?;
    let raw = with_rclone_bridge(&bridge_path, |bridge| unsafe {
        bridge.call_list_task_progress(task_id)
    })?;
    let value: serde_json::Value = serde_json::from_str(&raw).map_err(|error| error.to_string())?;
    if let Some(error) = value.get("error").and_then(serde_json::Value::as_str) {
        return Err(error.to_string());
    }
    serde_json::from_value(value).map_err(|error| error.to_string())
}

fn rclone_list_task_result(task_id: &str) -> Result<String, String> {
    let bridge_path = find_rclone_bridge(&project_dir()).ok_or_else(|| {
        "rclone_bridge.dll was not found. Run scripts/build-rclone-bridge.ps1.".to_string()
    })?;
    with_rclone_bridge(&bridge_path, |bridge| unsafe {
        bridge.call_list_task_result(task_id)
    })
}

fn cancel_rclone_list_task(task_id: &str) -> Result<(), String> {
    let bridge_path = find_rclone_bridge(&project_dir()).ok_or_else(|| {
        "rclone_bridge.dll was not found. Run scripts/build-rclone-bridge.ps1.".to_string()
    })?;
    let raw = with_rclone_bridge(&bridge_path, |bridge| unsafe {
        bridge.call_cancel_list_task(task_id)
    })?;
    let value: serde_json::Value = serde_json::from_str(&raw).map_err(|error| error.to_string())?;
    if let Some(error) = value.get("error").and_then(serde_json::Value::as_str) {
        return Err(error.to_string());
    }
    Ok(())
}

fn call_rclone_reset(bridge_path: &Path) -> Result<String, String> {
    with_rclone_bridge(bridge_path, |bridge| unsafe { bridge.call_reset() })
}

fn call_rclone_transfer_stats(bridge_path: &Path) -> Result<String, String> {
    with_rclone_bridge(bridge_path, |bridge| unsafe {
        bridge.call_transfer_stats()
    })
}

fn apply_rclone_transfer_stats(state: &mut PlayerState) {
    let Ok(stats) = current_rclone_transfer_stats() else {
        return;
    };
    state.rclone_active = stats.active;
    state.rclone_remote_path = stats.remote_path;
    state.rclone_speed_bps = stats.speed_bps.max(0.0);
    state.rclone_average_bps = stats.average_bps.max(0.0);
    state.rclone_bytes = stats.bytes.max(0);
}

fn current_rclone_transfer_stats() -> Result<RcloneTransferStats, String> {
    let bridge_path = find_rclone_bridge(&project_dir()).ok_or_else(|| {
        "rclone_bridge.dll was not found. Run scripts/build-rclone-bridge.ps1.".to_string()
    })?;
    let raw = call_rclone_transfer_stats(&bridge_path)?;
    let value: serde_json::Value = serde_json::from_str(&raw).map_err(|error| error.to_string())?;
    if let Some(error) = value.get("error").and_then(serde_json::Value::as_str) {
        return Err(error.to_string());
    }
    serde_json::from_value(value).map_err(|error| error.to_string())
}

fn reset_external_network_runtime() -> Result<(), String> {
    reset_rclone_bridge_runtime()
}

fn reset_rclone_bridge_runtime() -> Result<(), String> {
    let bridge_path = find_rclone_bridge(&project_dir()).ok_or_else(|| {
        "rclone_bridge.dll was not found. Run scripts/build-rclone-bridge.ps1.".to_string()
    })?;
    let raw = call_rclone_reset(&bridge_path)?;
    let value: serde_json::Value = serde_json::from_str(&raw).map_err(|error| error.to_string())?;
    if let Some(error) = value.get("error").and_then(serde_json::Value::as_str) {
        return Err(error.to_string());
    }
    Ok(())
}

struct RcloneBridgeRuntime {
    path: PathBuf,
    _library: Library,
    list_json: BridgeListJson,
    start_list_task: BridgeStartListTaskJson,
    list_task_progress: BridgeListTaskProgressJson,
    list_task_result: BridgeListTaskResultJson,
    cancel_list_task: BridgeCancelListTaskJson,
    start_stream_server: BridgeStartStreamServer,
    reset_json: BridgeResetJson,
    transfer_stats_json: BridgeTransferStatsJson,
    free_string: BridgeFreeString,
}

unsafe impl Send for RcloneBridgeRuntime {}

impl RcloneBridgeRuntime {
    unsafe fn load(path: PathBuf) -> Result<Self, String> {
        let library = Library::new(&path).map_err(|error| error.to_string())?;
        let list_json = *library
            .get::<BridgeListJson>(b"MiraiRcloneListJson\0")
            .map_err(|error| error.to_string())?;
        let start_list_task = *library
            .get::<BridgeStartListTaskJson>(b"MiraiRcloneStartListTaskJson\0")
            .map_err(|error| error.to_string())?;
        let list_task_progress = *library
            .get::<BridgeListTaskProgressJson>(b"MiraiRcloneListTaskProgressJson\0")
            .map_err(|error| error.to_string())?;
        let list_task_result = *library
            .get::<BridgeListTaskResultJson>(b"MiraiRcloneListTaskResultJson\0")
            .map_err(|error| error.to_string())?;
        let cancel_list_task = *library
            .get::<BridgeCancelListTaskJson>(b"MiraiRcloneCancelListTaskJson\0")
            .map_err(|error| error.to_string())?;
        let start_stream_server = *library
            .get::<BridgeStartStreamServer>(b"MiraiRcloneStartStreamServerJson\0")
            .map_err(|error| error.to_string())?;
        let reset_json = *library
            .get::<BridgeResetJson>(b"MiraiRcloneResetJson\0")
            .map_err(|error| error.to_string())?;
        let transfer_stats_json = *library
            .get::<BridgeTransferStatsJson>(b"MiraiRcloneTransferStatsJson\0")
            .map_err(|error| error.to_string())?;
        let free_string = *library
            .get::<BridgeFreeString>(b"MiraiRcloneBridgeFreeString\0")
            .map_err(|error| error.to_string())?;
        Ok(Self {
            path,
            _library: library,
            list_json,
            start_list_task,
            list_task_progress,
            list_task_result,
            cancel_list_task,
            start_stream_server,
            reset_json,
            transfer_stats_json,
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

    unsafe fn call_start_list_task(
        &self,
        config_path: *const c_char,
        remote_path: *const c_char,
        limit: i32,
    ) -> Result<String, String> {
        self.call_string((self.start_list_task)(
            config_path,
            remote_path,
            limit as c_int,
        ))
    }

    unsafe fn call_list_task_progress(&self, task_id: &str) -> Result<String, String> {
        let task_id = CString::new(task_id).map_err(|error| error.to_string())?;
        self.call_string((self.list_task_progress)(task_id.as_ptr()))
    }

    unsafe fn call_list_task_result(&self, task_id: &str) -> Result<String, String> {
        let task_id = CString::new(task_id).map_err(|error| error.to_string())?;
        self.call_string((self.list_task_result)(task_id.as_ptr()))
    }

    unsafe fn call_cancel_list_task(&self, task_id: &str) -> Result<String, String> {
        let task_id = CString::new(task_id).map_err(|error| error.to_string())?;
        self.call_string((self.cancel_list_task)(task_id.as_ptr()))
    }

    unsafe fn call_start_stream_server(
        &self,
        config_path: *const c_char,
        remote_path: *const c_char,
        cache_dir: *const c_char,
        cache_max_size: *const c_char,
        cache_max_age: *const c_char,
    ) -> Result<String, String> {
        self.call_string((self.start_stream_server)(
            config_path,
            remote_path,
            cache_dir,
            cache_max_size,
            cache_max_age,
        ))
    }

    unsafe fn call_reset(&self) -> Result<String, String> {
        self.call_string((self.reset_json)())
    }

    unsafe fn call_transfer_stats(&self) -> Result<String, String> {
        self.call_string((self.transfer_stats_json)())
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

fn probe_command(name: &str) -> Probe {
    let path = find_command_path(name);
    if let Some(path) = path {
        Probe {
            ok: true,
            label: name.to_string(),
            path: Some(display_path(&path)),
            detail: "found; not launched during startup".to_string(),
        }
    } else {
        Probe {
            ok: false,
            label: name.to_string(),
            path: None,
            detail: "not found in PATH".to_string(),
        }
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

fn first_text<const N: usize>(values: [&str; N]) -> String {
    values
        .into_iter()
        .map(str::trim)
        .find(|value| !value.is_empty())
        .unwrap_or("")
        .to_string()
}

fn clean_track_selector(value: &str) -> Result<String, String> {
    let value = value.trim();
    if value.is_empty() {
        return Err("track id is required".to_string());
    }
    CString::new(value).map_err(|error| error.to_string())?;
    Ok(value.to_string())
}

fn track_label(index: usize, lang: &str, title: &str, codec: &str, external: bool) -> String {
    let mut parts = Vec::new();
    if !lang.trim().is_empty() {
        parts.push(lang.trim().to_string());
    }
    if !title.trim().is_empty() {
        parts.push(title.trim().to_string());
    }
    if !codec.trim().is_empty() {
        parts.push(codec.trim().to_string());
    }
    if external {
        parts.push("external".to_string());
    }
    if parts.is_empty() {
        format!("Track {}", index + 1)
    } else {
        format!("Track {} - {}", index + 1, parts.join(" / "))
    }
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

fn runtime_data_dir() -> PathBuf {
    project_dir().join("data")
}

fn runtime_dir(name: &str) -> PathBuf {
    runtime_data_dir().join(name)
}

fn prepare_runtime_dirs() -> Result<(), String> {
    let data_dir = runtime_data_dir();
    for dir in [
        data_dir,
        runtime_dir("logs"),
        runtime_dir("temp"),
        runtime_dir("webview"),
        runtime_dir("vfs-cache"),
    ] {
        fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    }
    let temp_dir = runtime_dir("temp");
    env::set_var("TMP", &temp_dir);
    env::set_var("TEMP", &temp_dir);
    env::set_var("TMPDIR", &temp_dir);
    Ok(())
}

fn database_path() -> PathBuf {
    runtime_data_dir().join("miraicinema.db")
}

fn display_path(path: &Path) -> String {
    path.display().to_string()
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    prepare_runtime_dirs().expect("failed to prepare runtime directories");
    apply_saved_external_proxy_settings();
    let log_dir = runtime_dir("logs");
    let webview_dir = runtime_dir("webview");

    tauri::Builder::default()
        .plugin(
            tauri_plugin_log::Builder::new()
                .clear_targets()
                .target(Target::new(TargetKind::Folder {
                    path: log_dir,
                    file_name: Some("miraicinema".to_string()),
                }))
                .build(),
        )
        .setup(move |app| {
            let window_config = app.config().app.windows.first().ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::NotFound, "main window config missing")
            })?;
            let window = tauri::WebviewWindowBuilder::from_config(app, window_config)?
                .data_directory(webview_dir.clone())
                .build()?;
            #[cfg(windows)]
            {
                if let Ok(mut guard) = APP_WEBVIEW_WINDOW.get_or_init(|| Mutex::new(None)).lock() {
                    *guard = Some(window);
                }
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            desktop_status,
            get_settings,
            save_settings,
            reload_proxy,
            list_videos,
            scan_videos,
            start_scan_videos,
            start_metadata_refresh,
            scan_job_status,
            cancel_scan_job,
            rclone_list,
            play_video,
            prepare_playback,
            player_pause,
            player_seek,
            player_seek_to,
            player_set_volume,
            player_set_speed,
            player_select_audio,
            player_select_subtitle,
            player_load_subtitle,
            player_state,
            toggle_window_fullscreen,
            player_stop,
            player_set_fullscreen,
            pointer_position,
            set_player_surface
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
