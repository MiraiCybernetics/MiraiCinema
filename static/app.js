const els = {
  statusText: document.querySelector("#statusText"),
  themeBtn: document.querySelector("#themeBtn"),
  startServeBtn: document.querySelector("#startServeBtn"),
  stopServeBtn: document.querySelector("#stopServeBtn"),
  saveBtn: document.querySelector("#saveBtn"),
  clearCacheBtn: document.querySelector("#clearCacheBtn"),
  scanBtn: document.querySelector("#scanBtn"),
  metadataBtn: document.querySelector("#metadataBtn"),
  metadataFullBtn: document.querySelector("#metadataFullBtn"),
  fullLlmParse: document.querySelector("#fullLlmParse"),
  fullMetadataLookup: document.querySelector("#fullMetadataLookup"),
  searchInput: document.querySelector("#searchInput"),
  playerSelect: document.querySelector("#playerSelect"),
  videoCount: document.querySelector("#videoCount"),
  serveState: document.querySelector("#serveState"),
  message: document.querySelector("#message"),
  jobPanel: document.querySelector("#jobPanel"),
  jobTitle: document.querySelector("#jobTitle"),
  jobPhase: document.querySelector("#jobPhase"),
  jobPercent: document.querySelector("#jobPercent"),
  jobProgress: document.querySelector("#jobProgress"),
  jobLog: document.querySelector("#jobLog"),
  cancelJobBtn: document.querySelector("#cancelJobBtn"),
  videoList: document.querySelector("#videoList"),
  rclonePath: document.querySelector("#rclonePath"),
  configPath: document.querySelector("#configPath"),
  remotePath: document.querySelector("#remotePath"),
  sharedWithMe: document.querySelector("#sharedWithMe"),
  metadataEnabled: document.querySelector("#metadataEnabled"),
  serveHost: document.querySelector("#serveHost"),
  servePort: document.querySelector("#servePort"),
  vfsCacheMaxSize: document.querySelector("#vfsCacheMaxSize"),
  vfsCacheMaxAge: document.querySelector("#vfsCacheMaxAge"),
  vfsCacheDir: document.querySelector("#vfsCacheDir"),
  bufferSize: document.querySelector("#bufferSize"),
  vfsReadChunkSize: document.querySelector("#vfsReadChunkSize"),
  playerPath: document.querySelector("#playerPath"),
};

let state = {
  settings: {},
  players: [],
  videos: [],
  total: 0,
  jobPolling: false,
};

function applyTheme(theme) {
  const nextTheme = theme === "dark" ? "dark" : "light";
  document.documentElement.dataset.theme = nextTheme;
  localStorage.setItem("miraicinema-theme", nextTheme);
  els.themeBtn.textContent = nextTheme === "dark" ? "日间" : "夜间";
}

function toggleTheme() {
  const current = document.documentElement.dataset.theme || "light";
  applyTheme(current === "dark" ? "light" : "dark");
}

async function api(path, options = {}) {
  const response = await fetch(path, {
    ...options,
    headers: {
      "Content-Type": "application/json",
      ...(options.headers || {}),
    },
  });
  const payload = await response.json();
  if (!response.ok) {
    throw new Error(payload.error || "请求失败");
  }
  return payload;
}

function formSettings() {
  return {
    rclone_path: els.rclonePath.value.trim(),
    config_path: els.configPath.value.trim(),
    remote_path: els.remotePath.value.trim(),
    serve_host: els.serveHost.value.trim(),
    serve_port: els.servePort.value.trim(),
    drive_shared_with_me: els.sharedWithMe.checked ? "1" : "0",
    metadata_enabled: els.metadataEnabled.checked ? "1" : "0",
    vfs_cache_mode: "full",
    vfs_cache_max_size: els.vfsCacheMaxSize.value.trim(),
    vfs_cache_max_age: els.vfsCacheMaxAge.value.trim(),
    vfs_cache_dir: els.vfsCacheDir.value.trim(),
    buffer_size: els.bufferSize.value.trim(),
    vfs_read_chunk_size: els.vfsReadChunkSize.value.trim(),
    player_id: els.playerSelect.value || "browser",
    player_path: els.playerPath.value.trim(),
  };
}

function fillSettings(settings) {
  els.rclonePath.value = settings.rclone_path || "rclone";
  els.configPath.value = settings.config_path || "";
  els.remotePath.value = settings.remote_path || "";
  els.serveHost.value = settings.serve_host || "127.0.0.1";
  els.servePort.value = settings.serve_port || "8787";
  els.sharedWithMe.checked = settings.drive_shared_with_me === "1";
  els.metadataEnabled.checked = settings.metadata_enabled !== "0";
  els.vfsCacheMaxSize.value = settings.vfs_cache_max_size || "20G";
  els.vfsCacheMaxAge.value = settings.vfs_cache_max_age || "24h";
  els.vfsCacheDir.value = settings.vfs_cache_dir || "";
  els.bufferSize.value = settings.buffer_size || "64M";
  els.vfsReadChunkSize.value = settings.vfs_read_chunk_size || "64M";
  els.playerPath.value = settings.player_path || "";
}

function renderPlayers(players, selected) {
  els.playerSelect.innerHTML = "";
  for (const player of players) {
    const option = document.createElement("option");
    option.value = player.id;
    option.textContent = player.available
      ? player.name
      : `${player.name}（未检测到）`;
    option.disabled = !player.available && player.id !== "custom";
    els.playerSelect.appendChild(option);
  }
  els.playerSelect.value = selected || "browser";
  if (!els.playerSelect.value) {
    els.playerSelect.value = "browser";
  }
}

function showMessage(text, isError = false) {
  els.message.textContent = text;
  els.message.classList.toggle("hidden", !text);
  els.message.classList.toggle("error", isError);
}

function setBusy(button, busy) {
  button.disabled = busy;
}

function setTaskBusy(busy) {
  els.scanBtn.disabled = busy;
  els.fullLlmParse.disabled = busy;
  els.fullMetadataLookup.disabled = busy;
  updateMetadataButtons(busy);
}

function updateMetadataButtons(forceDisabled = false) {
  const useLlm = els.fullLlmParse.checked;
  if (useLlm) {
    els.fullMetadataLookup.checked = true;
  }
  const useMetadata = els.fullMetadataLookup.checked;
  const disabled = forceDisabled || (!useLlm && !useMetadata);
  els.fullMetadataLookup.disabled = forceDisabled || useLlm;
  els.metadataBtn.disabled = disabled;
  els.metadataFullBtn.disabled = disabled;
  els.metadataBtn.textContent = "刷新元数据";
  els.metadataFullBtn.textContent = "刷新全部元数据";
}

function renderJob(snapshot) {
  const job = snapshot && snapshot.job;
  if (!job) {
    els.jobPanel.classList.add("hidden");
    setTaskBusy(false);
    els.cancelJobBtn.disabled = true;
    return;
  }

  els.jobPanel.classList.remove("hidden");
  els.jobTitle.textContent = job.title || "任务进度";
  els.jobPhase.textContent = job.message || job.phase || "";
  const percent = Number(job.percent || 0);
  els.jobProgress.value = percent;
  els.jobPercent.textContent = job.total
    ? `${percent}% (${job.done || 0}/${job.total})`
    : job.status === "running"
      ? "运行中"
      : `${percent}%`;
  els.jobLog.textContent = (job.logs || []).join("\n");
  els.jobLog.scrollTop = els.jobLog.scrollHeight;
  setTaskBusy(job.status === "running" || job.status === "canceling");
  els.cancelJobBtn.disabled = job.status !== "running" && job.status !== "canceling";

  if (job.status === "error") {
    showMessage(job.message || "任务失败", true);
  } else if (job.status === "canceled") {
    showMessage(job.message || "任务已终止");
  } else if (job.status === "done") {
    showMessage(jobSummaryMessage(job));
  }
}

function jobSummaryMessage(job) {
  const summary = job.summary || {};
  if (job.kind === "metadata") {
    const failedText = summary.metadata_failed ? `，失败 ${summary.metadata_failed} 个` : "";
    return `元数据完成 ${summary.metadata_done || 0}/${summary.metadata_total || 0} 个${failedText}`;
  }
  return scanMessage(summary);
}

async function pollJobUntilDone() {
  if (state.jobPolling) {
    return;
  }
  state.jobPolling = true;
  try {
    while (true) {
      const snapshot = await api("/api/job/status");
      renderJob(snapshot);
      if (!snapshot.running) {
        await loadVideos();
        return;
      }
      await sleep(1000);
    }
  } finally {
    state.jobPolling = false;
  }
}

function sleep(ms) {
  return new Promise((resolve) => window.setTimeout(resolve, ms));
}

function formatBytes(value) {
  const bytes = Number(value || 0);
  if (!bytes) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let size = bytes;
  let index = 0;
  while (size >= 1024 && index < units.length - 1) {
    size /= 1024;
    index += 1;
  }
  return `${size.toFixed(size >= 10 || index === 0 ? 0 : 1)} ${units[index]}`;
}

function formatDate(value) {
  if (!value) return "";
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return value;
  return date.toLocaleString();
}

function castList(video) {
  try {
    const cast = JSON.parse(video.cast_json || "[]");
    return Array.isArray(cast) ? cast.filter(Boolean).slice(0, 6).join("、") : "";
  } catch {
    return "";
  }
}

function titleFor(video) {
  return (
    video.chinese_title ||
    video.display_title ||
    video.parsed_title ||
    video.original_title ||
    video.name
  );
}

function stripSeasonTitle(value) {
  return String(value || "")
    .replace(/\s*[,，]?\s*(?:season|series)\s*\d+\s*$/i, "")
    .replace(/\s*[（(]\s*第?\s*[一二三四五六七八九十百\d]+\s*[季部]\s*[)）]\s*$/u, "")
    .replace(/\s*第?\s*[一二三四五六七八九十百\d]+\s*[季部]\s*$/u, "")
    .trim();
}

function seriesTitleFor(video) {
  return (
    stripSeasonTitle(video.parsed_title) ||
    stripSeasonTitle(video.original_title) ||
    stripSeasonTitle(video.chinese_title) ||
    stripSeasonTitle(video.display_title) ||
    video.name
  );
}

function seriesDisplayTitle(episodes) {
  for (const field of ["chinese_title", "display_title", "parsed_title", "original_title"]) {
    for (const video of episodes) {
      const title = stripSeasonTitle(video[field]);
      if (title) {
        return title;
      }
    }
  }
  return seriesTitleFor(episodes[0] || {});
}

function yearFor(video) {
  return video.release_year || video.parsed_year || "";
}

function seriesKey(video) {
  return seriesTitleFor(video).trim().toLocaleLowerCase();
}

function seasonFor(video) {
  return Number(video.season_number || 1);
}

function episodeFor(video) {
  return Number(video.episode_number || 0);
}

function renderVideos() {
  els.videoCount.textContent = `${state.total} 个视频`;
  els.videoList.innerHTML = "";

  if (!state.videos.length) {
    const empty = document.createElement("div");
    empty.className = "empty";
    empty.textContent = "没有视频索引";
    els.videoList.appendChild(empty);
    return;
  }

  const movies = [];
  const series = new Map();
  const others = [];

  for (const video of state.videos) {
    const isEpisode =
      video.media_type === "tv" || video.season_number || video.episode_number;
    if (isEpisode) {
      const key = seriesKey(video);
      if (!series.has(key)) {
        series.set(key, []);
      }
      series.get(key).push(video);
    } else if (video.media_type === "movie" || video.metadata_status === "done") {
      movies.push(video);
    } else {
      others.push(video);
    }
  }

  if (movies.length) {
    addSection("电影", movies.map(renderMovieCard));
  }
  if (series.size) {
    const nodes = [];
    for (const episodes of series.values()) {
      nodes.push(renderSeriesGroup(episodes));
    }
    addSection("剧集", nodes);
  }
  if (others.length) {
    addSection("其他", others.map(renderMovieCard));
  }
}

function addSection(title, nodes) {
  const section = document.createElement("section");
  section.className = "video-section";
  const heading = document.createElement("h2");
  heading.textContent = title;
  section.appendChild(heading);
  const list = document.createElement("div");
  list.className = "video-list-inner";
  for (const node of nodes) {
    list.appendChild(node);
  }
  section.appendChild(list);
  els.videoList.appendChild(section);
}

function renderMovieCard(video) {
  const card = document.createElement("article");
  card.className = "video-card";

  if (video.poster_url) {
    const poster = document.createElement("img");
    poster.className = "poster";
    poster.src = video.poster_url;
    poster.alt = "";
    poster.loading = "lazy";
    card.appendChild(poster);
  } else {
    const poster = document.createElement("div");
    poster.className = "poster poster-empty";
    poster.textContent = "MiraiCinema";
    card.appendChild(poster);
  }

  card.appendChild(renderVideoInfo(video));
  card.appendChild(renderVideoActions(video.id));
  return card;
}

function renderVideoInfo(video) {
  const info = document.createElement("div");
  info.className = "video-info";

  const title = document.createElement("div");
  title.className = "video-title";
  const year = yearFor(video);
  title.textContent = year ? `${titleFor(video)} (${year})` : titleFor(video);

  const meta = document.createElement("div");
  meta.className = "video-meta";
  const parts = [
    formatBytes(video.size),
    formatDate(video.mod_time),
    video.metadata_source ? `来源：${video.metadata_source}` : "",
    video.metadata_status && video.metadata_status !== "done"
      ? `状态：${video.metadata_status}`
      : "",
  ].filter(Boolean);
  meta.textContent = parts.join(" · ");

  const cast = castList(video);
  if (cast) {
    const castNode = document.createElement("div");
    castNode.className = "video-cast";
    castNode.textContent = cast;
    info.append(title, meta, castNode);
  } else {
    info.append(title, meta);
  }

  if (video.overview) {
    const overview = document.createElement("div");
    overview.className = "video-overview";
    overview.textContent = video.overview;
    info.appendChild(overview);
  }

  const path = document.createElement("div");
  path.className = "video-path";
  path.textContent = video.rel_path;
  info.appendChild(path);
  return info;
}

function renderVideoActions(id) {
  const actions = document.createElement("div");
  actions.className = "video-actions";

  const play = document.createElement("button");
  play.type = "button";
  play.textContent = "播放";
  play.addEventListener("click", () => playVideo(id));

  const copy = document.createElement("button");
  copy.type = "button";
  copy.className = "secondary";
  copy.textContent = "复制 URL";
  copy.addEventListener("click", () => copyUrl(id));

  actions.append(play, copy);
  return actions;
}

function renderSeriesGroup(episodes) {
  const sorted = [...episodes].sort((a, b) => {
    return seasonFor(a) - seasonFor(b) || episodeFor(a) - episodeFor(b);
  });
  const first = sorted[0];
  const posterSource = sorted.find((video) => video.poster_url) || first;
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
  if (posterSource.poster_url) {
    const poster = document.createElement("img");
    poster.className = "series-poster";
    poster.src = posterSource.poster_url;
    poster.alt = "";
    poster.loading = "lazy";
    header.appendChild(poster);
  }
  const titleWrap = document.createElement("div");
  const title = document.createElement("h3");
  title.textContent = seriesDisplayTitle(sorted);
  const meta = document.createElement("div");
  meta.className = "video-meta";
  meta.textContent = `${bySeason.size} 季 · ${sorted.length} 集${first.metadata_source ? ` · 来源：${first.metadata_source}` : ""}`;
  titleWrap.append(title, meta);
  header.appendChild(titleWrap);

  const toggle = document.createElement("span");
  toggle.className = "series-toggle";
  toggle.textContent = "展开";
  header.appendChild(toggle);
  group.appendChild(header);

  const content = document.createElement("div");
  content.className = "series-content";

  function setCollapsed(collapsed) {
    group.classList.toggle("is-collapsed", collapsed);
    toggle.textContent = collapsed ? "展开" : "收起";
  }

  function toggleGroup() {
    setCollapsed(!group.classList.contains("is-collapsed"));
  }

  header.addEventListener("click", toggleGroup);
  header.addEventListener("keydown", (event) => {
    if (event.key === "Enter" || event.key === " ") {
      event.preventDefault();
      toggleGroup();
    }
  });

  for (const [season, seasonEpisodes] of bySeason) {
    const seasonBlock = document.createElement("div");
    seasonBlock.className = "season-block is-collapsed";
    const seasonHeader = document.createElement("div");
    seasonHeader.className = "season-header";
    seasonHeader.tabIndex = 0;
    seasonHeader.setAttribute("role", "button");
    const seasonTitle = document.createElement("h4");
    seasonTitle.textContent = `Season ${String(season).padStart(2, "0")}`;
    const seasonMeta = document.createElement("span");
    seasonMeta.className = "season-meta";
    seasonMeta.textContent = `${seasonEpisodes.length} 集`;
    const seasonToggle = document.createElement("span");
    seasonToggle.className = "season-toggle";
    seasonToggle.textContent = "展开";
    seasonHeader.append(seasonTitle, seasonMeta, seasonToggle);
    seasonBlock.appendChild(seasonHeader);

    const episodeList = document.createElement("div");
    episodeList.className = "season-episodes";

    function setSeasonCollapsed(collapsed) {
      seasonBlock.classList.toggle("is-collapsed", collapsed);
      seasonToggle.textContent = collapsed ? "展开" : "收起";
    }

    function toggleSeason() {
      setSeasonCollapsed(!seasonBlock.classList.contains("is-collapsed"));
    }

    seasonHeader.addEventListener("click", toggleSeason);
    seasonHeader.addEventListener("keydown", (event) => {
      if (event.key === "Enter" || event.key === " ") {
        event.preventDefault();
        toggleSeason();
      }
    });

    for (const video of seasonEpisodes) {
      const row = document.createElement("div");
      row.className = "episode-row";
      const label = document.createElement("div");
      label.className = "episode-label";
      const episode = episodeFor(video);
      const episodeText = episode ? `E${String(episode).padStart(2, "0")}` : "Episode";
      label.textContent = `${episodeText} ${video.episode_title || video.name}`;
      const meta = document.createElement("div");
      meta.className = "episode-meta";
      meta.textContent = `${formatBytes(video.size)} · ${video.rel_path}`;
      const actions = renderVideoActions(video.id);
      row.append(label, meta, actions);
      episodeList.appendChild(row);
    }
    seasonBlock.appendChild(episodeList);
    content.appendChild(seasonBlock);
  }

  group.appendChild(content);
  return group;
}

function renderServe(status) {
  const running = Boolean(status.running);
  els.serveState.textContent = running ? `服务运行中：${status.base_url}` : "服务未启动";
  els.serveState.classList.toggle("is-running", running);
  els.serveState.classList.toggle("is-stopped", !running);
  els.statusText.textContent = running
    ? `rclone HTTP ${status.base_url}`
    : "本地 rclone 流式播放";
}

async function loadInitial() {
  const payload = await api("/api/settings");
  state.settings = payload.settings;
  state.players = payload.players;
  fillSettings(state.settings);
  renderPlayers(state.players, state.settings.player_id);
  await refreshServe();
  await refreshJobStatus();
  await loadVideos();
}

async function refreshServe() {
  const status = await api("/api/serve/status");
  renderServe(status);
}

async function refreshJobStatus() {
  const snapshot = await api("/api/job/status");
  renderJob(snapshot);
  if (snapshot.running) {
    pollJobUntilDone().catch((error) => showMessage(error.message, true));
  }
}

async function saveSettings() {
  setBusy(els.saveBtn, true);
  try {
    await persistSettings();
    showMessage("设置已保存");
  } catch (error) {
    showMessage(error.message, true);
  } finally {
    setBusy(els.saveBtn, false);
  }
}

async function persistSettings() {
  const payload = await api("/api/settings", {
    method: "POST",
    body: JSON.stringify(formSettings()),
  });
  state.settings = payload.settings;
  state.players = payload.players;
  renderPlayers(state.players, state.settings.player_id);
  renderServe(payload.serve);
  return payload;
}

async function scanVideos() {
  setTaskBusy(true);
  showMessage("扫描任务已提交");
  try {
    const snapshot = await api("/api/scan", {
      method: "POST",
      body: JSON.stringify(formSettings()),
    });
    renderJob(snapshot);
    await pollJobUntilDone();
  } catch (error) {
    showMessage(error.message, true);
    setTaskBusy(false);
  }
}

function scanMessage(result) {
  const duplicateText = result.duplicates ? `，跳过重复 ${result.duplicates} 个` : "";
  const metadataText = result.metadata_total
    ? `，处理元数据 ${result.metadata_done}/${result.metadata_total} 个`
    : "";
  const failedText = result.metadata_failed ? `，失败 ${result.metadata_failed} 个` : "";
  return `扫描完成，已索引 ${result.count} 个视频${duplicateText}${metadataText}${failedText}`;
}

async function runMetadataRefresh(payload, message) {
  setTaskBusy(true);
  showMessage(message);
  try {
    await persistSettings();
    const snapshot = await api("/api/metadata/refresh", {
      method: "POST",
      body: JSON.stringify({ ...formSettings(), ...payload }),
    });
    renderJob(snapshot);
    await pollJobUntilDone();
  } catch (error) {
    showMessage(error.message, true);
    setTaskBusy(false);
  }
}

async function refreshMissingMetadata() {
  const useLlm = els.fullLlmParse.checked;
  const useMetadata = els.fullMetadataLookup.checked;
  if (!useLlm && !useMetadata) {
    showMessage("请至少启用一个刷新选项", true);
    return;
  }
  await runMetadataRefresh(
    {
      force_metadata: false,
      force_llm_parse: useLlm,
      refresh_metadata_lookup: useMetadata,
    },
    `已提交刷新元数据任务（${metadataOptionText(useLlm, useMetadata)}）`
  );
}

async function refreshAllMetadata() {
  const useLlm = els.fullLlmParse.checked;
  const useMetadata = els.fullMetadataLookup.checked;
  if (!useLlm && !useMetadata) {
    showMessage("请至少启用一个刷新选项", true);
    return;
  }
  await runMetadataRefresh(
    {
      force_metadata: true,
      force_llm_parse: useLlm,
      refresh_metadata_lookup: useMetadata,
    },
    `已提交刷新全部元数据任务（${metadataOptionText(useLlm, useMetadata)}）`
  );
}

function metadataOptionText(useLlm, useMetadata) {
  const parts = [];
  if (useLlm) {
    parts.push("获取 LLM 结果");
  }
  if (useMetadata) {
    parts.push("获取元数据结果");
  }
  return parts.join("、");
}

async function loadVideos() {
  const query = encodeURIComponent(els.searchInput.value.trim());
  const payload = await api(`/api/videos?q=${query}&limit=1000`);
  state.videos = payload.items;
  state.total = payload.total;
  renderVideos();
}

async function startServe() {
  setBusy(els.startServeBtn, true);
  try {
    await persistSettings();
    const status = await api("/api/serve/start", { method: "POST", body: "{}" });
    renderServe(status);
    showMessage("服务已启动");
  } catch (error) {
    showMessage(error.message, true);
  } finally {
    setBusy(els.startServeBtn, false);
  }
}

async function stopServe() {
  setBusy(els.stopServeBtn, true);
  try {
    const status = await api("/api/serve/stop", { method: "POST", body: "{}" });
    renderServe(status);
    showMessage("服务已停止");
  } catch (error) {
    showMessage(error.message, true);
  } finally {
    setBusy(els.stopServeBtn, false);
  }
}

async function clearVfsCache() {
  if (!window.confirm("确定清除 VFS 缓存？正在播放的 rclone 服务会先停止。")) {
    return;
  }
  setBusy(els.clearCacheBtn, true);
  try {
    await persistSettings();
    const result = await api("/api/cache/clear", { method: "POST", body: "{}" });
    showMessage(`VFS 缓存已清除：${result.cache_dir}`);
    await refreshServe();
  } catch (error) {
    showMessage(error.message, true);
  } finally {
    setBusy(els.clearCacheBtn, false);
  }
}

async function cancelJob() {
  if (!window.confirm("确定终止当前后台任务？已开始的请求会先结束。")) {
    return;
  }
  try {
    const snapshot = await api("/api/job/cancel", { method: "POST", body: "{}" });
    renderJob(snapshot);
    pollJobUntilDone().catch((error) => showMessage(error.message, true));
  } catch (error) {
    showMessage(error.message, true);
  }
}

async function playVideo(id) {
  try {
    await api("/api/settings", {
      method: "POST",
      body: JSON.stringify(formSettings()),
    });
    const payload = await api("/api/play", {
      method: "POST",
      body: JSON.stringify({
        id,
        player_id: els.playerSelect.value || "browser",
      }),
    });
    showMessage(`已发送到播放器：${payload.url}`);
    await refreshServe();
  } catch (error) {
    showMessage(error.message, true);
  }
}

async function copyUrl(id) {
  try {
    await api("/api/settings", {
      method: "POST",
      body: JSON.stringify(formSettings()),
    });
    const payload = await api(`/api/video-url?id=${id}`);
    await navigator.clipboard.writeText(payload.url);
    showMessage("URL 已复制");
    await refreshServe();
  } catch (error) {
    showMessage(error.message, true);
  }
}

let searchTimer = 0;
els.searchInput.addEventListener("input", () => {
  clearTimeout(searchTimer);
  searchTimer = window.setTimeout(() => {
    loadVideos().catch((error) => showMessage(error.message, true));
  }, 180);
});

els.saveBtn.addEventListener("click", saveSettings);
els.clearCacheBtn.addEventListener("click", clearVfsCache);
els.scanBtn.addEventListener("click", scanVideos);
els.metadataBtn.addEventListener("click", refreshMissingMetadata);
els.metadataFullBtn.addEventListener("click", refreshAllMetadata);
els.fullLlmParse.addEventListener("change", () => updateMetadataButtons());
els.fullMetadataLookup.addEventListener("change", () => updateMetadataButtons());
els.startServeBtn.addEventListener("click", startServe);
els.stopServeBtn.addEventListener("click", stopServe);
els.cancelJobBtn.addEventListener("click", cancelJob);
els.themeBtn.addEventListener("click", toggleTheme);

applyTheme(localStorage.getItem("miraicinema-theme") || "light");
updateMetadataButtons();
loadInitial().catch((error) => showMessage(error.message, true));
