use libloading::{Library, Symbol};
use rusqlite::{params_from_iter, Connection};
use serde::Serialize;
use std::{
    env,
    ffi::{c_char, c_int, c_ulong, c_void, CStr, CString},
    fs,
    path::{Path, PathBuf},
    process::Command,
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
fn list_videos(query: Option<String>, limit: Option<i64>) -> Result<VideoList, String> {
    let project_dir = project_dir();
    let database = project_dir.join("data").join("miraicinema.db");
    let conn = Connection::open(&database).map_err(|error| error.to_string())?;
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
    unsafe {
        type ListJson = unsafe extern "C" fn(*const c_char, *const c_char, c_int) -> *mut c_char;
        type FreeString = unsafe extern "C" fn(*mut c_char);

        let library = Library::new(bridge_path).map_err(|error| error.to_string())?;
        let list_json: Symbol<ListJson> = library
            .get(b"MiraiRcloneListJson\0")
            .map_err(|error| error.to_string())?;
        let free_string: Symbol<FreeString> = library
            .get(b"MiraiRcloneBridgeFreeString\0")
            .map_err(|error| error.to_string())?;

        let value = list_json(config_path, remote_path, limit as c_int);
        if value.is_null() {
            return Err("MiraiRcloneListJson returned null".to_string());
        }
        let raw = CStr::from_ptr(value).to_string_lossy().into_owned();
        free_string(value);
        Ok(raw)
    }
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

fn display_path(path: &Path) -> String {
    path.display().to_string()
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_log::Builder::default().build())
        .invoke_handler(tauri::generate_handler![
            desktop_status,
            list_videos,
            rclone_list
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
