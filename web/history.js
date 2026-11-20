(() => {
  const dialog = document.getElementById("historyDialog");
  const trigger = document.getElementById("openHistoryBtn");
  const status = document.getElementById("historyStatus");
  const search = document.getElementById("historySearch");
  const list = document.getElementById("historyItems");
  const filters = {
    platform: document.getElementById("historyPlatform"),
    local: document.getElementById("historyLocal"),
  };
  let category = "platform";
  let records = null;
  let request = 0;
  let deleting = false;
  const searchKey = (text) => text.normalize("NFKC").toLowerCase().replace(/\s+/g, "");

  function timeAt(position) {
    const seconds = Math.floor(position);
    const parts = [Math.floor(seconds / 60) % 60, seconds % 60];
    if (seconds >= 3600) parts.unshift(Math.floor(seconds / 3600));
    return parts.map((part) => String(part).padStart(2, "0")).join(":");
  }

  function historyRow(entry) {
    const item = document.createElement("li");
    const remove = document.createElement("button");
    remove.type = "button";
    remove.className = "history-remove";
    remove.textContent = "删除";
    remove.disabled = deleting;
    remove.setAttribute("aria-label", "删除「" + entry.series + "」的播放记录");
    remove.addEventListener("click", () => deleteEntry(entry));
    const title = document.createElement("strong");
    title.textContent = entry.series;
    const detail = document.createElement("span");
    detail.textContent = [entry.episode, "看到 " + timeAt(entry.position),
      entry.completed && "已看完"].filter(Boolean).join(" · ");
    const description = document.createElement("div");
    description.append(title, detail);
    if (entry.category === "local") {
      item.append(description, remove);
      return item;
    }

    const cover = document.createElement("div");
    cover.className = "history-cover";
    cover.setAttribute("aria-hidden", "true");
    if (entry.cover) {
      const image = document.createElement("img");
      image.alt = "";
      image.loading = "lazy";
      image.referrerPolicy = "no-referrer";
      image.addEventListener("error", () => image.remove(), { once: true });
      image.src = entry.cover;
      cover.append(image);
    }
    if (!entry.online) {
      const row = document.createElement("div");
      row.className = "history-platform-row";
      row.append(cover, description);
      item.append(row, remove);
      return item;
    }

    const open = document.createElement("button");
    open.type = "button";
    open.className = "history-open";
    const action = document.createElement("small");
    action.textContent = "选集 ›";
    open.append(cover, description, action);
    open.addEventListener("click", () => {
      dialog.close();
      openOnlineHistory(entry);
    });
    item.append(open, remove);
    return item;
  }

  function renderHistory() {
    for (const [name, button] of Object.entries(filters)) {
      button.setAttribute("aria-pressed", String(name === category));
    }
    if (!records) return;
    const keyword = searchKey(search.value);
    const items = records.filter((entry) => entry.category === category &&
      [entry.series, entry.episode].some((text) => searchKey(text).includes(keyword)));
    list.replaceChildren(...items.map(historyRow));
    status.textContent = items.length ? "" : keyword ? "没有匹配的播放记录" : "暂无" + filters[category].textContent + "播放记录";
  }

  async function deleteEntry(entry) {
    if (deleting || !window.confirm("从历史记录删除「" + entry.series + "」？续播进度会保留。")) return;
    const ticket = request;
    deleting = trigger.disabled = true;
    renderHistory();
    let error;
    try {
      const { items } = await api("/api/history/" + encodeURIComponent(entry.id), { method: "DELETE" });
      if (ticket === request) records = items;
    } catch (failure) {
      error = failure.message;
    } finally {
      deleting = trigger.disabled = false;
      if (dialog.open) {
        renderHistory();
        if (error && ticket === request) status.textContent = error;
        if (ticket === request) search.focus();
      }
    }
  }

  search.addEventListener("input", renderHistory);

  for (const [name, button] of Object.entries(filters)) {
    button.addEventListener("click", () => {
      category = name;
      renderHistory();
    });
  }

  trigger.addEventListener("click", async () => {
    const ticket = ++request;
    records = null;
    search.value = "";
    list.replaceChildren();
    status.textContent = "正在读取历史记录…";
    dialog.showModal();
    try {
      const { items } = await api("/api/history");
      if (ticket !== request || !dialog.open) return;
      records = items;
      renderHistory();
    } catch (failure) {
      if (ticket === request && dialog.open) status.textContent = failure.message;
    }
  });
})();
