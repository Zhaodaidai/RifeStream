const nowPlaying = document.getElementById("nowPlaying");
const streamStatus = document.getElementById("streamStatus");
const errorBox = document.getElementById("errorBox");
const sourceInput = document.getElementById("sourceInput");
const addDialog = document.getElementById("addDialog");
const addForm = document.getElementById("addForm");
const addError = document.getElementById("addError");
const finishAddBtn = document.getElementById("finishAddBtn");
let addingSources = false;
const clearDialog = document.getElementById("clearDialog");
const clearError = document.getElementById("clearError");
const confirmClearBtn = document.getElementById("confirmClearBtn");
const cancelClearBtn = document.getElementById("cancelClearBtn");
const connectionNotice = document.getElementById("connectionNotice");
const retryConnectionBtn = document.getElementById("retryConnectionBtn");
const playlistEl = document.getElementById("playlist");
const stopBtn = document.getElementById("stopBtn");
const introSeconds = document.getElementById("introSeconds");
const skipIntro = document.getElementById("skipIntro");

let savingSettings = false;
let stateVersion = 0;
let requestsInFlight = 0;
let mutationQueue = Promise.resolve();
let refreshing = false;
let playlistSignature = "";
let currentState = null;
let errorVisibleUntil = 0;
const pendingActions = new Set();
const settingsStatus = document.getElementById("settingsStatus");
const introError = document.getElementById("introError");

async function performAction(key, button, action) {
  if (pendingActions.has(key)) return;
  pendingActions.add(key);
  button.disabled = true;
  button.setAttribute("aria-busy", "true");
  if (currentState) paintAvailability(currentState);
  try { await action(); return true; }
  catch (error) { showError(error.message); await refresh(); return false; }
  finally {
    pendingActions.delete(key);
    button.disabled = false;
    button.removeAttribute("aria-busy");
    if (currentState) paintAvailability(currentState);
  }
}

function paintAvailability(state) {
  playBtn.disabled = !state.current || pendingActions.has("play");
  previousBtn.disabled = !state.has_prev || pendingActions.has("play");
  nextBtn.disabled = !state.has_next || pendingActions.has("play");
  stopBtn.disabled = !state.streaming || pendingActions.has("stop");
  document.getElementById("clearBtn").disabled = !state.items.length || pendingActions.has("clear");
  confirmClearBtn.disabled = !state.items.length || pendingActions.has("clear");
  cancelClearBtn.disabled = pendingActions.has("clear");
  document.getElementById("clearSummary").textContent = `共 ${state.items.length} 项媒体 · 清空后无法撤销`;
}
const playBtn = document.getElementById("playBtn");
const previousBtn = document.getElementById("previousBtn");
const nextBtn = document.getElementById("nextBtn");
const danmakuSource = document.getElementById("danmakuSource");
const saveDanmakuBtn = document.getElementById("saveDanmakuBtn");
let danmakuItemId = null;

async function api(path, options = {}) {
  const modifying = options.method && options.method !== "GET";
  const request = async () => {
    const controller = new AbortController();
    const timeout = setTimeout(() => controller.abort(),
      ["/api/play", "/api/seek", "/api/online/items"].includes(path) ? 60000 : 20000);
    try {
      const response = await fetch(path, {
        headers: { "Content-Type": "application/json" },
        ...options,
        signal: controller.signal,
      });
      const data = await response.json().catch(() => ({}));
      if (!response.ok) throw new Error(data.error || response.statusText);
      if (modifying) { errorVisibleUntil = 0; showError(""); }
      return data;
    } catch (error) {
      if (error.name === "AbortError") throw new Error("请求超时，请检查连接和当前播放状态后重试");
      throw error;
    } finally { clearTimeout(timeout); }
  };
  if (!modifying) return request();
  // Queue all mutations, not only identical buttons. Polls cannot repaint an older session.
  stateVersion++;
  requestsInFlight++;
  const pending = mutationQueue.then(request);
  mutationQueue = pending.catch(() => {});
  try { return await pending; }
  finally { requestsInFlight--; }
}

function showError(message, fromState = false) {
  if (fromState && !message && Date.now() < errorVisibleUntil) return;
  if (message && !fromState) errorVisibleUntil = Date.now() + 6000;
  errorBox.hidden = !message;
  errorBox.textContent = message || "";
}

function formatTime(seconds) {
  if (!Number.isFinite(seconds) || seconds < 0) return "0:00";
  const total = Math.floor(seconds);
  const hours = Math.floor(total / 3600);
  const minutes = Math.floor((total % 3600) / 60);
  const rest = total % 60;
  if (hours > 0) {
    return `${hours}:${String(minutes).padStart(2, "0")}:${String(rest).padStart(2, "0")}`;
  }
  return `${minutes}:${String(rest).padStart(2, "0")}`;
}

function parseTimeSeconds(value) {
  const text = String(value || "").trim();
  if (!text) return NaN;
  if (/^\d+(\.\d+)?$/.test(text)) return Number(text);
  const parts = text.split(":");
  if (parts.length < 2 || parts.length > 3 || parts.some((part) => !/^\d+$/.test(part))) return NaN;
  const numbers = parts.map((part) => Number(part));
  if (numbers.some((part, index) => !Number.isFinite(part) || part < 0 || (index > 0 && part >= 60))) return NaN;
  if (parts.length === 2) return numbers[0] * 60 + numbers[1];
  return numbers[0] * 3600 + numbers[1] * 60 + numbers[2];
}

function paintSettings(settings) {
  if (!settings) return;
  for (const [id, key, fallback] of [["localTargetFps", "local_target_fps", 130], ["mobileTargetFps", "mobile_target_fps", 70]]) {
    const input = document.getElementById?.(id);
    if (input && document.activeElement !== input) input.value = settings[key] ?? fallback;
  }
  const output = document.getElementById?.("playbackOutput");
  if (output && document.activeElement !== output) output.value = settings.output || "mpv";
  const scale = document.getElementById?.("scale1080p");
  if (scale && document.activeElement !== scale) scale.checked = Boolean(settings.scale_1080p);
  if (document.activeElement !== introSeconds && introSeconds.getAttribute("aria-invalid") !== "true") {
    introSeconds.value = formatTime(Number(settings.intro) || 0);
  }
  if (document.activeElement !== skipIntro) {
    skipIntro.checked = Boolean(settings.skip_intro);
  }
}

function settingsPayload() {
  const text = String(introSeconds.value || "").trim();
  const intro = text ? parseTimeSeconds(text) : 0;
  if (!Number.isFinite(intro)) return null;
  return {
    intro,
    output: document.getElementById?.("playbackOutput")?.value || "mpv",
    local_target_fps: Number(document.getElementById?.("localTargetFps")?.value ?? 130),
    mobile_target_fps: Number(document.getElementById?.("mobileTargetFps")?.value ?? 70),
    skip_intro: skipIntro.checked,
    scale_1080p: Boolean(document.getElementById?.("scale1080p")?.checked),
    skip_outro: false,
  };
}

async function saveSettings() {
  if (savingSettings) return;
  for (const id of ["localTargetFps", "mobileTargetFps"]) {
    const input = document.getElementById?.(id);
    if (input && input.reportValidity?.() === false) return;
  }
  const payload = settingsPayload();
  if (!payload) {
    introSeconds.setAttribute("aria-invalid", "true");
    introError.textContent = "片头请使用秒数、1:30 或 1:02:03 格式";
    introError.hidden = false;
    settingsStatus.textContent = "";
    return;
  }
  introSeconds.removeAttribute("aria-invalid");
  introError.hidden = true;
  savingSettings = true;
  settingsStatus.textContent = "正在保存设置…";
  skipIntro.disabled = introSeconds.disabled = true;
  for (const id of ["localTargetFps", "mobileTargetFps", "scale1080p", "playbackOutput"]) {
    const input = document.getElementById?.(id);
    if (input) input.disabled = true;
  }
  try {
    renderState(await api("/api/settings", {
      method: "POST",
      body: JSON.stringify(payload),
    }));
    settingsStatus.textContent = "设置已保存";
  } catch (error) {
    settingsStatus.textContent = "保存失败，请重试";
    showError(error.message);
  } finally {
    savingSettings = false;
    skipIntro.disabled = introSeconds.disabled = false;
    for (const id of ["localTargetFps", "mobileTargetFps", "scale1080p", "playbackOutput"]) {
      const input = document.getElementById?.(id);
      if (input) input.disabled = false;
    }
  }
}

function formatResumeTime(position) {
  const seconds = Math.floor(position);
  return [Math.floor(seconds / 60), seconds % 60].map(part => String(part).padStart(2, "0")).join(":");
}

function renderState(state) {
  if (requestsInFlight) return; // A queued newer mutation will return the authoritative complete state.
  currentState = state;
  document.getElementById("playlistCount").textContent = state.items.length;
  paintAvailability(state);
  const current = state.current;
  if (danmakuItemId !== current?.id) {
    danmakuItemId = current?.id || null;
    danmakuSource.value = current?.danmaku_url || "";
    document.getElementById("danmakuFeedback").textContent = "";
  }
  danmakuSource.disabled = !current;
  saveDanmakuBtn.disabled = !current || pendingActions.has("danmaku");
  paintSettings(state.settings);
  nativeDanmaku.paint(state);
  nowPlaying.textContent = current?.title || "选择媒体，开始播放";
  nowPlaying.title = current?.title || "";
  const hint = document.getElementById("playerHint");
  hint.textContent = state.streaming
    ? (state.paused ? "MPV 已暂停 · 在播放器窗口继续播放" : "正在 MPV 播放 · 在播放器窗口暂停、快进和调节音量")
    : (state.resume_position > 0 ? `上次看到 ${formatResumeTime(state.resume_position)}`
      : current ? "已就绪 · 点击播放，在此电脑打开 MPV" : "添加视频链接或本地文件路径，画面将在 MPV 窗口打开");
  streamStatus.textContent = state.streaming ? (state.paused ? "已暂停" : "播放中") : "待机";
  streamStatus.classList.toggle("live", Boolean(state.streaming));
  document.getElementById("playLabel").textContent = state.streaming ? "重新播放" : state.resume_position > 0 ? "继续播放" : "播放";
  showError(state.last_error, true);
  globalThis.mobilePlayback?.paint(state);

  const signature = JSON.stringify([state.items, state.current_id]);
  if (signature === playlistSignature) return;
  playlistSignature = signature;
  const focused = document.activeElement;
  const focusRow = focused?.closest("li[data-id]")?.dataset.id;
  const focusClass = focused?.className;
  const scrollTop = playlistEl.scrollTop;
  playlistEl.innerHTML = "";
  if (!state.items.length) {
    const empty = document.createElement("li");
    empty.className = "empty";
    empty.innerHTML = '<span class="empty-list-icon" aria-hidden="true">＋</span><span class="empty-title">你的播放列表，等你填满</span><span class="empty-caption">添加媒体链接<br>喜欢的内容，一处收好</span>';
    playlistEl.appendChild(empty);
    if (focusRow) document.getElementById("openAddBtn").focus({ preventScroll: true });
    return;
  }
  state.items.forEach((item, index) => {
    const li = document.createElement("li");
    li.dataset.id = item.id;
    if (item.id === state.current_id) { li.classList.add("current"); li.setAttribute("aria-current", "true"); }
    li.innerHTML = `
      <span class="index">${index + 1}</span>
      <button type="button" class="name">${escapeHtml(item.title)}</button>
      <span class="kind">${item.kind === "url" ? "链接" : "文件"}</span>
      <button type="button" class="remove" title="删除此媒体" aria-label="删除 ${escapeHtml(item.title)}">×</button>
    `;
    li.querySelector(".name").title = item.title;
    li.querySelector(".remove").setAttribute("aria-label", `移除 ${item.title}`);
    li.querySelector(".name").addEventListener("click", () => play({ id: item.id }));
    li.querySelector(".remove").addEventListener("click", async (event) => {
      event.stopPropagation();
      await performAction(`delete:${item.id}`, event.currentTarget, async () => {
        renderState(await api(`/api/items/${item.id}`, { method: "DELETE" }));
      });
    });
    playlistEl.appendChild(li);
  });
  playlistEl.scrollTop = scrollTop;
  if (focusRow) {
    const row = Array.from(playlistEl.children).find((node) => node.dataset.id === focusRow);
    const replacement = row?.querySelector(focusClass === "remove" ? ".remove" : ".name");
    (replacement || document.getElementById("openAddBtn")).focus({ preventScroll: true });
  }
}

function escapeHtml(value) {
  return value
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;");
}

function paintConnection(message = "", restoreFocus = false) {
  if (!message && (connectionNotice.contains(document.activeElement)
    || (restoreFocus && document.activeElement === document.body))) {
    document.getElementById("openAddBtn").focus({ preventScroll: true });
  }
  connectionNotice.hidden = !message;
  document.getElementById("connectionMessage").textContent = message
    ? `${message}。页面会自动重连，MPV 播放不受影响。` : "";
}

async function refresh() {
  if (refreshing || requestsInFlight) return;
  const restoreFocus = connectionNotice.contains(document.activeElement);
  refreshing = true;
  retryConnectionBtn.disabled = true;
  retryConnectionBtn.textContent = "连接中…";
  const version = stateVersion;
  try {
    const state = await api("/api/state");
    if (version === stateVersion && !requestsInFlight) {
      paintConnection("", restoreFocus);
      renderState(state);
    }
  } catch (error) {
    if (version === stateVersion && !requestsInFlight) paintConnection(error.message);
  } finally {
    refreshing = false;
    retryConnectionBtn.disabled = false;
    retryConnectionBtn.textContent = "重新连接";
  }
}

async function addSources(event) {
  event.preventDefault();
  if (addingSources) return;
  const sources = sourceInput.value.trim();
  addError.hidden = true;
  if (!sources) {
    addError.textContent = "请输入至少一个链接";
    addError.hidden = false;
    sourceInput.focus();
    return;
  }
  sourceInput.removeAttribute("aria-invalid");
  addingSources = true;
  sourceInput.readOnly = true;
  addForm.setAttribute("aria-busy", "true");
  finishAddBtn.disabled = true;
  finishAddBtn.textContent = "添加中…";
  try {
    const state = await api("/api/items", {
      method: "POST",
      body: JSON.stringify({ sources, play: false }),
    });
    renderState(state);
    sourceInput.value = "";
    addDialog.close();
  } catch (error) {
    sourceInput.setAttribute("aria-invalid", "true");
    addError.textContent = error.message;
    addError.hidden = false;
  } finally {
    addingSources = false;
    sourceInput.readOnly = false;
    addForm.removeAttribute("aria-busy");
    finishAddBtn.disabled = false;
    finishAddBtn.textContent = "完成";
  }
}

async function play(body) {
  await performAction("play", playBtn, async () => {
    document.getElementById("playerHint").textContent = "正在启动 MPV…";
    renderState(await api("/api/play", { method: "POST", body: JSON.stringify(body) }));
  });
}

document.getElementById("openAddBtn").addEventListener("click", () => {
  addError.hidden = true;
  sourceInput.removeAttribute("aria-invalid");
  addDialog.showModal();
  sourceInput.focus();
});
playBtn.addEventListener("click", () => play(currentState?.streaming ? {start: 0} : {}));
previousBtn.addEventListener("click", () => play({offset: -1}));
nextBtn.addEventListener("click", () => play({offset: 1}));
document.getElementById("cancelAddBtn").addEventListener("click", () => {
  if (!addingSources) addDialog.close();
});
addDialog.addEventListener("cancel", (event) => {
  if (addingSources) event.preventDefault();
});
addForm.addEventListener("submit", addSources);
document.getElementById("clearBtn").addEventListener("click", () => {
  if (!currentState?.items.length || pendingActions.has("clear")) return;
  clearError.hidden = true;
  paintAvailability(currentState);
  clearDialog.showModal();
  cancelClearBtn.focus();
});
cancelClearBtn.addEventListener("click", () => clearDialog.close());
clearDialog.addEventListener("cancel", (event) => {
  if (pendingActions.has("clear")) event.preventDefault();
});
clearDialog.addEventListener("close", () => {
  const button = document.getElementById("clearBtn");
  (button.disabled ? document.getElementById("openAddBtn") : button).focus({ preventScroll: true });
});
document.getElementById("clearForm").addEventListener("submit", async (event) => {
  event.preventDefault();
  if (!currentState?.items.length || pendingActions.has("clear")) return;
  clearError.hidden = true;
  const success = await performAction("clear", confirmClearBtn, async () => {
    renderState(await api("/api/clear", { method: "POST", body: "{}" }));
  });
  if (success) clearDialog.close();
  else {
    clearError.textContent = errorBox.textContent || "清空失败，请稍后重试。";
    clearError.hidden = false;
    confirmClearBtn.focus();
  }
});
retryConnectionBtn.addEventListener("click", refresh);
document.getElementById("danmakuSourceForm").addEventListener("submit", async event => {
  event.preventDefault();
  const itemId = currentState?.current?.id;
  if (!itemId) return;
  const url = danmakuSource.value.trim();
  const success = await performAction("danmaku", saveDanmakuBtn, async () => {
    await api("/api/danmaku/source", {method: "POST", body: JSON.stringify({item_id: itemId, url})});
  });
  if (currentState?.current?.id === itemId) {
    document.getElementById("danmakuFeedback").textContent = success ? "弹幕来源已保存" : "保存失败，请重试";
  }
  await refresh();
});
stopBtn.addEventListener("click", async () => {
  await performAction("stop", stopBtn, async () => {
    document.getElementById("playerHint").textContent = "正在停止 MPV…";
    renderState(await api("/api/stop", { method: "POST", body: "{}" }));
  });
});
introSeconds.addEventListener("change", saveSettings);
introSeconds.addEventListener("keydown", (event) => {
  if (event.key === "Enter") {
    event.preventDefault();
    introSeconds.blur();
  }
});
skipIntro.addEventListener("change", saveSettings);
document.getElementById("scale1080p").addEventListener("change", saveSettings);

const nativeDanmaku = new MpvDanmakuSettings({api, renderState, showError});
refresh();
setInterval(refresh, 1500);

for (const id of ["localTargetFps", "mobileTargetFps", "playbackOutput"]) {
  document.getElementById(id)?.addEventListener("change", saveSettings);
}
