use libloading::{Library, Symbol};
use serde::Serialize;
use std::{
    env,
    ffi::c_ulong,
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

#[tauri::command]
fn desktop_status() -> DesktopStatus {
    let project_dir = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let data_dir = project_dir.join("data");
    let libmpv = probe_libmpv(&project_dir);
    let rclone = probe_command("rclone", &["version"]);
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
            "rclone library embedding still needs a Go/Rust FFI bridge; the current probe only verifies the local toolchain boundary."
                .to_string(),
        ],
    }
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

    let result = unsafe {
        type ApiVersion = unsafe extern "C" fn() -> c_ulong;
        let library = Library::new(&path);
        match library {
            Ok(library) => {
                let api_version: Result<Symbol<ApiVersion>, _> =
                    library.get(b"mpv_client_api_version\0");
                api_version.map(|func| func())
            }
            Err(error) => Err(error),
        }
    };

    match result {
        Ok(version) => Probe {
            ok: true,
            label: "libmpv".to_string(),
            path: Some(display_path(&path)),
            detail: format!("mpv client API version {}", version),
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

fn display_path(path: &Path) -> String {
    path.display().to_string()
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_log::Builder::default().build())
        .invoke_handler(tauri::generate_handler![desktop_status])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
