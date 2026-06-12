const tauriInvoke = window.__TAURI__?.core?.invoke;
const tauriListen = window.__TAURI__?.event?.listen;
let playerActive = false;
let surfaceSyncFrame = 0;
let surfaceTrackingTimer = 0;
let lastSurfaceKey = "";
let surfaceSyncSuspended = false;
let surfaceSyncPending = false;
let fullscreenSurfaceTimers = [];
let playerStateTimer = 0;
let progressDragging = false;
let lastPlayerState = null;
let playerFillWindow = false;
let playerFullscreen = false;
let playerPaused = false;
let fullscreenProgressHideTimer = 0;
let fullscreenPointerTimer = 0;
let lastFullscreenPointerKey = "";
let keyboardArrowHold = null;
let runtimePreparePending = false;
let runtimePrepared = false;
let scanJobPolling = false;
let activePage = "library";
let libraryRefreshInFlight = false;
let libraryRefreshDirty = false;
let lastMetadataLibraryRefreshAt = 0;
let lastMetadataLibraryRefreshDone = -1;
let pointerHold = null;

const METADATA_LIBRARY_REFRESH_INTERVAL_MS = 2500;
const KEYBOARD_ARROW_HOLD_MS = 280;
const FULLSCREEN_PROGRESS_GUTTER = 56;

const els = {
  subtitle: document.querySelector("#subtitle"),
  pageTabs: [...document.querySelectorAll(".page-tab")],
  pages: [...document.querySelectorAll(".page-view")],
  refreshBtn: document.querySelector("#refreshBtn"),
  projectDir: document.querySelector("#projectDir"),
  dataDir: document.querySelector("#dataDir"),
  notes: document.querySelector("#notes"),
  libmpvCard: document.querySelector("#libmpvCard"),
  rcloneCard: document.querySelector("#rcloneCard"),
  goCard: document.querySelector("#goCard"),
  configPath: document.querySelector("#configPath"),
  remotePath: document.querySelector("#remotePath"),
  llmApiKey: document.querySelector("#llmApiKey"),
  llmBaseUrl: document.querySelector("#llmBaseUrl"),
  llmModel: document.querySelector("#llmModel"),
  llmRpm: document.querySelector("#llmRpm"),
  tmdbApiKey: document.querySelector("#tmdbApiKey"),
  tmdbLanguage: document.querySelector("#tmdbLanguage"),
  metadataWorkers: document.querySelector("#metadataWorkers"),
  systemProxyEnabled: document.querySelector("#systemProxyEnabled"),
  manualProxyUrl: document.querySelector("#manualProxyUrl"),
  vfsCacheDir: document.querySelector("#vfsCacheDir"),
  vfsCacheMaxSize: document.querySelector("#vfsCacheMaxSize"),
  vfsCacheMaxAge: document.querySelector("#vfsCacheMaxAge"),
  saveSettingsBtn: document.querySelector("#saveSettingsBtn"),
  reloadProxyBtn: document.querySelector("#reloadProxyBtn"),
  scanBtn: document.querySelector("#scanBtn"),
  scanState: document.querySelector("#scanState"),
  scanJobPanel: document.querySelector("#scanJobPanel"),
  scanJobTitle: document.querySelector("#scanJobTitle"),
  scanJobPhase: document.querySelector("#scanJobPhase"),
  scanJobPercent: document.querySelector("#scanJobPercent"),
  scanJobProgress: document.querySelector("#scanJobProgress"),
  scanJobLog: document.querySelector("#scanJobLog"),
  cancelScanBtn: document.querySelector("#cancelScanBtn"),
  metadataBtn: document.querySelector("#metadataBtn"),
  metadataFull: document.querySelector("#metadataFull"),
  metadataMissingOnly: document.querySelector("#metadataMissingOnly"),
  metadataState: document.querySelector("#metadataState"),
  metadataJobPanel: document.querySelector("#metadataJobPanel"),
  metadataJobTitle: document.querySelector("#metadataJobTitle"),
  metadataJobPhase: document.querySelector("#metadataJobPhase"),
  metadataJobPercent: document.querySelector("#metadataJobPercent"),
  metadataJobProgress: document.querySelector("#metadataJobProgress"),
  metadataJobLog: document.querySelector("#metadataJobLog"),
  cancelMetadataBtn: document.querySelector("#cancelMetadataBtn"),
  settingsState: document.querySelector("#settingsState"),
  libraryMeta: document.querySelector("#libraryMeta"),
  searchInput: document.querySelector("#searchInput"),
  videoList: document.querySelector("#videoList"),
  playerStatus: document.querySelector("#playerStatus"),
  playerTitle: document.querySelector("#playerTitle"),
  playerPanel: document.querySelector(".player-panel"),
  videoSurface: document.querySelector("#videoSurface"),
  playerOverlay: document.querySelector("#playerOverlay"),
  pauseBtn: document.querySelector("#pauseBtn"),
  resumeBtn: document.querySelector("#resumeBtn"),
  backBtn: document.querySelector("#backBtn"),
  forwardBtn: document.querySelector("#forwardBtn"),
  stopBtn: document.querySelector("#stopBtn"),
  fillWindowBtn: document.querySelector("#fillWindowBtn"),
  fullscreenBtn: document.querySelector("#fullscreenBtn"),
  progressSlider: document.querySelector("#progressSlider"),
  playerTime: document.querySelector("#playerTime"),
  volumeSlider: document.querySelector("#volumeSlider"),
  audioTrackSelect: document.querySelector("#audioTrackSelect"),
  subtitleTrackSelect: document.querySelector("#subtitleTrackSelect"),
  subtitlePathInput: document.querySelector("#subtitlePathInput"),
  loadSubtitleBtn: document.querySelector("#loadSubtitleBtn"),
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

function setPage(pageName) {
  activePage = pageName;
  for (const tab of els.pageTabs) {
    tab.classList.toggle("is-active", tab.dataset.page === pageName);
  }
  for (const page of els.pages) {
    page.classList.toggle("is-active", page.id === `${pageName}Page`);
  }
  if (pageName === "library") {
    scheduleSurfaceSync();
    if (libraryRefreshDirty) {
      refreshLibraryVideos().catch((error) => {
        els.libraryMeta.textContent = error.message || String(error);
      });
    }
  } else {
    syncPlayerSurface(false).catch(() => {});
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
    llmApiKey: els.llmApiKey.value.trim(),
    llmBaseUrl: els.llmBaseUrl.value.trim(),
    llmModel: els.llmModel.value.trim(),
    llmRpm: els.llmRpm.value.trim(),
    tmdbApiKey: els.tmdbApiKey.value.trim(),
    tmdbLanguage: els.tmdbLanguage.value.trim(),
    metadataWorkers: els.metadataWorkers.value.trim(),
    systemProxyEnabled: els.systemProxyEnabled.checked ? "1" : "0",
    manualProxyUrl: els.manualProxyUrl.value.trim(),
    vfsCacheDir: els.vfsCacheDir.value.trim(),
    vfsCacheMaxSize: els.vfsCacheMaxSize.value.trim(),
    vfsCacheMaxAge: els.vfsCacheMaxAge.value.trim(),
  };
}

function fillSettings(settings) {
  els.configPath.value = settings.configPath || "";
  els.remotePath.value = settings.remotePath || "";
  els.llmApiKey.value = settings.llmApiKey || "";
  els.llmBaseUrl.value = settings.llmBaseUrl || "";
  els.llmModel.value = settings.llmModel || "";
  els.llmRpm.value = settings.llmRpm || "";
  els.tmdbApiKey.value = settings.tmdbApiKey || "";
  els.tmdbLanguage.value = settings.tmdbLanguage || "";
  els.metadataWorkers.value = settings.metadataWorkers || "";
  els.systemProxyEnabled.checked = settings.systemProxyEnabled === "1";
  els.manualProxyUrl.value = settings.manualProxyUrl || "";
  els.vfsCacheDir.value = settings.vfsCacheDir || "";
  els.vfsCacheMaxSize.value = settings.vfsCacheMaxSize || "";
  els.vfsCacheMaxAge.value = settings.vfsCacheMaxAge || "";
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
  els.reloadProxyBtn.disabled = true;
  els.settingsState.textContent = "正在保存";
  try {
    const settings = await tauriInvoke("save_settings", {
      settings: settingsPayload(),
    });
    fillSettings(settings);
    els.settingsState.textContent = "配置已保存";
    runtimePrepared = false;
  } catch (error) {
    els.settingsState.textContent = error.message || String(error);
  } finally {
    els.saveSettingsBtn.disabled = false;
    els.reloadProxyBtn.disabled = false;
  }
}

async function reloadProxy() {
  els.reloadProxyBtn.disabled = true;
  els.saveSettingsBtn.disabled = true;
  els.settingsState.textContent = "正在重载网络代理";
  try {
    const settings = await tauriInvoke("reload_proxy", {
      settings: settingsPayload(),
    });
    fillSettings(settings);
    runtimePrepared = false;
    els.settingsState.textContent = "网络代理已重载";
  } catch (error) {
    els.settingsState.textContent = error.message || String(error);
  } finally {
    els.reloadProxyBtn.disabled = false;
    els.saveSettingsBtn.disabled = false;
  }
}

async function scanVideos() {
  els.scanBtn.disabled = true;
  els.saveSettingsBtn.disabled = true;
  els.reloadProxyBtn.disabled = true;
  els.scanState.textContent = "扫描任务已提交";
  try {
    const snapshot = await tauriInvoke("start_scan_videos", {
      settings: settingsPayload(),
    });
    renderScanJob(snapshot);
    await pollScanJobUntilDone();
  } catch (error) {
    els.scanState.textContent = error.message || String(error);
    setScanBusy(false);
  }
}

async function refreshMetadata() {
  setScanBusy(true);
  els.metadataState.textContent = "元数据任务已提交";
  try {
    const snapshot = await tauriInvoke("start_metadata_refresh", {
      settings: settingsPayload(),
      options: {
        full: els.metadataFull.checked,
        missingOnly: els.metadataMissingOnly.checked,
      },
    });
    renderScanJob(snapshot);
    await pollScanJobUntilDone();
  } catch (error) {
    els.metadataState.textContent = error.message || String(error);
    setScanBusy(false);
  }
}

function setScanBusy(busy) {
  els.scanBtn.disabled = busy;
  els.metadataBtn.disabled = busy;
  els.metadataFull.disabled = busy;
  els.metadataMissingOnly.disabled = busy;
  els.saveSettingsBtn.disabled = busy;
  els.reloadProxyBtn.disabled = busy;
  els.cancelScanBtn.disabled = !busy;
  els.cancelMetadataBtn.disabled = !busy;
}

function jobPanelForKind(kind) {
  if (kind === "metadata") {
    return {
      panel: els.metadataJobPanel,
      title: els.metadataJobTitle,
      phase: els.metadataJobPhase,
      percentLabel: els.metadataJobPercent,
      progress: els.metadataJobProgress,
      log: els.metadataJobLog,
      state: els.metadataState,
      fallbackTitle: "元数据进度",
      runningText: "正在刷新元数据",
      errorText: "元数据任务失败",
      canceledText: "元数据任务已终止",
    };
  }
  return {
    panel: els.scanJobPanel,
    title: els.scanJobTitle,
    phase: els.scanJobPhase,
    percentLabel: els.scanJobPercent,
    progress: els.scanJobProgress,
    log: els.scanJobLog,
    state: els.scanState,
    fallbackTitle: "扫描进度",
    runningText: "正在扫描",
    errorText: "扫描任务失败",
    canceledText: "扫描任务已终止",
  };
}

function renderJobPanel(parts, job) {
  parts.panel.classList.remove("hidden");
  parts.title.textContent = job.title || parts.fallbackTitle;
  parts.phase.textContent = job.message || job.phase || "";
  const percent = Number(job.percent || 0);
  parts.progress.value = percent;
  parts.percentLabel.textContent = job.total
    ? `${percent}% (${job.done || 0}/${job.total})`
    : job.status === "running" || job.status === "canceling"
      ? "运行中"
      : `${percent}%`;
  parts.log.textContent = (job.logs || []).join("\n");
  parts.log.scrollTop = parts.log.scrollHeight;
}

function renderScanJob(snapshot) {
  const job = snapshot?.job;
  if (!job) {
    els.scanJobPanel.classList.add("hidden");
    els.metadataJobPanel.classList.add("hidden");
    setScanBusy(false);
    return;
  }

  const parts = jobPanelForKind(job.kind);
  const inactive = jobPanelForKind(job.kind === "metadata" ? "scan" : "metadata");
  inactive.panel.classList.add("hidden");
  renderJobPanel(parts, job);
  setScanBusy(job.status === "running" || job.status === "canceling");

  if (job.status === "done") {
    parts.state.textContent =
      job.kind === "metadata"
        ? metadataSummaryMessage(job.summary || {})
        : scanSummaryMessage(job.summary || {});
  } else if (job.status === "error") {
    parts.state.textContent = job.message || parts.errorText;
  } else if (job.status === "canceled") {
    parts.state.textContent = job.message || parts.canceledText;
  } else {
    parts.state.textContent = job.message || parts.runningText;
  }
}

async function pollScanJobUntilDone() {
  if (scanJobPolling) {
    return;
  }
  scanJobPolling = true;
  try {
    while (true) {
      const snapshot = await tauriInvoke("scan_job_status");
      renderScanJob(snapshot);
      await refreshLibraryForMetadataJob(snapshot);
      if (!snapshot.running) {
        await refreshLibraryVideos();
        return;
      }
      await sleep(1000);
    }
  } finally {
    scanJobPolling = false;
  }
}

function scanSummaryMessage(result) {
  const truncated = result.truncated ? "，结果已截断" : "";
  return `已索引 ${result.indexed || 0} 个视频，跳过 ${result.skipped || 0} 项，移除 ${result.removed || 0} 项${truncated}`;
}

function metadataSummaryMessage(result) {
  const failed = result.metadata_failed ? `，失败 ${result.metadata_failed} 个` : "";
  return `元数据完成 ${result.metadata_done || 0}/${result.metadata_total || 0} 个${failed}`;
}

async function refreshLibraryForMetadataJob(snapshot) {
  const job = snapshot?.job;
  if (job?.kind !== "metadata") {
    return;
  }
  const done = Number(job.done || 0);
  const now = Date.now();
  const running = job.status === "running" || job.status === "canceling";
  if (running) {
    if (
      done === lastMetadataLibraryRefreshDone &&
      now - lastMetadataLibraryRefreshAt < METADATA_LIBRARY_REFRESH_INTERVAL_MS
    ) {
      return;
    }
    if (now - lastMetadataLibraryRefreshAt < METADATA_LIBRARY_REFRESH_INTERVAL_MS) {
      libraryRefreshDirty = true;
      return;
    }
  }

  lastMetadataLibraryRefreshAt = now;
  lastMetadataLibraryRefreshDone = done;
  if (activePage !== "library") {
    libraryRefreshDirty = true;
    return;
  }
  try {
    await refreshLibraryVideos();
  } catch (error) {
    els.libraryMeta.textContent = error.message || String(error);
  }
}

async function cancelScanJob() {
  try {
    const snapshot = await tauriInvoke("cancel_scan_job");
    renderScanJob(snapshot);
    pollScanJobUntilDone().catch((error) => {
      jobPanelForKind(snapshot?.job?.kind).state.textContent = error.message || String(error);
    });
  } catch (error) {
    const kind = els.metadataJobPanel.classList.contains("hidden") ? "scan" : "metadata";
    jobPanelForKind(kind).state.textContent = error.message || String(error);
  }
}

function sleep(ms) {
  return new Promise((resolve) => window.setTimeout(resolve, ms));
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

function formatRate(value) {
  return `${formatBytes(value)}/s`;
}

function setPlayerEnabled(enabled) {
  for (const control of [
    els.pauseBtn,
    els.resumeBtn,
    els.backBtn,
    els.forwardBtn,
    els.stopBtn,
    els.fillWindowBtn,
    els.fullscreenBtn,
    els.progressSlider,
    els.volumeSlider,
    els.audioTrackSelect,
    els.subtitleTrackSelect,
    els.loadSubtitleBtn,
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

function formatTime(seconds) {
  seconds = Math.max(0, Number(seconds || 0));
  const total = Math.floor(seconds);
  const hours = Math.floor(total / 3600);
  const minutes = Math.floor((total % 3600) / 60);
  const rest = total % 60;
  if (hours) {
    return `${hours}:${String(minutes).padStart(2, "0")}:${String(rest).padStart(2, "0")}`;
  }
  return `${String(minutes).padStart(2, "0")}:${String(rest).padStart(2, "0")}`;
}

function updateProgressPreview() {
  const duration = lastPlayerState?.duration || 0;
  const position = duration ? (Number(els.progressSlider.value) / 1000) * duration : 0;
  els.playerTime.textContent = `${formatTime(position)} / ${formatTime(duration)}`;
}

function trackKey(tracks, currentValue) {
  return `${currentValue}|${tracks
    .map((track) => `${track.id}:${track.label}:${track.selected}`)
    .join("|")}`;
}

function renderTrackSelect(select, tracks, currentValue, defaults) {
  const key = trackKey(tracks, currentValue);
  if (select.dataset.trackKey !== key) {
    select.innerHTML = "";
    for (const item of defaults) {
      const option = document.createElement("option");
      option.value = item.value;
      option.textContent = item.label;
      select.appendChild(option);
    }
    for (const track of tracks) {
      const option = document.createElement("option");
      option.value = track.id;
      option.textContent = track.label;
      select.appendChild(option);
    }
    select.dataset.trackKey = key;
  }
  select.value = currentValue;
  if (select.value !== currentValue && tracks.some((track) => track.selected)) {
    select.value = tracks.find((track) => track.selected).id;
  }
}

function resetPlayerStateUi() {
  lastPlayerState = null;
  playerPaused = false;
  els.progressSlider.value = 0;
  els.playerTime.textContent = "00:00 / 00:00";
  renderTrackSelect(els.audioTrackSelect, [], "auto", [
    { value: "auto", label: "自动" },
    { value: "no", label: "无音频" },
  ]);
  renderTrackSelect(els.subtitleTrackSelect, [], "no", [
    { value: "no", label: "关闭" },
    { value: "auto", label: "自动" },
  ]);
}

function renderPlayerState(state) {
  lastPlayerState = state;
  playerPaused = Boolean(state.paused);
  const duration = Number(state.duration || 0);
  const position = Number(state.position || 0);
  els.progressSlider.disabled = !state.active || !duration;
  if (!progressDragging) {
    els.progressSlider.value = duration ? Math.round((position / duration) * 1000) : 0;
    els.playerTime.textContent = `${formatTime(position)} / ${formatTime(duration)}`;
  }
  if (Number.isFinite(Number(state.volume))) {
    els.volumeSlider.value = Math.round(Number(state.volume));
  }
  renderTrackSelect(els.audioTrackSelect, state.audioTracks || [], state.audioTrackId || "auto", [
    { value: "auto", label: "自动" },
    { value: "no", label: "无音频" },
  ]);
  renderTrackSelect(
    els.subtitleTrackSelect,
    state.subtitleTracks || [],
    state.subtitleTrackId || "no",
    [
      { value: "no", label: "关闭" },
      { value: "auto", label: "自动" },
    ],
  );
  const status = state.paused ? "已暂停" : "正在播放";
  els.playerStatus.textContent = `${status} · rclone缓存 ${formatRate(state.rcloneSpeedBps)}`;
}

function fullscreenProgressVisible() {
  return (
    playerFullscreen &&
    (document.body.classList.contains("player-fullscreen-progress-visible") ||
      progressDragging ||
      els.playerOverlay.matches(":focus-within"))
  );
}

function setFullscreenProgressVisible(visible) {
  const shouldShow = Boolean(visible && playerFullscreen);
  const changed =
    document.body.classList.contains("player-fullscreen-progress-visible") !== shouldShow;
  document.body.classList.toggle("player-fullscreen-progress-visible", shouldShow);
  if (changed && !playerFullscreen) {
    lastSurfaceKey = "";
    scheduleSurfaceSync();
  }
}

function hideFullscreenProgress() {
  window.clearTimeout(fullscreenProgressHideTimer);
  fullscreenProgressHideTimer = 0;
  if (!playerFullscreen || progressDragging || els.playerOverlay.matches(":focus-within")) {
    return;
  }
  setFullscreenProgressVisible(false);
}

function showFullscreenProgress() {
  if (!playerFullscreen) {
    return;
  }
  setFullscreenProgressVisible(true);
  window.clearTimeout(fullscreenProgressHideTimer);
  fullscreenProgressHideTimer = window.setTimeout(hideFullscreenProgress, 1600);
}

async function pollFullscreenPointer() {
  if (!playerFullscreen || !tauriInvoke) {
    return;
  }
  try {
    const position = await tauriInvoke("pointer_position");
    if (!position) {
      return;
    }
    const key = `${Math.round(position.x)}:${Math.round(position.y)}`;
    if (lastFullscreenPointerKey && key !== lastFullscreenPointerKey) {
      showFullscreenProgress();
    }
    lastFullscreenPointerKey = key;
  } catch {
    stopFullscreenPointerTracking();
  }
}

function startFullscreenPointerTracking() {
  if (fullscreenPointerTimer || !tauriInvoke) {
    return;
  }
  lastFullscreenPointerKey = "";
  pollFullscreenPointer();
  fullscreenPointerTimer = window.setInterval(pollFullscreenPointer, 120);
}

function stopFullscreenPointerTracking() {
  if (fullscreenPointerTimer) {
    window.clearInterval(fullscreenPointerTimer);
    fullscreenPointerTimer = 0;
  }
  lastFullscreenPointerKey = "";
}

function applyPlayerFullscreenUi(enabled) {
  playerFullscreen = enabled;
  document.body.classList.toggle("player-fullscreen", enabled);
  els.fullscreenBtn.textContent = enabled ? "退出全屏" : "全屏";
  window.clearTimeout(fullscreenProgressHideTimer);
  fullscreenProgressHideTimer = 0;
  if (enabled) {
    startFullscreenPointerTracking();
    showFullscreenProgress();
  } else {
    stopFullscreenPointerTracking();
    document.body.classList.remove("player-fullscreen-progress-visible");
  }
}

async function refreshPlayerState() {
  if (!tauriInvoke || !playerActive) {
    return;
  }
  const state = await tauriInvoke("player_state");
  if (!state.active) {
    return;
  }
  renderPlayerState(state);
}

function errorMessage(error) {
  return error?.message || String(error);
}

function isTextEditingTarget(target) {
  if (!target) {
    return false;
  }
  const tag = target.tagName?.toLowerCase();
  return (
    tag === "input" ||
    tag === "textarea" ||
    tag === "select" ||
    target.isContentEditable
  );
}

function playerSurfaceBounds(visible) {
  const rect = els.videoSurface.getBoundingClientRect();
  const overlayRect = els.playerOverlay?.getBoundingClientRect();
  let blockedBottom = 0;
  if (visible && playerActive && overlayRect && overlayRect.height > 0) {
    blockedBottom = playerFullscreen
      ? Math.max(FULLSCREEN_PROGRESS_GUTTER, Math.ceil(overlayRect.height + 8))
      : Math.max(0, rect.bottom - Math.max(rect.top, overlayRect.top - 8));
  }
  const height = Math.max(0, rect.height - blockedBottom);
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
    height: height * scale,
    visible: Boolean(visible && inViewport && height >= 2),
  };
}

function surfaceBoundsKey(bounds) {
  return [
    Math.round(bounds.x),
    Math.round(bounds.y),
    Math.round(bounds.width),
    Math.round(bounds.height),
    bounds.visible ? 1 : 0,
  ].join(":");
}

async function syncPlayerSurface(visible = playerActive) {
  if (!tauriInvoke) {
    return;
  }
  const bounds = playerSurfaceBounds(visible);
  const key = surfaceBoundsKey(bounds);
  if (key === lastSurfaceKey) {
    return;
  }
  await tauriInvoke("set_player_surface", {
    bounds,
  });
  lastSurfaceKey = key;
}

function clearFullscreenSurfaceTimers() {
  for (const timer of fullscreenSurfaceTimers) {
    window.clearTimeout(timer);
  }
  fullscreenSurfaceTimers = [];
}

function scheduleStableSurfaceSync(delays = [0, 120, 320]) {
  clearFullscreenSurfaceTimers();
  for (const delay of delays) {
    const timer = window.setTimeout(() => {
      fullscreenSurfaceTimers = fullscreenSurfaceTimers.filter((item) => item !== timer);
      lastSurfaceKey = "";
      scheduleSurfaceSync();
    }, delay);
    fullscreenSurfaceTimers.push(timer);
  }
}

async function preparePlaybackRuntime({ force = false } = {}) {
  if (!tauriInvoke) {
    return;
  }
  if (runtimePreparePending || (runtimePrepared && !force)) {
    return;
  }
  runtimePreparePending = true;
  if (force) {
    els.settingsState.textContent = "配置已保存，正在准备播放环境";
  }
  try {
    await syncPlayerSurface(false);
    await tauriInvoke("prepare_playback");
    runtimePrepared = true;
    if (force) {
      els.settingsState.textContent = "配置已保存，播放环境已准备";
    }
  } catch (error) {
    runtimePrepared = false;
    if (force) {
      els.settingsState.textContent = `配置已保存，播放预热失败：${errorMessage(error)}`;
    }
  } finally {
    runtimePreparePending = false;
  }
}

function scheduleSurfaceSync() {
  if (surfaceSyncSuspended) {
    surfaceSyncPending = true;
    return;
  }
  if (surfaceSyncFrame) {
    return;
  }
  surfaceSyncFrame = window.requestAnimationFrame(() => {
    surfaceSyncFrame = 0;
    syncPlayerSurface().catch((error) => {
      els.scanState.textContent = error.message || String(error);
    });
  });
}

function startSurfaceTracking() {
  if (surfaceTrackingTimer) {
    return;
  }
  surfaceTrackingTimer = window.setInterval(() => {
    if (playerActive) {
      scheduleSurfaceSync();
    }
  }, 120);
}

function stopSurfaceTracking() {
  if (!surfaceTrackingTimer) {
    return;
  }
  window.clearInterval(surfaceTrackingTimer);
  surfaceTrackingTimer = 0;
}

function startPlayerStatePolling() {
  if (playerStateTimer) {
    return;
  }
  refreshPlayerState().catch((error) => {
    els.scanState.textContent = errorMessage(error);
  });
  playerStateTimer = window.setInterval(() => {
    refreshPlayerState().catch((error) => {
      els.scanState.textContent = errorMessage(error);
    });
  }, 1000);
}

function stopPlayerStatePolling() {
  if (!playerStateTimer) {
    return;
  }
  window.clearInterval(playerStateTimer);
  playerStateTimer = 0;
}

function isTvVideo(video) {
  return (
    video.media_type === "tv" ||
    Boolean(video.season_number) ||
    Boolean(video.episode_number) ||
    Boolean(seasonFromPath(video.rel_path)) ||
    Boolean(episodeFromPath(video.rel_path))
  );
}

function seasonFor(video) {
  return Number(video.season_number || seasonFromPath(video.rel_path) || 1);
}

function episodeFor(video) {
  return Number(video.episode_number || episodeFromPath(video.rel_path) || 0);
}

function parseLooseNumber(value) {
  const text = String(value || "").trim();
  if (!text) {
    return null;
  }
  if (/^\d+$/.test(text)) {
    return Number(text);
  }
  const digits = {
    零: 0,
    一: 1,
    二: 2,
    两: 2,
    三: 3,
    四: 4,
    五: 5,
    六: 6,
    七: 7,
    八: 8,
    九: 9,
  };
  if (text === "十") {
    return 10;
  }
  const tenIndex = text.indexOf("十");
  if (tenIndex >= 0) {
    const left = text.slice(0, tenIndex);
    const right = text.slice(tenIndex + 1);
    const tens = left ? digits[left] || 0 : 1;
    return tens * 10 + (right ? digits[right] || 0 : 0);
  }
  return Object.prototype.hasOwnProperty.call(digits, text) ? digits[text] : null;
}

function seasonFromPath(path) {
  const match = String(path || "").match(
    /(?:season[\s._-]*(\d{1,2})|s(\d{1,2})|第?([零一二两三四五六七八九十\d]{1,3})[季部])/i,
  );
  return match ? parseLooseNumber(match[1] || match[2] || match[3]) : null;
}

function episodeFromPath(path) {
  const match = String(path || "").match(
    /(?:s\d{1,2}e(\d{1,3})|(?:^|[\s._-])e(?:p|pisode)?[\s._-]*(\d{1,3})|第([零一二两三四五六七八九十\d]{1,3})[集话話])/i,
  );
  return match ? parseLooseNumber(match[1] || match[2] || match[3]) : null;
}

function cleanSeriesTitle(value) {
  return String(value || "")
    .replace(/\.[a-z0-9]{2,5}$/i, "")
    .replace(/[[(（【][^\])）】]*(?:19|20)\d{2}[^\])）】]*[\])）】]/g, " ")
    .replace(
      /[[(（【][^\])）】]*(?:season\s*\d{1,2}|s\d{1,2}(?:e\d{1,3})?|第?[零一二三四五六七八九十百\d]{1,3}\s*[季部]|[零一二三四五六七八九十百\d]{1,3}\s*季)[^\])）】]*[\])）】]/gi,
      " ",
    )
    .replace(/(?:^|[\s._-])s\d{1,2}e\d{1,3}.*$/i, " ")
    .replace(/(?:^|[\s._-])s\d{1,2}(?:$|[\s._-]).*$/i, " ")
    .replace(/(?:^|[\s._-])season[\s._-]*\d{1,2}.*$/i, " ")
    .replace(/第?[零一二三四五六七八九十百\d]{1,3}\s*[季部].*$/i, " ")
    .replace(/[[(（【]?(?:19|20)\d{2}[\])）】]?/g, " ")
    .replace(/[._-]+/g, " ")
    .replace(/\s+/g, " ")
    .trim();
}

function isSeasonSegment(value) {
  return /^(?:season[\s._-]*\d{1,2}|s\d{1,2}|第?[零一二两三四五六七八九十\d]{1,3}[季部])$/i.test(
    String(value || "").trim(),
  );
}

function seriesTitleFromPath(video) {
  const parts = String(video.rel_path || video.name || "")
    .split(/[\\/]/)
    .filter(Boolean);
  if (!parts.length) {
    return "";
  }
  const directories = parts.slice(0, -1);
  const seasonIndex = directories.findIndex(isSeasonSegment);
  if (seasonIndex > 0) {
    return cleanSeriesTitle(directories[seasonIndex - 1]);
  }
  if (directories.length && !isSeasonSegment(directories[directories.length - 1])) {
    return cleanSeriesTitle(directories[directories.length - 1]);
  }
  return cleanSeriesTitle(parts[parts.length - 1]);
}

function seriesDisplayTitle(videos) {
  const first = videos[0] || {};
  return (
    cleanSeriesTitle(first.title) ||
    seriesTitleFromPath(first) ||
    first.title ||
    first.name ||
    "Series"
  );
}

function seriesGroupKey(video) {
  const title =
    cleanSeriesTitle(video.title) ||
    seriesTitleFromPath(video) ||
    video.title ||
    video.name ||
    video.rel_path;
  return String(title)
    .toLocaleLowerCase("zh-CN")
    .replace(/[\s:：,，.。'"“”‘’()[\]（）【】_-]+/g, "");
}

function groupedVideos(items) {
  const output = [];
  const series = new Map();
  for (const video of items) {
    if (!isTvVideo(video)) {
      output.push({ type: "video", video });
      continue;
    }
    const key = seriesGroupKey(video);
    if (!series.has(key)) {
      const group = { type: "series", key, videos: [] };
      series.set(key, group);
      output.push(group);
    }
    series.get(key).videos.push(video);
  }
  return output;
}

function createPoster(video, className) {
  if (video.poster_url) {
    const poster = document.createElement("img");
    poster.className = className;
    poster.src = video.poster_url;
    poster.alt = "";
    poster.loading = "lazy";
    return poster;
  }
  const poster = document.createElement("div");
  poster.className = `${className} placeholder`;
  poster.textContent = "MiraiCinema";
  return poster;
}

function hasMissingMetadata(video) {
  return String(video.metadata_status || "").trim().toLowerCase() !== "done";
}

function videoPathLabel(video) {
  const relPath = video.rel_path || video.name || "";
  return video.remote_path ? `${video.remote_path} / ${relPath}` : relPath;
}

function videoHistoryLabel(video) {
  const playCount = Number(video.play_count || 0);
  const position = Number(video.last_position || 0);
  const duration = Number(video.last_duration || 0);
  if (!playCount && position <= 0) {
    return "";
  }
  const progress =
    duration > 0
      ? `上次 ${formatTime(Math.min(position, duration))} / ${formatTime(duration)}`
      : position > 0
        ? `上次 ${formatTime(position)}`
        : "看过";
  return playCount > 0 ? `${progress} · ${playCount} 次` : progress;
}

function videoMetaLabel(video) {
  const parts = [mediaLabel(video), formatBytes(video.size), video.metadata_status];
  const history = videoHistoryLabel(video);
  if (history) {
    parts.push(history);
  }
  return parts.join(" · ");
}

function episodeMetaLabel(video) {
  const parts = [formatBytes(video.size), videoPathLabel(video)];
  const history = videoHistoryLabel(video);
  if (history) {
    parts.push(history);
  }
  return parts.join(" · ");
}

function appendMarkedTitle(element, text, missingMetadata) {
  element.textContent = "";
  if (missingMetadata) {
    const marker = document.createElement("span");
    marker.className = "metadata-missing-dot";
    marker.title = "元数据缺失或获取失败";
    marker.setAttribute("aria-label", "元数据缺失或获取失败");
    element.appendChild(marker);
  }
  element.appendChild(document.createTextNode(text));
}

function createPlayButton(video) {
  const playBtn = document.createElement("button");
  playBtn.type = "button";
  playBtn.textContent = "播放";
  playBtn.addEventListener("click", () => playVideo(video.id, playBtn));
  return playBtn;
}

function renderVideoActions(video) {
  const actions = document.createElement("div");
  actions.className = "video-actions";
  actions.appendChild(createPlayButton(video));
  return actions;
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

  for (const entry of groupedVideos(payload.items)) {
    els.videoList.appendChild(
      entry.type === "series"
        ? renderSeriesGroup(entry.videos)
        : renderSingleVideo(entry.video),
    );
  }
}

function renderSingleVideo(video) {
  const item = document.createElement("article");
  item.className = "video-item";
  item.appendChild(createPoster(video, "video-poster"));

  const body = document.createElement("div");
  body.className = "video-body";

  const title = document.createElement("h3");
  appendMarkedTitle(title, video.title, hasMissingMetadata(video));
  body.appendChild(title);

  const meta = document.createElement("p");
  meta.className = "video-meta";
  meta.textContent = videoMetaLabel(video);
  body.appendChild(meta);

  const path = document.createElement("p");
  path.className = "video-path";
  path.textContent = videoPathLabel(video);
  body.appendChild(path);

  if (video.overview) {
    const overview = document.createElement("p");
    overview.className = "video-overview";
    overview.textContent = video.overview;
    body.appendChild(overview);
  }

  body.appendChild(renderVideoActions(video));
  item.appendChild(body);
  return item;
}

function renderSeriesGroup(videos) {
  const sorted = [...videos].sort(
    (a, b) => seasonFor(a) - seasonFor(b) || episodeFor(a) - episodeFor(b),
  );
  const posterSource = sorted.find((video) => video.poster_url) || sorted[0];
  const bySeason = new Map();
  for (const video of sorted) {
    const season = seasonFor(video);
    if (!bySeason.has(season)) {
      bySeason.set(season, []);
    }
    bySeason.get(season).push(video);
  }

  const group = document.createElement("article");
  group.className = "series-group is-collapsed";

  const header = document.createElement("div");
  header.className = "series-header";
  header.tabIndex = 0;
  header.setAttribute("role", "button");
  header.appendChild(createPoster(posterSource, "series-poster"));

  const titleWrap = document.createElement("div");
  titleWrap.className = "series-title";
  const title = document.createElement("h3");
  appendMarkedTitle(title, seriesDisplayTitle(sorted), sorted.some(hasMissingMetadata));
  const meta = document.createElement("p");
  meta.className = "video-meta";
  meta.textContent = `${bySeason.size} 季 · ${sorted.length} 集`;
  titleWrap.append(title, meta);
  header.appendChild(titleWrap);

  const toggle = document.createElement("button");
  toggle.className = "series-toggle";
  toggle.type = "button";
  toggle.textContent = "展开";
  header.appendChild(toggle);
  group.appendChild(header);

  const content = document.createElement("div");
  content.className = "series-content";
  for (const [season, episodes] of bySeason) {
    content.appendChild(renderSeasonBlock(season, episodes));
  }
  group.appendChild(content);

  function setCollapsed(collapsed) {
    group.classList.toggle("is-collapsed", collapsed);
    toggle.textContent = collapsed ? "展开" : "收起";
  }

  function toggleGroup() {
    setCollapsed(!group.classList.contains("is-collapsed"));
  }

  header.addEventListener("click", toggleGroup);
  toggle.addEventListener("click", (event) => {
    event.stopPropagation();
    toggleGroup();
  });
  header.addEventListener("keydown", (event) => {
    if (event.key === "Enter" || event.key === " ") {
      event.preventDefault();
      toggleGroup();
    }
  });

  return group;
}

function renderSeasonBlock(season, episodes) {
  const block = document.createElement("section");
  block.className = "season-block is-collapsed";

  const header = document.createElement("div");
  header.className = "season-header";
  header.tabIndex = 0;
  header.setAttribute("role", "button");

  const title = document.createElement("h4");
  title.textContent = `Season ${String(season).padStart(2, "0")}`;
  const meta = document.createElement("span");
  meta.className = "season-meta";
  meta.textContent = `${episodes.length} 集`;
  const toggle = document.createElement("button");
  toggle.className = "season-toggle";
  toggle.type = "button";
  toggle.textContent = "展开";
  header.append(title, meta, toggle);
  block.appendChild(header);

  const list = document.createElement("div");
  list.className = "season-episodes";
  for (const video of episodes) {
    list.appendChild(renderEpisodeRow(video));
  }
  block.appendChild(list);

  function setCollapsed(collapsed) {
    block.classList.toggle("is-collapsed", collapsed);
    toggle.textContent = collapsed ? "展开" : "收起";
  }

  function toggleSeason() {
    setCollapsed(!block.classList.contains("is-collapsed"));
  }

  header.addEventListener("click", toggleSeason);
  toggle.addEventListener("click", (event) => {
    event.stopPropagation();
    toggleSeason();
  });
  header.addEventListener("keydown", (event) => {
    if (event.key === "Enter" || event.key === " ") {
      event.preventDefault();
      toggleSeason();
    }
  });

  return block;
}

function renderEpisodeRow(video) {
  const row = document.createElement("div");
  row.className = "episode-row";

  const label = document.createElement("div");
  label.className = "episode-label";
  const episode = episodeFor(video);
  const episodeText = episode ? `E${String(episode).padStart(2, "0")}` : "Episode";
  appendMarkedTitle(
    label,
    `${episodeText} ${video.episode_title || video.name || video.title}`,
    hasMissingMetadata(video),
  );

  const meta = document.createElement("div");
  meta.className = "episode-meta";
  meta.textContent = episodeMetaLabel(video);

  row.append(label, meta, renderVideoActions(video));
  return row;
}

async function playVideo(id, button) {
  if (!tauriInvoke) {
    return;
  }
  button.disabled = true;
  els.scanState.textContent = "正在打开播放器";
  try {
    els.videoSurface.scrollIntoView({ block: "center" });
    await syncPlayerSurface(true);
    const result = await tauriInvoke("play_video", { id });
    playerActive = true;
    startSurfaceTracking();
    els.scanState.textContent = `正在播放：${result.title}`;
    setPlayerEnabled(true);
    setPlayerInfo("正在播放", result.title);
    startPlayerStatePolling();
    scheduleSurfaceSync();
  } catch (error) {
    playerActive = false;
    stopSurfaceTracking();
    stopPlayerStatePolling();
    resetPlayerStateUi();
    await syncPlayerSurface(false).catch(() => {});
    const message = errorMessage(error);
    els.scanState.textContent = message;
    setPlayerInfo("播放失败", message);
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
    playerPaused = paused;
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
    setPlayerInfo(seconds > 0 ? `快进 ${seconds} 秒` : `后退 ${Math.abs(seconds)} 秒`, "");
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

async function seekPlayerToProgress() {
  if (!tauriInvoke || !lastPlayerState?.duration) {
    progressDragging = false;
    return;
  }
  const position = (Number(els.progressSlider.value) / 1000) * lastPlayerState.duration;
  progressDragging = false;
  try {
    await tauriInvoke("player_seek_to", { position });
    await refreshPlayerState();
  } catch (error) {
    els.scanState.textContent = errorMessage(error);
  }
}

async function selectAudioTrack() {
  if (!tauriInvoke) {
    return;
  }
  try {
    await tauriInvoke("player_select_audio", {
      trackId: els.audioTrackSelect.value,
    });
    await refreshPlayerState();
  } catch (error) {
    els.scanState.textContent = errorMessage(error);
  }
}

async function selectSubtitleTrack() {
  if (!tauriInvoke) {
    return;
  }
  try {
    await tauriInvoke("player_select_subtitle", {
      trackId: els.subtitleTrackSelect.value,
    });
    await refreshPlayerState();
  } catch (error) {
    els.scanState.textContent = errorMessage(error);
  }
}

async function loadSubtitle() {
  if (!tauriInvoke) {
    return;
  }
  const path = els.subtitlePathInput.value.trim();
  if (!path) {
    els.scanState.textContent = "请输入字幕路径或 URL";
    return;
  }
  els.loadSubtitleBtn.disabled = true;
  try {
    await tauriInvoke("player_load_subtitle", { path });
    els.scanState.textContent = "字幕已加载";
    await refreshPlayerState();
  } catch (error) {
    els.scanState.textContent = errorMessage(error);
  } finally {
    els.loadSubtitleBtn.disabled = !playerActive;
  }
}

function setPlayerFillWindow(enabled) {
  playerFillWindow = enabled;
  document.body.classList.toggle("player-window-fill", enabled);
  els.fillWindowBtn.textContent = enabled ? "退出铺满" : "铺满窗口";
  lastSurfaceKey = "";
  if (!surfaceSyncSuspended) {
    window.setTimeout(scheduleSurfaceSync, 30);
  } else {
    surfaceSyncPending = true;
  }
}

async function setPlayerFullscreen(enabled) {
  surfaceSyncSuspended = true;
  surfaceSyncPending = false;
  clearFullscreenSurfaceTimers();
  if (enabled) {
    setPlayerFillWindow(true);
  }
  try {
    await tauriInvoke("player_set_fullscreen", { fullscreen: enabled });
  } catch (error) {
    els.scanState.textContent = errorMessage(error);
    if (enabled) {
      setPlayerFillWindow(false);
    }
    return;
  } finally {
    surfaceSyncSuspended = false;
  }
  if (!enabled) {
    setPlayerFillWindow(false);
  }
  applyPlayerFullscreenUi(enabled);
  if (surfaceSyncPending) {
    lastSurfaceKey = "";
  }
  surfaceSyncPending = false;
  scheduleStableSurfaceSync();
}

async function stopPlayer() {
  if (!tauriInvoke) {
    return;
  }
  try {
    stopKeyboardArrowHold(false);
    await tauriInvoke("player_stop");
    playerActive = false;
    playerPaused = false;
    runtimePrepared = false;
    stopSurfaceTracking();
    stopPlayerStatePolling();
    resetPlayerStateUi();
    if (playerFullscreen) {
      await setPlayerFullscreen(false);
    } else if (playerFillWindow) {
      setPlayerFillWindow(false);
    }
    setPlayerEnabled(false);
    setPlayerInfo("未播放", "选择一个视频开始播放");
    await syncPlayerSurface(false);
    refreshLibraryVideos().catch(() => {});
  } catch (error) {
    els.scanState.textContent = error.message || String(error);
  }
}

async function toggleWindowFullscreen() {
  await tauriInvoke("toggle_window_fullscreen");
  scheduleSurfaceSync();
}

async function setPlayerSpeed(speed) {
  if (!tauriInvoke || !playerActive) {
    return;
  }
  await tauriInvoke("player_set_speed", { speed });
}

async function changePlayerVolume(delta) {
  const next = Math.max(0, Math.min(150, Number(els.volumeSlider.value) + delta));
  els.volumeSlider.value = String(next);
  await setPlayerVolume();
  setPlayerInfo(`音量 ${next}%`, "");
}

function startPointerHold(kind) {
  if (!playerActive || pointerHold) {
    return;
  }

  const startedAt = performance.now();
  let lastSeekAt = startedAt;
  let lastSpeed = 1;
  pointerHold = { kind, frame: 0 };

  const tick = async (now) => {
    if (!pointerHold || pointerHold.kind !== kind) {
      return;
    }
    if (kind === "speed") {
      const elapsed = Math.max(0, now - startedAt);
      const speed = Math.min(3, 1 + (elapsed / 1800) * 2);
      if (Math.abs(speed - lastSpeed) >= 0.04 || speed === 3) {
        lastSpeed = speed;
        setPlayerSpeed(speed).catch((error) => {
          els.scanState.textContent = errorMessage(error);
        });
        setPlayerInfo(`倍速 ${speed.toFixed(1)}x`, "");
      }
    } else if (kind === "rewind" && now - lastSeekAt >= 250) {
      lastSeekAt = now;
      seekPlayer(-1).catch((error) => {
        els.scanState.textContent = errorMessage(error);
      });
    }
    pointerHold.frame = window.requestAnimationFrame(tick);
  };

  pointerHold.frame = window.requestAnimationFrame(tick);
}

function stopPointerHold() {
  if (!pointerHold) {
    return;
  }
  window.cancelAnimationFrame(pointerHold.frame);
  const wasSpeed = pointerHold.kind === "speed";
  pointerHold = null;
  if (wasSpeed && playerActive) {
    setPlayerSpeed(1).catch((error) => {
      els.scanState.textContent = errorMessage(error);
    });
    setPlayerInfo(playerPaused ? "已暂停" : "正在播放", "");
  }
}

function handleSurfacePointerDown(event) {
  if (event.button === 2) {
    event.preventDefault();
    startPointerHold("speed");
  } else if (event.button === 0) {
    startPointerHold("rewind");
  }
}

function arrowKeyConfig(key) {
  if (key === "arrowleft") {
    return {
      seek: -5,
      speed: 0.5,
      label: "倍速 0.5x",
    };
  }
  if (key === "arrowright") {
    return {
      seek: 5,
      speed: 2,
      label: "倍速 2.0x",
    };
  }
  return null;
}

function startKeyboardArrowHold(key) {
  const config = arrowKeyConfig(key);
  if (!config || !playerActive) {
    return;
  }
  if (keyboardArrowHold?.key === key) {
    return;
  }
  stopKeyboardArrowHold(false);
  keyboardArrowHold = {
    key,
    speedActive: false,
    timer: window.setTimeout(() => {
      if (!keyboardArrowHold || keyboardArrowHold.key !== key || !playerActive) {
        return;
      }
      keyboardArrowHold.speedActive = true;
      setPlayerSpeed(config.speed).catch((error) => {
        els.scanState.textContent = errorMessage(error);
      });
      setPlayerInfo(config.label, "");
      showFullscreenProgress();
    }, KEYBOARD_ARROW_HOLD_MS),
  };
}

function stopKeyboardArrowHold(applyTap) {
  if (!keyboardArrowHold) {
    return;
  }
  const hold = keyboardArrowHold;
  const config = arrowKeyConfig(hold.key);
  keyboardArrowHold = null;
  window.clearTimeout(hold.timer);
  if (!playerActive || !config) {
    return;
  }
  if (hold.speedActive) {
    setPlayerSpeed(1).catch((error) => {
      els.scanState.textContent = errorMessage(error);
    });
    setPlayerInfo(playerPaused ? "已暂停" : "正在播放", "");
  } else if (applyTap) {
    seekPlayer(config.seek);
  }
}

function handlePlayerKeydown(event) {
  const key = event.key.toLowerCase();
  if (key === "escape" && playerFullscreen) {
    event.preventDefault();
    event.stopPropagation();
    setPlayerFullscreen(false).catch((error) => {
      els.scanState.textContent = errorMessage(error);
    });
    return;
  }

  if (isTextEditingTarget(event.target) || event.ctrlKey || event.altKey || event.metaKey) {
    return;
  }

  const activeKeys = new Set([" ", "arrowleft", "arrowright", "arrowup", "arrowdown", "f", "m", "f11"]);
  if (!activeKeys.has(key)) {
    return;
  }
  if (key === "f11") {
    event.preventDefault();
    toggleWindowFullscreen().catch((error) => {
      els.scanState.textContent = errorMessage(error);
    });
    return;
  }
  if (!playerActive) {
    return;
  }

  event.preventDefault();
  event.stopPropagation();
  if (key === " ") {
    if (event.repeat) {
      return;
    }
    pausePlayer(!playerPaused);
  } else if (key === "arrowleft") {
    if (!event.repeat) {
      startKeyboardArrowHold(key);
    }
  } else if (key === "arrowright") {
    if (!event.repeat) {
      startKeyboardArrowHold(key);
    }
  } else if (key === "arrowup") {
    changePlayerVolume(5);
  } else if (key === "arrowdown") {
    changePlayerVolume(-5);
  } else if (key === "f") {
    setPlayerFullscreen(!playerFullscreen).catch((error) => {
      els.scanState.textContent = errorMessage(error);
    });
  } else if (key === "m") {
    const next = Number(els.volumeSlider.value) > 0 ? 0 : 100;
    els.volumeSlider.value = String(next);
    setPlayerVolume().then(() => setPlayerInfo(next ? `音量 ${next}%` : "已静音", ""));
  }
}

function handlePlayerKeyup(event) {
  const key = event.key.toLowerCase();
  if (!keyboardArrowHold || keyboardArrowHold.key !== key) {
    return;
  }
  event.preventDefault();
  event.stopPropagation();
  stopKeyboardArrowHold(true);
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

async function refreshLibraryVideos() {
  if (libraryRefreshInFlight) {
    libraryRefreshDirty = true;
    return;
  }
  libraryRefreshInFlight = true;
  libraryRefreshDirty = false;
  try {
    await loadVideos();
  } finally {
    libraryRefreshInFlight = false;
  }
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
els.reloadProxyBtn.addEventListener("click", reloadProxy);
els.scanBtn.addEventListener("click", scanVideos);
els.metadataBtn.addEventListener("click", refreshMetadata);
els.cancelScanBtn.addEventListener("click", cancelScanJob);
els.cancelMetadataBtn.addEventListener("click", cancelScanJob);
els.metadataFull.addEventListener("change", () => {
  if (els.metadataFull.checked) {
    els.metadataMissingOnly.checked = false;
  } else if (!els.metadataMissingOnly.checked) {
    els.metadataMissingOnly.checked = true;
  }
});
els.metadataMissingOnly.addEventListener("change", () => {
  if (els.metadataMissingOnly.checked) {
    els.metadataFull.checked = false;
  } else if (!els.metadataFull.checked) {
    els.metadataMissingOnly.checked = true;
  }
});
for (const tab of els.pageTabs) {
  tab.addEventListener("click", () => setPage(tab.dataset.page));
}
els.pauseBtn.addEventListener("click", () => pausePlayer(true));
els.resumeBtn.addEventListener("click", () => pausePlayer(false));
els.backBtn.addEventListener("click", () => seekPlayer(-30));
els.forwardBtn.addEventListener("click", () => seekPlayer(30));
els.stopBtn.addEventListener("click", stopPlayer);
els.volumeSlider.addEventListener("change", setPlayerVolume);
els.progressSlider.addEventListener("input", () => {
  progressDragging = true;
  showFullscreenProgress();
  updateProgressPreview();
});
els.progressSlider.addEventListener("change", () => {
  seekPlayerToProgress().finally(() => {
    if (playerFullscreen) {
      showFullscreenProgress();
    }
  });
});
els.audioTrackSelect.addEventListener("change", selectAudioTrack);
els.subtitleTrackSelect.addEventListener("change", selectSubtitleTrack);
els.loadSubtitleBtn.addEventListener("click", loadSubtitle);
els.fillWindowBtn.addEventListener("click", () => {
  setPlayerFillWindow(!playerFillWindow);
});
els.fullscreenBtn.addEventListener("click", () => {
  setPlayerFullscreen(!playerFullscreen);
});
els.playerPanel.addEventListener("pointermove", showFullscreenProgress);
els.playerOverlay.addEventListener("focusin", showFullscreenProgress);
els.playerOverlay.addEventListener("focusout", () => {
  if (playerFullscreen) {
    fullscreenProgressHideTimer = window.setTimeout(hideFullscreenProgress, 400);
  }
});
document.addEventListener("keydown", handlePlayerKeydown, true);
document.addEventListener("keyup", handlePlayerKeyup, true);
window.addEventListener("blur", () => stopKeyboardArrowHold(false));
window.addEventListener("resize", scheduleSurfaceSync);
window.addEventListener("scroll", scheduleSurfaceSync, true);
document.addEventListener("scroll", scheduleSurfaceSync, true);
window.visualViewport?.addEventListener("scroll", scheduleSurfaceSync);
window.visualViewport?.addEventListener("resize", scheduleSurfaceSync);
tauriListen?.("player-surface-pointer-move", showFullscreenProgress)?.catch(() => {});
tauriListen?.("player-native-fullscreen-changed", (event) => {
  const enabled = Boolean(event.payload);
  if (enabled) {
    setPlayerFillWindow(true);
  } else {
    setPlayerFillWindow(false);
  }
  applyPlayerFullscreenUi(enabled);
  lastSurfaceKey = "";
  scheduleStableSurfaceSync();
})?.catch(() => {});
window.setTimeout(() => {
  loadSettings().catch((error) => {
    els.scanState.textContent = error.message || String(error);
  });
  loadVideos().catch((error) => {
    els.libraryMeta.textContent = error.message || String(error);
  });
  tauriInvoke?.("scan_job_status")
    .then((snapshot) => {
      renderScanJob(snapshot);
      if (snapshot.running) {
        return pollScanJobUntilDone();
      }
      return undefined;
    })
    .catch(() => {});
}, 0);
window.setTimeout(refreshStatus, 160);
resetPlayerStateUi();
