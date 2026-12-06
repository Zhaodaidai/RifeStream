use crate::{controller::Controller, model::Settings};
use cpui::{App, Options, Ui};
use serde_json::{Value, json};
use std::{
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
    Seek(f64),
    Save(Settings),
    Remove(String),
    Clear,
    Resolvers(String, String),
    Search(String, String),
    Episodes(String, String),
    AddOnline(String, String),
    AddAll(Value),
    Danmaku(Value),
    DanmakuSource(String, String),
    History,
    HideHistory(String),
    InstallProtocol,
}
struct Desktop {
    controller: Arc<Controller>,
    port: u16,
    source: String,
    settings: Settings,
    seek: f64,
    message: String,
    tx: Sender<Action>,
    rx: Receiver<String>,
    endpoint: String,
    fallback: String,
    query: String,
    results: Arc<std::sync::Mutex<Value>>,
    tab: u8,
    danmaku: Value,
    danmaku_source: String,
    provider: String,
}
impl Desktop {
    fn new(c: Arc<Controller>, port: u16) -> Self {
        let settings = c.state.lock().unwrap().playlist.settings.clone();
        let cfg = crate::online::config(&c.root);
        let (tx, actions) = mpsc::channel();
        let (done, rx) = mpsc::channel();
        let result = Arc::new(std::sync::Mutex::new(json!({})));
        let results = result.clone();
        let cp = c.clone();
        std::thread::spawn(move || {
            while let Ok(action) = actions.recv() {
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
                        Action::Seek(t) => cp.seek(t, None, None)?,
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
                            *results.lock().unwrap() = crate::online::search(&provider, &q)?;
                        }
                        Action::Episodes(provider, id) => {
                            *results.lock().unwrap() = crate::online::episodes(&provider, &id)?;
                        }
                        Action::AddOnline(url, title) => {
                            cp.add(vec![url], vec![Some(title)])?;
                        }
                        Action::AddAll(v) => {
                            if let Some(items) = v["items"].as_array() {
                                let mut urls = Vec::new();
                                let mut titles = Vec::new();
                                for i in items {
                                    if let Some(url) = i["url"].as_str() {
                                        urls.push(url.into());
                                        titles.push(i["title"].as_str().map(String::from));
                                    }
                                }
                                cp.add(urls, titles)?;
                            }
                        }
                        Action::History => {
                            *results.lock().unwrap() = crate::history::history(&cp.root)?;
                        }
                        Action::HideHistory(id) => {
                            *results.lock().unwrap() = crate::history::remove(&cp.root, &id)?;
                        }
                        Action::InstallProtocol => {
                            crate::protocol::run(&cp.root, &["install".into()])?;
                        }
                        Action::Danmaku(v) => {
                            crate::danmaku::save_settings(&cp.root, v)?;
                        }
                        Action::DanmakuSource(id, url) => {
                            if !url.is_empty() {
                                let u = url::Url::parse(&url)?;
                                anyhow::ensure!(
                                    ["http", "https"].contains(&u.scheme()),
                                    "Invalid danmaku URL"
                                );
                            }
                            let mut s = cp.state.lock().unwrap();
                            let item = s
                                .playlist
                                .items
                                .iter_mut()
                                .find(|i| i.id == id)
                                .ok_or_else(|| anyhow::anyhow!("Select a media item"))?;
                            item.danmaku_url = if url.is_empty() { None } else { Some(url) };
                            crate::model::atomic_json(
                                &cp.root.join("var/playlist.json"),
                                &s.playlist,
                            )?;
                        }
                    }
                    Ok(())
                })();
                let _ = done.send(match r {
                    Ok(()) => success_message.into(),
                    Err(e) => format!("{e:#}"),
                });
            }
        });
        let danmaku = crate::danmaku::settings(&c.root);
        Self {
            controller: c,
            port,
            source: String::new(),
            settings,
            seek: 0.,
            message: String::new(),
            tx,
            rx,
            endpoint: cfg["endpoint"].as_str().unwrap_or("").into(),
            fallback: cfg["fallback_endpoint"].as_str().unwrap_or("").into(),
            query: String::new(),
            results: result,
            tab: 0,
            danmaku,
            danmaku_source: String::new(),
            provider: "bilibili".into(),
        }
    }
    fn send(&mut self, a: Action) {
        if self.tx.send(a).is_ok() {
            self.message = "正在处理…".into();
        }
    }
}
impl App for Desktop {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        while let Ok(message) = self.rx.try_recv() {
            self.message = message;
        }
        let state = self.controller.snapshot();
        ui.request_repaint_after(Duration::from_millis(500));
        ui.scroll().fill().p(24).gap(14).children(|ui| {
            ui.row().w_fill().gap(12).children(|ui| {
                ui.heading("rife");
                ui.text("Rust · CPUI").muted();
                if ui.button("播放列表").clicked() {
                    self.tab = 0;
                }
                if ui.button("在线媒体").clicked() {
                    self.tab = 1;
                }
                if ui.button("设置").clicked() {
                    self.tab = 2;
                }
                if ui.button("播放记录").clicked() {
                    self.tab = 3;
                    self.send(Action::History);
                }
            });
            ui.text(format!(
                "手机服务端口 {}  ·  {}",
                self.port,
                state["phase"].as_str().unwrap_or("stopped")
            ));
            if let Some(e) = state["last_error"].as_str() {
                ui.text(e);
            }
            ui.text(&self.message).muted();
            match self.tab {
                0 => {
                    ui.text_input(&mut self.source)
                        .placeholder("文件路径、媒体直链或官方播放链接")
                        .w_fill();
                    ui.row().gap(8).children(|ui| {
                        if ui.button("添加").primary().clicked() {
                            self.send(Action::Add(self.source.clone()));
                            self.source.clear();
                        }
                        if ui.button("上一集").clicked() {
                            self.send(Action::Play(None, -1));
                        }
                        if ui.button("播放").clicked() {
                            self.send(Action::Play(None, 0));
                        }
                        if ui.button("停止").clicked() {
                            self.send(Action::Stop);
                        }
                        if ui.button("下一集").clicked() {
                            self.send(Action::Play(None, 1));
                        }
                        if ui.button("清空列表").clicked() {
                            self.send(Action::Clear);
                        }
                    });
                    ui.text(state["current"]["title"].as_str().unwrap_or("未选择影片"));
                    let position = state["position"].as_f64().unwrap_or(0.);
                    let duration = state["duration"].as_f64().unwrap_or(0.);
                    ui.text(format!("{position:.1} / {duration:.1} 秒"));
                    ui.row().gap(10).children(|ui| {
                        ui.number_input(&mut self.seek, 0.0..=duration.max(3600.))
                            .w(160)
                            .aria_label("源视频时间秒");
                        if ui.button("跳转").clicked() {
                            self.send(Action::Seek(self.seek));
                        }
                    });
                    ui.separator();
                    if let Some(items) = state["items"].as_array() {
                        for item in items {
                            let id = item["id"].as_str().unwrap_or("").to_string();
                            let title = item["title"].as_str().unwrap_or("");
                            ui.row().w_fill().gap(8).children(|ui| {
                                if ui.button(title).clicked() {
                                    self.send(Action::Play(Some(id.clone()), 0));
                                }
                                if ui
                                    .button(format!("移除 {}", &id[..id.len().min(6)]))
                                    .clicked()
                                {
                                    self.send(Action::Remove(id.clone()));
                                }
                            });
                        }
                    }
                }
                1 => {
                    ui.row().gap(10).children(|ui| {
                        for (key, label) in [
                            ("bilibili", "哔哩哔哩"),
                            ("tencent", "腾讯"),
                            ("iqiyi", "爱奇艺"),
                            ("youku", "优酷"),
                            ("mgtv", "芒果"),
                        ] {
                            ui.radio(&mut self.provider, key.into(), label);
                        }
                    });
                    ui.text_input(&mut self.query)
                        .placeholder("搜索平台番剧 / 影视")
                        .w_fill();
                    if ui.button("搜索").primary().clicked() {
                        self.send(Action::Search(self.provider.clone(), self.query.clone()));
                    }
                    let result = self.results.lock().unwrap().clone();
                    if result["items"]
                        .as_array()
                        .is_some_and(|a| a.iter().any(|i| i["url"].is_string()))
                        && ui.button("添加全部分集").clicked()
                    {
                        self.send(Action::AddAll(result.clone()));
                    }
                    if let Some(items) = result["items"].as_array() {
                        for item in items {
                            let title = item["title"].as_str().unwrap_or("");
                            let url = item["url"].as_str();
                            if ui.button(title).clicked() {
                                if let Some(url) = url {
                                    self.send(Action::AddOnline(url.into(), title.into()));
                                } else if item["episodes"].is_array() {
                                    *self.results.lock().unwrap() =
                                        json!({"items":item["episodes"]});
                                } else if let Some(id) = item["id"].as_str() {
                                    self.send(Action::Episodes(self.provider.clone(), id.into()));
                                }
                            }
                        }
                    }
                }
                3 => {
                    if ui.button("刷新记录").clicked() {
                        self.send(Action::History);
                    }
                    let history = self.results.lock().unwrap().clone();
                    if let Some(items) = history["items"].as_array() {
                        for item in items {
                            ui.row().gap(10).children(|ui| {
                                ui.text(format!(
                                    "{} · {:.1} 秒",
                                    item["title"].as_str().unwrap_or(""),
                                    item["position"].as_f64().unwrap_or(0.)
                                ));
                                let id = item["id"].as_str().unwrap_or("");
                                if let Some(media_id) = item["item_id"].as_str()
                                    && ui
                                        .button(format!("继续 {}", &id[..id.len().min(6)]))
                                        .clicked()
                                {
                                    self.send(Action::Play(Some(media_id.into()), 0));
                                }
                                if ui
                                    .button(format!("隐藏 {}", &id[..id.len().min(6)]))
                                    .clicked()
                                {
                                    self.send(Action::HideHistory(id.into()));
                                }
                            });
                        }
                    }
                }
                _ => {
                    ui.heading("系统集成");
                    ui.text("将 mpv:// 和 ush:// 播放链接关联到 rife（当前 Windows 用户）。")
                        .muted();
                    if ui.button("安装播放协议").clicked() {
                        self.send(Action::InstallProtocol);
                    }
                    ui.separator();
                    ui.heading("播放输出");
                    ui.row().gap(16).children(|ui| {
                        ui.radio(&mut self.settings.output, "mpv".into(), "本地 MPV");
                        ui.radio(&mut self.settings.output, "mobile".into(), "手机 APP");
                    });
                    ui.text("本地 MPV 目标帧率");
                    ui.slider(&mut self.settings.local_target_fps, 24..=240)
                        .w_fill();
                    ui.text(format!("{} FPS", self.settings.local_target_fps));
                    ui.text("手机 APP 目标帧率");
                    ui.slider(&mut self.settings.mobile_target_fps, 24..=240)
                        .w_fill();
                    ui.text(format!("{} FPS", self.settings.mobile_target_fps));
                    ui.checkbox(&mut self.settings.scale_1080p, "输出限制到 1080p");
                    ui.row().gap(12).children(|ui| {
                        ui.checkbox(&mut self.settings.skip_intro, "跳过片头");
                        ui.number_input(&mut self.settings.intro, 0.0..=3600.)
                            .w(120);
                        ui.checkbox(&mut self.settings.skip_outro, "跳过片尾");
                        ui.number_input(&mut self.settings.outro, 0.0..=3600.)
                            .w(120);
                    });
                    if ui.button("保存播放设置").primary().clicked() {
                        self.send(Action::Save(self.settings.clone()));
                    }
                    ui.separator();
                    ui.heading("解析接口");
                    ui.text_input(&mut self.endpoint)
                        .placeholder("主接口完整地址，以 &url= 结尾")
                        .w_fill();
                    ui.text_input(&mut self.fallback)
                        .placeholder("备用接口（可选）")
                        .w_fill();
                    if ui.button("保存解析接口").clicked() {
                        self.send(Action::Resolvers(
                            self.endpoint.clone(),
                            self.fallback.clone(),
                        ));
                    }
                    ui.separator();
                    ui.heading("弹幕");
                    let mut enabled = self.danmaku["enabled"].as_bool().unwrap_or(true);
                    ui.checkbox(&mut enabled, "启用弹幕");
                    self.danmaku["enabled"] = json!(enabled);
                    for (key, label, lo, hi) in [
                        ("fontSize", "字号", 12., 36.),
                        ("opacity", "不透明度", 10., 100.),
                        ("area", "显示区域 %", 25., 100.),
                        ("speed", "速度", 0.1, 2.),
                        ("delay", "延迟秒", -120., 120.),
                    ] {
                        let mut n = self.danmaku[key].as_f64().unwrap_or(lo);
                        ui.row().gap(12).children(|ui| {
                            ui.text(label);
                            ui.number_input(&mut n, lo..=hi).w(160);
                        });
                        self.danmaku[key] = json!(n);
                    }
                    if ui.button("保存弹幕设置").clicked() {
                        self.send(Action::Danmaku(self.danmaku.clone()));
                    }
                    ui.text_input(&mut self.danmaku_source)
                        .placeholder("当前影片弹幕 XML/JSON 地址，留空自动匹配")
                        .w_fill();
                    if ui.button("保存当前影片弹幕源").clicked()
                        && let Some(id) = state["current_id"].as_str()
                    {
                        self.send(Action::DanmakuSource(
                            id.into(),
                            self.danmaku_source.clone(),
                        ));
                    }
                }
            }
        });
    }
}
pub fn run(c: Arc<Controller>, port: u16) -> anyhow::Result<()> {
    cpui::run(
        Options::new("rife").size(1040, 780).min_size(760, 600),
        Desktop::new(c, port),
    )
    .map_err(|e| anyhow::anyhow!("CPUI: {e}"))
}

pub fn render_preview(c: Arc<Controller>, port: u16, path: &std::path::Path) -> anyhow::Result<()> {
    let mut app = Desktop::new(c, port);
    app.tab = 2;
    let mut target = cpui::Offscreen::new(1040., 1100., 1.).map_err(|e| anyhow::anyhow!("{e}"))?;
    let mut context = cpui::Context::new(cpui::Theme::light());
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
