use libloading::Library;
use rusqlite::{params_from_iter, Connection};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    env,
    ffi::{c_char, c_int, c_void, CStr, CString},
    fs,
    path::{Component, Path, PathBuf},
    sync::{
        atomic::{AtomicIsize, Ordering},
        Mutex, OnceLock,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tauri_plugin_log::{Target, TargetKind};

#[cfg(windows)]
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::{
            CallWindowProcW, CreateWindowExW, DefWindowProcW, DestroyWindow, KillTimer, MoveWindow,
            SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, GWLP_WNDPROC, HWND_TOP,
            SWP_NOACTIVATE, SWP_NOOWNERZORDER, SW_HIDE, SW_SHOWNA, WINDOW_EX_STYLE, WM_CONTEXTMENU,
            WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_TIMER,
            WNDPROC, WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_VISIBLE,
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

type BridgeListJson = unsafe extern "C" fn(*const c_char, *const c_char, c_int) -> *mut c_char;
type BridgeStartListTaskJson =
    unsafe extern "C" fn(*const c_char, *const c_char, c_int) -> *mut c_char;
type BridgeListTaskProgressJson = unsafe extern "C" fn(*const c_char) -> *mut c_char;
type BridgeListTaskResultJson = unsafe extern "C" fn(*const c_char) -> *mut c_char;
type BridgeCancelListTaskJson = unsafe extern "C" fn(*const c_char) -> *mut c_char;
type BridgeStartStreamServer = unsafe extern "C" fn(*const c_char, *const c_char) -> *mut c_char;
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
    apply_external_proxy_settings(&settings);
    if force_network_reset
        || previous
            .as_ref()
            .map(|previous| proxy_settings_changed(previous, &settings))
            .unwrap_or(false)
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
async fn scan_videos(settings: AppSettings) -> Result<ScanResult, String> {
    tauri::async_runtime::spawn_blocking(move || scan_videos_blocking(settings))
        .await
        .map_err(|error| error.to_string())?
}

fn scan_videos_blocking(settings: AppSettings) -> Result<ScanResult, String> {
    let conn = open_database()?;
    save_settings_to_db(&conn, &settings).map_err(|error| error.to_string())?;
    apply_external_proxy_settings(&settings);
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
    replace_scanned_videos(&conn, &settings.remote_path, listing)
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
                job.status = "canceled".to_string();
                job.phase = "canceled".to_string();
                job.message = "扫描任务已终止".to_string();
                job.finished_at = scan_marker();
                append_scan_log(job, "用户请求终止扫描");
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

fn scan_videos_job_blocking(job_id: &str, settings: AppSettings) -> Result<ScanResult, String> {
    let conn = open_database()?;
    save_settings_to_db(&conn, &settings).map_err(|error| error.to_string())?;
    if settings.remote_path.trim().is_empty() {
        return Err("remote path is required".to_string());
    }
    ensure_scan_not_canceled(job_id)?;
    update_scan_job(job_id, |job| {
        job.phase = "rclone".to_string();
        job.message = format!("正在调用 rclone 扫描：{}", settings.remote_path);
        append_scan_log(job, &format!("rclone list {}", settings.remote_path));
    })?;

    let bridge_path = find_rclone_bridge(&project_dir()).ok_or_else(|| {
        "rclone_bridge.dll was not found. Run scripts/build-rclone-bridge.ps1.".to_string()
    })?;
    let config_path =
        CString::new(settings.config_path.clone()).map_err(|error| error.to_string())?;
    let remote_path =
        CString::new(settings.remote_path.clone()).map_err(|error| error.to_string())?;
    let task_id = start_rclone_list_task(
        &bridge_path,
        config_path.as_ptr(),
        remote_path.as_ptr(),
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
                "rclone 正在扫描，已发现 {} 个文件，已接收 {} 项{}",
                progress.discovered, progress.matched, truncated
            );
        })?;
        match progress.status.as_str() {
            "done" => break,
            "error" => {
                return Err(if progress.error.is_empty() {
                    "rclone scan failed".to_string()
                } else {
                    progress.error
                });
            }
            "canceled" | "canceling" => return Err("scan canceled".to_string()),
            _ => thread::sleep(Duration::from_millis(300)),
        }
    }
    let raw = rclone_list_task_result(&task_id)?;
    ensure_scan_not_canceled(job_id)?;
    let value: serde_json::Value = serde_json::from_str(&raw).map_err(|error| error.to_string())?;
    if let Some(error) = value.get("error").and_then(serde_json::Value::as_str) {
        return Err(error.to_string());
    }
    let listing: RcloneListResponse =
        serde_json::from_value(value).map_err(|error| error.to_string())?;
    update_scan_job(job_id, |job| {
        job.phase = "index".to_string();
        job.message = format!("rclone 返回 {} 个文件，正在写入 SQLite", listing.count);
        job.done = 0;
        job.total = listing.count;
        job.percent = 0;
        append_scan_log(job, &format!("rclone 返回 {} 个文件", listing.count));
    })?;
    replace_scanned_videos_with_progress(
        &conn,
        &settings.remote_path,
        listing,
        || is_scan_canceled(job_id),
        |done, total| {
            let _ = update_scan_job(job_id, |job| {
                job.phase = "index".to_string();
                job.message = format!("正在更新视频索引 {done}/{total}");
                job.done = done;
                job.total = total;
                job.percent = percent(done, total);
            });
        },
    )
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
    apply_saved_external_proxy_settings();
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
    apply_external_proxy_settings(&settings);
    if settings.remote_path.trim().is_empty() {
        return Err("remote path is required before playback".to_string());
    }
    let video = video_for_playback(&conn, id)?;
    let stream = start_stream_server(&settings)?;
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
async fn prepare_playback() -> Result<PlayerCommandResult, String> {
    tauri::async_runtime::spawn_blocking(prepare_playback_blocking)
        .await
        .map_err(|error| error.to_string())?
}

fn prepare_playback_blocking() -> Result<PlayerCommandResult, String> {
    let conn = open_database()?;
    let settings = load_settings(&conn).map_err(|error| error.to_string())?;
    apply_external_proxy_settings(&settings);
    if !settings.remote_path.trim().is_empty() {
        start_stream_server(&settings)?;
    }
    prepare_mpv_player()?;
    Ok(PlayerCommandResult {
        status: "prepared".to_string(),
    })
}

fn start_stream_server(settings: &AppSettings) -> Result<StreamServerResponse, String> {
    if settings.remote_path.trim().is_empty() {
        return Err("remote path is required before playback".to_string());
    }
    let bridge_path = find_rclone_bridge(&project_dir()).ok_or_else(|| {
        "rclone_bridge.dll was not found. Run scripts/build-rclone-bridge.ps1.".to_string()
    })?;
    let config_path =
        CString::new(settings.config_path.clone()).map_err(|error| error.to_string())?;
    let remote_path =
        CString::new(settings.remote_path.clone()).map_err(|error| error.to_string())?;
    let raw =
        call_rclone_start_stream_server(&bridge_path, config_path.as_ptr(), remote_path.as_ptr())?;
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
    Ok(state)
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
    normalize_relative_runtime_setting(conn, "vfs_cache_dir", DEFAULT_VFS_CACHE_DIR)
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

#[derive(Default)]
struct ProxyEnv {
    http: Option<String>,
    https: Option<String>,
    all: Option<String>,
}

fn apply_saved_external_proxy_settings() {
    if let Ok(conn) = open_database() {
        if let Ok(settings) = load_settings(&conn) {
            apply_external_proxy_settings(&settings);
        }
    }
}

fn apply_external_proxy_settings(settings: &AppSettings) {
    if let Some(proxy) = proxy_env_from_server(&settings.manual_proxy_url) {
        set_proxy_env(proxy);
        return;
    }

    if !setting_enabled(&settings.system_proxy_enabled) {
        clear_proxy_env();
        return;
    }

    if let Some(proxy) = system_proxy_env() {
        set_proxy_env(proxy);
    } else {
        clear_proxy_env();
    }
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
#[derive(Default)]
struct SurfaceInputState {
    right_hold_started: Option<Instant>,
    left_hold_active: bool,
    last_left_click: Option<Instant>,
}

#[cfg(windows)]
const SURFACE_SPEED_TIMER: usize = 1;
#[cfg(windows)]
const SURFACE_REWIND_TIMER: usize = 2;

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
unsafe extern "system" fn surface_wndproc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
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
    let window = APP_WEBVIEW_WINDOW
        .get_or_init(|| Mutex::new(None))
        .lock()
        .map_err(|_| "app window lock was poisoned".to_string())?
        .clone()
        .ok_or_else(|| "app window was not captured".to_string())?;
    let fullscreen = window.is_fullscreen().map_err(|error| error.to_string())?;
    window
        .set_fullscreen(!fullscreen)
        .map_err(|error| error.to_string())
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
) -> Result<String, String> {
    with_rclone_bridge(bridge_path, |bridge| unsafe {
        bridge.call_start_stream_server(config_path, remote_path)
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
    ) -> Result<String, String> {
        self.call_string((self.start_stream_server)(config_path, remote_path))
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
            set_player_surface
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
