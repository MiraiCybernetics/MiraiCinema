from __future__ import annotations

import argparse
import concurrent.futures
import json
import mimetypes
import os
import re
import shutil
import socket
import sqlite3
import subprocess
import sys
import threading
import time
import uuid
import webbrowser
from contextlib import contextmanager
from dataclasses import dataclass
from datetime import datetime, timezone
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any, Callable, Iterator
from urllib.parse import parse_qs, quote, unquote, urlparse

from metadata import enrich_video_metadata, load_metadata_config


LEGACY_ROOT = Path(__file__).resolve().parent
APP_ROOT = LEGACY_ROOT.parents[1]
STATIC_ROOT = LEGACY_ROOT / "static"
DATA_ROOT = APP_ROOT / "data"
DB_PATH = DATA_ROOT / "miraicinema.db"
JOB_STATE_PATH = DATA_ROOT / "job-state.json"

VIDEO_EXTENSIONS = {
    ".3g2",
    ".3gp",
    ".avi",
    ".flv",
    ".m2ts",
    ".m4v",
    ".mkv",
    ".mov",
    ".mp4",
    ".mpeg",
    ".mpg",
    ".mts",
    ".ogm",
    ".ogv",
    ".rmvb",
    ".ts",
    ".vob",
    ".webm",
    ".wmv",
}

DEFAULT_SETTINGS = {
    "rclone_path": "rclone",
    "config_path": "",
    "remote_path": "",
    "serve_host": "127.0.0.1",
    "serve_port": "8787",
    "drive_shared_with_me": "0",
    "vfs_cache_mode": "full",
    "vfs_cache_max_size": "20G",
    "vfs_cache_max_age": "24h",
    "vfs_cache_dir": str(DATA_ROOT / "vfs-cache"),
    "buffer_size": "64M",
    "vfs_read_chunk_size": "64M",
    "player_id": "browser",
    "player_path": "",
    "metadata_enabled": "1",
}

serve_lock = threading.Lock()
serve_process: subprocess.Popen[bytes] | None = None
serve_log_handle: Any = None


class JobCancelled(Exception):
    pass


class JobManager:
    def __init__(self) -> None:
        self.lock = threading.RLock()
        self.state_path = JOB_STATE_PATH
        self.current: dict[str, Any] | None = self._load_state()

    def start(self, kind: str, title: str) -> dict[str, Any]:
        with self.lock:
            if self.current and self.current.get("status") in ("running", "canceling"):
                raise AppError("已有扫描任务正在运行，请等待完成。")
            job = {
                "id": uuid.uuid4().hex,
                "kind": kind,
                "title": title,
                "status": "running",
                "phase": "starting",
                "message": "任务已启动",
                "done": 0,
                "total": 0,
                "percent": 0,
                "summary": {},
                "logs": [],
                "owner_pid": os.getpid(),
                "started_at": datetime.now(timezone.utc).isoformat(),
                "finished_at": "",
            }
            self.current = job
            self.log(job["id"], "任务已启动")
            return self.snapshot()

    def update(
        self,
        job_id: str,
        *,
        phase: str | None = None,
        message: str | None = None,
        done: int | None = None,
        total: int | None = None,
        summary: dict[str, Any] | None = None,
        log: str | None = None,
    ) -> None:
        with self.lock:
            job = self._job(job_id)
            if not job:
                return
            if job.get("status") not in ("running", "canceling"):
                return
            if phase is not None:
                job["phase"] = phase
            if message is not None:
                job["message"] = message
            if done is not None:
                job["done"] = max(0, done)
            if total is not None:
                job["total"] = max(0, total)
            total_value = int(job.get("total") or 0)
            done_value = int(job.get("done") or 0)
            job["percent"] = (
                min(100, int(done_value * 100 / total_value)) if total_value else 0
            )
            if summary:
                job["summary"].update(summary)
            if log:
                self._append_log(job, log)
            else:
                self._save_state_locked()

    def finish(self, job_id: str, message: str, summary: dict[str, Any]) -> None:
        with self.lock:
            job = self._job(job_id)
            if not job:
                return
            if job.get("status") == "canceling":
                self.canceled(job_id, "任务已终止")
                return
            job["status"] = "done"
            job["phase"] = "done"
            job["message"] = message
            job["summary"].update(summary)
            job["finished_at"] = datetime.now(timezone.utc).isoformat()
            if job.get("total"):
                job["done"] = job["total"]
            job["percent"] = 100
            self._append_log(job, message)

    def fail(self, job_id: str, error: str) -> None:
        with self.lock:
            job = self._job(job_id)
            if not job:
                return
            job["status"] = "error"
            job["phase"] = "error"
            job["message"] = error
            job["finished_at"] = datetime.now(timezone.utc).isoformat()
            self._append_log(job, f"失败：{error}")

    def cancel_current(self) -> dict[str, Any]:
        with self.lock:
            if not self.current or self.current.get("status") not in ("running", "canceling"):
                return self.snapshot()
            self.current["status"] = "canceling"
            self.current["phase"] = "canceling"
            self.current["message"] = "正在终止任务，已开始的请求会先结束。"
            self._append_log(self.current, "收到终止请求")
            return self.snapshot()

    def canceled(self, job_id: str, message: str) -> None:
        with self.lock:
            job = self._job(job_id)
            if not job:
                return
            job["status"] = "canceled"
            job["phase"] = "canceled"
            job["message"] = message
            job["finished_at"] = datetime.now(timezone.utc).isoformat()
            self._append_log(job, message)

    def is_cancel_requested(self, job_id: str) -> bool:
        with self.lock:
            job = self._job(job_id)
            return bool(job and job.get("status") in ("canceling", "canceled"))

    def log(self, job_id: str, message: str) -> None:
        with self.lock:
            job = self._job(job_id)
            if job:
                self._append_log(job, message)

    def snapshot(self) -> dict[str, Any]:
        with self.lock:
            if not self.current:
                return {"running": False, "job": None}
            job = dict(self.current)
            job["logs"] = list(self.current.get("logs") or [])
            return {"running": job.get("status") in ("running", "canceling"), "job": job}

    def _job(self, job_id: str) -> dict[str, Any] | None:
        if self.current and self.current.get("id") == job_id:
            return self.current
        return None

    def _append_log(self, job: dict[str, Any], message: str) -> None:
        stamp = datetime.now().strftime("%H:%M:%S")
        line = f"[{stamp}] {message}"
        logs = job.setdefault("logs", [])
        logs.append(line)
        del logs[:-300]
        DATA_ROOT.mkdir(parents=True, exist_ok=True)
        with open(DATA_ROOT / "jobs.log", "a", encoding="utf-8") as handle:
            handle.write(line + "\n")
        self._save_state_locked()

    def _load_state(self) -> dict[str, Any] | None:
        try:
            if not self.state_path.exists():
                return None
            state = json.loads(self.state_path.read_text(encoding="utf-8"))
            if not isinstance(state, dict):
                return None
            if state.get("status") == "running" and state.get("owner_pid") != os.getpid():
                state = dict(state)
                state["status"] = "error"
                state["phase"] = "interrupted"
                state["message"] = "服务进程已重启，之前的后台任务已中断。"
                state["finished_at"] = datetime.now(timezone.utc).isoformat()
                state.setdefault("logs", []).append(
                    f"[{datetime.now().strftime('%H:%M:%S')}] 服务进程已重启，任务中断"
                )
            return state
        except (OSError, json.JSONDecodeError):
            return None

    def _save_state_locked(self) -> None:
        DATA_ROOT.mkdir(parents=True, exist_ok=True)
        temp_path = self.state_path.with_suffix(".tmp")
        payload = json.dumps(self.current, ensure_ascii=False, indent=2)
        temp_path.write_text(payload, encoding="utf-8")
        temp_path.replace(self.state_path)


job_manager = JobManager()


@dataclass
class AppState:
    store: "Store"


class AppError(Exception):
    def __init__(self, message: str, status: int = 400):
        super().__init__(message)
        self.status = status


class Store:
    def __init__(self, db_path: Path):
        self.db_path = db_path
        self.lock = threading.RLock()
        DATA_ROOT.mkdir(parents=True, exist_ok=True)
        self._init_db()

    @contextmanager
    def _connect(self) -> Iterator[sqlite3.Connection]:
        conn = sqlite3.connect(self.db_path)
        conn.row_factory = sqlite3.Row
        try:
            yield conn
            conn.commit()
        except Exception:
            conn.rollback()
            raise
        finally:
            conn.close()

    def _init_db(self) -> None:
        with self.lock, self._connect() as conn:
            conn.execute(
                """
                CREATE TABLE IF NOT EXISTS settings (
                    key TEXT PRIMARY KEY,
                    value TEXT NOT NULL
                )
                """
            )
            conn.execute(
                """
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
                """
            )
            conn.execute(
                """
                CREATE INDEX IF NOT EXISTS idx_videos_remote_name
                ON videos(remote_path, name)
                """
            )
            self._ensure_video_columns(conn)
            for key, value in DEFAULT_SETTINGS.items():
                conn.execute(
                    "INSERT OR IGNORE INTO settings(key, value) VALUES(?, ?)",
                    (key, value),
                )
            conn.execute(
                """
                INSERT INTO settings(key, value) VALUES(?, ?)
                ON CONFLICT(key) DO UPDATE SET value = excluded.value
                """,
                ("vfs_cache_dir", DEFAULT_SETTINGS["vfs_cache_dir"]),
            )

    def _ensure_video_columns(self, conn: sqlite3.Connection) -> None:
        existing = {
            row["name"]
            for row in conn.execute("PRAGMA table_info(videos)").fetchall()
        }
        columns = {
            "media_type": "TEXT NOT NULL DEFAULT ''",
            "parsed_title": "TEXT NOT NULL DEFAULT ''",
            "parsed_year": "INTEGER",
            "season_number": "INTEGER",
            "episode_number": "INTEGER",
            "episode_title": "TEXT NOT NULL DEFAULT ''",
            "display_title": "TEXT NOT NULL DEFAULT ''",
            "chinese_title": "TEXT NOT NULL DEFAULT ''",
            "original_title": "TEXT NOT NULL DEFAULT ''",
            "release_year": "INTEGER",
            "poster_url": "TEXT NOT NULL DEFAULT ''",
            "overview": "TEXT NOT NULL DEFAULT ''",
            "cast_json": "TEXT NOT NULL DEFAULT '[]'",
            "metadata_source": "TEXT NOT NULL DEFAULT ''",
            "metadata_id": "TEXT NOT NULL DEFAULT ''",
            "metadata_status": "TEXT NOT NULL DEFAULT 'pending'",
            "metadata_error": "TEXT NOT NULL DEFAULT ''",
            "metadata_json": "TEXT NOT NULL DEFAULT '{}'",
            "enriched_at": "TEXT NOT NULL DEFAULT ''",
        }
        for name, declaration in columns.items():
            if name not in existing:
                conn.execute(f"ALTER TABLE videos ADD COLUMN {name} {declaration}")

    def get_settings(self) -> dict[str, str]:
        with self.lock, self._connect() as conn:
            rows = conn.execute("SELECT key, value FROM settings").fetchall()
        settings = DEFAULT_SETTINGS.copy()
        settings.update({row["key"]: row["value"] for row in rows})
        return settings

    def update_settings(self, values: dict[str, Any]) -> dict[str, str]:
        clean: dict[str, str] = {}
        for key in DEFAULT_SETTINGS:
            if key in values:
                value = values[key]
                if key == "vfs_cache_dir":
                    clean[key] = DEFAULT_SETTINGS["vfs_cache_dir"]
                else:
                    clean[key] = "" if value is None else str(value).strip()
        with self.lock, self._connect() as conn:
            for key, value in clean.items():
                conn.execute(
                    """
                    INSERT INTO settings(key, value) VALUES(?, ?)
                    ON CONFLICT(key) DO UPDATE SET value = excluded.value
                    """,
                    (key, value),
                )
        return self.get_settings()

    def replace_videos(self, remote_path: str, videos: list[dict[str, Any]]) -> dict[str, int]:
        scanned_at = datetime.now(timezone.utc).isoformat()
        unique_videos: dict[str, dict[str, Any]] = {}
        duplicate_count = 0
        for item in videos:
            rel_path = str(item["rel_path"])
            if rel_path in unique_videos:
                duplicate_count += 1
                continue
            unique_videos[rel_path] = item

        with self.lock, self._connect() as conn:
            rel_paths = list(unique_videos)
            if rel_paths:
                placeholders = ",".join("?" for _ in rel_paths)
                conn.execute(
                    f"""
                    DELETE FROM videos
                    WHERE remote_path = ? AND rel_path NOT IN ({placeholders})
                    """,
                    [remote_path, *rel_paths],
                )
            else:
                conn.execute("DELETE FROM videos WHERE remote_path = ?", (remote_path,))
            conn.executemany(
                """
                INSERT INTO videos(
                    remote_path, rel_path, name, size, mime_type, mod_time, scanned_at
                )
                VALUES(?, ?, ?, ?, ?, ?, ?)
                ON CONFLICT(remote_path, rel_path) DO UPDATE SET
                    name = excluded.name,
                    size = excluded.size,
                    mime_type = excluded.mime_type,
                    mod_time = excluded.mod_time,
                    scanned_at = excluded.scanned_at
                """,
                [
                    (
                        remote_path,
                        item["rel_path"],
                        item["name"],
                        int(item.get("size") or 0),
                        item.get("mime_type") or "",
                        item.get("mod_time") or "",
                        scanned_at,
                    )
                    for item in unique_videos.values()
                ],
            )
        return {"count": len(unique_videos), "duplicates": duplicate_count}

    def list_videos(
        self,
        remote_path: str,
        query: str = "",
        limit: int = 500,
        offset: int = 0,
    ) -> dict[str, Any]:
        limit = max(1, min(limit, 2000))
        offset = max(0, offset)

        with self.lock, self._connect() as conn:
            rows = conn.execute(
                """
                SELECT id, remote_path, rel_path, name, size, mime_type, mod_time,
                       scanned_at, media_type, parsed_title, parsed_year,
                       season_number, episode_number, episode_title,
                       display_title, chinese_title, original_title, release_year,
                       poster_url, overview, cast_json, metadata_source, metadata_id,
                       metadata_status, metadata_error, metadata_json, enriched_at
                FROM videos
                WHERE remote_path = ?
                ORDER BY
                    COALESCE(NULLIF(display_title, ''), NULLIF(parsed_title, ''), name)
                    COLLATE NOCASE,
                    COALESCE(season_number, 0),
                    COALESCE(episode_number, 0),
                    name COLLATE NOCASE
                """,
                (remote_path,),
            ).fetchall()
        items = [dict(row) for row in rows]
        if query:
            items = [item for item in items if video_matches_query(item, query)]
        total = len(items)
        page = items[offset : offset + limit]
        for item in page:
            item.pop("metadata_json", None)
        return {"total": total, "items": page}

    def get_video(self, video_id: int) -> dict[str, Any] | None:
        with self.lock, self._connect() as conn:
            row = conn.execute(
                """
                SELECT id, remote_path, rel_path, name, size, mime_type, mod_time,
                       scanned_at, media_type, parsed_title, parsed_year,
                       season_number, episode_number, episode_title,
                       display_title, chinese_title, original_title, release_year,
                       poster_url, overview, cast_json, metadata_source, metadata_id,
                       metadata_status, metadata_error, metadata_json, enriched_at
                FROM videos
                WHERE id = ?
                """,
                (video_id,),
            ).fetchone()
        return dict(row) if row else None

    def videos_needing_metadata(
        self, remote_path: str, force: bool = False
    ) -> list[dict[str, Any]]:
        where = "remote_path = ?"
        params: list[Any] = [remote_path]
        if not force:
            where += """
                AND (
                    metadata_status IS NULL OR metadata_status = ''
                    OR metadata_status IN ('pending', 'error')
                )
            """
        with self.lock, self._connect() as conn:
            rows = conn.execute(
                f"""
                SELECT id, remote_path, rel_path, name, size, mime_type, mod_time,
                       scanned_at, media_type, parsed_title, parsed_year,
                       season_number, episode_number, episode_title,
                       metadata_status, metadata_json
                FROM videos
                WHERE {where}
                ORDER BY name COLLATE NOCASE
                """,
                params,
            ).fetchall()
        return [dict(row) for row in rows]

    def update_video_metadata(self, video_id: int, metadata: dict[str, Any]) -> None:
        allowed = {
            "media_type",
            "parsed_title",
            "parsed_year",
            "season_number",
            "episode_number",
            "episode_title",
            "display_title",
            "chinese_title",
            "original_title",
            "release_year",
            "poster_url",
            "overview",
            "cast_json",
            "metadata_source",
            "metadata_id",
            "metadata_status",
            "metadata_error",
            "metadata_json",
            "enriched_at",
        }
        values = {key: metadata.get(key) for key in allowed if key in metadata}
        if not values:
            return
        assignments = ", ".join(f"{key} = ?" for key in values)
        with self.lock, self._connect() as conn:
            conn.execute(
                f"UPDATE videos SET {assignments} WHERE id = ?",
                [*values.values(), video_id],
            )


def validate_settings(settings: dict[str, str], need_remote: bool = True) -> None:
    if not settings["rclone_path"]:
        raise AppError("请设置 rclone 可执行文件路径。")
    resolved = resolve_executable(settings["rclone_path"])
    if not resolved:
        raise AppError("找不到 rclone，请检查 rclone 路径。")
    if not settings["config_path"]:
        raise AppError("请设置 rclone.conf 路径。")
    config_path = resolve_config_path(settings["config_path"])
    if not config_path.exists():
        raise AppError(f"rclone.conf 不存在：{config_path}")
    if not config_path.is_file():
        raise AppError(f"rclone 配置路径必须是文件：{config_path}")
    if need_remote and not settings["remote_path"]:
        raise AppError("请设置 rclone remote 路径，例如 gdrive:Movies。")


def resolve_executable(value: str) -> str | None:
    value = clean_path(value)
    if not value:
        return None
    path = Path(value).expanduser()
    if path.exists():
        return str(path)
    found = shutil.which(value)
    return found


def clean_path(value: str) -> str:
    return value.strip().strip('"')


def resolve_config_path(value: str) -> Path:
    path = Path(clean_path(value)).expanduser()
    if path.is_dir():
        return path / "rclone.conf"
    return path


def resolve_vfs_cache_dir(settings: dict[str, str]) -> Path:
    value = settings.get("vfs_cache_dir") or DEFAULT_SETTINGS["vfs_cache_dir"]
    return Path(clean_path(value)).expanduser().resolve()


def ensure_project_cache_dir(path: Path) -> None:
    app_root = APP_ROOT.resolve()
    if path != app_root and app_root not in path.parents:
        raise AppError(f"VFS 缓存目录必须位于项目目录下：{app_root}")


def rclone_base_cmd(settings: dict[str, str]) -> list[str]:
    exe = resolve_executable(settings["rclone_path"])
    if not exe:
        raise AppError("找不到 rclone，请检查 rclone 路径。")
    return [exe, "--config", str(resolve_config_path(settings["config_path"]))]


ProgressCallback = Callable[[dict[str, Any]], None]


def scan_videos(
    settings: dict[str, str],
    progress: ProgressCallback | None = None,
    cancelled: Callable[[], bool] | None = None,
) -> list[dict[str, Any]]:
    validate_settings(settings)
    if cancelled and cancelled():
        raise JobCancelled()
    if progress:
        progress(
            {
                "phase": "rclone",
                "message": f"正在调用 rclone 扫描：{settings['remote_path']}",
                "log": f"rclone lsjson {settings['remote_path']}",
            }
        )
    cmd = [
        *rclone_base_cmd(settings),
        "lsjson",
        settings["remote_path"],
        "--recursive",
        "--files-only",
    ]
    if settings.get("drive_shared_with_me") == "1":
        cmd.append("--drive-shared-with-me")

    completed = subprocess.run(
        cmd,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
    )
    if cancelled and cancelled():
        raise JobCancelled()
    if completed.returncode != 0:
        detail = (completed.stderr or completed.stdout).strip()
        raise AppError(f"rclone 扫描失败：{detail or '未知错误'}", 500)

    try:
        items = json.loads(completed.stdout or "[]")
    except json.JSONDecodeError as exc:
        raise AppError(f"rclone 返回的 JSON 无法解析：{exc}", 500) from exc

    if progress:
        progress(
            {
                "phase": "filter",
                "message": f"rclone 返回 {len(items)} 个文件，正在筛选视频",
                "done": 0,
                "total": len(items),
                "log": f"rclone 返回 {len(items)} 个文件",
            }
        )

    videos: list[dict[str, Any]] = []
    for index, item in enumerate(items, start=1):
        if cancelled and cancelled():
            raise JobCancelled()
        rel_path = str(item.get("Path") or item.get("Name") or "")
        name = str(item.get("Name") or Path(rel_path).name)
        if progress and (index == 1 or index % 50 == 0 or index == len(items)):
            progress(
                {
                    "phase": "filter",
                    "message": f"正在筛选视频 {index}/{len(items)}",
                    "done": index,
                    "total": len(items),
                }
            )
        if Path(name).suffix.lower() not in VIDEO_EXTENSIONS:
            continue
        mime_type = item.get("MimeType") or mimetypes.guess_type(name)[0] or ""
        videos.append(
            {
                "rel_path": rel_path.replace("\\", "/"),
                "name": name,
                "size": int(item.get("Size") or 0),
                "mime_type": mime_type,
                "mod_time": str(item.get("ModTime") or ""),
            }
        )
    if progress:
        progress(
            {
                "phase": "index",
                "message": f"筛选到 {len(videos)} 个视频，正在写入数据库",
                "done": len(items),
                "total": len(items),
                "log": f"筛选到 {len(videos)} 个视频",
            }
        )
    return videos


def enrich_pending_videos(
    store: Store,
    remote_path: str,
    force: bool = False,
    force_llm_parse: bool = False,
    lookup_metadata: bool = True,
    progress: ProgressCallback | None = None,
    cancelled: Callable[[], bool] | None = None,
) -> dict[str, int]:
    config = load_metadata_config(APP_ROOT)
    pending = store.videos_needing_metadata(remote_path, force=force)
    summary = {"metadata_total": len(pending), "metadata_done": 0, "metadata_failed": 0}
    summary_lock = threading.Lock()
    if progress:
        progress(
            {
                "phase": "metadata",
                "message": f"需要处理 {len(pending)} 个元数据，并发 {config.metadata_workers}，LLM_RPM {config.llm_rpm}",
                "done": 0,
                "total": len(pending),
                "log": (
                    f"元数据待处理 {len(pending)} 个，范围{'全部' if force else '缺失/失败'}，"
                    f"并发 {config.metadata_workers}，"
                    f"LLM_RPM {config.llm_rpm}，"
                    f"LLM结果{'获取' if force_llm_parse else '使用缓存'}，"
                    f"元数据结果{'获取' if lookup_metadata else '跳过'}"
                ),
            }
        )

    def process_one(video: dict[str, Any]) -> tuple[bool, str, dict[str, Any] | None, str]:
        if cancelled and cancelled():
            raise JobCancelled()
        if progress:
            progress(
                {
                    "phase": "metadata",
                    "log": f"开始元数据：{video['name']}",
                }
            )
        try:
            metadata = enrich_video_metadata(
                video,
                config,
                force_llm_parse=force_llm_parse,
                lookup_metadata=lookup_metadata,
            )
            store.update_video_metadata(int(video["id"]), metadata)
            title = metadata.get("display_title") or metadata.get("parsed_title") or video["name"]
            return True, title, metadata, ""
        except Exception as exc:
            store.update_video_metadata(
                int(video["id"]),
                {
                    "metadata_status": "error",
                    "metadata_error": str(exc),
                    "enriched_at": datetime.now(timezone.utc).isoformat(),
                },
            )
            return False, video["name"], None, str(exc)

    if not pending:
        return summary

    completed = 0
    max_workers = min(config.metadata_workers, len(pending))
    with concurrent.futures.ThreadPoolExecutor(max_workers=max_workers) as executor:
        futures = [executor.submit(process_one, video) for video in pending]
        for future in concurrent.futures.as_completed(futures):
            if cancelled and cancelled():
                for pending_future in futures:
                    pending_future.cancel()
                raise JobCancelled()
            ok, title, _metadata, error = future.result()
            with summary_lock:
                completed += 1
                if ok:
                    summary["metadata_done"] += 1
                else:
                    summary["metadata_failed"] += 1
                progress_summary = dict(summary)
            if progress:
                if ok:
                    message = f"元数据完成 {completed}/{len(pending)}：{title}"
                    log = f"完成元数据：{title}"
                else:
                    message = f"元数据失败 {completed}/{len(pending)}：{title}"
                    log = f"元数据失败：{title} - {error}"
                progress(
                    {
                        "phase": "metadata",
                        "message": message,
                        "done": completed,
                        "total": len(pending),
                        "summary": progress_summary,
                        "log": log,
                    }
                )
    return summary


def update_job_from_progress(job_id: str, payload: dict[str, Any]) -> None:
    job_manager.update(
        job_id,
        phase=payload.get("phase"),
        message=payload.get("message"),
        done=payload.get("done"),
        total=payload.get("total"),
        summary=payload.get("summary"),
        log=payload.get("log"),
    )


def run_scan_job(
    job_id: str,
    store: Store,
    settings: dict[str, str],
    force_metadata: bool,
) -> None:
    summary: dict[str, Any] = {}
    try:
        videos = scan_videos(
            settings,
            progress=lambda payload: update_job_from_progress(job_id, payload),
            cancelled=lambda: job_manager.is_cancel_requested(job_id),
        )
        job_manager.update(
            job_id,
            phase="index",
            message="正在更新视频索引",
            done=0,
            total=len(videos),
            log="开始写入 SQLite 索引",
        )
        result = store.replace_videos(settings["remote_path"], videos)
        summary.update(result)
        job_manager.update(
            job_id,
            phase="index",
            message=f"索引完成：{result['count']} 个视频",
            done=result["count"],
            total=result["count"],
            summary=result,
            log=f"索引完成：{result['count']} 个视频，重复 {result['duplicates']} 个",
        )

        metadata_result = {"metadata_total": 0, "metadata_done": 0, "metadata_failed": 0}
        if settings.get("metadata_enabled", "1") == "1":
            metadata_result = enrich_pending_videos(
                store,
                settings["remote_path"],
                force=force_metadata,
                force_llm_parse=False,
                lookup_metadata=True,
                progress=lambda payload: update_job_from_progress(job_id, payload),
                cancelled=lambda: job_manager.is_cancel_requested(job_id),
            )
        summary.update(metadata_result)
        job_manager.finish(job_id, "扫描任务完成", summary)
    except JobCancelled:
        job_manager.canceled(job_id, "任务已终止")
    except Exception as exc:
        job_manager.fail(job_id, human_error(exc))


def run_metadata_job(
    job_id: str,
    store: Store,
    settings: dict[str, str],
    force_metadata: bool,
    force_llm_parse: bool,
    lookup_metadata: bool,
) -> None:
    try:
        result = enrich_pending_videos(
            store,
            settings["remote_path"],
            force=force_metadata,
            force_llm_parse=force_llm_parse,
            lookup_metadata=lookup_metadata,
            progress=lambda payload: update_job_from_progress(job_id, payload),
            cancelled=lambda: job_manager.is_cancel_requested(job_id),
        )
        job_manager.finish(job_id, "元数据任务完成", result)
    except JobCancelled:
        job_manager.canceled(job_id, "任务已终止")
    except Exception as exc:
        job_manager.fail(job_id, human_error(exc))


def metadata_job_title(force_metadata: bool) -> str:
    return "刷新全部元数据" if force_metadata else "刷新元数据"


def run_job_safe(job_id: str, target: Callable[..., None], *args: Any) -> None:
    try:
        target(job_id, *args)
    except JobCancelled:
        job_manager.canceled(job_id, "任务已终止")
    except BaseException as exc:
        job_manager.fail(job_id, human_error(exc))


def process_alive(proc: subprocess.Popen[bytes] | None) -> bool:
    return proc is not None and proc.poll() is None


def wait_for_tcp(host: str, port: int, timeout: float = 5.0) -> bool:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
            sock.settimeout(0.25)
            try:
                sock.connect((host, port))
                return True
            except OSError:
                time.sleep(0.1)
    return False


def tcp_open(host: str, port: int) -> bool:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.settimeout(0.25)
        try:
            sock.connect((host, port))
            return True
        except OSError:
            return False


def start_rclone_serve(settings: dict[str, str]) -> dict[str, Any]:
    global serve_log_handle
    global serve_process

    validate_settings(settings)
    host = settings["serve_host"] or "127.0.0.1"
    port_text = settings["serve_port"] or "8787"
    try:
        port = int(port_text)
    except ValueError as exc:
        raise AppError("rclone HTTP 端口必须是数字。") from exc

    with serve_lock:
        if process_alive(serve_process):
            return serve_status(settings)

        if tcp_open(host, port):
            raise AppError(f"端口 {host}:{port} 已被占用，请换一个 rclone HTTP 端口。")

        DATA_ROOT.mkdir(parents=True, exist_ok=True)
        cache_dir = resolve_vfs_cache_dir(settings)
        ensure_project_cache_dir(cache_dir)
        cache_dir.mkdir(parents=True, exist_ok=True)
        log_path = DATA_ROOT / "rclone-serve.log"
        serve_log_handle = open(log_path, "ab", buffering=0)
        serve_log_handle.write(
            f"\n\n[{datetime.now().isoformat()}] starting rclone serve\n".encode(
                "utf-8"
            )
        )

        cmd = [
            *rclone_base_cmd(settings),
            "serve",
            "http",
            settings["remote_path"],
            "--addr",
            f"{host}:{port}",
            "--read-only",
            "--cache-dir",
            str(cache_dir),
            "--vfs-cache-mode",
            settings["vfs_cache_mode"] or "full",
            "--vfs-cache-max-size",
            settings["vfs_cache_max_size"] or "20G",
            "--vfs-cache-max-age",
            settings["vfs_cache_max_age"] or "24h",
            "--buffer-size",
            settings["buffer_size"] or "64M",
            "--vfs-read-chunk-size",
            settings["vfs_read_chunk_size"] or "64M",
            "--dir-cache-time",
            "30m",
        ]
        if settings.get("drive_shared_with_me") == "1":
            cmd.append("--drive-shared-with-me")

        creationflags = 0
        if os.name == "nt":
            creationflags = getattr(subprocess, "CREATE_NO_WINDOW", 0)

        serve_process = subprocess.Popen(
            cmd,
            stdout=serve_log_handle,
            stderr=subprocess.STDOUT,
            cwd=str(APP_ROOT),
            creationflags=creationflags,
        )

        if not wait_for_tcp(host, port):
            code = serve_process.poll()
            if code is None:
                serve_process.terminate()
                try:
                    serve_process.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    serve_process.kill()
                    serve_process.wait(timeout=3)
            serve_process = None
            if serve_log_handle:
                serve_log_handle.close()
                serve_log_handle = None
            if code is not None:
                raise AppError(f"rclone serve 启动失败，退出码 {code}。", 500)
            raise AppError("rclone serve 未在预期时间内开放端口。", 500)

    return serve_status(settings)


def stop_rclone_serve(settings: dict[str, str]) -> dict[str, Any]:
    global serve_log_handle
    global serve_process
    with serve_lock:
        if process_alive(serve_process):
            serve_process.terminate()
            try:
                serve_process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                serve_process.kill()
                serve_process.wait(timeout=5)
        serve_process = None
        if serve_log_handle:
            serve_log_handle.close()
            serve_log_handle = None
    return serve_status(settings)


def clear_vfs_cache(settings: dict[str, str]) -> dict[str, Any]:
    stop_rclone_serve(settings)
    cache_dir = resolve_vfs_cache_dir(settings)
    ensure_project_cache_dir(cache_dir)
    if cache_dir.exists():
        shutil.rmtree(cache_dir)
    cache_dir.mkdir(parents=True, exist_ok=True)
    return {"cache_dir": str(cache_dir), "cleared": True}


def serve_status(settings: dict[str, str]) -> dict[str, Any]:
    host = settings.get("serve_host") or "127.0.0.1"
    port = settings.get("serve_port") or "8787"
    return {
        "running": process_alive(serve_process),
        "base_url": f"http://{host}:{port}/",
        "log_path": str(DATA_ROOT / "rclone-serve.log"),
    }


def stream_url(settings: dict[str, str], rel_path: str) -> str:
    host = settings.get("serve_host") or "127.0.0.1"
    port = settings.get("serve_port") or "8787"
    safe_path = quote(rel_path.replace("\\", "/"), safe="/")
    return f"http://{host}:{port}/{safe_path}"


def detect_players(settings: dict[str, str]) -> list[dict[str, Any]]:
    players: list[dict[str, Any]] = [
        {
            "id": "browser",
            "name": "系统默认 URL",
            "path": "",
            "available": True,
        }
    ]

    known = [
        (
            "potplayer",
            "PotPlayer",
            ["potplayer", "PotPlayerMini64.exe", "PotPlayerMini.exe"],
            [
                r"C:\Program Files\DAUM\PotPlayer\PotPlayerMini64.exe",
                r"C:\Program Files\DAUM\PotPlayer\PotPlayerMini.exe",
                r"C:\Program Files\PotPlayer\PotPlayerMini64.exe",
                r"C:\Program Files\PotPlayer\PotPlayerMini.exe",
            ],
        ),
        (
            "vlc",
            "VLC",
            ["vlc", "vlc.exe"],
            [r"C:\Program Files\VideoLAN\VLC\vlc.exe"],
        ),
        ("mpv", "mpv", ["mpv", "mpv.exe"], [r"C:\Program Files\mpv\mpv.exe"]),
        (
            "mpc-hc",
            "MPC-HC",
            ["mpc-hc64", "mpc-hc64.exe", "mpc-hc", "mpc-hc.exe"],
            [
                r"C:\Program Files\MPC-HC\mpc-hc64.exe",
                r"C:\Program Files (x86)\MPC-HC\mpc-hc.exe",
            ],
        ),
        (
            "mpc-be",
            "MPC-BE",
            ["mpc-be64", "mpc-be64.exe", "mpc-be", "mpc-be.exe"],
            [
                r"C:\Program Files\MPC-BE x64\mpc-be64.exe",
                r"C:\Program Files\MPC-BE\mpc-be64.exe",
            ],
        ),
    ]

    for player_id, name, command_names, common_paths in known:
        path = None
        for command_name in command_names:
            path = shutil.which(command_name)
            if path:
                break
        if not path:
            for common_path in common_paths:
                if Path(common_path).exists():
                    path = common_path
                    break
        players.append(
            {
                "id": player_id,
                "name": name,
                "path": path or "",
                "available": bool(path),
            }
        )

    custom = settings.get("player_path", "").strip()
    if custom:
        players.append(
            {
                "id": "custom",
                "name": "自定义播放器",
                "path": custom,
                "available": Path(custom).expanduser().exists()
                or shutil.which(custom) is not None,
            }
        )
    return players


def launch_player(settings: dict[str, str], player_id: str, url: str) -> None:
    if player_id == "browser":
        if os.name == "nt":
            os.startfile(url)  # type: ignore[attr-defined]
        else:
            webbrowser.open(url)
        return

    players = {item["id"]: item for item in detect_players(settings)}
    player = players.get(player_id)
    if not player or not player.get("path"):
        raise AppError("没有找到所选播放器，请设置自定义播放器路径。")

    exe = resolve_executable(player["path"])
    if not exe:
        raise AppError("播放器路径不可用，请重新设置。")

    subprocess.Popen([exe, url], cwd=str(APP_ROOT))


def human_error(exc: BaseException) -> str:
    text = str(exc).strip()
    return text or exc.__class__.__name__


def video_matches_query(video: dict[str, Any], query: str) -> bool:
    query_text = normalize_search_text(query)
    if not query_text["compact"]:
        return not str(query or "").strip()
    blob_text = normalize_search_text(video_search_blob(video))

    if query_text["spaced"] and query_text["spaced"] in blob_text["spaced"]:
        return True
    if query_text["compact"] in blob_text["compact"]:
        return True

    tokens = [token for token in query_text["tokens"] if token]
    if tokens and all(
        token in blob_text["compact"] or token in blob_text["spaced"]
        for token in tokens
    ):
        return True

    compact = query_text["compact"]
    return len(compact) >= 4 and is_subsequence(compact, blob_text["compact"])


def video_search_blob(video: dict[str, Any]) -> str:
    values: list[Any] = [
        video.get("name"),
        video.get("rel_path"),
        video.get("mime_type"),
        video.get("mod_time"),
        video.get("media_type"),
        video.get("parsed_title"),
        video.get("parsed_year"),
        video.get("season_number"),
        video.get("episode_number"),
        video.get("episode_title"),
        video.get("display_title"),
        video.get("chinese_title"),
        video.get("original_title"),
        video.get("release_year"),
        video.get("overview"),
        video.get("metadata_source"),
        video.get("metadata_id"),
        video.get("metadata_status"),
        video.get("metadata_error"),
        f"S{int(video.get('season_number') or 0):02d}"
        if video.get("season_number")
        else "",
        f"E{int(video.get('episode_number') or 0):02d}"
        if video.get("episode_number")
        else "",
    ]
    values.extend(json_values(video.get("cast_json")))
    values.extend(json_values(video.get("metadata_json")))
    return " ".join(str(value) for value in values if value not in (None, ""))


def json_values(raw: Any) -> list[str]:
    if not raw:
        return []
    try:
        value = json.loads(raw) if isinstance(raw, str) else raw
    except json.JSONDecodeError:
        return [str(raw)]
    result: list[str] = []

    def walk(item: Any) -> None:
        if isinstance(item, dict):
            for child in item.values():
                walk(child)
        elif isinstance(item, list):
            for child in item:
                walk(child)
        elif item not in (None, ""):
            result.append(str(item))

    walk(value)
    return result


def normalize_search_text(value: Any) -> dict[str, Any]:
    text = str(value or "").casefold()
    spaced = re.sub(r"[\s._\-:/\\\[\](){}【】（）,，。;；:：|]+", " ", text)
    spaced = re.sub(r"\s+", " ", spaced).strip()
    compact = re.sub(r"[^\w\u3400-\u9fff]+", "", text, flags=re.UNICODE)
    compact = compact.replace("_", "")
    return {
        "spaced": spaced,
        "compact": compact,
        "tokens": [token for token in spaced.split(" ") if token],
    }


def is_subsequence(needle: str, haystack: str) -> bool:
    index = 0
    for char in haystack:
        if index < len(needle) and char == needle[index]:
            index += 1
    return index == len(needle)


class Handler(BaseHTTPRequestHandler):
    state: AppState

    def log_message(self, fmt: str, *args: Any) -> None:
        sys.stderr.write(
            "%s - - [%s] %s\n"
            % (self.address_string(), self.log_date_time_string(), fmt % args)
        )

    def do_OPTIONS(self) -> None:
        self.send_response(204)
        self.send_header("Access-Control-Allow-Origin", "http://127.0.0.1")
        self.send_header("Access-Control-Allow-Methods", "GET, POST, OPTIONS")
        self.send_header("Access-Control-Allow-Headers", "Content-Type")
        self.end_headers()

    def do_GET(self) -> None:
        try:
            parsed = urlparse(self.path)
            path = parsed.path
            if path == "/api/settings":
                self.send_json(
                    {
                        "settings": self.state.store.get_settings(),
                        "players": detect_players(self.state.store.get_settings()),
                    }
                )
            elif path == "/api/videos":
                self.handle_list_videos(parsed.query)
            elif path == "/api/players":
                self.send_json({"players": detect_players(self.state.store.get_settings())})
            elif path == "/api/serve/status":
                settings = self.state.store.get_settings()
                self.send_json(serve_status(settings))
            elif path == "/api/job/status":
                self.send_json(job_manager.snapshot())
            elif path == "/api/video-url":
                self.handle_video_url(parsed.query)
            else:
                self.serve_static(path)
        except AppError as exc:
            self.send_json({"error": human_error(exc)}, exc.status)
        except Exception as exc:
            self.send_json({"error": human_error(exc)}, 500)

    def do_POST(self) -> None:
        try:
            parsed = urlparse(self.path)
            if parsed.path == "/api/settings":
                payload = self.read_json()
                settings = self.state.store.update_settings(payload)
                self.send_json(
                    {
                        "settings": settings,
                        "players": detect_players(settings),
                        "serve": serve_status(settings),
                    }
                )
            elif parsed.path == "/api/scan":
                self.handle_scan()
            elif parsed.path == "/api/metadata/refresh":
                self.handle_metadata_refresh()
            elif parsed.path == "/api/job/cancel":
                self.send_json(job_manager.cancel_current())
            elif parsed.path == "/api/cache/clear":
                settings = self.state.store.get_settings()
                self.send_json(clear_vfs_cache(settings))
            elif parsed.path == "/api/serve/start":
                settings = self.state.store.get_settings()
                self.send_json(start_rclone_serve(settings))
            elif parsed.path == "/api/serve/stop":
                settings = self.state.store.get_settings()
                self.send_json(stop_rclone_serve(settings))
            elif parsed.path == "/api/play":
                self.handle_play()
            else:
                raise AppError("接口不存在。", 404)
        except AppError as exc:
            self.send_json({"error": human_error(exc)}, exc.status)
        except Exception as exc:
            self.send_json({"error": human_error(exc)}, 500)

    def read_json(self) -> dict[str, Any]:
        length = int(self.headers.get("Content-Length", "0") or "0")
        if length <= 0:
            return {}
        raw = self.rfile.read(length)
        try:
            value = json.loads(raw.decode("utf-8"))
        except json.JSONDecodeError as exc:
            raise AppError("请求 JSON 无法解析。") from exc
        if not isinstance(value, dict):
            raise AppError("请求体必须是 JSON 对象。")
        return value

    def send_json(self, payload: dict[str, Any], status: int = 200) -> None:
        body = json.dumps(payload, ensure_ascii=False).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(body)

    def serve_static(self, path: str) -> None:
        if path in ("", "/"):
            target = STATIC_ROOT / "index.html"
        else:
            rel = unquote(path.lstrip("/"))
            target = (STATIC_ROOT / rel).resolve()
            if STATIC_ROOT.resolve() not in target.parents and target != STATIC_ROOT:
                raise AppError("静态文件路径无效。", 404)

        if not target.exists() or not target.is_file():
            raise AppError("文件不存在。", 404)

        content_type = mimetypes.guess_type(target.name)[0] or "application/octet-stream"
        body = target.read_bytes()
        self.send_response(HTTPStatus.OK)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(body)

    def handle_list_videos(self, query_string: str) -> None:
        settings = self.state.store.get_settings()
        params = parse_qs(query_string)
        query = params.get("q", [""])[0].strip()
        limit = int(params.get("limit", ["500"])[0] or "500")
        offset = int(params.get("offset", ["0"])[0] or "0")
        result = self.state.store.list_videos(
            settings["remote_path"],
            query=query,
            limit=limit,
            offset=offset,
        )
        self.send_json(result)

    def handle_scan(self) -> None:
        payload = self.read_json()
        if payload:
            settings = self.state.store.update_settings(payload)
        else:
            settings = self.state.store.get_settings()
        snapshot = job_manager.start("scan", "扫描视频")
        job_id = snapshot["job"]["id"]
        thread = threading.Thread(
            target=run_job_safe,
            args=(
                job_id,
                run_scan_job,
                self.state.store,
                dict(settings),
                bool(payload.get("force_metadata")),
            ),
            daemon=True,
        )
        thread.start()
        self.send_json(snapshot, 202)

    def handle_metadata_refresh(self) -> None:
        payload = self.read_json()
        if payload:
            settings = self.state.store.update_settings(payload)
        else:
            settings = self.state.store.get_settings()
        force_llm_parse = bool(payload.get("force_llm_parse"))
        lookup_metadata = (
            True
            if force_llm_parse
            else payload.get("refresh_metadata_lookup", True) is not False
        )
        force_metadata = bool(payload.get("force_metadata"))
        title = metadata_job_title(force_metadata)
        snapshot = job_manager.start("metadata", title)
        job_id = snapshot["job"]["id"]
        thread = threading.Thread(
            target=run_job_safe,
            args=(
                job_id,
                run_metadata_job,
                self.state.store,
                dict(settings),
                force_metadata,
                force_llm_parse,
                lookup_metadata,
            ),
            daemon=True,
        )
        thread.start()
        self.send_json(snapshot, 202)

    def handle_video_url(self, query_string: str) -> None:
        params = parse_qs(query_string)
        video_id = int(params.get("id", ["0"])[0] or "0")
        video = self.state.store.get_video(video_id)
        if not video:
            raise AppError("视频不存在。", 404)
        settings = self.state.store.get_settings()
        start_rclone_serve(settings)
        self.send_json({"url": stream_url(settings, video["rel_path"])})

    def handle_play(self) -> None:
        payload = self.read_json()
        video_id = int(payload.get("id") or 0)
        video = self.state.store.get_video(video_id)
        if not video:
            raise AppError("视频不存在。", 404)

        settings = self.state.store.get_settings()
        player_id = str(payload.get("player_id") or settings.get("player_id") or "browser")
        start_rclone_serve(settings)
        url = stream_url(settings, video["rel_path"])
        launch_player(settings, player_id, url)
        self.send_json({"url": url, "player_id": player_id})


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="MiraiCinema local rclone streamer")
    parser.add_argument("--host", default="127.0.0.1")
    parser.add_argument("--port", type=int, default=8750)
    parser.add_argument("--rclone", default=None)
    parser.add_argument("--config", default=None)
    parser.add_argument("--remote", default=None)
    parser.add_argument("--open", action="store_true", help="Open the web UI")
    return parser.parse_args()


def main() -> int:
    args = parse_args()
    store = Store(DB_PATH)
    initial: dict[str, str] = {}
    if args.rclone:
        initial["rclone_path"] = args.rclone
    if args.config:
        initial["config_path"] = args.config
    if args.remote:
        initial["remote_path"] = args.remote
    if initial:
        store.update_settings(initial)

    Handler.state = AppState(store=store)
    server = ThreadingHTTPServer((args.host, args.port), Handler)
    url = f"http://{args.host}:{args.port}/"
    print(f"MiraiCinema running at {url}")
    print(f"Database: {DB_PATH}")
    if args.open:
        threading.Timer(0.5, lambda: webbrowser.open(url)).start()
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        stop_rclone_serve(store.get_settings())
        server.server_close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
