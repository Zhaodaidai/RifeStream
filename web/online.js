(() => {
  const get = (id) => document.getElementById(id);
  const dialog = get("onlineDialog");
  const provider = get("onlineProvider");
  const query = get("onlineQuery");
  const searchButton = get("onlineSearchBtn");
  const result = get("onlineResult");
  const episode = get("onlineEpisode");
  const link = get("onlineOfficial");
  const status = get("onlineStatus");
  const error = get("onlineError");
  const add = get("onlineAdd");
  const play = get("onlinePlay");
  const close = get("onlineClose");
  let results = [];
  let selected = null;
  let searchedProvider = "";
  let requestedEpisode = null;
  let generation = 0;
  let saving = false;

  function showError(message = "") {
    error.textContent = message;
    error.hidden = !message;
  }

  function choose(item) {
    selected = item;
    link.hidden = !item;
    if (item) link.href = item.url;
    else link.removeAttribute("href");
    add.disabled = play.disabled = !item || saving;
  }

  function reset() {
    generation++;
    results = [];
    get("onlineResultRow").hidden = true;
    get("onlineEpisodeRow").hidden = true;
    choose(null);
    status.textContent = "";
    showError();
  }

  function options(select, labels) {
    select.replaceChildren(...labels.map((label, index) => new Option(label, String(index))));
  }

  function chooseEpisode() {
    const work = results[Number(result.value)];
    const item = work?.episodes?.[Number(episode.value)];
    choose(item ? { url: item.url, title: `${work.title} · ${item.label}` } : null);
  }

  async function loadEpisodes() {
    const work = results[Number(result.value)];
    if (!work) return;
    const ticket = ++generation;
    get("onlineEpisodeRow").hidden = true;
    choose(null);
    showError();
    status.textContent = "正在加载分集…";
    try {
      if (!work.episodes) {
        const params = new URLSearchParams({ provider: searchedProvider, id: work.id });
        work.episodes = (await api(`/api/online/episodes?${params}`)).episodes;
      }
      if (ticket !== generation) return;
      const rows = work.episodes;
      status.textContent = rows.length ? `共 ${rows.length} 个分集` : "没有找到官方分集";
      if (!rows.length) return;
      options(episode, rows.map((item) => item.label));
      if (requestedEpisode !== null) {
        const index = rows.findIndex((item) => Number(item.label.match(/^第 (\d+) 集/)?.[1]) === requestedEpisode);
        if (index < 0) {
          episode.selectedIndex = -1;
          status.textContent = `未找到第 ${requestedEpisode} 集，可以手动选集。`;
        } else episode.selectedIndex = index;
      }
      get("onlineEpisodeRow").hidden = false;
      chooseEpisode();
    } catch (failure) {
      if (ticket !== generation) return;
      status.textContent = "";
      showError(failure.message);
    }
  }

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
  result.addEventListener("change", loadEpisodes);
  episode.addEventListener("change", chooseEpisode);

  get("onlineSearchForm").addEventListener("submit", async (event) => {
    event.preventDefault();
    reset();
    const value = query.value.trim();
    if (!value) return;
    if (/^https?:\/\//i.test(value)) {
      let page;
      try { page = new URL(value); } catch {}
      if (!page || page.username || page.password || page.port ||
          !/^(?:(?:www\.|m\.)?(?:bilibili\.com|iqiyi\.com)|v\.qq\.com)$/.test(page.hostname)) {
        showError("请输入支持平台的官方播放链接。");
        return;
      }
      choose({ url: page.href, title: "" });
      return;
    }
    const suffix = value.match(/^(.+?)\s*第?\s*(\d+)\s*[集话]$/u);
    requestedEpisode = suffix ? Number(suffix[2]) : null;
    const ticket = generation;
    searchedProvider = provider.value;
    status.textContent = "正在搜索…";
    try {
      const params = new URLSearchParams({ provider: searchedProvider, q: suffix ? suffix[1].trim() : value });
      const data = await api(`/api/online/search?${params}`);
      if (ticket !== generation) return;
      results = data.results;
      status.textContent = results.length ? "" : "没有找到相关作品";
      if (!results.length) return;
      options(result, results.map((work) => [work.title, work.detail].filter(Boolean).join(" · ")));
      get("onlineResultRow").hidden = false;
      await loadEpisodes();
    } catch (failure) {
      if (ticket !== generation) return;
      status.textContent = "";
      showError(failure.message);
    }
  });

  async function save(autoplay) {
    if (!selected || saving) return;
    saving = true;
    choose(selected);
    close.disabled = searchButton.disabled = provider.disabled = result.disabled = episode.disabled = true;
    query.readOnly = true;
    showError();
    status.textContent = autoplay ? "正在解析并启动 MPV…" : "正在加入列表…";
    try {
      const state = await api("/api/online/items", {
        method: "POST",
        body: JSON.stringify({ ...selected, play: autoplay }),
      });
      renderState(state);
      dialog.close();
    } catch (failure) {
      status.textContent = "";
      showError(failure.message);
    } finally {
      saving = false;
      close.disabled = searchButton.disabled = provider.disabled = result.disabled = episode.disabled = false;
      query.readOnly = false;
      choose(selected);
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
      get("resolverRequire4k").checked = state.require_4k;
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
        body: JSON.stringify({ endpoint: endpoint.value.trim(), fallback_endpoint: fallbackEndpoint.value.trim(),
          require_4k: get("resolverRequire4k").checked }),
      });
      feedback.textContent = "已保存，下次播放生效";
    } catch (failure) { feedback.textContent = failure.message; }
    finally {
      resolverBusy = false;
      resolverSave.disabled = resolverClose.disabled = endpoint.disabled = fallbackEndpoint.disabled = false;
    }
  });
})();
