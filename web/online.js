let openOnlineHistory;

(() => {
  const get = (id) => document.getElementById(id);
  const dialog = get("onlineDialog");
  const provider = get("onlineProvider");
  const query = get("onlineQuery");
  const searchButton = get("onlineSearchBtn");
  const result = get("onlineResult");
  const episode = get("onlineEpisode");
  const episodeRow = get("onlineEpisodeRow");
  const ranges = get("onlineRanges");
  const selectGroup = get("onlineSelectGroup");
  const clearSelection = get("onlineClearSelection");
  const link = get("onlineOfficial");
  const status = get("onlineStatus");
  const error = get("onlineError");
  const add = get("onlineAdd");
  const play = get("onlinePlay");
  const close = get("onlineClose");
  const groupSize = 50;
  const checked = new Set();
  let work = null;
  let lastCard = null;
  let direct = null;
  let group = 0;
  let searchedProvider = "";
  let requestedEpisode = null;
  let requestedUrl = null;
  let generation = 0;
  let saving = false;

  function showError(message = "") {
    error.textContent = message;
    error.hidden = !message;
  }

  function selectedItems() {
    if (direct) return [direct];
    return (work?.episodes || []).flatMap((item, index) =>
      checked.has(index) ? [{
        url: item.url, title: work.title + " · " + item.label,
        work: { provider: searchedProvider, id: String(work.id), title: work.title, episode: item.label, cover: work.cover || "" },
      }] : []);
  }

  function updateSelection() {
    const items = selectedItems();
    const single = items.length === 1 ? items[0] : null;
    link.hidden = !single;
    if (single) link.href = single.url;
    else link.removeAttribute("href");
    add.disabled = play.disabled = !items.length || saving;
    add.textContent = items.length > 1 ? "加入列表（" + items.length + "）" : "加入列表";
    play.textContent = items.length > 1 ? "加入并播放首集" : "补帧播放";
    clearSelection.disabled = !checked.size;
    if (work?.episodes?.length) {
      const rows = work.episodes.slice(group * groupSize, (group + 1) * groupSize);
      const all = rows.every((_, index) => checked.has(group * groupSize + index));
      selectGroup.textContent = all ? "取消本组全选" : "全选本组";
      status.textContent = checked.size
        ? "已选 " + checked.size + " 集 · 共 " + work.episodes.length + " 集"
        : "共 " + work.episodes.length + " 集";
    }
  }

  function reset() {
    generation++;
    work = direct = lastCard = null;
    requestedEpisode = requestedUrl = null;
    checked.clear();
    result.replaceChildren();
    result.hidden = episodeRow.hidden = true;
    status.textContent = "";
    showError();
    updateSelection();
  }

  function renderGroup(moveFocus = false) {
    const rows = work.episodes;
    const start = group * groupSize;
    const rangeButtons = [];
    for (let i = 0; i < rows.length; i += groupSize) {
      const index = i / groupSize;
      const button = document.createElement("button");
      button.type = "button";
      button.textContent = (i + 1) + "–" + Math.min(i + groupSize, rows.length);
      button.setAttribute("aria-pressed", index === group);
      button.addEventListener("click", () => {
        group = index;
        renderGroup(true);
      });
      rangeButtons.push(button);
    }
    ranges.replaceChildren(...rangeButtons);
    episode.replaceChildren(...rows.slice(start, start + groupSize).map((item, offset) => {
      const index = start + offset;
      const label = document.createElement("label");
      label.className = "online-episode";
      label.title = item.label;
      const input = document.createElement("input");
      input.type = "checkbox";
      input.checked = checked.has(index);
      const name = document.createElement("span");
      name.textContent = item.label;
      input.addEventListener("change", () => {
        if (input.checked) checked.add(index);
        else checked.delete(index);
        updateSelection();
      });
      label.append(input, name);
      return label;
    }));
    updateSelection();
    if (moveFocus) rangeButtons[group]?.focus();
  }

  async function openWork(card, trigger) {
    const ticket = ++generation;
    lastCard = trigger;
    work = card;
    direct = null;
    checked.clear();
    group = 0;
    result.hidden = false;
    episodeRow.hidden = true;
    showError();
    status.textContent = "正在加载分集…";
    updateSelection();
    try {
      if (!card.episodes) {
        const params = new URLSearchParams({ provider: searchedProvider, id: card.id });
        const data = await api("/api/online/episodes?" + params);
        if (ticket !== generation) return;
        card.episodes = data.episodes;
      }
      if (ticket !== generation) return;
      if (!card.episodes.length) {
        status.textContent = "没有找到官方正片";
        return;
      }
      let missing = false;
      if (requestedUrl || requestedEpisode !== null) {
        let index = requestedUrl ? card.episodes.findIndex((item) => item.url === requestedUrl) : -1;
        if (index < 0 && requestedEpisode !== null) {
          index = card.episodes.findIndex((item) => Number(item.label.match(/^第 (\d+) 集/)?.[1]) === requestedEpisode);
        }
        missing = index < 0;
        if (!missing) {
          checked.add(index);
          group = Math.floor(index / groupSize);
        }
      }
      get("onlineWorkTitle").textContent = card.title;
      result.hidden = true;
      episodeRow.hidden = false;
      renderGroup();
      get("onlineBack").focus();
      if (missing) status.textContent = "未找到上次观看的分集，可以手动选集。";
    } catch (failure) {
      if (ticket !== generation) return;
      status.textContent = "";
      showError(failure.message);
    }
  }

  function coverCard(work) {
    const button = document.createElement("button");
    button.type = "button";
    button.className = "online-cover-card";
    const poster = document.createElement("span");
    poster.className = "online-poster";
    poster.setAttribute("aria-hidden", "true");
    poster.textContent = "暂无封面";
    if (work.cover && /^https:\/\//i.test(work.cover)) {
      const image = document.createElement("img");
      image.alt = "";
      image.loading = "lazy";
      image.referrerPolicy = "no-referrer";
      image.addEventListener("error", () => image.remove(), { once: true });
      image.src = work.cover;
      poster.append(image);
    }
    const name = document.createElement("strong");
    name.textContent = work.title;
    button.append(poster, name);
    if (work.detail) {
      const detail = document.createElement("small");
      detail.textContent = work.detail;
      button.append(detail);
    }
    button.addEventListener("click", () => openWork(work, button));
    return button;
  }

  get("onlineBack").addEventListener("click", () => {
    if (requestedUrl) {
      dialog.close();
      get("openHistoryBtn").click();
      return;
    }
    generation++;
    work = null;
    checked.clear();
    episodeRow.hidden = true;
    result.hidden = false;
    status.textContent = "";
    showError();
    updateSelection();
    lastCard?.focus();
  });
  selectGroup.addEventListener("click", () => {
    const start = group * groupSize;
    const indices = work.episodes.slice(start, start + groupSize).map((_, index) => start + index);
    const remove = indices.every((index) => checked.has(index));
    for (const index of indices) {
      if (remove) checked.delete(index);
      else checked.add(index);
    }
    renderGroup();
  });
  clearSelection.addEventListener("click", () => {
    checked.clear();
    renderGroup();
    selectGroup.focus();
  });

  openOnlineHistory = async (entry) => {
    reset();
    provider.value = searchedProvider = entry.online.provider;
    query.value = entry.series;
    requestedUrl = entry.online.url;
    requestedEpisode = Number(entry.episode.match(/第\s*(\d+)\s*[集话]/)?.[1]) || null;
    dialog.showModal();
    if (entry.online.id && searchedProvider !== "iqiyi") {
      await openWork({ id: entry.online.id, title: entry.series, cover: entry.cover }, null);
      return;
    }
    // Older progress files only have an episode URL and title.
    const ticket = generation;
    status.textContent = "正在查找作品…";
    try {
      const params = new URLSearchParams({ provider: searchedProvider, q: entry.series });
      const data = await api("/api/online/search?" + params);
      if (ticket !== generation) return;
      const card = data.results.find((result) => String(result.id) === entry.online.id)
        || data.results.find((result) => result.episodes?.some((item) => item.url === requestedUrl))
        || data.results.find((result) => result.title === entry.series || result.url === requestedUrl);
      if (card) {
        await openWork(card, null);
      } else {
        status.textContent = data.results.length ? "请选择作品" : "没有找到相关作品";
        result.replaceChildren(...data.results.map(coverCard));
        result.hidden = !data.results.length;
      }
    } catch (failure) {
      if (ticket !== generation) return;
      status.textContent = "";
      showError(failure.message);
    }
  };

  get("openOnlineBtn").addEventListener("click", () => {
    get("addDialog").close();
    dialog.showModal();
  });
  dialog.addEventListener("cancel", (event) => { if (saving) event.preventDefault(); });
  dialog.addEventListener("close", () => {
    reset();
    get("openOnlineBtn").focus();
  });
  close.addEventListener("click", () => dialog.close());
  provider.addEventListener("change", reset);
  query.addEventListener("input", reset);

  get("onlineSearchForm").addEventListener("submit", async (event) => {
    event.preventDefault();
    reset();
    const value = query.value.trim();
    if (!value) return;
    if (/^https?:\/\//i.test(value)) {
      let page;
      try { page = new URL(value); } catch {}
      const supported = /^(?:(?:www\.|m\.)?(?:bilibili\.com|iqiyi\.com|mgtv\.com)|v\.qq\.com|(?:v|play|m)\.youku\.com)$/;
      if (!page || page.username || page.password || page.port || !supported.test(page.hostname)) {
        showError("请输入支持平台的官方播放链接。");
        return;
      }
      direct = { url: page.href, title: "" };
      updateSelection();
      return;
    }
    const suffix = value.match(/^(.+?)\s*第?\s*(\d+)\s*[集话]$/u);
    requestedEpisode = suffix ? Number(suffix[2]) : null;
    const ticket = generation;
    searchedProvider = provider.value;
    status.textContent = "正在搜索…";
    try {
      const params = new URLSearchParams({ provider: searchedProvider, q: suffix ? suffix[1].trim() : value });
      const data = await api("/api/online/search?" + params);
      if (ticket !== generation) return;
      status.textContent = data.results.length ? "" : "没有找到相关作品";
      result.replaceChildren(...data.results.map(coverCard));
      result.hidden = !data.results.length;
    } catch (failure) {
      if (ticket !== generation) return;
      status.textContent = "";
      showError(failure.message);
    }
  });

  async function save(autoplay) {
    const items = selectedItems();
    if (!items.length || saving) return;
    saving = true;
    query.readOnly = true;
    close.disabled = searchButton.disabled = provider.disabled = true;
    episodeRow.inert = result.inert = true;
    showError();
    updateSelection();
    status.textContent = autoplay ? "正在解析并启动 MPV…" : "正在加入列表…";
    try {
      const state = await api("/api/online/items", {
        method: "POST",
        body: JSON.stringify({ items, play: autoplay }),
      });
      renderState(state);
      dialog.close();
    } catch (failure) {
      status.textContent = "";
      showError(failure.message);
    } finally {
      saving = false;
      query.readOnly = false;
      close.disabled = searchButton.disabled = provider.disabled = false;
      episodeRow.inert = result.inert = false;
      updateSelection();
    }
  }
  add.addEventListener("click", () => save(false));
  play.addEventListener("click", () => save(true));


  const resolverDialog = get("resolverDialog");
  const endpoint = get("resolverEndpoint");
  const fallbackEndpoint = get("resolverFallbackEndpoint");
  const feedback = get("resolverFeedback");
  const resolverSave = get("resolverSave");
  const resolverClose = get("resolverClose");
  let resolverBusy = false;
  get("openResolversBtn").addEventListener("click", async () => {
    resolverDialog.showModal();
    resolverSave.disabled = endpoint.disabled = fallbackEndpoint.disabled = true;
    endpoint.value = fallbackEndpoint.value = "";
    feedback.textContent = "正在读取配置…";
    try {
      const state = await api("/api/online/resolvers");
      if (!resolverDialog.open) return;
      endpoint.value = state.endpoint;
      fallbackEndpoint.value = state.fallback_endpoint;
      feedback.textContent = "";
      resolverSave.disabled = endpoint.disabled = fallbackEndpoint.disabled = false;
    } catch (failure) { feedback.textContent = failure.message; }
  });
  resolverClose.addEventListener("click", () => resolverDialog.close());
  resolverDialog.addEventListener("cancel", (event) => { if (resolverBusy) event.preventDefault(); });
  resolverDialog.addEventListener("close", () => { endpoint.value = fallbackEndpoint.value = ""; get("openResolversBtn").focus(); });
  get("resolverForm").addEventListener("submit", async (event) => {
    event.preventDefault();
    if (resolverBusy) return;
    resolverBusy = true;
    resolverSave.disabled = resolverClose.disabled = endpoint.disabled = fallbackEndpoint.disabled = true;
    feedback.textContent = "正在保存…";
    try {
      await api("/api/online/resolvers", {
        method: "POST",
        body: JSON.stringify({
          endpoint: endpoint.value.trim(),
          fallback_endpoint: fallbackEndpoint.value.trim(),
        }),
      });
      feedback.textContent = "已保存，下次播放生效";
    } catch (failure) { feedback.textContent = failure.message; }
    finally {
      resolverBusy = false;
      resolverSave.disabled = resolverClose.disabled = endpoint.disabled = fallbackEndpoint.disabled = false;
    }
  });
})();
