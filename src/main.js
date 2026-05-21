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

els.refreshBtn.addEventListener("click", refreshStatus);
refreshStatus();
