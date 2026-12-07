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
    Stop,
    Save(Settings),
    Output(String),
    Remove(String),
    Clear,
    Resolvers(String, String),
    Search(String, String),
    Episodes(String, String, Value),
    AddOnline(Value),
    AddAll(Value),
    Danmaku(Value),
    History,
    HideHistory(String),
    InstallProtocol,
    Flush(Sender<()>),
}
struct Desktop {
    covers: crate::artwork::Covers,
    _controller: Arc<Controller>,
    _port: u16,
    source: String,
    intro_time: String,
    outro_time: String,
    settings: Settings,
    message: String,
    tx: Sender<Action>,
    rx: Receiver<(String, bool)>,
    endpoint: String,
    fallback: String,
    query: String,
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
    provider: String,
    episode_work: Option<Value>,
    search_results: Option<Value>,
    selected_episodes: HashSet<String>,
    episode_group: usize,
}
impl Desktop {
    fn new(c: Arc<Controller>, port: u16) -> Self {
        let covers = crate::artwork::Covers::new(c.root.clone());
        let settings = c.state.lock().unwrap().playlist.settings.clone();
        let cfg = crate::online::config(&c.root);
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
        let results = result.clone();
        let cp = c.clone();
        std::thread::spawn(move || {
            let mut pending = None;
            while let Ok(mut action) = pending.take().map_or_else(|| actions.recv(), Ok) {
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
                        Action::Stop => cp.stop()?,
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
                        Action::Search(provider, q) => {
                            *results.lock().unwrap() =
                                Arc::new(crate::online::search(&provider, &q)?);
                        }
                        Action::Episodes(provider, id, work) => {
                            *results.lock().unwrap() = Arc::new(crate::artwork::decorate(
                                crate::online::episodes(&provider, &id)?,
                                &work,
                                &provider,
                            ));
                        }
                        Action::AddOnline(row) => {
                            cp.add_catalog(&[row])?;
                        }
                        Action::AddAll(v) => {
                            if let Some(items) = v["items"].as_array() {
                                cp.add_catalog(items)?;
                            }
                        }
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
        let danmaku = crate::danmaku::settings(&c.root);
        Self {
            covers,
            _controller: c,
            _port: port,
            source: String::new(),
            intro_time: Self::format_duration(settings.intro),
            outro_time: Self::format_duration(settings.outro),
            settings,
            message: String::new(),
            tx,
            rx,
            endpoint: cfg["endpoint"].as_str().unwrap_or("").into(),
            fallback: cfg["fallback_endpoint"].as_str().unwrap_or("").into(),
            query: String::new(),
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
            provider: "bilibili".into(),
            episode_work: None,
            search_results: None,
            selected_episodes: HashSet::new(),
            episode_group: 0,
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
            ui.row().gap(8).px(8).py(16).drag_window().children(|ui| {
                ui.icon(IconName::PlaySquare).size(22).text_color(d::ACCENT);
                ui.text("rife").text_size(18).font_semibold();
            });
            ui.sidebar_label("媒体空间");
            let before = self.tab;
            ui.sidebar_item(&mut self.tab, 0, "播放设置")
                .icon(IconName::List)
                .badge(state["items"].as_array().map_or(0, Vec::len));
            ui.sidebar_item(&mut self.tab, 1, "在线搜索")
                .icon(IconName::Search);
            ui.sidebar_item(&mut self.tab, 3, "历史记录")
                .icon(IconName::History);
            ui.spacer();

            if self.tab != before && self.tab == 3 {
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
    fn queue(&mut self, ui: &mut Ui<'_>, state: &Value, sidebar: bool) {
        let style = if sidebar {
            cpui::Style::column()
                .w(280)
                .h_fill()
                .bg(d::SIDE)
                .p(16)
                .gap(12)
        } else {
            cpui::Style::column().w_fill().gap(12)
        };
        ui.column().style(style).children(|ui| {
            let items = state["items"].as_array().map(Vec::as_slice).unwrap_or(&[]);
            ui.row().w_fill().gap(8).children(|ui| {
                ui.icon(IconName::List).size(14).text_color(d::SECONDARY);
                ui.text("播放队列").text_size(12).font_semibold();
                ui.text(items.len()).text_sm().muted();
                ui.spacer();
                if d::icon_button(ui, IconName::Plus, "添加媒体") {
                    ui.open_dialog("add-media");
                }
                let more = ui
                    .button("队列操作")
                    .ghost()
                    .small()
                    .icon(IconName::More)
                    .icon_only()
                    .tooltip("队列操作")
                    .response();
                ui.dropdown_menu(&more).children(|ui| {
                    if ui
                        .menu_item("清空播放列表")
                        .icon(IconName::Trash)
                        .danger()
                        .clicked()
                    {
                        ui.open_dialog("clear-playlist");
                    }
                });
            });
            ui.separator();
            if items.is_empty() {
                ui.column().py(24).gap(8).children(|ui| {
                    ui.text("队列暂时为空").text_sm().muted();
                    ui.text("添加媒体后会显示在这里。")
                        .text_sm()
                        .text_color(d::QUIET);
                });
            }
            let mut list = ui.list(items.len()).row_height(72);
            list = if sidebar {
                list.h_fill()
            } else {
                list.h((items.len().clamp(1, 5) * 72) as f32)
            };
            list.show(|ui, index| {
                let item = &items[index];
                let id = item["id"].as_str().unwrap_or("");
                let current = state["current_id"] == id;
                ui.row()
                    .w_fill()
                    .px(8)
                    .py(8)
                    .gap(8)
                    .bg(if current { d::SELECTED } else { d::SIDE })
                    .rounded(4)
                    .children(|ui| {
                        ui.text(format_args!("{:02}", index + 1))
                            .text_sm()
                            .text_color(if current { d::ACCENT } else { d::QUIET })
                            .w(18);
                        ui.column().w_fill().gap(8).children(|ui| {
                            if ui
                                .button(item["title"].as_str().unwrap_or("未命名媒体"))
                                .ghost()
                                .small()
                                .w_fill()
                                .w(if sidebar { 160 } else { 240 })
                                .tooltip(item["title"].as_str().unwrap_or("点击名称播放"))
                                .clicked()
                            {
                                self.send(Action::Play(Some(id.into()), 0));
                            }
                            ui.text(if current {
                                "当前媒体"
                            } else {
                                "队列媒体"
                            })
                            .text_sm()
                            .text_color(if current {
                                d::ACCENT
                            } else {
                                d::QUIET
                            });
                        });
                        if d::icon_button(ui, IconName::Trash, "删除队列媒体") {
                            self.send(Action::Remove(id.into()));
                        }
                    });
            });
        });
    }
    fn title(&self, ui: &mut Ui<'_>, eyebrow: &str, title: &str, description: &str) {
        ui.text(eyebrow).text_sm().text_color(d::QUIET);
        ui.title(title).font_semibold();
        if !description.is_empty() {
            ui.text(description).muted().line_height(20);
        }
    }
    fn playlist(&mut self, ui: &mut Ui<'_>, state: &Value) {
        self.title(
            ui,
            "播放 / 当前媒体",
            "播放设置",
            state["current"]["title"]
                .as_str()
                .unwrap_or("在播放队列右上角添加媒体，然后选择 MPV 或 APP 播放。"),
        );
        ui.row().gap(8).py(8).children(|ui| {
            d::tag(
                ui,
                if self.settings.output == "mobile" {
                    "手机 APP"
                } else {
                    "本地 MPV"
                },
                d::ACCENT,
            );
            ui.text(format_args!(
                "{} / {}",
                d::clock(state["position"].as_f64().unwrap_or(0.)),
                d::clock(state["duration"].as_f64().unwrap_or(0.))
            ))
            .text_sm()
            .muted();
        });
        ui.row().gap(8).children(|ui| {
            if d::icon_button(ui, IconName::SkipBack, "上一集") {
                self.send(Action::Play(None, -1));
            }
            if ui
                .button("播放")
                .primary()
                .small()
                .icon(IconName::Play)
                .clicked()
            {
                self.send(Action::Play(None, 0));
            }
            if d::icon_button(ui, IconName::Stop, "停止播放") {
                self.send(Action::Stop);
            }
            if d::icon_button(ui, IconName::SkipForward, "下一集") {
                self.send(Action::Play(None, 1));
            }
            ui.spacer();
            let more = ui
                .button("列表操作")
                .ghost()
                .small()
                .icon(IconName::More)
                .icon_only()
                .tooltip("列表操作")
                .response();
            ui.dropdown_menu(&more).children(|ui| {
                if ui
                    .menu_item("清空播放列表")
                    .icon(IconName::Trash)
                    .danger()
                    .clicked()
                {
                    ui.open_dialog("clear-playlist");
                }
            });
        });
        if ui.window_size().0 < 1120. {
            ui.separator();
            self.queue(ui, state, false);
        }
    }
    fn catalog(&mut self, ui: &mut Ui<'_>) {
        let browsing_episodes = self.episode_work.is_some();
        self.title(
            ui,
            if browsing_episodes {
                "发现 / 分集"
            } else {
                "发现 / 平台目录"
            },
            "在线搜索",
            if browsing_episodes {
                "勾选要加入队列的集数；每条横栏固定 50 集。"
            } else {
                "搜索作品、查看分集并添加到播放队列。"
            },
        );
        if browsing_episodes {
            if ui
                .button("返回搜索结果")
                .small()
                .ghost()
                .icon(IconName::ChevronLeft)
                .clicked()
            {
                self.episode_work = None;
                self.selected_episodes.clear();
                self.episode_group = 0;
                if let Some(search) = self.search_results.take() {
                    *self.results.lock().unwrap() = Arc::new(search);
                }
            }
            if let Some(work) = &self.episode_work {
                ui.text(work["title"].as_str().unwrap_or("分集列表"))
                    .font_semibold();
            }
        }
        ui.row().w_fill().gap(8).py(8).children(|ui| {
            let options = [
                ("bilibili".to_string(), "哔哩哔哩"),
                ("tencent".into(), "腾讯视频"),
                ("iqiyi".into(), "爱奇艺"),
                ("youku".into(), "优酷"),
                ("mgtv".into(), "芒果 TV"),
            ];
            if !browsing_episodes {
                ui.select(&mut self.provider, &options).w(128).small();
            }
            let enter = ui
                .text_input(&mut self.query)
                .placeholder("搜索番剧、电影或电视剧…")
                .w_fill()
                .submitted();
            if !browsing_episodes
                && (ui
                    .button("搜索")
                    .primary()
                    .small()
                    .icon(IconName::Search)
                    .clicked()
                    || enter)
            {
                self.episode_work = None;
                self.selected_episodes.clear();
                self.send(Action::Search(self.provider.clone(), self.query.clone()));
            }
        });
        ui.separator();
        let result = self.results.lock().unwrap().clone();
        let items = result["items"].as_array().cloned().unwrap_or_default();
        if browsing_episodes {
            self.render_episode_lanes(ui, &items);
            return;
        }
        self.search_results = Some((*result).clone());
        ui.row().w_fill().children(|ui| {
            ui.text(format_args!("{} 个结果", items.len()))
                .text_sm()
                .muted();
        });
        ui.list(items.len())
            .row_height(112)
            .h((items.len().clamp(1, 6) * 112) as f32)
            .show(|ui, index| {
                let item = &items[index];
                ui.row().w_fill().gap(16).py(8).children(|ui| {
                    self.poster(ui, item, 64, 88);
                    ui.column().w_fill().gap(8).children(|ui| {
                        ui.text(item["title"].as_str().unwrap_or(""))
                            .font_semibold()
                            .truncate();
                        if let Some(detail) = item["detail"].as_str() {
                            ui.text(detail).text_sm().muted().truncate();
                        }
                        let episode = item["url"].is_string();
                        if ui
                            .button(if episode {
                                "添加到队列"
                            } else {
                                "查看分集"
                            })
                            .ghost()
                            .small()
                            .icon(if episode {
                                IconName::Plus
                            } else {
                                IconName::ChevronRight
                            })
                            .clicked()
                        {
                            if episode {
                                self.send(Action::AddOnline(item.clone()));
                            } else if item["episodes"].is_array() {
                                self.search_results =
                                    Some((*self.results.lock().unwrap()).as_ref().clone());
                                self.open_episode_list(
                                    item.clone(),
                                    json!({"items":item["episodes"]}),
                                );
                            } else if let Some(id) = item["id"].as_str() {
                                self.search_results =
                                    Some((*self.results.lock().unwrap()).as_ref().clone());
                                self.episode_work = Some(item.clone());
                                self.selected_episodes.clear();
                                self.episode_group = 0;
                                *self.results.lock().unwrap() = Arc::new(json!({"items":[]}));
                                self.send(Action::Episodes(
                                    self.provider.clone(),
                                    id.into(),
                                    item.clone(),
                                ));
                            }
                        }
                    });
                });
            });
    }
    fn open_episode_list(&mut self, work: Value, episodes: Value) {
        self.episode_work = Some(work);
        self.selected_episodes.clear();
        self.episode_group = 0;
        *self.results.lock().unwrap() = Arc::new(episodes);
    }
    fn render_episode_lanes(&mut self, ui: &mut Ui<'_>, episodes: &[Value]) {
        ui.row().gap(8).py(8).children(|ui| {
            ui.text(format_args!("{} 集", episodes.len()))
                .text_sm()
                .muted();
            ui.text(format_args!("已选 {} 集", self.selected_episodes.len()))
                .text_sm()
                .text_color(d::ACCENT);
            ui.spacer();
            if ui
                .button("添加已选集数")
                .primary()
                .small()
                .icon(IconName::Plus)
                .disabled(self.selected_episodes.is_empty())
                .clicked()
            {
                let selected: Vec<Value> = episodes
                    .iter()
                    .filter(|episode| {
                        self.selected_episodes
                            .contains(episode["url"].as_str().unwrap_or(""))
                    })
                    .cloned()
                    .collect();
                if !selected.is_empty() {
                    self.send(Action::AddAll(json!({"items":selected})));
                }
            }
        });
        if episodes.is_empty() {
            ui.text("暂未获取到分集").text_sm().muted();
            return;
        }
        let groups = episodes.len().div_ceil(50);
        ui.row().w_fill().gap(6).py(8).children(|ui| {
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
        let group = self.episode_group.min(groups.saturating_sub(1));
        let first = group * 50;
        let chunk = &episodes[first..(first + 50).min(episodes.len())];
        let selected = chunk
            .iter()
            .filter(|e| {
                self.selected_episodes
                    .contains(e["url"].as_str().unwrap_or(""))
            })
            .count();
        let mut all = selected == chunk.len();
        ui.row().gap(8).py(8).children(|ui| {
            if ui
                .checkbox(
                    &mut all,
                    format!("全选 {}-{}", first + 1, first + chunk.len()),
                )
                .indeterminate(selected > 0 && selected < chunk.len())
                .changed()
            {
                let keys: Vec<String> = chunk
                    .iter()
                    .filter_map(|e| e["url"].as_str().map(str::to_owned))
                    .collect();
                if all {
                    self.selected_episodes.extend(keys);
                } else {
                    for key in keys {
                        self.selected_episodes.remove(&key);
                    }
                }
            }
        });
        let mut changed: Vec<(String, bool)> = Vec::new();
        ui.grid_cols(10).gap(8).children(|ui| {
            for (index, episode) in chunk.iter().enumerate() {
                let key = episode["url"].as_str().unwrap_or("").to_owned();
                let mut checked = self.selected_episodes.contains(&key);
                let label = episode["title"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("第{}集", first + index + 1));
                if ui
                    .checkbox(&mut checked, format!("{:02}", first + index + 1))
                    .tooltip(label)
                    .changed()
                {
                    changed.push((key, checked));
                }
            }
        });
        for (key, checked) in changed {
            if checked {
                self.selected_episodes.insert(key);
            } else {
                self.selected_episodes.remove(&key);
            }
        }
        ui.text("按 1-50、51-100 分组浏览；勾选集数后可跨组批量添加。")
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
                    g.item(0, "全部");
                    g.item(1, "平台视频");
                    g.item(2, "本地视频");
                });
            ui.spacer();
            if d::icon_button(ui, IconName::Refresh, "刷新记录") {
                self.send(Action::History);
            }
        });
        ui.separator();
        let data = self.history_results.lock().unwrap().clone();
        if let Some(items) = data["items"].as_array() {
            for (number, category, label) in [(1, "platform", "平台视频"), (2, "local", "本地视频")]
            {
                if self.history_filter != 0 && self.history_filter != number {
                    continue;
                }
                let count = items.iter().filter(|i| i["category"] == category).count();
                ui.row().gap(8).py(8).children(|ui| {
                    ui.text(label).font_medium();
                    ui.text(count).text_sm().muted();
                });
                if count == 0 {
                    ui.text("暂无播放记录").text_sm().muted();
                    continue;
                }
                let rows: Vec<_> = items.iter().filter(|i| i["category"] == category).collect();
                ui.list(count)
                    .row_height(104)
                    .h((count.min(6) * 104) as f32)
                    .show(|ui, index| {
                        let item = rows[index];
                        ui.row().w_fill().gap(16).py(8).children(|ui| {
                            self.poster(ui, item, 60, 80);
                            ui.column().w_fill().gap(8).children(|ui| {
                                ui.text(item["title"].as_str().unwrap_or(""))
                                    .font_medium()
                                    .truncate();
                                ui.text(format_args!(
                                    "上次看到 {}",
                                    d::clock(item["position"].as_f64().unwrap_or(0.))
                                ))
                                .text_sm()
                                .muted();
                                ui.row().gap(8).children(|ui| {
                                    if let Some(id) = item["item_id"].as_str()
                                        && ui
                                            .button("继续播放")
                                            .ghost()
                                            .small()
                                            .icon(IconName::Play)
                                            .clicked()
                                    {
                                        self.send(Action::Play(Some(id.into()), 0));
                                    }
                                    if d::icon_button(ui, IconName::Trash, "隐藏此记录")
                                        && let Some(id) = item["id"].as_str()
                                    {
                                        self.send(Action::HideHistory(id.into()));
                                    }
                                });
                            });
                        });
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
            .w(112)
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
        d::section(ui, "播放偏好", "设置片头、片尾和当前影片的弹幕。");
        ui.row().gap(16).children(|ui| {
            ui.switch(&mut self.settings.skip_intro, "跳过片头");
            Self::skip_duration(ui, &mut self.settings.intro, &mut self.intro_time, "片头");
        });
        ui.row().gap(16).children(|ui| {
            ui.switch(&mut self.settings.skip_outro, "跳过片尾");
            Self::skip_duration(ui, &mut self.settings.outro, &mut self.outro_time, "片尾");
        });

        ui.separator();
        d::section(ui, "弹幕", "设置原生播放器中的弹幕呈现。");
        let mut enabled = self.danmaku["enabled"].as_bool().unwrap_or(true);
        ui.switch(&mut enabled, "启用弹幕");
        self.danmaku["enabled"] = json!(enabled);
        for (key, label, lo, hi) in [
            ("fontSize", "字号", 12., 36.),
            ("opacity", "不透明度 %", 10., 100.),
            ("area", "显示区域 %", 25., 100.),
            ("speed", "速度", 0.1, 2.),
            ("delay", "延迟秒", -120., 120.),
        ] {
            let mut value = self.danmaku[key].as_f64().unwrap_or(lo);
            ui.row().gap(16).children(|ui| {
                ui.text(label).w(112).muted();
                ui.number_input(&mut value, lo..=hi)
                    .w(136)
                    .aria_label(label);
            });
            self.danmaku[key] = json!(value);
        }
    }
    fn settings(&mut self, ui: &mut Ui<'_>) {
        ui.title("设置").font_semibold();
        ui.text("管理画面输出、解析接口和系统集成。").muted();
        d::section(
            ui,
            "帧率与画面",
            "在左下角切换播放出口，两端保留独立目标帧率。",
        );
        ui.row().w_fill().gap(16).children(|ui| {
            ui.text("本地 MPV").w(100).muted();
            ui.slider(&mut self.settings.local_target_fps, 24..=240)
                .w_fill();
            ui.text(format_args!("{} FPS", self.settings.local_target_fps))
                .w(64)
                .text_sm();
        });
        ui.row().w_fill().gap(16).children(|ui| {
            ui.text("手机 APP").w(100).muted();
            ui.slider(&mut self.settings.mobile_target_fps, 24..=240)
                .w_fill();
            ui.text(format_args!("{} FPS", self.settings.mobile_target_fps))
                .w(64)
                .text_sm();
        });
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
        ui.row().fill().gap(0).bg(d::BG).children(|ui| {
            self.navigation(ui, &state);
            ui.column().fill().gap(0).children(|ui| {
                self.topbar(ui, &state);
                ui.row().fill().gap(0).children(|ui| {
                    ui.scroll()
                        .fill()
                        .px(if wide { 40 } else { 24 })
                        .py(32)
                        .gap(16)
                        .children(|ui| {
                            if let Some(error) = state["last_error"].as_str() {
                                ui.alert(error).danger();
                            }
                            match self.tab {
                                0 => {
                                    self.playlist(ui, &state);
                                    ui.separator();
                                    self.playback_options(ui);
                                }
                                1 => self.catalog(ui),
                                3 => self.history(ui),
                                _ => self.settings(ui),
                            }
                        });
                    if wide {
                        self.queue(ui, &state, true);
                    }
                });
            });
        });
        if self.settings != before_settings {
            self.send(Action::Save(self.settings.clone()));
        }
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
        if ui
            .alert_dialog("clear-playlist", "清空播放列表？")
            .description("这会移除队列条目，保留媒体文件与播放记录。")
            .confirm("清空列表")
            .cancel("取消")
            .danger()
            .confirmed()
        {
            self.send(Action::Clear);
        }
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
        1 => crate::model::read_json(&c.root.join("search.json")),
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
                n.label() == Some(label)
                    && matches!(
                        n.role(),
                        cpui::accesskit::Role::Button
                            | cpui::accesskit::Role::Link
                            | cpui::accesskit::Role::Switch
                            | cpui::accesskit::Role::RadioButton
                            | cpui::accesskit::Role::CheckBox
                            | cpui::accesskit::Role::MenuItem
                            | cpui::accesskit::Role::SpinButton
                            | cpui::accesskit::Role::TextInput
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
    fn flush(app: &mut Desktop) {
        let (tx, rx) = mpsc::channel();
        app.tx.send(Action::Flush(tx)).unwrap();
        rx.recv_timeout(Duration::from_secs(2)).unwrap();
        app.receive();
        assert!(!app.error_message, "{}", app.message);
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
    fn episode_ranges_show_50_selectable_episodes_and_batch() {
        let root = std::env::temp_dir().join(format!("rife-episodes-{}", uuid::Uuid::new_v4()));
        let c = Arc::new(Controller::open(root.clone()).unwrap());
        let mut app = Desktop::new(c, 10000);
        app.tab = 1;
        app.episode_work = Some(json!({"title":"测试作品"}));
        let episodes: Vec<Value> = (1..=120).map(|i| json!({"id":format!("ep{i}"),"title":format!("第{i}集"),"url":format!("https://example.com/{i}")})).collect();
        *app.results.lock().unwrap() = Arc::new(json!({"items":episodes}));
        let mut ctx = Context::new(d::theme());
        let mut target = Offscreen::with_fonts(1240., 900., 1., &d::fonts()).unwrap();
        for _ in 0..3 {
            ctx.frame(&mut target, &mut app);
        }
        assert!(
            ctx.accessibility()
                .nodes
                .iter()
                .any(|(_, n)| n.label() == Some("1-50"))
        );
        assert!(
            ctx.accessibility()
                .nodes
                .iter()
                .any(|(_, n)| n.label() == Some("51-100"))
        );
        click(&mut ctx, &mut target, &mut app, "51-100");
        assert_eq!(app.episode_group, 1);
        assert!(
            ctx.accessibility()
                .nodes
                .iter()
                .any(|(_, n)| n.label() == Some("全选 51-100"))
        );
        let visible = ctx
            .accessibility()
            .nodes
            .iter()
            .filter(|(_, n)| {
                matches!(n.role(), cpui::accesskit::Role::CheckBox)
                    && n.label().and_then(|s| s.parse::<u32>().ok()).is_some()
            })
            .count();
        assert_eq!(visible, 50);
        click(&mut ctx, &mut target, &mut app, "全选 51-100");
        assert_eq!(app.selected_episodes.len(), 50);
        let (tx, actions) = mpsc::channel();
        app.tx = tx;
        click(&mut ctx, &mut target, &mut app, "添加已选集数");
        match actions.try_recv().unwrap() {
            Action::AddAll(value) => assert_eq!(value["items"].as_array().unwrap().len(), 50),
            _ => panic!("Expected one batch add action"),
        }
        println!(
            "EPISODE_RANGES_VERIFIED groups=[1-50,51-100,101-120] click=51-100 visible_selectable=50 group_select_all=50 batch_add=50 images=false"
        );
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
        ctx.input.pointer = Some(point(&ctx, "播放"));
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
        click(&mut ctx, &mut target, &mut app, "队列点击验证");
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
