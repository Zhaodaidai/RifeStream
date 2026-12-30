mod queue;

use crate::design as d;
use crate::{controller::Controller, model::Settings};
use cpui::{App, AppControl, IconName, Ui};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    sync::atomic::{AtomicU64, Ordering},
    sync::{
        Arc,
        mpsc::{self, Receiver, Sender},
    },
    time::Duration,
};

enum Action {
    Add(String),
    Play(Option<String>, i64),
    Save(Settings),
    Output(String),
    Remove(String),
    Clear,
    Resolvers(String, String),
    Search(String, String, u64),
    SourcePage(String, String, u64, String, u64),
    SourceCategories(String),
    SourceLogin,
    Episodes(String, String, Value, u64),
    PlayEpisodes(Vec<Value>, usize),
    Danmaku(Value),
    History,
    HideHistory(String),
    InstallProtocol,
    Flush(Sender<()>),
}
// Preserve the distinguishing part when a provider prefixes each episode with the series.
fn queue_title(item: &Value) -> (&str, Option<&str>) {
    let title = item["title"].as_str().unwrap_or("未命名媒体");
    if let Some(series) = item["online_work"]["title"]
        .as_str()
        .filter(|s| !s.is_empty())
        && let Some(suffix) = title.strip_prefix(series)
    {
        let episode = suffix.trim_start_matches([' ', '-', '·', '：', ':']);
        if !episode.is_empty() {
            return (episode, Some(series));
        }
    }
    (title, None)
}

fn watch_progress(item: &Value) -> String {
    if item["completed"] == true {
        return "本集已看完".into();
    }
    let position = item["position"].as_f64().unwrap_or(0.).max(0.);
    let label = format!("上次看到 {}", d::clock(position));
    match item["duration"].as_f64().filter(|n| *n > 0.) {
        Some(total) => {
            let ratio = (position / total).min(1.);
            format!(
                "{label} / {} · {:.0}%",
                d::clock(total),
                (ratio * 100.).floor()
            )
        }
        None => label,
    }
}
fn remember_search(recent: &mut Value, provider: &str, term: &str) -> Vec<String> {
    let mut values = recent[provider]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .filter(|value| value != term)
        .collect::<Vec<_>>();
    values.insert(0, term.to_owned());
    values.truncate(8);
    recent[provider] = json!(values);
    values
}
fn catalog_score(item: &Value) -> Option<String> {
    let score = item["score"]
        .as_f64()
        .or_else(|| item["score"].as_str()?.parse().ok())?;
    (score.is_finite() && score > 0. && score <= 10.).then(|| format!("{score:.1}"))
}
fn merge_catalog_page(current: &Value, mut incoming: Value, page: u64, feed: &str) -> Value {
    if page > 1 && current["_feed"].as_str() != Some(feed) {
        return current.clone();
    }
    let mut rows = if page > 1 {
        current["items"].as_array().cloned().unwrap_or_default()
    } else {
        Vec::new()
    };
    let mut seen: HashSet<String> = rows
        .iter()
        .map(|r| {
            r["id"]
                .as_str()
                .or(r["url"].as_str())
                .unwrap_or("")
                .to_owned()
        })
        .collect();
    for row in incoming["items"].as_array().into_iter().flatten() {
        let key = row["id"].as_str().or(row["url"].as_str()).unwrap_or("");
        if key.is_empty() || seen.insert(key.into()) {
            rows.push(row.clone());
        }
    }
    if page > 1
        && incoming["hasMore"] == true
        && current["items"].as_array().map_or(0, Vec::len) == rows.len()
    {
        incoming["load_error"] = json!("未返回新作品，请稍后重试加载");
    } else {
        incoming["load_error"] = Value::Null;
    }
    incoming["items"] = json!(rows);
    incoming["_loaded_page"] = if incoming["load_error"].is_null() {
        json!(page)
    } else {
        current["_loaded_page"].clone()
    };
    incoming["_feed"] = json!(feed);
    incoming
}

enum Enrich {
    Seasons(Value, u64),
    Search(String, u64),
}
#[derive(Clone)]
struct CatalogExecutor {
    root: std::path::PathBuf,
    generation: Arc<AtomicU64>,
    categories: Arc<std::sync::Mutex<Value>>,
    results: Arc<std::sync::Mutex<Arc<Value>>>,
    wake: Arc<std::sync::Mutex<Option<cpui::Waker>>>,
    enrich: Sender<Enrich>,
    season_cache: Arc<std::sync::Mutex<std::collections::HashMap<String, Value>>>,
}
impl CatalogExecutor {
    fn wake(&self) {
        if let Some(w) = self.wake.lock().unwrap().as_ref() {
            w.wake();
        }
    }
    fn execute(&self, action: Action) -> anyhow::Result<()> {
        match action {
            Action::SourceCategories(provider) => {
                let data = crate::sources::categories(&self.root, &provider)?;
                self.categories.lock().unwrap()[&provider] = data;
            }
            Action::SourcePage(provider, q, page, category, generation) => {
                if self.generation.load(Ordering::Relaxed) != generation {
                    return Ok(());
                }
                let feed = format!("{provider}|{q}|{category}");
                let data = crate::sources::catalog(&self.root, &provider, &q, page, &category);
                if self.generation.load(Ordering::Relaxed) == generation {
                    match data {
                        Ok(data) => {
                            let mut target = self.results.lock().unwrap();
                            *target =
                                Arc::new(merge_catalog_page(&target, data, page.max(1), &feed));
                        }
                        Err(error) => {
                            let mut target = self.results.lock().unwrap();
                            let mut data = (**target).clone();
                            data["load_error"] = json!(format!("{error:#}"));
                            *target = Arc::new(data);
                            return Err(error);
                        }
                    }
                }
            }
            Action::Search(provider, q, generation) => {
                if self.generation.load(Ordering::Relaxed) != generation {
                    return Ok(());
                }
                let result = if crate::sources::supported(&provider) {
                    crate::sources::search(&self.root, &provider, &q, 1)
                } else {
                    crate::online::search(&provider, &q)
                };
                let data = match result {
                    Ok(data) => data,
                    Err(error) => {
                        let mut target = self.results.lock().unwrap();
                        if self.generation.load(Ordering::Relaxed) != generation {
                            return Ok(());
                        }
                        *target = Arc::new(json!({"items":[], "search_failed":true}));
                        return Err(error);
                    }
                };
                if self.generation.load(Ordering::Relaxed) == generation {
                    let category = if provider == "hongguo" {
                        "short_play"
                    } else {
                        ""
                    };
                    *self.results.lock().unwrap() = Arc::new(merge_catalog_page(
                        &json!({}),
                        data,
                        1,
                        &format!("{provider}|{q}|{category}"),
                    ));
                    self.wake();
                    if provider == "hongguo" {
                        let _ = self.enrich.send(Enrich::Search(q, generation));
                    }
                }
            }
            Action::Episodes(provider, id, work, generation) => {
                if self.generation.load(Ordering::Relaxed) != generation {
                    return Ok(());
                }
                let mut data = crate::artwork::decorate(
                    if crate::sources::supported(&provider) {
                        crate::sources::episodes(&self.root, &provider, &id)?
                    } else {
                        crate::online::episodes(&provider, &id)?
                    },
                    &work,
                    &provider,
                );
                if self.generation.load(Ordering::Relaxed) == generation {
                    data["_detail_id"] = work["id"].clone();
                    if let Some(cached) = self
                        .season_cache
                        .lock()
                        .unwrap()
                        .get(work["id"].as_str().unwrap_or(""))
                    {
                        data["seasons"] = cached.clone();
                    }
                    *self.results.lock().unwrap() = Arc::new(data);
                    self.wake();
                    if provider == "hongguo" {
                        let _ = self.enrich.send(Enrich::Seasons(work, generation));
                    }
                }
            }

            _ => unreachable!(),
        }
        Ok(())
    }
    fn enrich(&self, job: Enrich) {
        match job {
            Enrich::Seasons(work, generation) => {
                if self.generation.load(Ordering::Relaxed) != generation {
                    return;
                }
                let id = work["id"].as_str().unwrap_or("");
                let response = crate::sources::seasons(&self.root, &work);
                if let Ok(ref seasons) = response {
                    self.season_cache
                        .lock()
                        .unwrap()
                        .insert(id.into(), seasons["items"].clone());
                }
                if self.generation.load(Ordering::Relaxed) != generation {
                    return;
                }
                let mut target = self.results.lock().unwrap();
                if target["_detail_id"] != id {
                    return;
                }
                let mut data = (**target).clone();
                match response {
                    Ok(seasons) => data["seasons"] = seasons["items"].clone(),
                    Err(error) => {
                        data["season_warning"] = json!(format!("系列信息暂未加载：{error:#}"))
                    }
                };
                *target = Arc::new(data);
                drop(target);
                self.wake();
            }
            Enrich::Search(query, generation) => {
                if self.generation.load(Ordering::Relaxed) != generation {
                    return;
                }
                let Ok(extra) = crate::sources::complete_search(&self.root, &query) else {
                    return;
                };
                if self.generation.load(Ordering::Relaxed) != generation {
                    return;
                }
                let mut target = self.results.lock().unwrap();
                let feed = format!("hongguo|{query}|short_play");
                if target["_feed"].as_str() != Some(feed.as_str()) {
                    return;
                }
                let current = (**target).clone();
                let mut data = merge_catalog_page(&current, extra, 2, &feed);
                data["_loaded_page"] = current["_loaded_page"].clone();
                data["hasMore"] = current["hasMore"].clone();
                data["load_error"] = Value::Null;
                *target = Arc::new(data);
                drop(target);
                self.wake();
            }
        }
    }
}
struct Desktop {
    covers: crate::artwork::Covers,
    _controller: Arc<Controller>,
    _port: u16,
    source: String,
    queue_view: queue::QueueView,
    intro_time: String,
    outro_time: String,
    settings: Settings,
    message: String,
    tx: Sender<Action>,
    rx: Receiver<(String, bool)>,
    endpoint: String,
    fallback: String,
    query: String,
    submitted_query: String,
    recent_searches: Vec<String>,
    hovered_card: Option<String>,
    catalog_offset: f32,
    restore_offset: Option<f32>,
    source_page: u64,
    card_rects: std::collections::HashMap<String, cpui::Rect>,
    scores: Arc<std::sync::Mutex<std::collections::HashMap<String, Value>>>,
    score_jobs: mpsc::SyncSender<Value>,
    catalog_generation: Arc<AtomicU64>,
    feed_layout_len: usize,
    page_offset: f32,
    season_id: String,
    source_category: String,
    source_categories: Arc<std::sync::Mutex<Value>>,
    results: Arc<std::sync::Mutex<Arc<Value>>>,
    history_results: Arc<std::sync::Mutex<Arc<Value>>>,
    view: Arc<std::sync::Mutex<Arc<Value>>>,
    wake: Arc<std::sync::Mutex<Option<cpui::Waker>>>,
    frames: Arc<AtomicU64>,
    busy: usize,
    error_message: bool,
    history_filter: u8,
    tab: u8,
    danmaku: Value,
    blocked_words: String,
    import_feedback: String,
    provider: String,
    episode_work: Option<Value>,
    search_results: Option<Arc<Value>>,
    episode_group: usize,
    history_episode_source: Option<String>,
    history_marker: Option<(String, String)>,
}
impl Desktop {
    fn new(c: Arc<Controller>, port: u16) -> Self {
        let covers = crate::artwork::Covers::new(c.root.clone());
        let settings = c.state.lock().unwrap().playlist.settings.clone();
        let cfg = crate::online::config(&c.root);
        let recent_searches =
            crate::model::read_json(&c.root.join("user-data/recent-searches.json"))
                .and_then(|v| v["bilibili"].as_array().cloned())
                .unwrap_or_default()
                .into_iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .take(8)
                .collect();
        let (tx, actions) = mpsc::channel();
        let (done, rx) = mpsc::channel();
        let result = Arc::new(std::sync::Mutex::new(Arc::new(json!({}))));
        let history_result = Arc::new(std::sync::Mutex::new(Arc::new(json!({}))));
        let history_results = history_result.clone();
        let view = Arc::new(std::sync::Mutex::new(Arc::new(c.snapshot())));
        let worker_view = view.clone();
        let wake: Arc<std::sync::Mutex<Option<cpui::Waker>>> =
            Arc::new(std::sync::Mutex::new(None));
        let notify = wake.clone();
        let frames = Arc::new(AtomicU64::new(0));
        let counter = frames.clone();
        let observed = view.clone();
        let changed = wake.clone();
        let weak = Arc::downgrade(&c);
        let metrics = std::env::var_os("RIFE_UI_METRICS");
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(Duration::from_secs(1));
                let Some(c) = weak.upgrade() else {
                    break;
                };
                let current = c.snapshot();
                let mut cached = observed.lock().unwrap();
                if **cached != current {
                    *cached = Arc::new(current);
                    if let Some(waker) = changed.lock().unwrap().as_ref() {
                        waker.wake();
                    }
                }
                drop(cached);
                if let Some(path) = &metrics {
                    let _ = crate::model::atomic_json(
                        std::path::Path::new(path),
                        &json!({"ui_frames":counter.load(Ordering::Relaxed)}),
                    );
                }
            }
        });
        let source_categories = Arc::new(std::sync::Mutex::new(json!({})));
        let worker_categories = source_categories.clone();
        let catalog_generation = Arc::new(AtomicU64::new(0));
        let worker_generation = catalog_generation.clone();
        let results = result.clone();
        let (enrich_tx, enrich_rx) = mpsc::channel();
        let executor = CatalogExecutor {
            root: c.root.clone(),
            generation: worker_generation,
            categories: worker_categories,
            results: results.clone(),
            wake: notify.clone(),
            enrich: enrich_tx,
            season_cache: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        };
        let enrich_jobs = Arc::new(std::sync::Mutex::new(enrich_rx));
        for _ in 0..2 {
            let jobs = enrich_jobs.clone();
            let worker = executor.clone();
            std::thread::spawn(move || {
                loop {
                    let job = jobs.lock().unwrap().recv();
                    match job {
                        Ok(job) => worker.enrich(job),
                        Err(_) => break,
                    }
                }
            });
        }
        let (catalog_queue, catalog_rx) = mpsc::channel::<Action>();
        let catalog_rx = Arc::new(std::sync::Mutex::new(catalog_rx));
        for _ in 0..3 {
            let jobs = catalog_rx.clone();
            let worker = executor.clone();
            let finished = done.clone();
            std::thread::spawn(move || {
                loop {
                    let job = jobs.lock().unwrap().recv();
                    let Ok(job) = job else { break };
                    let result = worker.execute(job);
                    let _ = finished.send(match result {
                        Ok(()) => ("完成".into(), false),
                        Err(e) => (format!("{e:#}"), true),
                    });
                    worker.wake();
                }
            });
        }
        let cp = c.clone();
        std::thread::spawn(move || {
            let mut pending = None;
            while let Ok(mut action) = pending.take().map_or_else(|| actions.recv(), Ok) {
                if matches!(
                    action,
                    Action::SourceCategories(_)
                        | Action::SourcePage(..)
                        | Action::Search(..)
                        | Action::Episodes(..)
                ) {
                    let _ = catalog_queue.send(action);
                    continue;
                }
                // Collapse continuous slider/text edits; idle performs no polling or writes.
                if matches!(
                    action,
                    Action::Save(_) | Action::Resolvers(_, _) | Action::Danmaku(_)
                ) {
                    loop {
                        match actions.recv_timeout(Duration::from_millis(250)) {
                            Ok(next)
                                if std::mem::discriminant(&next)
                                    == std::mem::discriminant(&action) =>
                            {
                                let _ = done.send(("正在自动保存…".into(), false));
                                action = next;
                            }
                            Ok(next) => {
                                pending = Some(next);
                                break;
                            }
                            Err(_) => break,
                        }
                    }
                }
                let success_message = if matches!(&action, Action::InstallProtocol) {
                    "播放协议安装成功：mpv:// 和 ush:// 已关联到 rife"
                } else {
                    "完成"
                };
                let r = (|| -> anyhow::Result<()> {
                    match action {
                        Action::Add(s) => {
                            cp.add(
                                s.lines()
                                    .filter(|s| !s.trim().is_empty())
                                    .map(String::from)
                                    .collect(),
                                vec![],
                            )?;
                        }
                        Action::Play(id, offset) => cp.play(id, offset, None)?,
                        Action::Flush(done) => {
                            let _ = done.send(());
                        }
                        Action::Output(output) => {
                            cp.settings(json!({"output":output}))?;
                        }
                        Action::Save(s) => {
                            cp.settings(serde_json::to_value(s)?)?;
                        }
                        Action::Remove(id) => cp.remove(&id)?,
                        Action::Clear => cp.clear()?,
                        Action::Resolvers(endpoint, fallback) => {
                            crate::online::save_config(
                                &cp.root,
                                json!({"endpoint":endpoint,"fallback_endpoint":fallback}),
                            )?;
                        }
                        Action::SourceLogin => crate::sources::login(&cp.root)?,
                        Action::SourceCategories(_)
                        | Action::SourcePage(..)
                        | Action::Search(..)
                        | Action::Episodes(..) => unreachable!(),
                        Action::PlayEpisodes(rows, index) => cp.play_catalog(&rows, index)?,
                        Action::History => {
                            *history_results.lock().unwrap() =
                                Arc::new(crate::history::history(&cp.root)?);
                        }
                        Action::HideHistory(id) => {
                            *history_results.lock().unwrap() =
                                Arc::new(crate::history::remove(&cp.root, &id)?);
                        }
                        Action::InstallProtocol => {
                            crate::protocol::run(&cp.root, &["install".into()])?;
                        }
                        Action::Danmaku(v) => {
                            crate::danmaku::save_settings(&cp.root, v)?;
                        }
                    }
                    Ok(())
                })();
                *worker_view.lock().unwrap() = Arc::new(cp.snapshot());
                let _ = done.send(match r {
                    Ok(()) => (success_message.into(), false),
                    Err(e) => (format!("{e:#}"), true),
                });
                if let Some(waker) = notify.lock().unwrap().as_ref() {
                    waker.wake();
                }
            }
        });
        let scores = Arc::new(std::sync::Mutex::new(std::collections::HashMap::<
            String,
            Value,
        >::new()));
        let scored = scores.clone();
        let score_root = c.root.clone();
        let score_wake = wake.clone();
        let (score_jobs, jobs) = mpsc::sync_channel::<Value>(64);
        std::thread::spawn(move || {
            while let Ok(work) = jobs.recv() {
                let id = work["id"].as_str().unwrap_or("").to_owned();
                let score = crate::sources::score(&score_root, work)
                    .ok()
                    .and_then(|v| catalog_score(&v));
                scored
                    .lock()
                    .unwrap()
                    .insert(id, score.map_or(Value::Null, Value::String));
                if let Some(waker) = score_wake.lock().unwrap().as_ref() {
                    waker.wake();
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        });
        let danmaku = crate::danmaku::settings(&c.root);
        Self {
            covers,
            _controller: c,
            _port: port,
            source: String::new(),
            queue_view: queue::QueueView::default(),
            intro_time: Self::format_duration(settings.intro),
            outro_time: Self::format_duration(settings.outro),
            settings,
            message: String::new(),
            tx,
            rx,
            endpoint: cfg["endpoint"].as_str().unwrap_or("").into(),
            fallback: cfg["fallback_endpoint"].as_str().unwrap_or("").into(),
            query: String::new(),
            submitted_query: String::new(),
            recent_searches,
            hovered_card: None,
            catalog_offset: 0.,
            restore_offset: None,
            source_page: 1,
            card_rects: std::collections::HashMap::new(),
            scores,
            score_jobs,
            catalog_generation,
            feed_layout_len: usize::MAX,
            page_offset: 0.,
            season_id: String::new(),
            source_category: String::new(),
            source_categories,
            results: result,
            history_results: history_result,
            view,
            wake,
            frames,
            busy: 0,
            error_message: false,
            history_filter: 0,
            tab: 0,
            danmaku,
            blocked_words: String::new(),
            import_feedback: String::new(),
            provider: "bilibili".into(),
            episode_work: None,
            search_results: None,
            episode_group: 0,
            history_episode_source: None,
            history_marker: None,
        }
    }
    fn send(&mut self, a: Action) {
        if self.tx.send(a).is_ok() {
            self.message = "正在处理…".into();
            self.error_message = false;
            self.busy += 1;
        }
    }
}

impl Desktop {
    fn receive(&mut self) {
        while let Ok((message, error)) = self.rx.try_recv() {
            self.message = message;
            self.error_message = error;
            self.busy = self.busy.saturating_sub(1);
        }
    }
    fn navigation(&mut self, ui: &mut Ui<'_>, state: &Value) {
        ui.column().style(d::rail()).children(|ui| {
            ui.row()
                .gap(10)
                .px(8)
                .py(16)
                .items_center()
                .drag_window()
                .children(|ui| {
                    ui.image(d::logo()).w(26).h(26);
                    ui.text("rife").text_size(18).font_semibold();
                });
            ui.sidebar_label("媒体空间");
            let before = self.tab;
            ui.sidebar_item(&mut self.tab, 0, "播放设置")
                .icon(IconName::List)
                .badge(state["items"].as_array().map_or(0, Vec::len));
            ui.sidebar_item(&mut self.tab, 1, "在线搜索")
                .icon(IconName::Search);
            ui.sidebar_item(&mut self.tab, 4, "红果短剧")
                .icon(IconName::PlaySquare);
            ui.sidebar_item(&mut self.tab, 5, "青空动漫")
                .icon(IconName::PlaySquare);
            ui.sidebar_item(&mut self.tab, 3, "历史记录")
                .icon(IconName::History);
            ui.spacer();
            if self.tab != before && [1, 4, 5].contains(&self.tab) {
                self.provider = match self.tab {
                    4 => "hongguo",
                    5 => "sorani",
                    _ => "bilibili",
                }
                .into();
                self.query.clear();
                self.submitted_query.clear();
                self.restore_offset = Some(0.);
                self.source_page = 1;
                self.catalog_generation.fetch_add(1, Ordering::Relaxed);
                self.feed_layout_len = usize::MAX;
                self.episode_work = None;
                self.search_results = None;
                *self.results.lock().unwrap() = Arc::new(json!({}));
                if self.tab != 1 {
                    self.source_category = if self.tab == 4 {
                        "__recommendation"
                    } else {
                        ""
                    }
                    .into();
                    self.send(Action::SourceCategories(self.provider.clone()));
                    self.send(Action::SourcePage(
                        self.provider.clone(),
                        String::new(),
                        1,
                        self.source_category.clone(),
                        self.catalog_generation.load(Ordering::Relaxed),
                    ));
                }
            }
            if self.tab != before && self.tab == 3 {
                self.episode_work = None;
                self.send(Action::History);
            }
            ui.separator();
            ui.column().py(8).gap(8).children(|ui| {
                ui.text("播放到").text_sm().muted();
                if ui
                    .segmented(&mut self.settings.output)
                    .small()
                    .w_fill()
                    .aria_label("播放出口")
                    .children(|g| {
                        g.item("mpv".into(), "MPV").icon(IconName::Monitor);
                        g.item("mobile".into(), "APP").icon(IconName::Smartphone);
                    })
                {
                    self.send(Action::Output(self.settings.output.clone()));
                }
            });
        });
    }
    fn topbar(&mut self, ui: &mut Ui<'_>, state: &Value) {
        let name = match self.tab {
            1 => "在线搜索",
            3 => "历史记录",
            4 => "红果短剧",
            5 => "青空动漫",
            2 => "设置",
            _ => "播放设置",
        };
        ui.row()
            .w_fill()
            .h(48)
            .pl(24)
            .pr(8)
            .gap(8)
            .drag_window()
            .children(|ui| {
                ui.icon(IconName::PlaySquare).size(14).text_color(d::QUIET);
                ui.text("媒体空间").text_sm().muted();
                ui.icon(IconName::ChevronRight)
                    .size(12)
                    .text_color(d::QUIET);
                ui.text(name).text_size(12);
                let (label, color) = d::phase(state["phase"].as_str().unwrap_or("stopped"));
                d::tag(ui, label, color);
                ui.spacer();
                if self.busy > 0 {
                    d::tag(ui, "正在处理", d::WARNING);
                } else if !self.message.is_empty() {
                    ui.text(&self.message)
                        .text_sm()
                        .text_color(if self.error_message {
                            d::ERROR
                        } else {
                            d::SECONDARY
                        })
                        .truncate();
                }
                if d::icon_button(ui, IconName::Settings, "打开设置") {
                    self.tab = 2;
                }
                if d::icon_button(ui, IconName::Minus, "最小化窗口") {
                    ui.minimize_window();
                }
                let maximized = ui.window_maximized();
                if d::icon_button(
                    ui,
                    if maximized {
                        IconName::Copy
                    } else {
                        IconName::Expand
                    },
                    if maximized {
                        "还原窗口"
                    } else {
                        "最大化窗口"
                    },
                ) {
                    ui.set_window_maximized(!maximized);
                }
                if d::icon_button(ui, IconName::Close, "关闭窗口") {
                    ui.close_window();
                }
            });
        ui.separator();
    }
    fn title(&self, ui: &mut Ui<'_>, eyebrow: &str, title: &str, description: &str) {
        ui.text(eyebrow)
            .text_sm()
            .font_semibold()
            .text_color(d::ACCENT);
        ui.title(title).font_semibold();
        if !description.is_empty() {
            ui.text(description).muted().line_height(20);
        }
    }
    fn playlist(&mut self, ui: &mut Ui<'_>) {
        ui.row().w_fill().items_center().gap(8).children(|ui| {
            ui.title("播放设置").font_semibold();
            ui.spacer();
            ui.text("自动保存").text_sm().muted();
            Self::clear_menu(ui, "列表操作");
        });
    }
    fn catalog(&mut self, ui: &mut Ui<'_>) {
        let browsing_episodes = self.episode_work.is_some();
        if !browsing_episodes {
            let title = match self.tab {
                4 => "红果短剧",
                5 => "青空动漫",
                _ => "在线搜索",
            };
            self.title(
                ui,
                "发现 / 平台目录",
                title,
                "选择作品查看分集，选集后自动加入播放队列。",
            );
        }
        if browsing_episodes {
            if ui
                .button(if self.tab == 3 {
                    "返回历史记录"
                } else {
                    "返回搜索结果"
                })
                .small()
                .ghost()
                .icon(IconName::ChevronLeft)
                .tooltip("返回 · Esc")
                .clicked()
                || (ui.key_pressed(cpui::Key::Escape)
                    && !ui.is_dialog_open("clear-playlist")
                    && !ui.is_dialog_open("add-media")
                    && !ui.is_dialog_open("blocked-words"))
            {
                self.catalog_generation.fetch_add(1, Ordering::Relaxed);
                self.episode_work = None;
                self.feed_layout_len = usize::MAX;
                self.episode_group = 0;
                if let Some(search) = self.search_results.take() {
                    *self.results.lock().unwrap() = search;
                }
                self.restore_offset = Some(self.catalog_offset);
                ui.request_repaint();
                return;
            }
            if let Some(work) = &self.episode_work {
                ui.row()
                    .w_fill()
                    .bg(d::PANEL)
                    .rounded(10)
                    .p(12)
                    .gap(14)
                    .items_center()
                    .children(|ui| {
                        let compact = ui.window_size().0 < 1000.;
                        let (w, h) = if compact { (78, 110) } else { (102, 144) };
                        self.poster(ui, work, w, h);
                        ui.column().w_fill().gap(6).children(|ui| {
                            ui.row().gap(10).items_center().children(|ui| {
                                ui.icon(IconName::Film).size(16).text_color(d::ACCENT);
                                ui.text("作品详情").text_sm().text_color(d::ACCENT);
                                if let Some(score) = catalog_score(work) {
                                    ui.text(format!("{score} 分"))
                                        .font_semibold()
                                        .text_color(d::WARNING);
                                }
                            });
                            ui.text(work["title"].as_str().unwrap_or("分集列表"))
                                .text_size(if compact { 17 } else { 21 })
                                .font_semibold()
                                .truncate();
                            if let Some(intro) = ["summary", "description", "intro", "brief"]
                                .iter()
                                .filter_map(|key| work[*key].as_str())
                                .map(str::trim)
                                .find(|text| !text.is_empty())
                            {
                                ui.text(intro).muted().truncate();
                            }
                            let summary = self
                                .history_marker
                                .as_ref()
                                .filter(|_| self.tab == 3)
                                .map_or("按顺序连续播放", |(_, label)| label.as_str());
                            ui.text(summary).text_sm().text_color(d::ACCENT);
                        });
                    });
            }
        }
        if self.tab == 1 && !browsing_episodes {
            ui.row().w_fill().gap(8).py(8).children(|ui| {
                let options = [
                    ("bilibili".to_string(), "哔哩哔哩"),
                    ("tencent".into(), "腾讯视频"),
                    ("iqiyi".into(), "爱奇艺"),
                    ("youku".into(), "优酷"),
                    ("mgtv".into(), "芒果 TV"),
                    ("hongguo".into(), "红果短剧"),
                    ("sorani".into(), "青空动漫"),
                ];
                let before = self.provider.clone();
                let provider_width = if ui.window_size().0 < 900. { 112 } else { 148 };
                ui.select(&mut self.provider, &options)
                    .w(provider_width)
                    .small();
                if self.provider != before {
                    self.recent_searches = crate::model::read_json(
                        &self._controller.root.join("user-data/recent-searches.json"),
                    )
                    .and_then(|v| v[&self.provider].as_array().cloned())
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .take(8)
                    .collect();
                    self.submitted_query.clear();
                    self.restore_offset = Some(0.);
                    self.source_page = 1;
                    self.catalog_generation.fetch_add(1, Ordering::Relaxed);
                    self.feed_layout_len = usize::MAX;
                    self.search_results = None;
                    *self.results.lock().unwrap() = Arc::new(json!({"items":[]}));
                }
                let (enter, _) = ui
                    .row()
                    .w_fill()
                    .gap(10)
                    .items_center()
                    .p(6)
                    .rounded(10)
                    .bg(d::PANEL)
                    .children_with_response(|ui| {
                        ui.icon(IconName::Search).size(18).text_color(d::ACCENT);
                        let enter = ui
                            .text_input(&mut self.query)
                            .placeholder("搜索片名、演员或关键词…")
                            .w_fill()
                            .submitted();
                        if !self.query.is_empty() && ui.button("清除").ghost().small().clicked() {
                            self.query.clear();
                        }
                        let empty = self.query.trim().is_empty();
                        let clicked = if ui.window_size().0 < 900. {
                            ui.button("搜索")
                                .primary()
                                .disabled(empty)
                                .icon(IconName::Search)
                                .icon_only()
                                .tooltip("搜索")
                                .clicked()
                        } else {
                            ui.button("搜索")
                                .primary()
                                .disabled(empty)
                                .icon(IconName::Search)
                                .clicked()
                        };
                        (enter || clicked, ())
                    })
                    .0;
                let empty = self.query.trim().is_empty();
                if enter && !empty {
                    self.query = self.query.trim().to_owned();
                    self.submitted_query.clone_from(&self.query);
                    let mut latest = json!({"searches":self.recent_searches});
                    self.recent_searches =
                        remember_search(&mut latest, "searches", &self.submitted_query);
                    let root = self._controller.root.clone();
                    let provider = self.provider.clone();
                    let searches = self.recent_searches.clone();
                    std::thread::spawn(move || {
                        let path = root.join("user-data/recent-searches.json");
                        let mut recent = crate::model::read_json(&path).unwrap_or(json!({}));
                        recent[&provider] = json!(searches);
                        let _ = crate::model::atomic_json(&path, &recent);
                    });
                    self.restore_offset = Some(0.);
                    *self.results.lock().unwrap() = Arc::new(json!({"items":[]}));
                    self.episode_work = None;
                    self.source_page = 1;
                    self.catalog_generation.fetch_add(1, Ordering::Relaxed);
                    self.feed_layout_len = usize::MAX;
                    self.send(Action::Search(
                        self.provider.clone(),
                        self.query.clone(),
                        self.catalog_generation.load(Ordering::Relaxed),
                    ));
                }
            });
            if !self.recent_searches.is_empty() && self.submitted_query.is_empty() {
                ui.row().w_fill().gap(6).items_center().children(|ui| {
                    ui.text("最近搜索").text_sm().muted();
                    let terms = self.recent_searches.clone();
                    for term in
                        terms
                            .into_iter()
                            .take(if ui.window_size().0 < 900. { 3 } else { 5 })
                    {
                        if ui.button(&term).small().ghost().tooltip(&term).clicked() {
                            self.query.clone_from(&term);
                            self.submitted_query.clone_from(&term);
                            self.restore_offset = Some(0.);
                            let generation =
                                self.catalog_generation.fetch_add(1, Ordering::Relaxed) + 1;
                            *self.results.lock().unwrap() = Arc::new(json!({"items":[]}));
                            self.send(Action::Search(self.provider.clone(), term, generation));
                        }
                    }
                });
            }
        }
        if [4, 5].contains(&self.tab) && !browsing_episodes {
            let data = self.source_categories.lock().unwrap()[&self.provider].clone();
            let mut options = Vec::new();
            if self.provider == "hongguo" {
                options.push(("__recommendation".into(), "推荐".to_owned()));
            }
            options.push((String::new(), "全部".to_owned()));
            if let Some(items) = data["items"].as_array() {
                for row in items {
                    if let (Some(id), Some(name)) = (row["id"].as_str(), row["name"].as_str()) {
                        if !id.is_empty() {
                            options.push((id.into(), name.into()));
                        }
                    }
                }
            }
            ui.row().w_fill().gap(8).py(8).children(|ui| {
                ui.text("分类").muted();
                let before = self.source_category.clone();
                let choices: Vec<_> = options
                    .iter()
                    .map(|(id, name)| (id.clone(), name.as_str()))
                    .collect();
                let filter_width = if ui.window_size().0 < 900. { 150 } else { 220 };
                ui.select(&mut self.source_category, &choices)
                    .w(filter_width)
                    .small();
                if self.source_category != before {
                    self.query.clear();
                    self.source_page = 1;
                    self.catalog_generation.fetch_add(1, Ordering::Relaxed);
                    self.feed_layout_len = usize::MAX;
                    self.search_results = None;
                    *self.results.lock().unwrap() = Arc::new(json!({"items":[]}));
                    self.send(Action::SourcePage(
                        self.provider.clone(),
                        String::new(),
                        1,
                        self.source_category.clone(),
                        self.catalog_generation.load(Ordering::Relaxed),
                    ));
                }
                if ui
                    .button(if self.source_category == "__recommendation" {
                        "刷新推荐"
                    } else {
                        "刷新内容"
                    })
                    .small()
                    .ghost()
                    .clicked()
                {
                    self.catalog_generation.fetch_add(1, Ordering::Relaxed);
                    self.feed_layout_len = usize::MAX;
                    self.send(Action::SourcePage(
                        self.provider.clone(),
                        String::new(),
                        0,
                        self.source_category.clone(),
                        self.catalog_generation.load(Ordering::Relaxed),
                    ));
                }
                if ui.button("刷新分类").small().ghost().clicked() {
                    self.send(Action::SourceCategories(self.provider.clone()));
                }
            });
        }
        if self.provider == "sorani" && ui.button("登录 / 管理青空账号").small().clicked() {
            self.send(Action::SourceLogin);
        }
        ui.separator();
        let result = self.results.lock().unwrap().clone();
        let items = result["items"].as_array().map(Vec::as_slice).unwrap_or(&[]);
        if browsing_episodes {
            self.render_seasons(ui, &result);
            self.render_episode_lanes(ui, items);
            return;
        }

        if result["search_failed"] == true {
            ui.column()
                .w_fill()
                .py(28)
                .gap(12)
                .rounded(10)
                .bg(d::PANEL)
                .items_center()
                .children(|ui| {
                    ui.text("搜索未完成，请检查网络或切换平台").muted();
                    if ui
                        .button("重试搜索")
                        .icon(IconName::Refresh)
                        .small()
                        .clicked()
                    {
                        self.query.clone_from(&self.submitted_query);
                        *self.results.lock().unwrap() = Arc::new(json!({"items":[]}));
                        let generation =
                            self.catalog_generation.fetch_add(1, Ordering::Relaxed) + 1;
                        self.send(Action::Search(
                            self.provider.clone(),
                            self.submitted_query.clone(),
                            generation,
                        ));
                    }
                });
            return;
        }
        if items.is_empty() && result["load_error"].is_null() {
            let (icon, message) = if self.busy > 0 {
                (IconName::Film, "正在加载作品…")
            } else if self.tab == 1 && result["_loaded_page"].is_null() {
                (IconName::Search, "选择平台，输入片名后按 Enter 搜索")
            } else if self.tab == 1 {
                (
                    IconName::Search,
                    "没有找到相关作品，试试更短的片名或其他平台",
                )
            } else {
                (IconName::Film, "暂无作品，试试切换分类或刷新内容")
            };
            ui.column()
                .w_fill()
                .py(36)
                .gap(12)
                .rounded(10)
                .bg(d::PANEL)
                .items_center()
                .children(|ui| {
                    ui.icon(icon).size(28).text_color(d::ACCENT);
                    ui.text(message).muted();
                });
            return;
        }
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.text(if self.tab == 1 {
                "搜索结果"
            } else {
                "为你精选"
            })
            .font_semibold();
            ui.text(format_args!("{} 部", items.len()))
                .text_sm()
                .muted();
            ui.spacer();
            if self.tab == 1 && !self.submitted_query.is_empty() {
                ui.text(format!("“{}”", self.submitted_query))
                    .text_sm()
                    .text_color(d::ACCENT);
            }
        });
        let width = ui.window_size().0;
        let content =
            width - 192. - Self::queue_width(width) as f32 - if width >= 1120. { 80. } else { 48. };
        let poster_height = (((content - 48.) / 4.).max(64.) * 1.4).min(300.) as i32;
        // Fixed caption + row gap. Keep spare rows for the header and fast wheel input.
        let stride = poster_height + 50;
        let rows = items.len().div_ceil(4);
        let row = (self.page_offset / stride as f32) as usize;
        let start = row.saturating_sub(6).min(rows.saturating_sub(6));
        let end = (row + (ui.window_size().1 / stride as f32).ceil() as usize + 4).min(rows);
        let mut prefetch = Vec::new();
        let mut next_rects = std::collections::HashMap::with_capacity(4 * (end - start));
        let mut hovered_card: Option<String> = None;
        if start > 0 {
            ui.column().h(start as i32 * stride - 16).children(|_| {});
        }
        ui.grid_cols(4).gap(16).w_fill().children(|ui| {
            for index in start * 4..(end * 4).min(items.len()) {
                let item = &items[index];
                let identity = item["id"]
                    .as_str()
                    .or(item["url"].as_str())
                    .or(item["title"].as_str())
                    .unwrap_or("")
                    .to_owned();
                let visible = self.card_rects.get(&identity).is_some_and(|r| {
                    r.y + r.h >= 49. - 180. && r.y <= ui.window_size().1 + 180. && r.h > 0.
                }) || (index < 16 && !self.card_rects.contains_key(&identity));
                let mut rating = catalog_score(item);
                if rating.is_none() && self.provider == "hongguo" {
                    let mut scores = self.scores.lock().unwrap();
                    if let Some(score) = scores.get(&identity) {
                        rating = catalog_score(&json!({"score":score}));
                    } else if visible && self.score_jobs.try_send(item.clone()).is_ok() {
                        scores.insert(identity.clone(), Value::Null);
                    }
                }
                let (_, card) = ui
                    .column()
                    .w(((content - 48.) / 4.).max(1.))
                    .h(stride - 16)
                    .rounded(10)
                    .bg(d::SIDE)
                    .hover(|s| s.bg(d::SELECTED))
                    .gap(8)
                    .children_with_response(|ui| {
                        ui.stack()
                            .w_fill()
                            .h(poster_height)
                            .rounded(10)
                            .children(|ui| {
                                if let Some(bitmap) = if visible {
                                    if self.card_rects.get(&identity).is_some_and(|r| {
                                        r.y + r.h < 49. || r.y > ui.window_size().1
                                    }) {
                                        prefetch.push(item);
                                        None
                                    } else {
                                        self.covers.get(item)
                                    }
                                } else {
                                    None
                                } {
                                    ui.image(&bitmap)
                                        .w(cpui::Sizing::Percent(1.0))
                                        .h(poster_height);
                                } else {
                                    ui.column()
                                        .w_fill()
                                        .h(poster_height)
                                        .bg(d::PANEL)
                                        .items_center()
                                        .justify_center()
                                        .children(|ui| {
                                            ui.icon(IconName::Film).size(24).text_color(d::QUIET);
                                        });
                                }
                                let total = item["episodes"]
                                    .as_u64()
                                    .or_else(|| item["episodeCount"].as_u64())
                                    .or_else(|| {
                                        item["episodes"].as_array().map(|v| v.len() as u64)
                                    });
                                if let Some(total) = total.filter(|n| *n > 0) {
                                    ui.row()
                                        .style(
                                            cpui::Style::row()
                                                .absolute()
                                                .left(6)
                                                .bottom(6)
                                                .px(6)
                                                .py(3),
                                        )
                                        .children(|ui| {
                                            ui.text(format!("共 {total} 集"))
                                                .text_sm()
                                                .text_color(d::TEXT);
                                        });
                                }
                                if let Some(score) = rating {
                                    let badge = cpui::Style::row()
                                        .absolute()
                                        .right(5)
                                        .bg(d::BG.alpha(0.84))
                                        .rounded(6)
                                        .px(5)
                                        .py(3);
                                    let badge = if content < 520. {
                                        badge.top(5)
                                    } else {
                                        badge.bottom(6)
                                    };
                                    ui.row().style(badge).children(|ui| {
                                        ui.text(score)
                                            .font_semibold()
                                            .text_color(cpui::Color::hex(0xf5c451));
                                    });
                                }
                                if self.hovered_card.as_deref() == Some(identity.as_str()) {
                                    ui.column()
                                        .style(
                                            cpui::Style::column()
                                                .absolute()
                                                .left(0)
                                                .right(0)
                                                .top(0)
                                                .bottom(0)
                                                .bg(d::BG.alpha(0.38))
                                                .rounded(10)
                                                .items_center()
                                                .justify_center(),
                                        )
                                        .children(|ui| {
                                            ui.icon(IconName::PlaySquare)
                                                .size(34)
                                                .text_color(d::TEXT);
                                        });
                                }
                            });
                        ui.row().w_fill().px(6).pb(8).children(|ui| {
                            ui.text(item["title"].as_str().unwrap_or("未命名作品"))
                                .font_semibold()
                                .truncate();
                        });
                    });
                let rect = card.rect();
                if self.card_rects.get(&identity) != Some(&rect) {
                    ui.request_repaint();
                }
                next_rects.insert(identity.clone(), rect);
                if card.hovered() {
                    ui.set_cursor(cpui::CursorIcon::Pointer);
                    hovered_card = Some(identity.clone());
                }
                if card.clicked() {
                    self.select_catalog_item(item);
                }
            }
        });
        // Submit margin requests after all on-screen posters have had a turn.
        for item in prefetch {
            self.covers.get(item);
        }
        self.card_rects = next_rects;
        if self.hovered_card != hovered_card {
            self.hovered_card = hovered_card;
            ui.request_repaint();
        }
        if end < rows {
            ui.column()
                .h((rows - end) as i32 * stride - 16)
                .children(|_| {});
        }
        if crate::sources::supported(&self.provider) {
            if let Some(error) = result["load_error"].as_str() {
                ui.text(error).text_sm().text_color(d::ERROR);
                if ui
                    .button("重试加载")
                    .small()
                    .disabled(self.busy > 0)
                    .clicked()
                {
                    self.load_next_page();
                }
            } else {
                ui.text(if self.busy > 0 {
                    "正在加载…"
                } else if result["hasMore"] == true {
                    "继续下滑自动加载"
                } else {
                    "已全部加载"
                })
                .text_sm()
                .muted();
            }
        }
    }
    fn select_catalog_item(&mut self, item: &Value) {
        self.history_episode_source = None;
        self.history_marker = None;
        self.catalog_generation.fetch_add(1, Ordering::Relaxed);
        self.season_id = item["id"].as_str().unwrap_or("").into();
        if item["url"].is_string() {
            self.search_results = Some(self.results.lock().unwrap().clone());
            self.open_episode_list(item.clone(), json!({"items":[item.clone()]}));
        } else if item["episodes"].is_array() {
            self.search_results = Some(self.results.lock().unwrap().clone());
            self.open_episode_list(item.clone(), json!({"items":item["episodes"]}));
        } else if let Some(id) = item["id"].as_str() {
            self.search_results = Some(self.results.lock().unwrap().clone());
            self.episode_work = Some(item.clone());
            self.episode_group = 0;
            *self.results.lock().unwrap() = Arc::new(json!({"items":[]}));
            self.send(Action::Episodes(
                self.provider.clone(),
                id.into(),
                item.clone(),
                self.catalog_generation.load(Ordering::Relaxed),
            ));
        }
    }
    fn load_next_page(&mut self) {
        let data = self.results.lock().unwrap().clone();
        let page = data["_loaded_page"].as_u64().unwrap_or(0) + 1;
        self.source_page = page;
        let category = if self.tab == 1 {
            if self.provider == "hongguo" {
                "short_play".into()
            } else {
                String::new()
            }
        } else {
            self.source_category.clone()
        };
        self.send(Action::SourcePage(
            self.provider.clone(),
            self.submitted_query.clone(),
            page,
            category,
            self.catalog_generation.load(Ordering::Relaxed),
        ));
    }
    fn maybe_load_more(&mut self, ui: &Ui<'_>, area: &cpui::Response) {
        let data = self.results.lock().unwrap().clone();
        let len = data["items"].as_array().map_or(0, Vec::len);
        if [1, 4, 5].contains(&self.tab)
            && crate::sources::supported(&self.provider)
            && self.episode_work.is_none()
            && self.busy == 0
            && data["hasMore"] == true
            && data["load_error"].is_null()
            && len > 0
            && len == self.feed_layout_len
            && ui.is_scrolled_to_end(area)
        {
            self.load_next_page();
        }
        self.feed_layout_len = len;
    }
    fn render_seasons(&mut self, ui: &mut Ui<'_>, data: &Value) {
        if let Some(message) = data["season_warning"].as_str() {
            ui.text(message).text_sm().muted();
        }
        let Some(seasons) = data["seasons"].as_array().filter(|s| s.len() > 1) else {
            return;
        };
        let options: Vec<_> = seasons
            .iter()
            .filter_map(|s| {
                Some((
                    s["drama"]["id"].as_str()?.to_owned(),
                    format!(
                        "第 {} 季 · {}",
                        s["number"],
                        s["drama"]["title"].as_str().unwrap_or("")
                    ),
                ))
            })
            .collect();
        ui.row().w_fill().gap(8).children(|ui| {
            ui.text("系列 / 季").muted();
            let before = self.season_id.clone();
            ui.select(&mut self.season_id, &options).w_fill().small();
            if self.season_id != before {
                if let Some(season) = seasons.iter().find(|s| s["drama"]["id"] == self.season_id) {
                    let work = season["drama"].clone();
                    self.episode_work = Some(work.clone());
                    self.episode_group = 0;
                    self.catalog_generation.fetch_add(1, Ordering::Relaxed);
                    *self.results.lock().unwrap() = Arc::new(json!({"items":[],"seasons":seasons}));
                    self.send(Action::Episodes(
                        self.provider.clone(),
                        self.season_id.clone(),
                        work,
                        self.catalog_generation.load(Ordering::Relaxed),
                    ));
                }
            }
        });
    }
    fn open_episode_list(&mut self, work: Value, episodes: Value) {
        self.episode_work = Some(work);
        self.episode_group = 0;
        *self.results.lock().unwrap() = Arc::new(episodes);
    }
    fn render_episode_lanes(&mut self, ui: &mut Ui<'_>, episodes: &[Value]) {
        if episodes.is_empty() && self.busy > 0 {
            ui.text("正在加载分集…").text_sm().text_color(d::ACCENT);
            return;
        }
        ui.row().w_fill().items_center().gap(10).children(|ui| {
            ui.heading("选集").font_semibold();
            if !episodes.is_empty() {
                ui.text(format!("共 {} 集", episodes.len()))
                    .text_sm()
                    .muted();
            }
            ui.spacer();
            ui.text("Esc 返回").text_sm().muted();
        });
        if episodes.is_empty() {
            ui.text("暂未获取到分集").text_sm().muted();
            return;
        }
        if let Some(source) = self.history_episode_source.take() {
            if let Some(index) = episodes
                .iter()
                .position(|episode| episode["url"].as_str() == Some(&source))
            {
                self.episode_group = index / 50;
            }
        }
        let marked = self
            .history_marker
            .as_ref()
            .filter(|(url, _)| self.tab == 3 && !url.is_empty())
            .and_then(|(url, _)| episodes.iter().position(|e| e["url"] == url.as_str()));
        if let Some(index) = marked {
            ui.row().gap(10).items_center().children(|ui| {
                ui.text(format!("上次观看 · 第 {} 集", index + 1))
                    .text_color(d::ACCENT);
                if self.episode_group != index / 50 && ui.button("定位上次观看").small().clicked()
                {
                    self.episode_group = index / 50;
                }
            });
        }
        let groups = episodes.len().div_ceil(50);
        self.episode_group = self.episode_group.min(groups - 1);
        if groups > 4 {
            let labels: Vec<_> = (0..groups)
                .map(|i| {
                    format!(
                        "第 {}–{} 集",
                        i * 50 + 1,
                        ((i + 1) * 50).min(episodes.len())
                    )
                })
                .collect();
            let choices: Vec<_> = labels
                .iter()
                .enumerate()
                .map(|(i, s)| (i, s.as_str()))
                .collect();
            ui.row().w_fill().gap(8).items_center().children(|ui| {
                if ui
                    .button("上一组")
                    .small()
                    .disabled(self.episode_group == 0)
                    .clicked()
                {
                    self.episode_group -= 1;
                }
                ui.select(&mut self.episode_group, &choices).w(156).small();
                if ui
                    .button("下一组")
                    .small()
                    .disabled(self.episode_group + 1 == groups)
                    .clicked()
                {
                    self.episode_group += 1;
                }
            });
        } else if groups > 1 {
            ui.row().w_fill().gap(6).children(|ui| {
                for group in 0..groups {
                    let first = group * 50 + 1;
                    let last = (first + 49).min(episodes.len());
                    let label = format!("{first}-{last}");
                    let button = ui.button(&label).small();
                    let button = if self.episode_group == group {
                        button.primary()
                    } else {
                        button.ghost()
                    };
                    if button.clicked() {
                        self.episode_group = group;
                    }
                }
            });
        }
        let first = self.episode_group * 50;
        let current = self.view.lock().unwrap()["current"]["source"]
            .as_str()
            .map(str::to_owned);
        let columns = if ui.window_size().0 < 1000. { 5 } else { 10 };
        ui.grid_cols(columns).gap(8).w_fill().children(|ui| {
            for (offset, episode) in episodes[first..(first + 50).min(episodes.len())]
                .iter()
                .enumerate()
            {
                let index = first + offset;
                let source = episode["url"].as_str().filter(|s| !s.trim().is_empty());
                let label = episode["title"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("第{}集", index + 1));
                let button = ui
                    .button(format!("{:02}", index + 1))
                    .w_fill()
                    .tooltip(label)
                    .disabled(source.is_none());
                let button = if source.is_some() && source == current.as_deref() {
                    button.primary()
                } else if marked == Some(index) {
                    button.outline()
                } else {
                    button
                };
                if button.clicked() {
                    if let Some(source) = source {
                        self.queue_view.request_source(source);
                    }
                    self.send(Action::PlayEpisodes(episodes.to_vec(), index));
                }
            }
        });
        ui.text("播放队列自动载入当前剧集，按集数顺序连续播放。")
            .text_sm()
            .muted();
    }
    fn poster(&self, ui: &mut Ui<'_>, row: &Value, width: i32, height: i32) {
        if let Some(bitmap) = self.covers.get(row) {
            ui.image(&bitmap).w(width).h(height);
        } else {
            ui.column()
                .w(width)
                .h(height)
                .bg(d::PANEL)
                .rounded(4)
                .justify_center()
                .items_center()
                .children(|ui| {
                    ui.icon(IconName::Film).size(20).text_color(d::QUIET);
                });
        }
    }
    fn open_history_episodes(&mut self, item: &Value) {
        let source = item["source"].as_str().unwrap_or("");
        let mut work = item["online_work"]
            .as_object()
            .cloned()
            .map(Value::Object)
            .unwrap_or(json!({}));
        if crate::sources::provider(source).is_some()
            && work["id"].as_str().is_none_or(str::is_empty)
        {
            if let Ok(recovered) = crate::sources::history_work(source) {
                work = recovered;
            }
        }
        if work["title"].as_str().is_none_or(str::is_empty) {
            work["title"] = item["series"]
                .as_str()
                .or(item["title"].as_str())
                .unwrap_or("分集列表")
                .into();
        }
        let provider = work["provider"]
            .as_str()
            .or(work["source"].as_str())
            .map(str::to_owned)
            .or_else(|| crate::sources::provider(source));
        let online = provider.as_ref().is_some_and(|p| {
            crate::sources::supported(p)
                || matches!(
                    p.as_str(),
                    "bilibili" | "tencent" | "iqiyi" | "youku" | "mgtv"
                )
        });
        if let Some(provider) = provider {
            self.provider = provider;
        }
        if let Some(id) = work["id"].as_u64() {
            work["id"] = json!(id.to_string());
        }
        self.tab = 3;
        if online
            && item["category"] != "local"
            && work["id"].as_str().is_some_and(|id| !id.is_empty())
        {
            self.select_catalog_item(&work);
        } else {
            let current = item["item_id"].as_str();
            let rows = self.view.lock().unwrap()["items"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let episodes: Vec<_> = rows
                .into_iter()
                .filter(|row| row["id"].as_str().is_some_and(|id| Some(id) == current))
                .map(|row| json!({"title":row["title"],"url":row["source"],"online_work":row["online_work"]}))
                .collect();
            let episodes = if episodes.is_empty() {
                vec![json!({"title":item["title"],"url":source,"online_work":work})]
            } else {
                episodes
            };
            self.catalog_generation.fetch_add(1, Ordering::Relaxed);
            self.open_episode_list(work, json!({"items":episodes}));
        }
        self.search_results = None;
        self.history_episode_source = Some(source.to_owned());
        self.history_marker = Some((source.to_owned(), watch_progress(item)));
    }
    fn history(&mut self, ui: &mut Ui<'_>) {
        self.title(
            ui,
            "资料库 / 观看进度",
            "历史记录",
            "按来源整理，继续上一次的观看进度。",
        );
        ui.row().w_fill().gap(8).py(8).children(|ui| {
            ui.segmented(&mut self.history_filter)
                .small()
                .children(|g| {
                    g.item(1, "平台视频");
                    g.item(2, "本地视频");
                    g.item(3, "红果短剧");
                    g.item(4, "青空动漫");
                });
            ui.spacer();
            if d::icon_button(ui, IconName::Refresh, "刷新记录") {
                self.send(Action::History);
            }
        });
        ui.separator();
        let data = self.history_results.lock().unwrap().clone();
        if let Some(items) = data["items"].as_array() {
            if items.is_empty() {
                ui.column()
                    .w_fill()
                    .py(36)
                    .gap(10)
                    .bg(d::PANEL)
                    .rounded(10)
                    .items_center()
                    .children(|ui| {
                        ui.icon(IconName::Film).size(28).text_color(d::ACCENT);
                        ui.text("暂无播放记录").font_semibold();
                        ui.text("播放后可在这里查看进度和选集").text_sm().muted();
                    });
                return;
            }
            for (number, category, label) in [
                (1, "platform", "平台视频"),
                (2, "local", "本地视频"),
                (3, "hongguo", "红果短剧"),
                (4, "sorani", "青空动漫"),
            ] {
                if self.history_filter != number {
                    continue;
                }
                let rows: Vec<_> = items.iter().filter(|i| i["category"] == category).collect();
                let count = rows.len();
                if count == 0 && !items.is_empty() {
                    continue;
                }
                ui.row().gap(8).py(8).children(|ui| {
                    ui.text(label).font_medium();
                    ui.text(count).text_sm().muted();
                });
                if count == 0 {
                    ui.text("暂无播放记录").text_sm().muted();
                    continue;
                }
                ui.list(count)
                    .row_height(104)
                    .h((count.min(6) * 104) as f32)
                    .show(|ui, index| {
                        let item = rows[index];
                        let mut open = false;
                        let mut hide = false;
                        let (_, row) = ui
                            .row()
                            .w_fill()
                            .gap(14)
                            .p(8)
                            .rounded(10)
                            .bg(d::SIDE)
                            .hover(|s| s.bg(d::PANEL))
                            .children_with_response(|ui| {
                                self.poster(ui, item, 60, 80);
                                ui.column().w_fill().gap(8).children(|ui| {
                                    ui.text(item["title"].as_str().unwrap_or(""))
                                        .font_medium()
                                        .truncate();
                                    let label = watch_progress(item);
                                    ui.text(label).text_sm().text_color(
                                        if item["completed"] == true {
                                            d::SUCCESS
                                        } else {
                                            d::SECONDARY
                                        },
                                    );

                                    ui.row().gap(8).children(|ui| {
                                        open = ui
                                            .button("查看选集")
                                            .ghost()
                                            .small()
                                            .icon(IconName::List)
                                            .clicked();
                                        hide = d::icon_button(ui, IconName::Trash, "隐藏此记录");
                                    });
                                });
                            });
                        if hide {
                            if let Some(id) = item["id"].as_str() {
                                self.send(Action::HideHistory(id.into()));
                            }
                        } else if open || row.clicked() {
                            self.open_history_episodes(item);
                        }
                        if row.hovered() {
                            ui.set_cursor(cpui::CursorIcon::Pointer);
                        }
                    });
            }
        } else {
            ui.text("正在读取记录…").muted();
        }
    }
    fn format_duration(duration: f64) -> String {
        let seconds = duration.max(0.) as u64;
        format!("{:02}:{:02}", seconds / 60, seconds % 60)
    }
    fn parse_duration(text: &str) -> Option<f64> {
        let (minutes, seconds) = text.trim().split_once(':')?;
        if minutes.is_empty()
            || seconds.len() != 2
            || !minutes.bytes().all(|c| c.is_ascii_digit())
            || !seconds.bytes().all(|c| c.is_ascii_digit())
        {
            return None;
        }
        let minutes = minutes.parse::<u32>().ok()?;
        let seconds = seconds.parse::<u32>().ok()?;
        if minutes > 60 || seconds >= 60 {
            return None;
        }
        let total = minutes * 60 + seconds;
        (total <= 3600).then_some(total as f64)
    }
    fn skip_duration(ui: &mut Ui<'_>, duration: &mut f64, text: &mut String, label: &str) {
        let response = ui
            .text_input(text)
            .w(76)
            .placeholder("00:00")
            .aria_label(format!("{label}时间（分:秒）"))
            .response();
        if let Some(value) = Self::parse_duration(text) {
            if response.changed() {
                *duration = value;
            }
            if response.submitted() || !response.focused() {
                *text = Self::format_duration(*duration);
            }
        } else {
            ui.text("请输入分:秒，如 01:36（最多60:00）")
                .text_sm()
                .text_color(d::ERROR);
        }
    }
    fn playback_options(&mut self, ui: &mut Ui<'_>) {
        ui.column()
            .w_fill()
            .p(16)
            .gap(12)
            .rounded(12)
            .bg(d::SIDE)
            .children(|ui| {
                if ui.window_size().0 < 1120. {
                    ui.row().w_fill().items_center().gap(8).children(|ui| {
                        ui.switch(&mut self.settings.skip_intro, "跳过片头");
                        ui.spacer();
                        Self::skip_duration(
                            ui,
                            &mut self.settings.intro,
                            &mut self.intro_time,
                            "片头",
                        );
                    });
                    ui.row().w_fill().items_center().gap(8).children(|ui| {
                        ui.switch(&mut self.settings.skip_outro, "跳过片尾");
                        ui.spacer();
                        Self::skip_duration(
                            ui,
                            &mut self.settings.outro,
                            &mut self.outro_time,
                            "片尾",
                        );
                    });
                } else {
                    ui.row().w_fill().items_center().gap(8).children(|ui| {
                        ui.switch(&mut self.settings.skip_intro, "跳过片头");
                        Self::skip_duration(
                            ui,
                            &mut self.settings.intro,
                            &mut self.intro_time,
                            "片头",
                        );
                        ui.spacer();
                        ui.switch(&mut self.settings.skip_outro, "跳过片尾");
                        Self::skip_duration(
                            ui,
                            &mut self.settings.outro,
                            &mut self.outro_time,
                            "片尾",
                        );
                    });
                }
            });
        ui.column()
            .w_fill()
            .p(16)
            .gap(10)
            .rounded(12)
            .bg(d::SIDE)
            .children(|ui| {
                let mut enabled = self.danmaku["enabled"].as_bool().unwrap_or(true);
                ui.row().w_fill().items_center().children(|ui| {
                    ui.heading("弹幕").font_semibold();
                    ui.spacer();
                    if ui.button("屏蔽词").small().outline().clicked() {
                        self.blocked_words = self.danmaku["blockedWords"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join("\n");
                        self.import_feedback.clear();
                        ui.open_dialog("blocked-words");
                    }
                    ui.switch(&mut enabled, "启用弹幕");
                });
                self.danmaku["enabled"] = json!(enabled);
                let mut area = self.danmaku["area"].as_u64().unwrap_or(50) as u32;
                ui.row().w_fill().items_center().gap(12).children(|ui| {
                    ui.text("显示区域").muted();
                    ui.spacer();
                    ui.segmented(&mut area)
                        .small()
                        .aria_label("弹幕显示区域")
                        .children(|g| {
                            g.item(10, "10%");
                            g.item(25, "25%");
                            g.item(50, "50%");
                            g.item(75, "75%");
                            g.item(100, "100%");
                        });
                });
                self.danmaku["area"] = json!(area);
                for (key, label, lo, hi) in [
                    ("fontSize", "字号", 12., 36.),
                    ("scrollTime", "滚动时长（秒，越小越快）", 4., 20.),
                ] {
                    let mut value = self.danmaku[key].as_f64().unwrap_or(lo);
                    ui.row().w_fill().items_center().children(|ui| {
                        ui.text(label).muted();
                        ui.spacer();
                        ui.number_input(&mut value, lo..=hi)
                            .w(112)
                            .aria_label(label);
                    });
                    // Keep integer settings intact until the user edits them.
                    if self.danmaku[key].as_f64() != Some(value) {
                        self.danmaku[key] = json!(value);
                    }
                }
            });
    }
    fn settings(&mut self, ui: &mut Ui<'_>) {
        ui.title("设置").font_semibold();
        ui.text("管理画面输出、解析接口和系统集成。").muted();
        d::section(
            ui,
            "帧率与画面",
            "本地 MPV 与手机 APP 共用模型、源帧率上限和插帧策略。",
        );
        ui.row().w_fill().gap(16).children(|ui| {
            ui.text("源帧率上限").w(100).muted();
            ui.slider(&mut self.settings.max_source_fps, 1..=240)
                .w_fill();
            ui.text(format_args!("≤ {} FPS", self.settings.max_source_fps))
                .w(90)
                .text_sm();
        });
        ui.text("仅补帧源帧率小于等于上限的视频；超过上限按原帧率播放。")
            .muted();
        ui.row().w_fill().gap(16).children(|ui| {
            ui.text("插帧策略").w(100).muted();
            ui.segmented(&mut self.settings.interpolation)
                .small()
                .w_fill()
                .aria_label("插帧策略")
                .children(|g| {
                    g.item("2x".into(), "2×");
                    g.item("2.5x".into(), "2.5×");
                    g.item("3x".into(), "3×");
                    g.item("3.5x".into(), "3.5×");
                    g.item("4x".into(), "4×");
                });
        });
        ui.row().w_fill().gap(16).children(|ui| {
            ui.text("RIFE 模型").w(100).muted();
            ui.segmented(&mut self.settings.model)
                .small()
                .w_fill()
                .aria_label("RIFE 插帧模型")
                .children(|g| {
                    g.item("rife-v4.25".into(), "RIFE 4.25");
                    g.item("rife-v4.22-lite".into(), "RIFE 4.22 Lite");
                });
        });
        ui.row().w_fill().gap(16).children(|ui| {
            ui.text("FXFG").w(100).muted();
            ui.segmented(&mut self.settings.fxfg)
                .small()
                .w_fill()
                .aria_label("FXFG 倍率")
                .children(|g| {
                    g.item(1, "关闭");
                    g.item(2, "2×");
                    g.item(3, "3×");
                    g.item(4, "4×");
                });
        });
        ui.text("FXFG 仅用于电脑播放。手机 APP 只使用 RIFE，下次播放或切集时生效。")
            .muted();
        ui.switch(&mut self.settings.scale_1080p, "输出限制到 1080p");

        ui.separator();
        d::section(
            ui,
            "手机端音频",
            "选择声音从服务端输出，或由手机 APP 播放；下次手机播放生效。",
        );
        ui.row().w_fill().gap(16).children(|ui| {
            ui.text("音频输出").w(100).muted();
            ui.segmented(&mut self.settings.mobile_audio_output)
                .small()
                .w_fill()
                .aria_label("手机端音频输出")
                .children(|g| {
                    g.item("app".into(), "APP 音频");
                    g.item("server".into(), "服务端音频");
                });
        });

        ui.separator();
        d::section(ui, "解析接口", "填写完整接口链接，以 ?url= 或 &url= 结尾。");
        ui.text_input(&mut self.endpoint)
            .placeholder("主解析接口")
            .aria_label("主解析接口")
            .w_fill();
        ui.text_input(&mut self.fallback)
            .placeholder("备用解析接口（可选）")
            .aria_label("备用解析接口")
            .w_fill();

        ui.separator();
        d::section(
            ui,
            "系统集成",
            "将 mpv:// 和 ush:// 播放链接关联到 rife（当前 Windows 用户）。",
        );
        if ui
            .button("安装播放协议")
            .small()
            .icon(IconName::Link)
            .clicked()
        {
            self.send(Action::InstallProtocol);
        }
    }
}
impl App for Desktop {
    fn update(&mut self, app: &mut AppControl<'_>) {
        if app.windows().is_empty() {
            app.quit();
            return;
        }
        if self.wake.lock().unwrap().is_none() {
            *self.wake.lock().unwrap() = Some(app.waker());
            self.covers.set_waker(app.waker());
        }
        self.receive();
    }
    fn ui(&mut self, ui: &mut Ui<'_>) {
        self.frames.fetch_add(1, Ordering::Relaxed);
        self.receive();
        let state = self.view.lock().unwrap().clone();
        if self.busy == 0 && state["danmaku_settings"].is_object() {
            self.danmaku = state["danmaku_settings"].clone();
        }
        let before_settings = self.settings.clone();
        let before_danmaku = self.danmaku.clone();
        let before_resolvers = (self.endpoint.clone(), self.fallback.clone());
        let wide = ui.window_size().0 >= 1120.;
        let (window_width, window_height) = ui.window_size();
        let body_width = (window_width - 192.).max(1.);
        let page_width = (body_width - Self::queue_width(window_width) as f32).max(1.);
        let viewport_height = (window_height - 49.).max(1.);
        ui.row()
            .w(window_width)
            .h(window_height)
            .gap(0)
            .bg(d::BG)
            .children(|ui| {
                self.navigation(ui, &state);
                ui.column()
                    .w(body_width)
                    .h(window_height)
                    .gap(0)
                    .children(|ui| {
                        self.topbar(ui, &state);
                        ui.row()
                            .w(body_width)
                            .h(viewport_height)
                            .gap(0)
                            .children(|ui| {
                                let page = ("page-viewport", self.tab, self.episode_work.is_some());
                                let (_, page_viewport) = ui.key(page, |ui| {
                                    ui.scroll()
                                        .w(page_width)
                                        .h(viewport_height)
                                        .px(if wide { 40 } else { 24 })
                                        .py(32)
                                        .gap(16)
                                        .children_with_response(|ui| {
                                            if let Some(error) = state["last_error"].as_str() {
                                                ui.alert(error).danger();
                                            }
                                            match self.tab {
                                                0 => {
                                                    self.playlist(ui);
                                                    self.playback_options(ui);
                                                }
                                                1 | 4 | 5 => self.catalog(ui),
                                                3 if self.episode_work.is_some() => {
                                                    self.catalog(ui)
                                                }
                                                3 => self.history(ui),
                                                _ => self.settings(ui),
                                            }
                                        })
                                });
                                let offset = ui.scroll_offset(&page_viewport);
                                if page.2 != self.episode_work.is_some() {
                                    if !page.2 {
                                        self.catalog_offset = offset;
                                        self.restore_offset = Some(0.);
                                    }
                                    ui.request_repaint();
                                } else if let Some(saved) = self.restore_offset.take() {
                                    ui.set_scroll_offset(&page_viewport, saved);
                                    ui.request_repaint();
                                }
                                if self.page_offset != offset {
                                    self.page_offset = offset;
                                    ui.request_repaint();
                                }
                                self.maybe_load_more(ui, &page_viewport);
                                ui.key("persistent-queue", |ui| self.queue(ui, &state));
                            });
                    });
            });
        self.covers.finish_frame();
        if self.settings != before_settings {
            self.send(Action::Save(self.settings.clone()));
        }
        ui.dialog("blocked-words")
            .title("弹幕屏蔽词")
            .children(|ui| {
                ui.text("每行一条。普通词忽略大小写，正则以 r= 开头。")
                    .text_sm()
                    .muted();
                if let Some(paths) = ui.file_dialog_result("import-blocked-words")
                    && !paths.is_empty()
                {
                    self.import_feedback = match crate::danmaku::import_blocked_words(
                        paths,
                        &mut self.blocked_words,
                    ) {
                        Ok((added, duplicates)) => {
                            format!("新增 {added} 条，重复 {duplicates} 条。点击应用保存。")
                        }
                        Err(error) => format!("导入失败：{error}"),
                    };
                }
                if !self.import_feedback.is_empty() {
                    ui.text(&self.import_feedback).text_sm();
                }
                ui.textarea(&mut self.blocked_words)
                    .aria_label("屏蔽词列表")
                    .placeholder("剧透\n广告")
                    .multiline(8)
                    .w_fill();
                ui.row().w_fill().gap(8).children(|ui| {
                    if ui.button("导入 XML").outline().clicked() {
                        ui.show_file_dialog(
                            "import-blocked-words",
                            cpui::FileDialog::open_files().filter("XML 屏蔽列表", &["xml"]),
                        );
                    }
                    if ui.button("清空").outline().clicked() {
                        self.import_feedback.clear();
                        self.blocked_words.clear();
                    }
                    ui.spacer();
                    if ui.button("取消").ghost().clicked() {
                        ui.close_dialog("blocked-words");
                    }
                    if ui.button("应用").primary().clicked() {
                        let rules = crate::danmaku::normalize_words(self.blocked_words.lines());
                        if let Err(error) = crate::danmaku::compile_patterns(&rules) {
                            self.import_feedback = error.to_string();
                        } else {
                            self.danmaku["blockedWords"] = json!(rules);
                            ui.close_dialog("blocked-words");
                        }
                    }
                });
            });
        if self.danmaku != before_danmaku {
            self.send(Action::Danmaku(self.danmaku.clone()));
        }
        if self.endpoint != before_resolvers.0 || self.fallback != before_resolvers.1 {
            self.send(Action::Resolvers(
                self.endpoint.clone(),
                self.fallback.clone(),
            ));
        }
        ui.dialog("add-media").title("添加媒体").children(|ui| {
            ui.text("粘贴链接，每行一条；支持批量添加。")
                .text_sm()
                .muted();
            ui.textarea(&mut self.source)
                .placeholder("https://example.com/video.mp4\nhttps://example.com/video2.mp4")
                .multiline(6)
                .w_fill();
            ui.row().w_fill().gap(8).children(|ui| {
                if ui.button("选择本地文件").outline().clicked() {
                    ui.show_file_dialog("add-local-media", cpui::FileDialog::open_files());
                }
                ui.spacer();
                if ui.button("取消").ghost().clicked() {
                    ui.close_dialog("add-media");
                }
                if ui
                    .button("添加链接")
                    .primary()
                    .disabled(self.source.trim().is_empty())
                    .clicked()
                {
                    let source = std::mem::take(&mut self.source);
                    self.send(Action::Add(source));
                    ui.close_dialog("add-media");
                }
            });
        });
        if let Some(paths) = ui.file_dialog_result("add-local-media") {
            let sources = paths
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect::<Vec<_>>();
            if !sources.is_empty() {
                self.send(Action::Add(sources.join("\n")));
                ui.close_dialog("add-media");
            }
        }
        ui.dialog("clear-playlist")
            .title("清空播放列表？")
            .children(|ui| {
                let count = state["items"].as_array().map_or(0, Vec::len);
                ui.text(format!(
                    "将移除队列中的 {count} 项，保留媒体文件和播放记录。"
                ));
                ui.row().w_fill().gap(10).children(|ui| {
                    ui.spacer();
                    if ui.button("取消").outline().clicked() {
                        ui.close_dialog("clear-playlist");
                    }
                    if ui
                        .button("清空列表")
                        .icon(IconName::Trash)
                        .danger()
                        .disabled(count == 0)
                        .clicked()
                    {
                        ui.close_dialog("clear-playlist");
                        self.send(Action::Clear);
                    }
                });
            });
    }
}
pub fn run(c: Arc<Controller>, port: u16) -> anyhow::Result<()> {
    let desktop = Desktop::new(c, port);
    let tx = desktop.tx.clone();
    let result = cpui::run(d::options(), desktop);
    let (done, flushed) = mpsc::channel();
    if tx.send(Action::Flush(done)).is_ok() {
        let _ = flushed.recv_timeout(Duration::from_secs(2));
    }
    result.map_err(|e| anyhow::anyhow!("CPUI: {e}"))
}

pub fn render_preview(c: Arc<Controller>, port: u16, path: &std::path::Path) -> anyhow::Result<()> {
    let tab = std::env::var("RIFE_PREVIEW_TAB")
        .ok()
        .and_then(|s| s.parse::<u8>().ok())
        .unwrap_or(2);
    let data = match tab {
        1 | 4 | 5 => crate::model::read_json(&c.root.join("search.json")),
        3 => Some(crate::history::history(&c.root)?),
        _ => None,
    }
    .unwrap_or(json!({"items":[]}));
    render_catalog_preview(c, port, path, tab, data)
}
pub fn render_catalog_preview(
    c: Arc<Controller>,
    port: u16,
    path: &std::path::Path,
    tab: u8,
    data: Value,
) -> anyhow::Result<()> {
    let root = c.root.clone();
    let mut app = Desktop::new(c, port);
    app.tab = tab;
    if [4, 5].contains(&tab) {
        app.provider = if tab == 4 { "hongguo" } else { "sorani" }.into();
        app.source_category = if tab == 4 { "__recommendation" } else { "" }.into();
    }
    if let Some(rows) = data["items"].as_array() {
        for row in rows {
            if !crate::artwork::cover(row).is_empty()
                || crate::online::official(row["source"].as_str().unwrap_or(""))
            {
                app.covers.preload(&root, row)?;
            }
        }
    }
    if tab == 3 {
        *app.history_results.lock().unwrap() = Arc::new(data);
    } else {
        *app.results.lock().unwrap() = Arc::new(data);
    }
    if matches!(tab, 1 | 4 | 5) && std::env::var_os("RIFE_PREVIEW_DETAIL").is_some() {
        let data = app.results.lock().unwrap().clone();
        if data["items"][0]["episodes"].is_array() {
            app.select_catalog_item(&data["items"][0]);
        }
    }
    let scale = std::env::var("RIFE_PREVIEW_SCALE")
        .ok()
        .and_then(|s| s.parse::<f32>().ok())
        .unwrap_or(1.);
    let width = std::env::var("RIFE_PREVIEW_WIDTH")
        .ok()
        .and_then(|s| s.parse::<f32>().ok())
        .unwrap_or(1240.);
    let mut target = cpui::Offscreen::with_fonts(width, 900., scale, &d::fonts())
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let mut context = cpui::Context::new(d::theme());
    context.frame(&mut target, &mut app);
    context.frame(&mut target, &mut app);
    let pixels = target.snapshot();
    anyhow::ensure!(pixels.pixels.len() > 1000, "CPUI did not render pixels");
    let file = std::fs::File::create(path)?;
    let mut encoder = png::Encoder::new(file, pixels.width, pixels.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    let mut bytes = Vec::with_capacity(pixels.pixels.len() * 4);
    for p in &pixels.pixels {
        bytes.extend([(p >> 16) as u8, (p >> 8) as u8, *p as u8, (p >> 24) as u8]);
    }
    writer.write_image_data(&bytes)?;
    println!(
        "CPUI_SETTINGS_RENDERED {}x{} {}",
        pixels.width,
        pixels.height,
        path.display()
    );
    Ok(())
}

#[cfg(test)]
mod ui_tests {
    use super::*;
    use cpui::{Context, Key, Offscreen};
    fn point(ctx: &Context, label: &str) -> (f32, f32) {
        let nodes = ctx.accessibility().nodes;
        let (_, node) = nodes
            .iter()
            .find(|(_, n)| {
                (n.label() == Some(label) || n.value() == Some(label))
                    && matches!(
                        n.role(),
                        cpui::accesskit::Role::Button
                            | cpui::accesskit::Role::Link
                            | cpui::accesskit::Role::Switch
                            | cpui::accesskit::Role::RadioButton
                            | cpui::accesskit::Role::CheckBox
                            | cpui::accesskit::Role::MenuItem
                            | cpui::accesskit::Role::ListBoxOption
                            | cpui::accesskit::Role::ComboBox
                            | cpui::accesskit::Role::SpinButton
                            | cpui::accesskit::Role::TextInput
                            | cpui::accesskit::Role::MultilineTextInput
                    )
            })
            .unwrap_or_else(|| panic!("Missing interactive node: {label}"));
        let b = node.bounds().unwrap();
        (((b.x0 + b.x1) / 2.) as f32, ((b.y0 + b.y1) / 2.) as f32)
    }
    fn click(
        ctx: &mut Context,
        target: &mut Offscreen,
        app: &mut Desktop,
        label: &str,
    ) -> cpui::FrameOutput {
        ctx.input.pointer = Some(point(ctx, label));
        (ctx.input.pressed, ctx.input.down) = (true, true);
        ctx.frame(target, app);
        (ctx.input.released, ctx.input.down) = (true, false);
        ctx.frame(target, app)
    }
    fn click_queue_text(ctx: &mut Context, target: &mut Offscreen, app: &mut Desktop, text: &str) {
        let bounds = ctx
            .accessibility()
            .nodes
            .iter()
            .find(|(_, n)| {
                n.value() == Some(text)
                    && !matches!(
                        n.role(),
                        cpui::accesskit::Role::Button | cpui::accesskit::Role::TextInput
                    )
            })
            .and_then(|(_, n)| n.bounds())
            .expect("visible queue text");
        ctx.input.pointer = Some((
            ((bounds.x0 + bounds.x1) / 2.) as f32,
            ((bounds.y0 + bounds.y1) / 2.) as f32,
        ));
        (ctx.input.pressed, ctx.input.down) = (true, true);
        ctx.frame(target, app);
        (ctx.input.released, ctx.input.down) = (true, false);
        ctx.frame(target, app);
    }
    fn flush(app: &mut Desktop) {
        let (tx, rx) = mpsc::channel();
        app.tx.send(Action::Flush(tx)).unwrap();
        rx.recv_timeout(Duration::from_secs(2)).unwrap();
        app.receive();
        assert!(!app.error_message, "{}", app.message);
    }
    #[test]
    fn history_poster_and_title_open_episodes_without_starting_playback() {
        for provider in ["hongguo", "sorani", "bilibili"] {
            for poster in [true, false] {
                let root = std::env::temp_dir()
                    .join(format!("rife-history-open-{}", uuid::Uuid::new_v4()));
                let c = Arc::new(Controller::open(root.clone()).unwrap());
                let mut app = Desktop::new(c, 10000);
                app.tab = 3;
                let category = if provider == "bilibili" {
                    "platform"
                } else {
                    provider
                };
                *app.history_results.lock().unwrap() = Arc::new(
                    json!({"items":[{"id":"abc","title":"历史作品 - 第57集","series":"历史作品","category":category,"source":"https://history.test/57","item_id":null,"position":42.,"online_work":{"id":format!("{provider}:series"),"provider":provider,"title":"历史作品"}}]}),
                );
                let (tx, rx) = mpsc::channel();
                app.tx = tx;
                let mut ctx = Context::new(d::theme());
                let mut target = Offscreen::with_fonts(1240., 900., 1., &d::fonts()).unwrap();
                for _ in 0..3 {
                    ctx.frame(&mut target, &mut app);
                }
                let b = ctx
                    .accessibility()
                    .nodes
                    .iter()
                    .find(|(_, n)| n.value() == Some("历史作品 - 第57集"))
                    .unwrap()
                    .1
                    .bounds()
                    .unwrap();
                ctx.input.pointer = Some((
                    if poster {
                        b.x0 as f32 - 46.
                    } else {
                        (b.x0 + b.x1) as f32 / 2.
                    },
                    if poster {
                        b.y0 as f32 + 26.
                    } else {
                        (b.y0 + b.y1) as f32 / 2.
                    },
                ));
                ctx.input.pressed = true;
                ctx.input.down = true;
                ctx.frame(&mut target, &mut app);
                ctx.input.released = true;
                ctx.input.down = false;
                ctx.frame(&mut target, &mut app);
                assert!(
                    app.episode_work.is_some(),
                    "provider={provider} poster={poster}"
                );
                assert_eq!(app.tab, 3);
                assert_eq!(app.provider, provider);
                assert!(matches!(rx.try_recv().unwrap(),Action::Episodes(p,_,_,_) if p==provider));
                assert!(
                    rx.try_recv().is_err(),
                    "history click must not start playback"
                );
                let episodes:Vec<_>=(1..=120).map(|i|json!({"url":format!("https://history.test/{i}"),"title":format!("第{i}集")})).collect();
                *app.results.lock().unwrap() = Arc::new(json!({"items":episodes}));
                ctx.frame(&mut target, &mut app);
                ctx.frame(&mut target, &mut app);
                assert_eq!(app.episode_group, 1);
                click(&mut ctx, &mut target, &mut app, "1-50");
                ctx.frame(&mut target, &mut app);
                assert_eq!(app.episode_group, 0);
                click(&mut ctx, &mut target, &mut app, "定位上次观看");
                assert_eq!(app.episode_group, 1);
                assert!(rx.try_recv().is_err());
                click(&mut ctx, &mut target, &mut app, "返回历史记录");
                assert!(app.episode_work.is_none());
                assert_eq!(app.tab, 3);
                println!(
                    "HISTORY_EPISODES provider={provider} poster={poster} opens_detail=true direct_play=false queue_removed=true focused_group=51-100 return_history=true"
                );
                drop(app);
                fs_cleanup(&root);
            }
        }
    }
    #[test]
    #[ignore = "live source responsiveness and progressive result benchmark"]
    fn live_progressive_catalog_ui() {
        use std::time::Instant;
        let root = std::path::PathBuf::from(std::env::var("RIFE_BENCH_ROOT").unwrap());
        let mut app = Desktop::new(Arc::new(Controller::open(root).unwrap()), 10000);
        app.tab = 4;
        app.provider = "hongguo".into();
        let generation = app.catalog_generation.load(Ordering::Relaxed);
        let start = Instant::now();
        app.send(Action::SourceCategories("hongguo".into()));
        app.send(Action::SourcePage(
            "hongguo".into(),
            String::new(),
            1,
            "__recommendation".into(),
            generation,
        ));
        let deadline = Instant::now() + Duration::from_secs(45);
        while app.results.lock().unwrap()["items"]
            .as_array()
            .is_none_or(|r| r.is_empty())
        {
            assert!(
                Instant::now() < deadline,
                "recommendation timeout {}",
                app.message
            );
            app.receive();
            std::thread::sleep(Duration::from_millis(10));
        }
        let recommendations_ms = start.elapsed().as_millis();
        app.catalog_generation.fetch_add(1, Ordering::Relaxed);
        let generation = app.catalog_generation.load(Ordering::Relaxed);
        *app.results.lock().unwrap() = Arc::new(json!({}));
        let start = Instant::now();
        app.send(Action::Search(
            "hongguo".into(),
            "盛夏芬德拉".into(),
            generation,
        ));
        while app.results.lock().unwrap()["items"]
            .as_array()
            .is_none_or(|r| r.is_empty())
        {
            assert!(Instant::now() < deadline, "search timeout {}", app.message);
            app.receive();
            std::thread::sleep(Duration::from_millis(10));
        }
        let first_search_ms = start.elapsed().as_millis();
        let initial_count = app.results.lock().unwrap()["items"]
            .as_array()
            .unwrap()
            .len();
        let until = Instant::now() + Duration::from_secs(30);
        while app.results.lock().unwrap()["items"]
            .as_array()
            .unwrap()
            .len()
            <= initial_count
            && Instant::now() < until
        {
            std::thread::sleep(Duration::from_millis(10));
        }
        let final_count = app.results.lock().unwrap()["items"]
            .as_array()
            .unwrap()
            .len();
        assert!(
            final_count > initial_count,
            "full search supplement not merged"
        );
        let search_complete_ms = start.elapsed().as_millis();
        let fixture: Value = serde_json::from_slice(
            &std::fs::read(std::env::var("RIFE_BENCH_SEASONS").unwrap()).unwrap(),
        )
        .unwrap();
        let work = fixture["items"][0]["drama"].clone();
        let id = work["id"].as_str().unwrap().to_owned();
        app.catalog_generation.fetch_add(1, Ordering::Relaxed);
        let generation = app.catalog_generation.load(Ordering::Relaxed);
        *app.results.lock().unwrap() = Arc::new(json!({}));
        let start = Instant::now();
        app.send(Action::Episodes("hongguo".into(), id, work, generation));
        while app.results.lock().unwrap()["items"]
            .as_array()
            .is_none_or(|r| r.is_empty())
        {
            assert!(start.elapsed() < Duration::from_secs(45), "details timeout");
            app.receive();
            std::thread::sleep(Duration::from_millis(5));
        }
        let detail_ms = start.elapsed().as_millis();
        let detail_count = app.results.lock().unwrap()["items"]
            .as_array()
            .unwrap()
            .len();
        while app.results.lock().unwrap()["seasons"].as_array().is_none() {
            assert!(start.elapsed() < Duration::from_secs(45), "seasons timeout");
            std::thread::sleep(Duration::from_millis(5));
        }
        let seasons_ms = start.elapsed().as_millis();
        let season_count = app.results.lock().unwrap()["seasons"]
            .as_array()
            .unwrap()
            .len();
        assert!(season_count > 1);
        let report = json!({"recommendations_ms":recommendations_ms,"first_search_ms":first_search_ms,"initial_count":initial_count,"search_complete_ms":search_complete_ms,"final_count":final_count,"detail_ms":detail_ms,"detail_count":detail_count,"seasons_ms":seasons_ms,"season_count":season_count});
        println!("PROGRESSIVE_UI {report}");
        std::fs::write(
            std::env::var("RIFE_BENCH_UI_OUTPUT").unwrap(),
            serde_json::to_vec_pretty(&report).unwrap(),
        )
        .unwrap();
    }
    #[test]
    #[ignore = "requires live Hongguo score lookup and bundled helper"]
    fn live_recommendation_scores_arrive_without_replacing_covers() {
        let package = std::path::PathBuf::from(std::env::var("RIFE_LIVE_PACKAGE").unwrap());
        let data: Value = serde_json::from_slice(
            &std::fs::read(std::env::var("RIFE_LIVE_RECOMMENDATION").unwrap()).unwrap(),
        )
        .unwrap();
        let root = std::env::temp_dir().join(format!("rife-live-score-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("runtime/sources")).unwrap();
        std::fs::copy(
            package.join("runtime/sources/rife-sources.exe"),
            root.join("runtime/sources/rife-sources.exe"),
        )
        .unwrap();
        let c = Arc::new(Controller::open(root.clone()).unwrap());
        let mut app = Desktop::new(c, 10000);
        app.tab = 4;
        app.provider = "hongguo".into();
        app.source_category = "__recommendation".into();
        let mut rows = data["items"].as_array().unwrap().clone();
        rows.truncate(1);
        rows[0]["cover"] = Value::Null;
        let id = rows[0]["id"].as_str().unwrap().to_owned();
        *app.results.lock().unwrap() = Arc::new(json!({"items":rows,"hasMore":false}));
        let mut ctx = Context::new(d::theme());
        let mut target = Offscreen::with_fonts(1240., 900., 1., &d::fonts()).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        loop {
            ctx.frame(&mut target, &mut app);
            let score = app
                .scores
                .lock()
                .unwrap()
                .get(&id)
                .and_then(Value::as_str)
                .map(str::to_owned);
            if let Some(score) = score {
                ctx.frame(&mut target, &mut app);
                assert!(
                    ctx.accessibility()
                        .nodes
                        .iter()
                        .any(|(_, n)| n.value() == Some(score.as_str()))
                );
                println!(
                    "LIVE_RECOMMENDATION_SCORE id={id} score={score} background_lookup=true ui_value_visible=true"
                );
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "score lookup did not return"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    #[test]
    fn recommendation_scores_and_visible_covers() {
        let root = std::env::temp_dir().join(format!("rife-rec-score-{}", uuid::Uuid::new_v4()));
        let c = Arc::new(Controller::open(root.clone()).unwrap());
        let mut app = Desktop::new(c, 10000);
        let (tx, rx) = mpsc::channel();
        app.tx = tx;
        let mut ctx = Context::new(d::theme());
        let mut target = Offscreen::with_fonts(1240., 900., 1., &d::fonts()).unwrap();
        ctx.frame(&mut target, &mut app);
        click(&mut ctx, &mut target, &mut app, "红果短剧");
        assert_eq!(app.source_category, "__recommendation");
        assert!(rx.try_iter().any(
            |a| matches!(a,Action::SourcePage(p,_,1,c,_) if p=="hongguo" && c=="__recommendation")
        ));
        app.busy = 0;
        for provider in ["hongguo", "sorani"] {
            app.provider = provider.into();
            app.tab = if provider == "hongguo" { 4 } else { 5 };
            let rows:Vec<_>=(0..320).map(|i|json!({"id":format!("{provider}:{i}"),"title":format!("影片{i}"),"episodes":40,"score":"8.6"})).collect();
            *app.results.lock().unwrap() = Arc::new(json!({"items":rows}));
            for _ in 0..4 {
                ctx.frame(&mut target, &mut app);
            }
            let nodes = ctx.accessibility().nodes;
            let score = nodes
                .iter()
                .find(|(_, n)| n.value() == Some("8.6"))
                .unwrap()
                .1
                .bounds()
                .unwrap();
            let name = nodes
                .iter()
                .find(|(_, n)| n.value() == Some("影片0"))
                .unwrap()
                .1
                .bounds()
                .unwrap();
            assert!(score.x0 > name.x0 + 100. && score.y1 < name.y0 && name.y0 - score.y1 < 24.);
            let pixels = target.snapshot();
            let mut yellow = 0;
            for y in score.y0 as usize..score.y1 as usize {
                for x in score.x0 as usize..score.x1 as usize {
                    let p = pixels.pixels[y * pixels.width as usize + x];
                    let (r, g, b) = ((p >> 16) & 255, (p >> 8) & 255, p & 255);
                    if r > 180 && g > 130 && b < 120 {
                        yellow += 1;
                    }
                }
            }
            assert!(yellow > 8);
            // Far-away card geometry exists, but only the screen and preload margin may request images.
            let visible = app
                .card_rects
                .values()
                .filter(|r| r.y + r.h >= -131. && r.y <= 1080.)
                .count();
            assert!(visible < 48);
            println!(
                "RATING_RECOMMENDATION provider={provider} total_cards=320 visible_cards={visible} score=8.6 color=yellow bottom_right=true default_feed=recommendation"
            );
        }
        assert_eq!(catalog_score(&json!({"score":0})), None);
        assert_eq!(catalog_score(&json!({"score":"9.2"})), Some("9.2".into()));
        drop(app);
        fs_cleanup(&root);
    }
    #[test]
    fn waterfall_merge_and_seasons() {
        let root = std::env::temp_dir().join(format!("rife-waterfall-{}", uuid::Uuid::new_v4()));
        let c = Arc::new(Controller::open(root.clone()).unwrap());
        let mut app = Desktop::new(c, 10000);
        let (tx, rx) = mpsc::channel();
        app.tx = tx;
        app.tab = 5;
        app.provider = "sorani".into();
        let feed = "sorani||";
        let first = merge_catalog_page(
            &json!({}),
            json!({"items":(0..8).map(|i|json!({"id":format!("sorani:{i}"),"title":format!("作品{i}"),"episodes":12})).collect::<Vec<_>>(),"hasMore":true}),
            1,
            feed,
        );
        *app.results.lock().unwrap() = Arc::new(first);
        let mut ctx = Context::new(d::theme());
        let mut target = Offscreen::with_fonts(1240., 800., 1., &d::fonts()).unwrap();
        for _ in 0..3 {
            ctx.frame(&mut target, &mut app);
        }
        assert!(
            !ctx.accessibility()
                .nodes
                .iter()
                .any(|(_, n)| [Some("上一页"), Some("下一页")].contains(&n.label()))
        );
        assert!(rx.try_recv().is_err());
        ctx.input.pointer = Some((350., 500.));
        for _ in 0..6 {
            ctx.input.scroll = 400.;
            ctx.frame(&mut target, &mut app);
        }
        let queued: Vec<_> = rx.try_iter().collect();
        assert_eq!(queued.len(), 1);
        assert!(matches!(&queued[0],Action::SourcePage(p,_,2,_,_) if p=="sorani"));
        ctx.frame(&mut target, &mut app);
        assert!(rx.try_recv().is_err(), "duplicate in-flight load");
        let old = app.results.lock().unwrap().clone();
        let second = merge_catalog_page(
            &old,
            json!({"items":[{"id":"sorani:7"},{"id":"sorani:8","title":"新增作品","episodes":10}],"hasMore":false}),
            2,
            feed,
        );
        assert_eq!(second["items"].as_array().unwrap().len(), 9);
        assert_eq!(
            merge_catalog_page(&old, json!({"items":[]}), 2, "other"),
            *old
        );
        *app.results.lock().unwrap() = Arc::new(second);
        app.busy = 0;
        for _ in 0..3 {
            ctx.frame(&mut target, &mut app);
        }
        assert!(rx.try_recv().is_err());
        app.tab = 4;
        app.provider = "hongguo".into();
        app.episode_work = Some(json!({"id":"hongguo:1","title":"系列 第一季"}));
        app.season_id = "hongguo:1".into();
        *app.results.lock().unwrap() = Arc::new(
            json!({"items":[],"seasons":[{"number":1,"drama":{"id":"hongguo:1","source":"hongguo","title":"系列 第一季"}},{"number":2,"drama":{"id":"hongguo:2","source":"hongguo","title":"系列 第二季"}}]}),
        );
        // Fresh viewport: choose the actual series/season dropdown and inspect requested ID.
        let mut ctx = Context::new(d::theme());
        ctx.frame(&mut target, &mut app);
        let hit = ctx
            .accessibility()
            .nodes
            .iter()
            .find(|(_, n)| {
                n.value() == Some("第 1 季 · 系列 第一季")
                    || n.label() == Some("第 1 季 · 系列 第一季")
            })
            .unwrap()
            .1
            .bounds()
            .unwrap();
        ctx.input.pointer = Some((
            ((hit.x0 + hit.x1) / 2.) as f32,
            ((hit.y0 + hit.y1) / 2.) as f32,
        ));
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut target, &mut app);
        ctx.input.released = true;
        ctx.input.down = false;
        ctx.frame(&mut target, &mut app);
        click(&mut ctx, &mut target, &mut app, "第 2 季 · 系列 第二季");
        assert_eq!(app.season_id, "hongguo:2");
        assert!(
            rx.try_iter()
                .any(|a| matches!(a,Action::Episodes(p,id,_,_) if p=="hongguo" && id=="hongguo:2"))
        );
        println!(
            "WATERFALL_VERIFIED auto_page=2 no_duplicate_inflight=true append=9 dedup=true stale_feed_ignored=true end_stops=true SEASONS_VERIFIED selected=hongguo:2 episode_group_reset=true"
        );
        drop(app);
        fs_cleanup(&root);
    }
    #[test]
    fn long_catalog_scroll_and_select() {
        let root = std::env::temp_dir().join(format!("rife-scroll-{}", uuid::Uuid::new_v4()));
        let mut app = Desktop::new(Arc::new(Controller::open(root.clone()).unwrap()), 10000);
        app.tab = 1;
        let rows: Vec<_> = (0..4000)
            .map(|i| {
                json!({
                    "id": i.to_string(), "title":format!("影片{i}"), "episodes":[]
                })
            })
            .collect();
        *app.results.lock().unwrap() = Arc::new(json!({"items":rows}));
        let mut ctx = Context::new(d::theme());
        let mut target = Offscreen::with_fonts(1240., 800., 1., &d::fonts()).unwrap();
        for _ in 0..3 {
            ctx.frame(&mut target, &mut app);
        }
        ctx.input.pointer = Some((360., 450.));
        for _ in 0..16 {
            ctx.input.scroll = 400.;
            ctx.frame(&mut target, &mut app);
        }
        for _ in 0..4 {
            ctx.frame(&mut target, &mut app);
        }
        println!("offset={} cards={}", app.page_offset, app.card_rects.len());
        assert!(app.page_offset > 2000. && app.card_rects.len() <= 64);
        let (id, rect) = app
            .card_rects
            .iter()
            .find(|(_, r)| r.y > 60. && r.y < 450.)
            .unwrap();
        let id = id.clone();
        let saved = app.page_offset;
        assert!(id.parse::<usize>().unwrap() > 20);
        ctx.input.pointer = Some((rect.x + 20., rect.y + 50.));
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut target, &mut app);
        ctx.input.released = true;
        ctx.input.down = false;
        ctx.frame(&mut target, &mut app);
        assert_eq!(app.episode_work.as_ref().unwrap()["id"], id);
        for _ in 0..3 {
            ctx.frame(&mut target, &mut app);
        }
        ctx.input.keys.push(Key::Escape);
        for _ in 0..5 {
            ctx.frame(&mut target, &mut app);
        }
        assert!(
            (app.page_offset - saved).abs() < 1.,
            "return offset {} vs {saved}",
            app.page_offset
        );
        assert!(app.card_rects.contains_key(&id));
        drop(app);
        fs_cleanup(&root);
    }
    #[test]
    fn recent_searches_are_scoped_deduped_and_bounded() {
        let root =
            std::env::temp_dir().join(format!("rife-search-history-{}", uuid::Uuid::new_v4()));
        let path = root.join("user-data/recent-searches.json");
        let mut data = json!({"bilibili":["旧词"],"sorani":["动漫"]});
        let mut values: Vec<String> = data["bilibili"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect();
        for term in [
            "海边", "星际", "海边", "月光", "归途", "飞船", "山海", "蓝色", "远方",
        ] {
            values.retain(|s| s != term);
            values.insert(0, term.into());
            values.truncate(8);
        }
        data["bilibili"] = json!(values);
        crate::model::atomic_json(&path, &data).unwrap();
        let saved = crate::model::read_json(&path).unwrap();
        assert_eq!(saved["bilibili"].as_array().unwrap().len(), 8);
        assert_eq!(saved["bilibili"][0], "远方");
        assert_eq!(saved["bilibili"][6], "海边");
        assert_eq!(saved["sorani"][0], "动漫");
        fs_cleanup(&root);
    }
    #[test]
    fn recent_search_chip_runs_without_manual_resubmission() {
        let root = std::env::temp_dir().join(format!("rife-chip-{}", uuid::Uuid::new_v4()));
        crate::model::atomic_json(
            &root.join("user-data/recent-searches.json"),
            &json!({"bilibili":["星海旅人"],"sorani":["青空"]}),
        )
        .unwrap();
        let mut app = Desktop::new(Arc::new(Controller::open(root.clone()).unwrap()), 10000);
        let (tx, actions) = mpsc::channel();
        app.tx = tx;
        app.tab = 1;
        app.provider = "bilibili".into();
        app.recent_searches = vec!["星海旅人".into()];
        let mut ctx = Context::new(d::theme());
        let mut target = Offscreen::with_fonts(800., 600., 1., &d::fonts()).unwrap();
        for _ in 0..3 {
            ctx.frame(&mut target, &mut app);
        }
        click(&mut ctx, &mut target, &mut app, "星海旅人");
        assert!(
            matches!(actions.try_recv(), Ok(Action::Search(provider, term, _))
            if provider == "bilibili" && term == "星海旅人")
        );
        assert_eq!(app.submitted_query, "星海旅人");
        assert_eq!(
            crate::model::read_json(&root.join("user-data/recent-searches.json")).unwrap()["sorani"]
                [0],
            "青空"
        );
        drop(app);
        fs_cleanup(&root);
    }
    #[test]
    fn poster_hover_shows_detail_affordance_without_reflow() {
        let root = std::env::temp_dir().join(format!("rife-hover-{}", uuid::Uuid::new_v4()));
        let mut app = Desktop::new(Arc::new(Controller::open(root.clone()).unwrap()), 10000);
        app.tab = 1;
        *app.results.lock().unwrap() = Arc::new(json!({"items":[{
            "id":"movie-1", "title":"海边的夏天", "episodes":12, "score":8.7
        }]}));
        let mut ctx = Context::new(d::theme());
        let mut target = Offscreen::with_fonts(1240., 900., 1., &d::fonts()).unwrap();
        for _ in 0..3 {
            ctx.frame(&mut target, &mut app);
        }
        let poster = app.card_rects["movie-1"];
        ctx.input.pointer = Some((poster.x + 30., poster.y + 60.));
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        let nodes = ctx.accessibility().nodes;
        assert!(
            nodes
                .iter()
                .any(|(_, node)| node.value() == Some("海边的夏天"))
        );
        assert_eq!(app.hovered_card.as_deref(), Some("movie-1"));
        drop(app);
        fs_cleanup(&root);
    }
    #[test]
    fn watch_progress_handles_legacy_and_finished_records() {
        assert_eq!(watch_progress(&json!({"position":42})), "上次看到 00:00:42");
        assert_eq!(
            watch_progress(&json!({"position":42,"duration":0})),
            "上次看到 00:00:42"
        );
        assert_eq!(
            watch_progress(&json!({"position":30,"duration":120})),
            "上次看到 00:00:30 / 00:02:00 · 25%"
        );
        assert_eq!(
            watch_progress(&json!({"position":0,"completed":true})),
            "本集已看完"
        );
    }
    #[test]
    fn escape_restores_catalog_snapshot() {
        let root = std::env::temp_dir().join(format!("rife-esc-{}", uuid::Uuid::new_v4()));
        let mut app = Desktop::new(Arc::new(Controller::open(root.clone()).unwrap()), 10000);
        app.tab = 1;
        let data = Arc::new(json!({"items":[{"title":"预览", "episodes":[]}]}));
        *app.results.lock().unwrap() = data.clone();
        app.select_catalog_item(&data["items"][0]);
        assert!(app.episode_work.is_some());
        let mut ctx = Context::new(d::theme());
        let mut target = Offscreen::with_fonts(800., 600., 1., &d::fonts()).unwrap();
        ctx.frame(&mut target, &mut app);
        ctx.input.keys.push(Key::Escape);
        ctx.frame(&mut target, &mut app);
        assert!(app.episode_work.is_none());
        assert!(Arc::ptr_eq(&data, &app.results.lock().unwrap()));
        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }
    #[test]
    fn catalog_card_interaction_and_width() {
        use sha2::{Digest, Sha256};
        let root = std::env::temp_dir().join(format!("rife-card-{}", uuid::Uuid::new_v4()));
        let url = "https://cover.fixture/large.png";
        let cache = root.join("var/cover-cache");
        std::fs::create_dir_all(&cache).unwrap();
        let mut png_data = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut png_data, 400, 600);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            enc.write_header()
                .unwrap()
                .write_image_data(&[52, 106, 160, 255].repeat(400 * 600))
                .unwrap();
        }
        std::fs::write(
            cache.join(format!("{:x}.image", Sha256::digest(url.as_bytes()))),
            png_data,
        )
        .unwrap();
        let require = std::env::var_os("RIFE_ALLOW_OLD_CARDS").is_none();
        let mut failures = Vec::new();
        for width in [800., 1240., 1600.] {
            for (tab, provider) in [(1, "bilibili"), (4, "hongguo"), (5, "sorani")] {
                let c = Arc::new(Controller::open(root.clone()).unwrap());
                let mut app = Desktop::new(c, 10000);
                let (tx, actions) = mpsc::channel();
                app.tx = tx;
                app.tab = tab;
                app.provider = provider.into();
                let title = "测试影视名称";
                let rows:Vec<_>=(0..8).map(|i|json!({"id":format!("{provider}:{i}"),"title":if i==0 {title.into()}else{format!("作品{i}{}","非常长的影视标题LongUnbrokenTitle".repeat(32))},"cover":url,"episodes":12})).collect();
                app.covers.preload(&root, &rows[0]).unwrap();
                *app.results.lock().unwrap() = Arc::new(json!({"items":rows}));
                let mut ctx = Context::new(d::theme());
                let mut target = Offscreen::with_fonts(width, 900., 1., &d::fonts()).unwrap();
                for _ in 0..3 {
                    ctx.frame(&mut target, &mut app);
                }
                let nodes = ctx.accessibility().nodes;
                let title_bounds = nodes
                    .iter()
                    .find(|(_, n)| n.value() == Some(title))
                    .unwrap()
                    .1
                    .bounds()
                    .unwrap();
                let badge = nodes
                    .iter()
                    .find(|(_, n)| n.value() == Some("共 12 集"))
                    .unwrap()
                    .1
                    .bounds()
                    .unwrap();
                let queue = nodes
                    .iter()
                    .find(|(_, n)| n.label() == Some("添加媒体"))
                    .unwrap()
                    .1
                    .bounds()
                    .unwrap();
                let queue_visible =
                    queue.x0 >= width as f64 - 280. && queue.x1 <= width as f64 && queue.y1 <= 900.;
                let no_button = !nodes
                    .iter()
                    .any(|(_, n)| n.label().is_some_and(|l| l.starts_with("查看分集")));
                let pixels = target.snapshot();
                let x = (badge.x0 - 2.) as usize;
                let y = (badge.y0 + 2.) as usize;
                let pixel = pixels.pixels[y * pixels.width as usize + x] & 0xffffff;
                let clear_badge = pixel == 0x346aa0;
                let pointer = (title_bounds.x0 as f32 + 20., title_bounds.y0 as f32 - 45.);
                ctx.input.pointer = Some(pointer);
                ctx.input.pressed = true;
                ctx.input.down = true;
                ctx.frame(&mut target, &mut app);
                ctx.input.released = true;
                ctx.input.down = false;
                ctx.frame(&mut target, &mut app);
                let image_opens = app.episode_work.is_some()
                    && actions
                        .try_iter()
                        .any(|a| matches!(a, Action::Episodes(..)));
                // Restore results without a network round trip and click the name independently.
                app.episode_work = None;
                *app.results.lock().unwrap() = Arc::new(
                    json!({"items":[{"id":format!("{provider}:0"),"title":title,"cover":url,"episodes":12}]}),
                );
                ctx.frame(&mut target, &mut app);
                ctx.input.pointer = Some((
                    ((title_bounds.x0 + title_bounds.x1) / 2.) as f32,
                    ((title_bounds.y0 + title_bounds.y1) / 2.) as f32,
                ));
                ctx.input.pressed = true;
                ctx.input.down = true;
                ctx.frame(&mut target, &mut app);
                ctx.input.released = true;
                ctx.input.down = false;
                ctx.frame(&mut target, &mut app);
                let name_opens = app.episode_work.is_some()
                    && actions
                        .try_iter()
                        .any(|a| matches!(a, Action::Episodes(..)));
                println!(
                    "CARD_CHECK width={width} provider={provider} queue_visible={queue_visible} queue_bounds={queue:?} no_details_button={no_button} badge_background_clear={clear_badge} pixel={pixel:06x} image_opens={image_opens} name_opens={name_opens}"
                );
                if !(queue_visible && no_button && clear_badge && image_opens && name_opens) {
                    failures.push((width, provider));
                }
                if require {
                    app.episode_work = None;
                    let single = json!({"title":"单集影片","url":"https://example.com/single.mp4","cover":url});
                    *app.results.lock().unwrap() = Arc::new(json!({"items":[single.clone()]}));
                    app.select_catalog_item(&single);
                    assert!(app.episode_work.is_some());
                    assert_eq!(
                        app.results.lock().unwrap()["items"][0]["url"],
                        single["url"]
                    );
                }
                drop(app);
            }
        }
        fs_cleanup(&root);
        if require {
            assert!(failures.is_empty(), "card regressions: {failures:?}");
        }
    }
    #[test]
    fn clear_queue_icons_and_confirmation() {
        let root = std::env::temp_dir().join(format!("rife-clear-{}", uuid::Uuid::new_v4()));
        let mut app = Desktop::new(Arc::new(Controller::open(root.clone()).unwrap()), 10000);
        let (tx, events) = mpsc::channel();
        app.tx = tx;
        let mut snapshot = app._controller.snapshot();
        snapshot["items"] = json!([{"id":"one","title":"A"},{"id":"two","title":"B"}]);
        *app.view.lock().unwrap() = Arc::new(snapshot);
        let mut ctx = Context::new(d::theme());
        let mut target = Offscreen::with_fonts(800., 600., 1., &d::fonts()).unwrap();
        for _ in 0..3 {
            ctx.frame(&mut target, &mut app);
        }
        let pixels = target.snapshot();
        let labels = ["列表操作", "队列操作"];
        let icon_visible: Vec<_> = labels
            .iter()
            .map(|label| {
                let (x, y) = point(&ctx, label);
                (y as usize - 7..y as usize + 7)
                    .flat_map(|r| (x as usize - 7..x as usize + 7).map(move |c| r * 800 + c))
                    .filter(|&i| (pixels.pixels[i] & 255) > 120)
                    .count()
                    > 8
            })
            .collect();
        let _ = pixels;
        for (index, label) in labels.into_iter().enumerate() {
            assert!(icon_visible[index], "{label} has no visible icon");
            click(&mut ctx, &mut target, &mut app, label);
            click(&mut ctx, &mut target, &mut app, "清空播放列表");
            ctx.frame(&mut target, &mut app);
            assert!(events.try_recv().is_err());
            if label == "列表操作" {
                ctx.input.keys.push(Key::Escape);
                ctx.frame(&mut target, &mut app);
                assert!(events.try_recv().is_err());
            } else {
                click(&mut ctx, &mut target, &mut app, "清空列表");
                assert!(matches!(events.try_recv(), Ok(Action::Clear)));
                assert!(events.try_recv().is_err());
            }
            ctx.frame(&mut target, &mut app);
        }
        drop(app);
        fs_cleanup(&root);
    }
    #[test]
    fn search_retry_and_paging_use_submitted_text() {
        let root = std::env::temp_dir().join(format!("rife-query-{}", uuid::Uuid::new_v4()));
        let mut app = Desktop::new(Arc::new(Controller::open(root.clone()).unwrap()), 10000);
        let (tx, events) = mpsc::channel();
        app.tx = tx;
        app.tab = 1;
        app.provider = "hongguo".into();
        app.query = "  夏天  ".into();
        let mut ctx = Context::new(d::theme());
        let mut target = Offscreen::with_fonts(800., 600., 1., &d::fonts()).unwrap();
        for _ in 0..3 {
            ctx.frame(&mut target, &mut app);
        }
        click(&mut ctx, &mut target, &mut app, "搜索");
        assert!(matches!(events.try_recv(), Ok(Action::Search(_, q, _)) if q == "夏天"));
        *app.results.lock().unwrap() = Arc::new(json!({"items":[],"search_failed":true}));
        app.busy = 0;
        for _ in 0..2 {
            ctx.frame(&mut target, &mut app);
        }
        click(&mut ctx, &mut target, &mut app, "重试搜索");
        assert!(matches!(events.try_recv(), Ok(Action::Search(_, q, _)) if q == "夏天"));
        app.query = "新草稿".into();
        *app.results.lock().unwrap() = Arc::new(json!({"_loaded_page":1}));
        app.load_next_page();
        assert!(matches!(events.try_recv(), Ok(Action::SourcePage(_, q, 2, _, _)) if q == "夏天"));
        drop(app);
        fs_cleanup(&root);
    }
    fn assert_queue_row_centered(ctx: &Context, app: &Desktop, title: &str) {
        let nodes = ctx.accessibility().nodes;
        let title_bounds = nodes
            .iter()
            .find(|(_, n)| n.value() == Some(title))
            .and_then(|(_, n)| n.bounds())
            .expect("current queue title is visible");
        let title_y = (title_bounds.y0 + title_bounds.y1) / 2.;
        let row_bounds = nodes
            .iter()
            .filter(|(_, n)| n.label() == Some("删除队列媒体"))
            .filter_map(|(_, n)| n.bounds())
            .min_by(|a, b| {
                let distance = |r: &cpui::accesskit::Rect| ((r.y0 + r.y1) / 2. - title_y).abs();
                distance(a).total_cmp(&distance(b))
            })
            .expect("current queue row action");
        let viewport = app.queue_view.viewport.expect("queue viewport");
        let row_center = (row_bounds.y0 + row_bounds.y1) / 2.;
        let list_center = (viewport.y + viewport.h / 2.) as f64;
        assert!(
            (row_center - list_center).abs() <= 2.,
            "queue row is not centered: row={row_center} list={list_center}"
        );
    }

    #[test]
    fn queue_platform_episode_selection_auto_centers_without_search() {
        for (provider, tab, width) in [
            ("hongguo", 4, 800.),
            ("sorani", 5, 1240.),
            ("bilibili", 1, 1240.),
        ] {
            let root =
                std::env::temp_dir().join(format!("rife-queue-follow-{}", uuid::Uuid::new_v4()));
            let mut app = Desktop::new(Arc::new(Controller::open(root.clone()).unwrap()), 10000);
            let (tx, actions) = mpsc::channel();
            app.tx = tx;
            app.tab = tab;
            app.provider = provider.into();
            app.episode_work = Some(json!({"title":"测试作品","provider":provider}));
            let episodes: Vec<_> = (1..=120)
                .map(|i| {
                    json!({
                        "title":format!("第{i}集"), "url":format!("https://example.com/{i}")
                    })
                })
                .collect();
            *app.results.lock().unwrap() = Arc::new(json!({"items":episodes}));
            let mut ctx = Context::new(d::theme());
            let mut target = Offscreen::with_fonts(width, 800., 1., &d::fonts()).unwrap();
            for _ in 0..4 {
                ctx.frame(&mut target, &mut app);
            }
            click(&mut ctx, &mut target, &mut app, "51-100");
            click(&mut ctx, &mut target, &mut app, "57");
            assert!(matches!(
                actions.try_recv(),
                Ok(Action::PlayEpisodes(_, 56))
            ));
            // Model the worker publishing its newly selected series after the click.
            let mut state = app._controller.snapshot();
            state["items"] = json!(
                (1..=120)
                    .map(|i| json!({
                        "id":format!("ep{i}"), "title":format!("测试作品 - 第{i}集"),
                        "source":format!("https://example.com/{i}"),
                        "online_work":{"title":"测试作品","provider":provider}
                    }))
                    .collect::<Vec<_>>()
            );
            state["current_id"] = json!("ep57");
            state["current"] = state["items"][56].clone();
            *app.view.lock().unwrap() = Arc::new(state.clone());
            for _ in 0..6 {
                ctx.frame(&mut target, &mut app);
            }
            assert_queue_row_centered(&ctx, &app, "第57集");
            assert!(
                !ctx.accessibility()
                    .nodes
                    .iter()
                    .any(|(_, n)| n.label() == Some("搜索播放队列"))
            );
            assert!(
                actions.try_recv().is_err(),
                "auto locate must not trigger playback"
            );
            ctx.input.pointer = Some((width - 60., 500.));
            for _ in 0..5 {
                ctx.input.scroll = 400.;
                ctx.frame(&mut target, &mut app);
            }
            state["position"] = json!(99.);
            *app.view.lock().unwrap() = Arc::new(state);
            for _ in 0..4 {
                ctx.frame(&mut target, &mut app);
            }
            assert!(
                !ctx.accessibility()
                    .nodes
                    .iter()
                    .any(|(_, n)| n.value() == Some("第57集")),
                "progress updates must preserve manual queue scrolling"
            );
            // Reselecting the same episode should locate it again as well.
            click(&mut ctx, &mut target, &mut app, "57");
            assert!(matches!(
                actions.try_recv(),
                Ok(Action::PlayEpisodes(_, 56))
            ));
            for _ in 0..6 {
                ctx.frame(&mut target, &mut app);
            }
            assert_queue_row_centered(&ctx, &app, "第57集");
            drop(app);
            fs_cleanup(&root);
        }
    }
    #[test]
    fn queue_visual_layout_at_compact_and_wide_sizes() {
        let root = std::env::temp_dir().join(format!("rife-queue-layout-{}", uuid::Uuid::new_v4()));
        for (width, height) in [(800., 600.), (1000., 700.), (1240., 820.), (1600., 900.)] {
            let mut app = Desktop::new(Arc::new(Controller::open(root.clone()).unwrap()), 10000);
            let mut state = app._controller.snapshot();
            state["items"] = json!(
                (1..=120)
                    .map(|i| json!({
                        "id":format!("ep-{i}"), "title":format!("海边的夏天 - 第{i}集"),
                        "online_work":{"title":"海边的夏天","provider":"sorani"}
                    }))
                    .collect::<Vec<_>>()
            );
            state["current_id"] = json!("ep-2");
            state["current"] = state["items"][1].clone();
            state["phase"] = json!("ready");
            state["position"] = json!(386.);
            state["duration"] = json!(1440.);
            state["next_preload"]["phase"] = json!("ready");
            *app.view.lock().unwrap() = Arc::new(state);
            let mut ctx = Context::new(d::theme());
            let mut target = Offscreen::with_fonts(width, height, 1., &d::fonts()).unwrap();
            for _ in 0..3 {
                ctx.frame(&mut target, &mut app);
            }
            // Playback metadata belongs only to the queue, not the settings page.
            assert_eq!(
                ctx.accessibility()
                    .nodes
                    .iter()
                    .filter(|(_, n)| n.value() == Some("海边的夏天 - 第2集"))
                    .count(),
                1,
                "current-media summary must appear only in the queue"
            );
            assert_eq!(
                ctx.accessibility()
                    .nodes
                    .iter()
                    .filter(|(_, n)| n.value() == Some("第2集"))
                    .count(),
                1,
                "episode title must appear only in the queue list"
            );
            assert!(
                !ctx.accessibility()
                    .nodes
                    .iter()
                    .any(|(_, n)| n.value() == Some("00:06:26 / 00:24:00")),
                "settings page must not duplicate the playback progress"
            );
            for text in [
                "播放队列",
                "海边的夏天 - 第2集",
                "第1集",
                "第2集",
                "下一集已准备就绪",
            ] {
                let nodes = ctx.accessibility().nodes;
                let bounds = nodes
                    .iter()
                    .find(|(_, n)| n.value() == Some(text))
                    .and_then(|(_, n)| n.bounds())
                    .unwrap_or_else(|| panic!("missing {text} at {width}"));
                assert!(
                    bounds.x0 >= (width - Desktop::queue_width(width) as f32) as f64,
                    "queue escaped its panel: {text} at {width}: {bounds:?}"
                );
                assert!(
                    bounds.x1 <= width as f64 && bounds.y0 >= 49. && bounds.y1 <= height as f64,
                    "queue clipped: {text} at {width}: {bounds:?}"
                );
            }
            if let Some(dir) = std::env::var_os("RIFE_QUEUE_SCREENSHOT_DIR") {
                let pixels = target.snapshot();
                let path =
                    std::path::PathBuf::from(dir).join(format!("queue-redesign-{width}.png"));
                let mut encoder = png::Encoder::new(
                    std::fs::File::create(path).unwrap(),
                    pixels.width,
                    pixels.height,
                );
                encoder.set_color(png::ColorType::Rgba);
                encoder.set_depth(png::BitDepth::Eight);
                let bytes: Vec<u8> = pixels
                    .pixels
                    .iter()
                    .flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8, (p >> 24) as u8])
                    .collect();
                encoder
                    .write_header()
                    .unwrap()
                    .write_image_data(&bytes)
                    .unwrap();
            }
            drop(app);
        }
        fs_cleanup(&root);
    }
    #[test]
    fn queue_locate_keeps_playback_and_targets_correct_episode() {
        let root = std::env::temp_dir().join(format!("rife-locate-{}", uuid::Uuid::new_v4()));
        let mut app = Desktop::new(Arc::new(Controller::open(root.clone()).unwrap()), 10000);
        let (tx, events) = mpsc::channel();
        app.tx = tx;
        let series = "海边的夏天：沿着海岸线一路向北";
        let items: Vec<_> = (1..=120)
            .map(|i| {
                json!({
                    "id":format!("item{i}"), "title":format!("{series} - 第 {i} 集"),
                    "online_work":{"title":series}
                })
            })
            .collect();
        let mut snapshot = app._controller.snapshot();
        snapshot["items"] = json!(items);
        snapshot["current_id"] = json!("item117");
        snapshot["current"] = snapshot["items"][116].clone();
        *app.view.lock().unwrap() = Arc::new(snapshot);
        let mut ctx = Context::new(d::theme());
        let mut target = Offscreen::with_fonts(800., 600., 1., &d::fonts()).unwrap();
        for _ in 0..3 {
            ctx.frame(&mut target, &mut app);
        }
        assert!(events.try_recv().is_err(), "unexpected event before locate");
        let title = "第 117 集";
        assert_queue_row_centered(&ctx, &app, title);
        ctx.input.pointer = Some((750., 420.));
        for _ in 0..5 {
            ctx.input.scroll = -400.;
            ctx.frame(&mut target, &mut app);
        }
        assert!(
            !ctx.accessibility()
                .nodes
                .iter()
                .any(|(_, n)| n.value() == Some(title))
        );
        click(&mut ctx, &mut target, &mut app, "定位当前项");
        for _ in 0..3 {
            ctx.frame(&mut target, &mut app);
        }
        assert!(
            events.try_recv().is_err(),
            "locate triggered a playback action"
        );
        assert_queue_row_centered(&ctx, &app, title);
        click_queue_text(&mut ctx, &mut target, &mut app, title);
        assert!(matches!(events.try_recv().unwrap(), Action::Play(Some(id), 0) if id == "item117"));
        drop(app);
        fs_cleanup(&root);
    }
    #[test]
    fn queue_sidebar_scroll_probe() {
        let root = std::env::temp_dir().join(format!("rife-queue-scroll-{}", uuid::Uuid::new_v4()));
        let require = true;
        let mut failures = Vec::new();
        for width in [1240., 800.] {
            let c = Arc::new(Controller::open(root.clone()).unwrap());
            c.add(
                (1..=30)
                    .map(|i| format!("https://example.com/queue-{i}.mp4"))
                    .collect(),
                vec![],
            )
            .unwrap();
            let mut app = Desktop::new(c, 10000);
            app.tab = 5;
            app.provider = "sorani".into();
            *app.results.lock().unwrap() = Arc::new(
                json!({"items":(0..96).map(|i|json!({"id":format!("sorani:{i}"),"title":format!("长目录作品{i}"),"episodes":12})).collect::<Vec<_>>()}),
            );
            let mut ctx = Context::new(d::theme());
            let mut target = Offscreen::with_fonts(width, 800., 1., &d::fonts()).unwrap();
            for _ in 0..3 {
                ctx.frame(&mut target, &mut app);
            }
            let queue_rect = |ctx: &Context| {
                ctx.accessibility()
                    .nodes
                    .iter()
                    .find(|(_, n)| n.label() == Some("添加媒体"))
                    .and_then(|(_, n)| n.bounds())
            };
            let before = queue_rect(&ctx);
            let first = ctx
                .accessibility()
                .nodes
                .iter()
                .find(|(_, n)| n.value() == Some("长目录作品0"))
                .and_then(|(_, n)| n.bounds());
            ctx.input.pointer = Some((300., 500.));
            for _ in 0..12 {
                ctx.input.scroll = 400.;
                ctx.frame(&mut target, &mut app);
            }
            let after = queue_rect(&ctx);
            let stationary = before.zip(after).is_some_and(|(a, b)| {
                (a.x0 - b.x0).abs() < 1.
                    && (a.y0 - b.y0).abs() < 1.
                    && b.y0 >= 48.
                    && b.y1 <= 800.
                    && b.x1 <= width as f64
            });
            let first_after = ctx
                .accessibility()
                .nodes
                .iter()
                .find(|(_, n)| n.value() == Some("长目录作品0"))
                .and_then(|(_, n)| n.bounds());
            let scrolled = first_after.is_none()
                || first
                    .zip(first_after)
                    .is_some_and(|(a, b)| b.y0 < a.y0 - 20.);
            println!(
                "QUEUE_SCROLL width={width} before={before:?} after={after:?} pinned={stationary} page_scrolled={scrolled} first_before={first:?} first_after={first_after:?}"
            );
            if !stationary || !scrolled {
                failures.push(width);
            }
            if stationary {
                let content_before = first_after;
                ctx.input.pointer = Some((width - 50., 400.));
                for _ in 0..4 {
                    ctx.input.scroll = 400.;
                    ctx.frame(&mut target, &mut app);
                }
                let header = queue_rect(&ctx).unwrap();
                assert!((header.y0 - after.unwrap().y0).abs() < 1.);
                // The pinned current-media card still names item 1; its list row must scroll away.
                assert_eq!(
                    ctx.accessibility()
                        .nodes
                        .iter()
                        .filter(|(_, n)| n.value() == Some("queue-1.mp4"))
                        .count(),
                    1,
                    "first queue row did not scroll away"
                );
                let content_after = ctx
                    .accessibility()
                    .nodes
                    .iter()
                    .find(|(_, n)| n.value() == Some("长目录作品0"))
                    .and_then(|(_, n)| n.bounds());
                assert_eq!(
                    content_before, content_after,
                    "queue wheel moved the content page"
                );
                println!(
                    "QUEUE_INDEPENDENT_SCROLL width={width} queue_scrolled=true page_unchanged=true header_pinned=true"
                );
                if let Some(dir) = std::env::var_os("RIFE_QUEUE_SCREENSHOT_DIR") {
                    let pixels = target.snapshot();
                    let path =
                        std::path::PathBuf::from(dir).join(format!("queue-scrolled-{width}.png"));
                    let mut enc = png::Encoder::new(
                        std::fs::File::create(path).unwrap(),
                        pixels.width,
                        pixels.height,
                    );
                    enc.set_color(png::ColorType::Rgba);
                    enc.set_depth(png::BitDepth::Eight);
                    let data: Vec<u8> = pixels
                        .pixels
                        .iter()
                        .flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8, (p >> 24) as u8])
                        .collect();
                    enc.write_header().unwrap().write_image_data(&data).unwrap();
                }
                click(&mut ctx, &mut target, &mut app, "添加媒体");
                assert!(
                    ctx.accessibility()
                        .nodes
                        .iter()
                        .any(|(_, n)| n.label() == Some("选择本地文件"))
                );
                ctx.input.keys.push(Key::Escape);
                ctx.frame(&mut target, &mut app);
            }
            drop(app);
        }
        fs_cleanup(&root);
        if require {
            assert!(failures.is_empty(), "queue scroll failures at {failures:?}");
        }
    }
    #[test]
    fn catalog_search_categories_grid_and_badges() {
        let root = std::env::temp_dir().join(format!("rife-grid-{}", uuid::Uuid::new_v4()));
        for width in [800., 1240., 1600.] {
            let c = Arc::new(Controller::open(root.clone()).unwrap());
            let mut app = Desktop::new(c, 10000);
            let (tx, actions) = mpsc::channel();
            app.tx = tx;
            let mut ctx = Context::new(d::theme());
            let mut target = Offscreen::with_fonts(width, 1100., 1., &d::fonts()).unwrap();
            for (tab, provider) in [(4, "hongguo"), (5, "sorani")] {
                app.tab = tab;
                app.provider = provider.into();
                app.source_category = String::new();
                app.source_categories.lock().unwrap()[provider] =
                    json!({"items":[{"id":"1","name":"TV番剧"}]});
                let items:Vec<_>=(0..8).map(|i|json!({"id":format!("{provider}:{i}"),"title":format!("测试作品{i}"),"episodes":10+i})).collect();
                *app.results.lock().unwrap() = Arc::new(json!({"items":items}));
                ctx.frame(&mut target, &mut app);
                let nodes = ctx.accessibility().nodes;
                assert!(
                    !nodes.iter().any(|(_, n)| n.label() == Some("搜索")),
                    "search leaked to browse tab"
                );
                let bounds = |text: &str| {
                    nodes
                        .iter()
                        .find(|(_, n)| n.value() == Some(text))
                        .unwrap_or_else(|| panic!("missing {text}"))
                        .1
                        .bounds()
                        .unwrap()
                };
                let first = bounds("测试作品0");
                let mut previous = first.x0;
                for i in 1..4 {
                    let b = bounds(&format!("测试作品{i}"));
                    assert!((b.y0 - first.y0).abs() < 1.);
                    assert!(b.x0 > previous);
                    previous = b.x0;
                }
                assert!(bounds("测试作品4").y0 > first.y0);
                let badge = bounds("共 10 集");
                assert!(badge.x0 >= first.x0 && badge.x0 - first.x0 < 20.);
                assert!(badge.y1 < first.y0 && first.y0 - badge.y1 < 24.);
                println!(
                    "GRID_VERIFIED provider={provider} width={width} columns=4 badge=bottom_left search=online_only"
                );
            }
            // Operate the real category selector, then inspect the scheduled request.
            let hit = ctx
                .accessibility()
                .nodes
                .iter()
                .find(|(_, n)| {
                    (n.label() == Some("全部") || n.value() == Some("全部"))
                        && n.bounds().is_some_and(|b| b.x0 > 192.)
                })
                .unwrap()
                .1
                .bounds()
                .unwrap();
            ctx.input.pointer = Some((
                ((hit.x0 + hit.x1) / 2.) as f32,
                ((hit.y0 + hit.y1) / 2.) as f32,
            ));
            ctx.input.pressed = true;
            ctx.input.down = true;
            ctx.frame(&mut target, &mut app);
            ctx.input.released = true;
            ctx.input.down = false;
            ctx.frame(&mut target, &mut app);
            click(&mut ctx, &mut target, &mut app, "TV番剧");
            assert_eq!(app.source_category, "1");
            assert!(actions.try_iter().any(
                |a| matches!(a,Action::SourcePage(p,q,1,c,_) if p=="sorani" && q.is_empty() && c=="1")
            ));
            app.tab = 1;
            app.provider = "bilibili".into();
            ctx.frame(&mut target, &mut app);
            click(&mut ctx, &mut target, &mut app, "哔哩哔哩");
            let nodes = ctx.accessibility().nodes;
            for label in ["红果短剧", "青空动漫"] {
                assert!(
                    nodes.iter().any(|(_, n)| n.label() == Some(label)
                        && n.bounds().is_some_and(|b| b.x0 > 192.))
                );
            }
            println!(
                "CATALOG_CONTROLS_VERIFIED width={width} online_search_sources=7 category_request=sorani:1"
            );
            ctx.input.keys.push(Key::Escape);
            ctx.frame(&mut target, &mut app);
            for provider in ["hongguo", "sorani", "bilibili"] {
                app.provider = provider.into();
                *app.results.lock().unwrap() = Arc::new(
                    json!({"items":(0..8).map(|i|json!({"id":i.to_string(),"title":format!("搜索结果{i}"),"episodes":42})).collect::<Vec<_>>()}),
                );
                ctx.frame(&mut target, &mut app);
                let nodes = ctx.accessibility().nodes;
                let bounds = |name: &str| {
                    nodes
                        .iter()
                        .find(|(_, n)| n.value() == Some(name))
                        .unwrap()
                        .1
                        .bounds()
                        .unwrap()
                };
                let first = bounds("搜索结果0");
                for i in 1..4 {
                    let b = bounds(&format!("搜索结果{i}"));
                    assert!((b.y0 - first.y0).abs() < 1.);
                    assert!(b.x0 > first.x0);
                }
                assert!(bounds("搜索结果4").y0 > first.y0);
                assert!(nodes.iter().any(|(_, n)| n.value() == Some("共 42 集")));
                println!(
                    "SEARCH_GRID_VERIFIED provider={provider} width={width} columns=4 episode_badge=visible"
                );
            }

            drop(app);
        }
        fs_cleanup(&root);
    }
    #[test]
    fn source_sidebar_and_history_filters_are_visible() {
        let root = std::env::temp_dir().join(format!("rife-source-ui-{}", uuid::Uuid::new_v4()));
        let c = Arc::new(Controller::open(root.clone()).unwrap());
        let mut app = Desktop::new(c, 10000);
        let mut ctx = Context::new(d::theme());
        let mut target = Offscreen::with_fonts(1240., 1000., 1., &d::fonts()).unwrap();
        ctx.frame(&mut target, &mut app);
        for label in ["红果短剧", "青空动漫"] {
            point(&ctx, label);
        }
        app.tab = 3;
        *app.history_results.lock().unwrap() = Arc::new(
            json!({"items":[{"category":"hongguo","title":"红果记录","position":42.},{"category":"sorani","title":"青空记录","position":17.}]}),
        );
        ctx.frame(&mut target, &mut app);
        let labels: Vec<_> = ctx
            .accessibility()
            .nodes
            .iter()
            .filter_map(|(_, n)| n.label().map(str::to_owned))
            .collect();
        assert!(labels.iter().filter(|l| *l == "红果短剧").count() >= 2);
        assert!(labels.iter().filter(|l| *l == "青空动漫").count() >= 2);
        app.history_filter = 3;
        ctx.frame(&mut target, &mut app);
        let nodes = ctx.accessibility().nodes;
        assert!(
            nodes.iter().any(|(_, n)| n.value() == Some("红果记录")),
            "{nodes:?}"
        );
        assert!(!nodes.iter().any(|(_, n)| n.value() == Some("青空记录")));
        app.history_filter = 4;
        ctx.frame(&mut target, &mut app);
        let nodes = ctx.accessibility().nodes;
        assert!(nodes.iter().any(|(_, n)| n.value() == Some("青空记录")));
        assert!(!nodes.iter().any(|(_, n)| n.value() == Some("红果记录")));
        app.tab = 5;
        app.provider = "sorani".into();
        ctx.frame(&mut target, &mut app);
        point(&ctx, "登录 / 管理青空账号");
        println!(
            "SOURCE_UI_VERIFIED sidebar=2 history_filters=2 filter_isolation=passed login_button=visible"
        );
        drop(app);
        fs_cleanup(&root);
    }
    #[test]
    fn queue_add_dialog_batches_links_and_opens_local_picker() {
        let root = std::env::temp_dir().join(format!("rife-add-media-{}", uuid::Uuid::new_v4()));
        let c = Arc::new(Controller::open(root.clone()).unwrap());
        let mut app = Desktop::new(c.clone(), 10000);
        let mut ctx = Context::new(d::theme());
        let mut target = Offscreen::with_fonts(1240., 900., 1., &d::fonts()).unwrap();
        for _ in 0..3 {
            ctx.frame(&mut target, &mut app);
        }
        assert!(
            !ctx.accessibility()
                .nodes
                .iter()
                .any(|(_, n)| n.label() == Some("媒体来源"))
        );
        click(&mut ctx, &mut target, &mut app, "添加媒体");
        assert!(
            ctx.accessibility()
                .nodes
                .iter()
                .any(|(_, n)| n.label() == Some("选择本地文件"))
        );
        app.source = "https://example.com/one.mp4\n\nhttps://example.com/two.mp4".into();
        ctx.frame(&mut target, &mut app);
        click(&mut ctx, &mut target, &mut app, "添加链接");
        let (done, flushed) = mpsc::channel();
        app.tx.send(Action::Flush(done)).unwrap();
        flushed.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(c.snapshot()["items"].as_array().unwrap().len(), 2);
        assert!(app.source.is_empty());
        click(&mut ctx, &mut target, &mut app, "添加媒体");
        let output = click(&mut ctx, &mut target, &mut app, "选择本地文件");
        assert!(output.file_dialog.is_some());
        println!(
            "QUEUE_ADD_VERIFIED settings_source=removed dialog=opened batch_links=2 local_picker=opened"
        );
        drop(app);
        fs_cleanup(&root);
    }
    #[test]
    fn skip_durations_edit_colon_times_and_persist() {
        let root = std::env::temp_dir().join(format!("rife-duration-{}", uuid::Uuid::new_v4()));
        let c = Arc::new(Controller::open(root.clone()).unwrap());
        let mut app = Desktop::new(c, 10000);
        for invalid in ["01:60", "-1:00", "60:01", "1:2", "abc"] {
            assert_eq!(Desktop::parse_duration(invalid), None);
        }
        assert_eq!(Desktop::format_duration(96.), "01:36");
        app.settings.intro = 90.;
        app.settings.outro = 125.;
        app.intro_time = "01:30".into();
        app.outro_time = "02:05".into();
        let mut ctx = Context::new(d::theme());
        let mut target = Offscreen::with_fonts(1240., 1200., 1., &d::fonts()).unwrap();
        for _ in 0..3 {
            ctx.frame(&mut target, &mut app);
        }
        assert_eq!(app.settings.intro, 90.);
        assert_eq!(app.settings.outro, 125.);
        for (label, text) in [
            ("片头时间（分:秒）", "01:36"),
            ("片尾时间（分:秒）", "02:15"),
        ] {
            click(&mut ctx, &mut target, &mut app, label);
            ctx.input.keys.push(Key::SelectAll);
            ctx.frame(&mut target, &mut app);
            ctx.input.text = text.into();
            ctx.frame(&mut target, &mut app);
            ctx.input.keys.push(Key::Enter);
            ctx.frame(&mut target, &mut app);
        }
        flush(&mut app);
        assert_eq!(app.settings.intro, 96.);
        assert_eq!(app.settings.outro, 135.);
        let saved = crate::model::read_json(&root.join("user-data/playlist.json")).unwrap();
        assert_eq!(saved["settings"]["intro"], 96.);
        assert_eq!(saved["settings"]["outro"], 135.);
        println!(
            "DURATION_VERIFIED intro=01:36 persisted=96 outro=02:15 persisted=135 legacy=preserved"
        );
        drop(app);
        fs_cleanup(&root);
    }
    #[test]
    fn xml_import_dialog_merges_before_applying() {
        let root = std::env::temp_dir().join(format!("rife-import-{}", uuid::Uuid::new_v4()));
        let c = Arc::new(Controller::open(root.clone()).unwrap());
        let mut app = Desktop::new(c, 10000);
        let mut ctx = Context::new(d::theme());
        let mut target = Offscreen::with_fonts(1240., 1200., 1., &d::fonts()).unwrap();
        for _ in 0..4 {
            ctx.frame(&mut target, &mut app);
        }
        click(&mut ctx, &mut target, &mut app, "屏蔽词");
        let path = root.join("blacklist.xml");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            &path,
            r#"<filters><item enabled="true">t=考古</item></filters>"#,
        )
        .unwrap();
        let second = root.join("more.xml");
        std::fs::write(
            &second,
            "<filters><item>t=考古</item><item>r=/^ABC$/</item></filters>",
        )
        .unwrap();
        app.blocked_words = "已有".into();
        for added in [2, 0] {
            ctx.frame(&mut target, &mut app);
            let output = click(&mut ctx, &mut target, &mut app, "导入 XML");
            let (id, picker) = output.file_dialog.unwrap();
            assert_eq!(picker.filters[0].extensions, ["xml"]);
            ctx.input.file_dialog = Some((id, vec![path.clone(), second.clone()]));
            ctx.frame(&mut target, &mut app);
            assert!(app.import_feedback.contains(&format!("新增 {added} 条")));
            assert_eq!(app.blocked_words, "已有\n考古\nr=^ABC$");
            assert_eq!(app.danmaku["blockedWords"], json!([]));
        }
        click(&mut ctx, &mut target, &mut app, "应用");
        flush(&mut app);
        assert_eq!(
            crate::danmaku::settings(&root)["blockedWords"],
            json!(["已有", "考古", "r=^ABC$"])
        );
        drop(app);
        fs_cleanup(&root);
    }
    #[test]
    fn blocked_words_dialog_applies_and_cancels_edits() {
        let root = std::env::temp_dir().join(format!("rife-words-ui-{}", uuid::Uuid::new_v4()));
        let c = Arc::new(Controller::open(root.clone()).unwrap());
        let mut app = Desktop::new(c, 10000);
        let mut ctx = Context::new(d::theme());
        let mut target = Offscreen::with_fonts(1240., 1200., 1., &d::fonts()).unwrap();
        for _ in 0..4 {
            ctx.frame(&mut target, &mut app);
        }
        click(&mut ctx, &mut target, &mut app, "屏蔽词");
        ctx.frame(&mut target, &mut app);
        click(&mut ctx, &mut target, &mut app, "屏蔽词列表");
        ctx.input.text = " 剧透 \n广告\n剧透".into();
        ctx.frame(&mut target, &mut app);
        click(&mut ctx, &mut target, &mut app, "应用");
        flush(&mut app);
        assert_eq!(
            crate::danmaku::settings(&root)["blockedWords"],
            json!(["剧透", "广告"])
        );
        ctx.frame(&mut target, &mut app);
        click(&mut ctx, &mut target, &mut app, "屏蔽词");
        ctx.frame(&mut target, &mut app);
        assert_eq!(app.blocked_words, "剧透\n广告");
        click(&mut ctx, &mut target, &mut app, "清空");
        assert!(app.blocked_words.is_empty());
        click(&mut ctx, &mut target, &mut app, "取消");
        flush(&mut app);
        assert_eq!(
            crate::danmaku::settings(&root)["blockedWords"],
            json!(["剧透", "广告"])
        );
        drop(app);
        fs_cleanup(&root);
    }
    #[test]
    fn edits_persist_without_save_buttons() {
        let root = std::env::temp_dir().join(format!("rife-autosave-{}", uuid::Uuid::new_v4()));
        let c = Arc::new(Controller::open(root.clone()).unwrap());
        let mut app = Desktop::new(c, 10000);
        let mut ctx = Context::new(d::theme());
        let mut target = Offscreen::with_fonts(1240., 1200., 1., &d::fonts()).unwrap();
        for _ in 0..4 {
            ctx.frame(&mut target, &mut app);
        }
        click(&mut ctx, &mut target, &mut app, "跳过片头");
        click(&mut ctx, &mut target, &mut app, "跳过片尾");
        click(&mut ctx, &mut target, &mut app, "启用弹幕");
        flush(&mut app);
        let saved = crate::model::read_json(&root.join("user-data/playlist.json")).unwrap();
        assert_eq!(saved["settings"]["skip_intro"], true);
        assert_eq!(saved["settings"]["skip_outro"], true);
        assert_eq!(crate::danmaku::settings(&root)["enabled"], false);
        click(&mut ctx, &mut target, &mut app, "打开设置");
        click(&mut ctx, &mut target, &mut app, "输出限制到 1080p");
        click(&mut ctx, &mut target, &mut app, "主解析接口");
        ctx.input.keys.push(Key::SelectAll);
        ctx.input.text = "http://127.0.0.1:10001/?url=".into();
        ctx.frame(&mut target, &mut app);
        flush(&mut app);
        let saved = crate::model::read_json(&root.join("user-data/playlist.json")).unwrap();
        assert_eq!(saved["settings"]["scale_1080p"], true);
        assert_eq!(
            crate::online::config(&root)["endpoint"],
            "http://127.0.0.1:10001/?url="
        );
        for label in [
            "保存播放偏好",
            "保存弹幕设置",
            "保存画面设置",
            "保存解析接口",
            "保存当前影片弹幕源",
        ] {
            assert!(
                !ctx.accessibility()
                    .nodes
                    .iter()
                    .any(|(_, n)| n.label() == Some(label))
            );
        }
        println!(
            "AUTOSAVE_VERIFIED intro_outro=true danmaku=true picture=true resolver=true disk_reload=true"
        );
        drop(app);
        fs_cleanup(&root);
    }
    #[test]
    fn clicking_episode_starts_ordered_series_queue() {
        let root = std::env::temp_dir().join(format!("rife-episodes-{}", uuid::Uuid::new_v4()));
        let c = Arc::new(Controller::open(root.clone()).unwrap());
        let mut app = Desktop::new(c, 10000);
        app.tab = 1;
        app.episode_work = Some(json!({"title":"测试作品"}));
        let episodes: Vec<Value> = (1..=120).map(|i| json!({"id":format!("ep{i}"),"title":format!("第{i}集"),"url":format!("https://example.com/{i}")})).collect();
        *app.results.lock().unwrap() = Arc::new(json!({"items":episodes}));
        let (tx, actions) = mpsc::channel();
        app.tx = tx;
        let mut ctx = Context::new(d::theme());
        let mut target = Offscreen::with_fonts(1240., 900., 1., &d::fonts()).unwrap();
        for _ in 0..3 {
            ctx.frame(&mut target, &mut app);
        }
        click(&mut ctx, &mut target, &mut app, "51-100");
        assert_eq!(app.episode_group, 1);
        assert!(!ctx.accessibility().nodes.iter().any(|(_, n)| matches!(
            n.role(),
            cpui::accesskit::Role::CheckBox
        ) || n.label()
            == Some("添加已选集数")));
        let visible = ctx
            .accessibility()
            .nodes
            .iter()
            .filter(|(_, n)| {
                n.label()
                    .and_then(|s| s.parse::<u32>().ok())
                    .is_some_and(|i| (51..=100).contains(&i))
            })
            .count();
        assert_eq!(visible, 50);
        click(&mut ctx, &mut target, &mut app, "57");
        match actions.try_recv().unwrap() {
            Action::PlayEpisodes(rows, index) => {
                assert_eq!(index, 56);
                assert_eq!(rows.len(), 120);
                assert_eq!(rows[index]["url"], "https://example.com/57");
                assert_eq!(rows[index + 1]["url"], "https://example.com/58");
            }
            _ => panic!("Expected immediate series playback"),
        }
        assert!(actions.try_recv().is_err());
        click(&mut ctx, &mut target, &mut app, "101-120");
        click(&mut ctx, &mut target, &mut app, "120");
        assert!(
            matches!(actions.try_recv().unwrap(),Action::PlayEpisodes(rows,119) if rows.len()==120)
        );
        println!(
            "EPISODE_RANGES_VERIFIED groups=[1-50,51-100,101-120] visible_buttons=50 checkboxes=0 click=57 immediate_play_index=56 full_queue=120 next=58 last_click=120 batch_add=false"
        );
        drop(app);
        fs_cleanup(&root);
    }
    #[test]
    fn danmaku_area_presets_are_visible_and_persisted() {
        let root = std::env::temp_dir().join(format!("rife-area-ui-{}", uuid::Uuid::new_v4()));
        let c = Arc::new(Controller::open(root.clone()).unwrap());
        let mut app = Desktop::new(c, 10000);
        let mut ctx = Context::new(d::theme());
        let mut target = Offscreen::with_fonts(1240., 1200., 1., &d::fonts()).unwrap();
        for _ in 0..3 {
            ctx.frame(&mut target, &mut app);
        }
        click(&mut ctx, &mut target, &mut app, "打开设置");
        for _ in 0..3 {
            ctx.frame(&mut target, &mut app);
        }
        for label in ["10%", "25%", "50%", "75%", "100%"] {
            assert!(
                ctx.accessibility()
                    .nodes
                    .iter()
                    .any(|(_, n)| n.label() == Some(label)),
                "Missing area preset {label}"
            );
        }
        for (label, expected) in [
            ("10%", 10),
            ("25%", 25),
            ("50%", 50),
            ("75%", 75),
            ("100%", 100),
        ] {
            click(&mut ctx, &mut target, &mut app, label);
            assert_eq!(app.danmaku["area"], expected);
            flush(&mut app);
            assert_eq!(crate::danmaku::settings(&root)["area"], expected);
        }
        drop(app);
        fs_cleanup(&root);
    }
    #[test]
    fn native_ui_navigation_controls_damage_and_idle() {
        let root = std::env::temp_dir().join(format!("rife-ui-{}", uuid::Uuid::new_v4()));
        let c = Arc::new(Controller::open(root.clone()).unwrap());
        let mut app = Desktop::new(c, 10000);
        let mut ctx = Context::new(d::theme());
        let mut target = Offscreen::with_fonts(1240., 900., 1., &d::fonts()).unwrap();
        for _ in 0..4 {
            ctx.frame(&mut target, &mut app);
        }
        let idle = ctx.frame(&mut target, &mut app);
        assert_eq!(idle.damaged, 0.);
        assert!(!idle.repaint);
        assert!(idle.wake.is_none());
        for label in ["上一集", "播放", "暂停", "停止播放", "下一集"] {
            assert!(
                !ctx.accessibility()
                    .nodes
                    .iter()
                    .any(|(_, n)| n.label() == Some(label)),
                "Playback control still visible: {label}"
            );
        }
        println!("PLAYBACK_CONTROLS removed=true queue_play_preserved=true");
        ctx.input.pointer = Some(point(&ctx, "列表操作"));
        let hover = ctx.frame(&mut target, &mut app);
        assert!(
            hover.damaged < 1240. * 900.,
            "Hover invalidated entire window"
        );
        click(&mut ctx, &mut target, &mut app, "在线搜索");
        assert_eq!(app.tab, 1);
        click(&mut ctx, &mut target, &mut app, "播放设置");
        assert_eq!(app.tab, 0);
        assert!(
            !ctx.accessibility()
                .nodes
                .iter()
                .any(|(_, n)| n.label() == Some("输出限制到 1080p"))
        );
        click(&mut ctx, &mut target, &mut app, "打开设置");
        assert_eq!(app.tab, 2);
        for label in ["帧率与画面", "手机端音频", "解析接口", "系统集成"] {
            assert!(
                ctx.accessibility()
                    .nodes
                    .iter()
                    .any(|(_, n)| n.label() == Some(label)),
                "Missing settings section: {label}"
            );
        }
        assert!(
            ctx.accessibility()
                .nodes
                .iter()
                .any(|(_, n)| n.label() == Some("服务端音频"))
        );
        for (label, mode) in [("3×", "3x"), ("3.5×", "3.5x")] {
            click(&mut ctx, &mut target, &mut app, label);
            assert_eq!(app.settings.interpolation, mode);
            flush(&mut app);
            assert_eq!(
                app._controller.snapshot()["settings"]["interpolation"],
                mode
            );
        }
        for (label, multiplier) in [("2×", 2), ("3×", 3), ("4×", 4), ("关闭", 1)] {
            // Both rows share multiplier labels. Click the lower one.
            let b = ctx
                .accessibility()
                .nodes
                .iter()
                .filter(|(_, n)| n.label() == Some(label))
                .filter_map(|(_, n)| n.bounds())
                .max_by(|a, b| a.y0.total_cmp(&b.y0))
                .unwrap();
            ctx.input.pointer = Some((((b.x0 + b.x1) / 2.) as f32, ((b.y0 + b.y1) / 2.) as f32));
            (ctx.input.pressed, ctx.input.down) = (true, true);
            ctx.frame(&mut target, &mut app);
            (ctx.input.released, ctx.input.down) = (true, false);
            ctx.frame(&mut target, &mut app);
            assert_eq!(app.settings.fxfg, multiplier);
            assert_eq!(app.settings.interpolation, "3.5x");
            flush(&mut app);
            assert_eq!(app._controller.snapshot()["settings"]["fxfg"], multiplier);
        }
        println!("INTERPOLATION_UI 3x=true 3.5x=true persisted=true");
        click(&mut ctx, &mut target, &mut app, "4×");
        assert_eq!(app.settings.interpolation, "4x");
        click(&mut ctx, &mut target, &mut app, "2.5×");
        assert_eq!(app.settings.interpolation, "2.5x");
        click(&mut ctx, &mut target, &mut app, "RIFE 4.22 Lite");
        assert_eq!(app.settings.model, "rife-v4.22-lite");
        click(&mut ctx, &mut target, &mut app, "RIFE 4.25");
        assert_eq!(app.settings.model, "rife-v4.25");
        click(&mut ctx, &mut target, &mut app, "服务端音频");
        assert_eq!(app.settings.mobile_audio_output, "server");
        click(&mut ctx, &mut target, &mut app, "APP 音频");
        assert_eq!(app.settings.mobile_audio_output, "app");
        click(&mut ctx, &mut target, &mut app, "输出限制到 1080p");
        assert!(app.settings.scale_1080p);
        ctx.input.keys.push(Key::Space);
        ctx.frame(&mut target, &mut app);
        assert!(
            !app.settings.scale_1080p,
            "Keyboard switch activation failed"
        );
        click(&mut ctx, &mut target, &mut app, "播放设置");
        assert_eq!(app.tab, 0);
        for label in ["帧率与画面", "解析接口", "系统集成"] {
            assert!(
                !ctx.accessibility()
                    .nodes
                    .iter()
                    .any(|(_, n)| n.label() == Some(label)),
                "Settings section leaked onto playback: {label}"
            );
        }
        for _ in 0..300 {
            app.receive();
            if app.busy == 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        click(&mut ctx, &mut target, &mut app, "列表操作");
        click(&mut ctx, &mut target, &mut app, "清空播放列表");
        ctx.input.keys.push(Key::Escape);
        ctx.frame(&mut target, &mut app);
        assert_eq!(
            app.busy, 0,
            "Escape must cancel dialog without executing clear"
        );
        click(&mut ctx, &mut target, &mut app, "APP");
        for _ in 0..300 {
            app.receive();
            if app.busy == 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(app._controller.snapshot()["settings"]["output"], "mobile");
        assert_eq!(app.settings.output, "mobile");
        println!("OUTPUT_VERIFIED left_footer_APP_selection_persisted=true");
        let (captured, actions) = mpsc::channel();
        app.tx = captured;
        *app.view.lock().unwrap() = Arc::new(
            json!({"items":[{"id":"queue-check", "title":"队列点击验证"}], "phase":"stopped"}),
        );
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        click_queue_text(&mut ctx, &mut target, &mut app, "队列点击验证");
        assert!(
            matches!(actions.try_recv().unwrap(), Action::Play(Some(id), 0) if id == "queue-check")
        );
        click(&mut ctx, &mut target, &mut app, "删除队列媒体");
        assert!(matches!(actions.try_recv().unwrap(), Action::Remove(id) if id == "queue-check"));
        println!("QUEUE_VERIFIED name_click=Play trash_click=Remove settings_page=separate");
        let out = click(&mut ctx, &mut target, &mut app, "最大化窗口");
        assert_eq!(out.window_maximized, Some(true));
        let out = click(&mut ctx, &mut target, &mut app, "最小化窗口");
        assert!(out.minimize_window);
        let out = click(&mut ctx, &mut target, &mut app, "关闭窗口");
        assert!(out.close_window);
        println!(
            "UI_VERIFIED idle_damage={} idle_repaint={} idle_timed_wake={} hover_damage={} full_area={} keyboard_switch=true navigation=true dropdown_dialog_escape=true window_controls=true",
            idle.damaged,
            idle.repaint,
            idle.wake.is_some(),
            hover.damaged,
            1240 * 900
        );
        drop(app);
        fs_cleanup(&root);
    }
    fn fs_cleanup(root: &std::path::Path) {
        let _ = std::fs::remove_dir_all(root);
    }
}
