const tauriInvoke = window.__TAURI__?.core?.invoke;
let playerActive = false;
let surfaceSyncTimer = 0;

const els = {
  subtitle: document.querySelector("#subtitle"),
  refreshBtn: document.querySelector("#refreshBtn"),
  projectDir: document.querySelector("#projectDir"),
  dataDir: document.querySelector("#dataDir"),
  notes: document.querySelector("#notes"),
  libmpvCard: document.querySelector("#libmpvCard"),
  rcloneCard: document.querySelector("#rcloneCard"),
  goCard: document.querySelector("#goCard"),
  configPath: document.querySelector("#configPath"),
  remotePath: document.querySelector("#remotePath"),
  saveSettingsBtn: document.querySelector("#saveSettingsBtn"),
  scanBtn: document.querySelector("#scanBtn"),
  scanState: document.querySelector("#scanState"),
  libraryMeta: document.querySelector("#libraryMeta"),
  searchInput: document.querySelector("#searchInput"),
  videoList: document.querySelector("#videoList"),
  playerStatus: document.querySelector("#playerStatus"),
  playerTitle: document.querySelector("#playerTitle"),
  videoSurface: document.querySelector("#videoSurface"),
  pauseBtn: document.querySelector("#pauseBtn"),
  resumeBtn: document.querySelector("#resumeBtn"),
  backBtn: document.querySelector("#backBtn"),
  forwardBtn: document.querySelector("#forwardBtn"),
  stopBtn: document.querySelector("#stopBtn"),
  volumeSlider: document.querySelector("#volumeSlider"),
};

function setCard(card, probe) {
  card.classList.toggle("ok", Boolean(probe.ok));
  card.classList.toggle("bad", !probe.ok);
  card.querySelector(".detail").textContent = probe.detail || "无详情";
  card.querySelector(".path").textContent = probe.path || "";
}

function renderStatus(status) {
  els.subtitle.textContent = `${status.app_name} ${status.version}`;
  els.projectDir.textContent = status.project_dir;
  els.dataDir.textContent = status.data_dir;
  setCard(els.libmpvCard, status.libmpv);
  setCard(els.rcloneCard, status.rclone);
  setCard(els.goCard, status.go);
  els.notes.innerHTML = "";
  for (const note of status.notes || []) {
    const item = document.createElement("li");
    item.textContent = note;
    els.notes.appendChild(item);
  }
}

async function refreshStatus() {
  els.refreshBtn.disabled = true;
  try {
    if (!tauriInvoke) {
      throw new Error("当前页面没有运行在 Tauri 中");
    }
    const status = await tauriInvoke("desktop_status");
    renderStatus(status);
  } catch (error) {
    renderStatus({
      app_name: "MiraiCinema",
      version: "0.1.0",
      project_dir: "-",
      data_dir: "-",
      libmpv: { ok: false, detail: error.message || String(error), path: "" },
      rclone: { ok: false, detail: "未检测", path: "" },
      go: { ok: false, detail: "未检测", path: "" },
      notes: ["Tauri 命令调用失败。"],
    });
  } finally {
    els.refreshBtn.disabled = false;
  }
}

function settingsPayload() {
  return {
    configPath: els.configPath.value.trim(),
    remotePath: els.remotePath.value.trim(),
  };
}

function fillSettings(settings) {
  els.configPath.value = settings.configPath || "";
  els.remotePath.value = settings.remotePath || "";
}

async function loadSettings() {
  if (!tauriInvoke) {
    return;
  }
  const settings = await tauriInvoke("get_settings");
  fillSettings(settings);
}

async function saveSettings() {
  els.saveSettingsBtn.disabled = true;
  els.scanState.textContent = "正在保存";
  try {
    const settings = await tauriInvoke("save_settings", {
      settings: settingsPayload(),
    });
    fillSettings(settings);
    els.scanState.textContent = "设置已保存";
  } catch (error) {
    els.scanState.textContent = error.message || String(error);
  } finally {
    els.saveSettingsBtn.disabled = false;
  }
}

async function scanVideos() {
  els.scanBtn.disabled = true;
  els.saveSettingsBtn.disabled = true;
  els.scanState.textContent = "正在扫描";
  try {
    const result = await tauriInvoke("scan_videos", {
      settings: settingsPayload(),
    });
    const truncated = result.truncated ? "，结果已截断" : "";
    els.scanState.textContent = `已索引 ${result.indexed} 个视频，跳过 ${result.skipped} 项，移除 ${result.removed} 项${truncated}`;
    await loadVideos();
  } catch (error) {
    els.scanState.textContent = error.message || String(error);
  } finally {
    els.scanBtn.disabled = false;
    els.saveSettingsBtn.disabled = false;
  }
}

function mediaLabel(video) {
  if (video.media_type === "tv") {
    const season = video.season_number
      ? `S${String(video.season_number).padStart(2, "0")}`
      : "Season";
    const episode = video.episode_number
      ? `E${String(video.episode_number).padStart(2, "0")}`
      : "Episode";
    return `${season}${episode}`;
  }
  return video.release_year || video.media_type || "Video";
}

function formatBytes(value) {
  const units = ["B", "KB", "MB", "GB", "TB"];
  let size = Number(value || 0);
  let unit = 0;
  while (size >= 1024 && unit < units.length - 1) {
    size /= 1024;
    unit += 1;
  }
  return `${size.toFixed(unit ? 1 : 0)} ${units[unit]}`;
}

function setPlayerEnabled(enabled) {
  for (const control of [
    els.pauseBtn,
    els.resumeBtn,
    els.backBtn,
    els.forwardBtn,
    els.stopBtn,
    els.volumeSlider,
  ]) {
    control.disabled = !enabled;
  }
}

function setPlayerInfo(status, title) {
  els.playerStatus.textContent = status;
  if (title) {
    els.playerTitle.textContent = title;
  }
}

function playerSurfaceBounds(visible) {
  const rect = els.videoSurface.getBoundingClientRect();
  const scale = window.devicePixelRatio || 1;
  const inViewport =
    rect.right > 0 &&
    rect.bottom > 0 &&
    rect.left < window.innerWidth &&
    rect.top < window.innerHeight;
  return {
    x: rect.left * scale,
    y: rect.top * scale,
    width: rect.width * scale,
    height: rect.height * scale,
    visible: Boolean(visible && inViewport),
  };
}

async function syncPlayerSurface(visible = playerActive) {
  if (!tauriInvoke) {
    return;
  }
  await tauriInvoke("set_player_surface", {
    bounds: playerSurfaceBounds(visible),
  });
}

function scheduleSurfaceSync() {
  window.clearTimeout(surfaceSyncTimer);
  surfaceSyncTimer = window.setTimeout(() => {
    syncPlayerSurface().catch((error) => {
      els.scanState.textContent = error.message || String(error);
    });
  }, 80);
}

function renderVideos(payload) {
  els.libraryMeta.textContent = `${payload.total} 个视频 · ${payload.database}`;
  els.videoList.innerHTML = "";
  if (!payload.items.length) {
    const empty = document.createElement("div");
    empty.className = "empty-list";
    empty.textContent = "没有匹配的视频";
    els.videoList.appendChild(empty);
    return;
  }

  for (const video of payload.items) {
    const item = document.createElement("article");
    item.className = "video-item";

    if (video.poster_url) {
      const poster = document.createElement("img");
      poster.className = "video-poster";
      poster.src = video.poster_url;
      poster.alt = "";
      item.appendChild(poster);
    } else {
      const poster = document.createElement("div");
      poster.className = "video-poster placeholder";
      poster.textContent = "MiraiCinema";
      item.appendChild(poster);
    }

    const body = document.createElement("div");
    body.className = "video-body";

    const title = document.createElement("h3");
    title.textContent = video.title;
    body.appendChild(title);

    const meta = document.createElement("p");
    meta.className = "video-meta";
    meta.textContent = `${mediaLabel(video)} · ${formatBytes(video.size)} · ${video.metadata_status}`;
    body.appendChild(meta);

    const path = document.createElement("p");
    path.className = "video-path";
    path.textContent = video.rel_path || video.name;
    body.appendChild(path);

    if (video.overview) {
      const overview = document.createElement("p");
      overview.className = "video-overview";
      overview.textContent = video.overview;
      body.appendChild(overview);
    }

    const actions = document.createElement("div");
    actions.className = "video-actions";
    const playBtn = document.createElement("button");
    playBtn.type = "button";
    playBtn.textContent = "播放";
    playBtn.addEventListener("click", () => playVideo(video.id, playBtn));
    actions.appendChild(playBtn);
    body.appendChild(actions);

    item.appendChild(body);
    els.videoList.appendChild(item);
  }
}

async function playVideo(id, button) {
  if (!tauriInvoke) {
    return;
  }
  button.disabled = true;
  els.scanState.textContent = "正在打开播放器";
  try {
    await syncPlayerSurface(true);
    const result = await tauriInvoke("play_video", { id });
    playerActive = true;
    els.scanState.textContent = `正在播放：${result.title}`;
    setPlayerEnabled(true);
    setPlayerInfo("正在播放", result.title);
    scheduleSurfaceSync();
  } catch (error) {
    playerActive = false;
    await syncPlayerSurface(false).catch(() => {});
    els.scanState.textContent = error.message || String(error);
    setPlayerInfo("播放失败", "");
  } finally {
    button.disabled = false;
  }
}

async function pausePlayer(paused) {
  if (!tauriInvoke) {
    return;
  }
  try {
    await tauriInvoke("player_pause", { paused });
    setPlayerInfo(paused ? "已暂停" : "正在播放", "");
  } catch (error) {
    els.scanState.textContent = error.message || String(error);
  }
}

async function seekPlayer(seconds) {
  if (!tauriInvoke) {
    return;
  }
  try {
    await tauriInvoke("player_seek", { seconds });
    setPlayerInfo(seconds > 0 ? "快进 30 秒" : "后退 30 秒", "");
  } catch (error) {
    els.scanState.textContent = error.message || String(error);
  }
}

async function setPlayerVolume() {
  if (!tauriInvoke) {
    return;
  }
  try {
    await tauriInvoke("player_set_volume", {
      volume: Number(els.volumeSlider.value),
    });
  } catch (error) {
    els.scanState.textContent = error.message || String(error);
  }
}

async function stopPlayer() {
  if (!tauriInvoke) {
    return;
  }
  try {
    await tauriInvoke("player_stop");
    playerActive = false;
    setPlayerEnabled(false);
    setPlayerInfo("未播放", "选择一个视频开始播放");
    await syncPlayerSurface(false);
  } catch (error) {
    els.scanState.textContent = error.message || String(error);
  }
}

async function loadVideos() {
  if (!tauriInvoke) {
    return;
  }
  const payload = await tauriInvoke("list_videos", {
    query: els.searchInput.value.trim(),
    limit: 300,
  });
  renderVideos(payload);
}

let searchTimer = 0;
els.searchInput.addEventListener("input", () => {
  window.clearTimeout(searchTimer);
  searchTimer = window.setTimeout(() => {
    loadVideos().catch((error) => {
      els.libraryMeta.textContent = error.message || String(error);
    });
  }, 160);
});

els.refreshBtn.addEventListener("click", refreshStatus);
els.saveSettingsBtn.addEventListener("click", saveSettings);
els.scanBtn.addEventListener("click", scanVideos);
els.pauseBtn.addEventListener("click", () => pausePlayer(true));
els.resumeBtn.addEventListener("click", () => pausePlayer(false));
els.backBtn.addEventListener("click", () => seekPlayer(-30));
els.forwardBtn.addEventListener("click", () => seekPlayer(30));
els.stopBtn.addEventListener("click", stopPlayer);
els.volumeSlider.addEventListener("change", setPlayerVolume);
window.addEventListener("resize", scheduleSurfaceSync);
window.addEventListener("scroll", scheduleSurfaceSync, true);
refreshStatus();
loadSettings().catch((error) => {
  els.scanState.textContent = error.message || String(error);
});
loadVideos().catch((error) => {
  els.libraryMeta.textContent = error.message || String(error);
});
syncPlayerSurface(false).catch(() => {});
