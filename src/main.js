const tauriInvoke = window.__TAURI__?.core?.invoke;

const els = {
  subtitle: document.querySelector("#subtitle"),
  refreshBtn: document.querySelector("#refreshBtn"),
  projectDir: document.querySelector("#projectDir"),
  dataDir: document.querySelector("#dataDir"),
  notes: document.querySelector("#notes"),
  libmpvCard: document.querySelector("#libmpvCard"),
  rcloneCard: document.querySelector("#rcloneCard"),
  goCard: document.querySelector("#goCard"),
  libraryMeta: document.querySelector("#libraryMeta"),
  searchInput: document.querySelector("#searchInput"),
  videoList: document.querySelector("#videoList"),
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

    item.appendChild(body);
    els.videoList.appendChild(item);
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
refreshStatus();
loadVideos().catch((error) => {
  els.libraryMeta.textContent = error.message || String(error);
});
