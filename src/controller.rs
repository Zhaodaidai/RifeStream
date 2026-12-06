use crate::{
    model::{Item, Playlist, Settings, atomic_json, read_json},
    pipeline::{self, Media, Playback},
};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

pub struct State {
    pub playlist: Playlist,
    pub session: Option<String>,
    pub start: f64,
    pub duration: Option<f64>,
    pub phase: String,
    pub error: Option<String>,
    pub media: Option<Media>,
    pub active_output: String,
}
pub struct Controller {
    pub root: PathBuf,
    pub state: Mutex<State>,
    control: Mutex<()>,
    running: Mutex<Option<Playback>>,
}
impl Controller {
    pub fn open(root: PathBuf) -> Result<Self> {
        fs::create_dir_all(root.join("var"))?;
        let playlist = Playlist::load(&root.join("var/playlist.json"))?;
        let active_output = playlist.settings.output.clone();
        Ok(Self {
            root,
            state: Mutex::new(State {
                playlist,
                session: None,
                start: 0.,
                duration: None,
                phase: "stopped".into(),
                error: None,
                media: None,
                active_output,
            }),
            control: Mutex::new(()),
            running: Mutex::new(None),
        })
    }
    fn persist(&self, s: &State) -> Result<()> {
        atomic_json(&self.root.join("var/playlist.json"), &s.playlist)
    }
    pub fn add(&self, sources: Vec<String>, titles: Vec<Option<String>>) -> Result<Vec<Item>> {
        let _guard = self.control.lock().unwrap();
        let mut s = self.state.lock().unwrap();
        let mut added = Vec::new();
        for (n, source) in sources.into_iter().enumerate() {
            if let Some(item) = s.playlist.items.iter().find(|i| i.source == source.trim()) {
                added.push(item.clone());
                continue;
            }
            let item = Item::new(source, titles.get(n).cloned().flatten())?;
            s.playlist.items.push(item.clone());
            added.push(item);
        }
        if s.playlist.current_id.is_none() {
            s.playlist.current_id = added.first().map(|i| i.id.clone());
        }
        self.persist(&s)?;
        Ok(added)
    }
    pub fn settings(&self, patch: Value) -> Result<Settings> {
        let _guard = self.control.lock().unwrap();
        let mut s = self.state.lock().unwrap();
        s.playlist.settings = s.playlist.settings.patch(patch)?;
        self.persist(&s)?;
        Ok(s.playlist.settings.clone())
    }
    pub fn play(&self, id: Option<String>, offset: i64, start: Option<f64>) -> Result<()> {
        let _guard = self.control.lock().unwrap();
        let item = {
            let s = self.state.lock().unwrap();
            let index = id
                .as_ref()
                .and_then(|id| s.playlist.items.iter().position(|i| &i.id == id))
                .or_else(|| {
                    s.playlist
                        .items
                        .iter()
                        .position(|i| Some(&i.id) == s.playlist.current_id.as_ref())
                })
                .context("No media selected")?;
            s.playlist
                .items
                .get((index as i64 + offset).max(0) as usize)
                .context("No next episode")?
                .clone()
        };
        let settings = self.state.lock().unwrap().playlist.settings.clone();
        let saved = read_json(&crate::model::progress_path(&self.root, &item.id))
            .and_then(|v| v["position"].as_f64())
            .unwrap_or(0.);
        let start = start
            .unwrap_or(saved.max(item.requested_start))
            .max(if settings.skip_intro {
                settings.intro
            } else {
                0.
            });
        self.start_locked(item, settings, start, None)
    }
    pub fn seek(&self, seconds: f64, session: Option<String>, playback: Option<u64>) -> Result<()> {
        if !seconds.is_finite() || seconds < 0. {
            bail!("Seek position must be non-negative finite seconds");
        }
        let _guard = self.control.lock().unwrap();
        let (item, settings, media, duration) = {
            let s = self.state.lock().unwrap();
            if session.is_some() && session.as_ref() != s.session.as_ref()
                || playback.is_some() && playback != Some(s.playlist.play_generation)
            {
                bail!("Playback session changed; refresh before seeking");
            }
            (
                s.playlist.current().context("No media selected")?.clone(),
                s.playlist.settings.clone(),
                s.media.clone(),
                s.duration,
            )
        };
        let start = duration
            .map(|d| seconds.min((d - 0.1).max(0.)))
            .unwrap_or(seconds);
        self.start_locked(item, settings, start, media)
    }
    fn start_locked(
        &self,
        item: Item,
        settings: Settings,
        start: f64,
        cached: Option<Media>,
    ) -> Result<()> {
        if !start.is_finite() || start < 0. {
            bail!("Invalid start position");
        }
        if let Some(mut old) = self.running.lock().unwrap().take() {
            old.stop();
        }
        let session = uuid::Uuid::new_v4().simple().to_string();
        {
            let mut s = self.state.lock().unwrap();
            s.playlist.current_id = Some(item.id.clone());
            s.playlist.play_generation += 1;
            s.session = Some(session.clone());
            s.active_output = settings.output.clone();
            s.start = start;
            s.phase = "preparing".into();
            s.error = None;
            s.media = None;
            s.duration = None;
            self.persist(&s)?;
        }
        let result = (|| -> Result<(Media, Playback)> {
            let media = match cached {
                Some(m) => m,
                None => {
                    let resolved = crate::online::resolve(&self.root, &item.source)?;
                    let mut headers = resolved.headers;
                    headers.extend(item.headers.clone());
                    pipeline::probe(
                        &self.root,
                        resolved.video,
                        item.audio_input.clone().or(resolved.audio),
                        headers,
                        item.http_proxy.clone(),
                    )?
                }
            };
            let process = pipeline::start(&self.root, &item, &settings, &media, &session, start)?;
            Ok((media, process))
        })();
        match result {
            Ok((media, process)) => {
                let mut s = self.state.lock().unwrap();
                s.duration = media.duration;
                s.media = Some(media.clone());
                s.phase = if settings.output == "mobile" {
                    "preparing"
                } else {
                    "ready"
                }
                .into();
                let directory = process.directory.clone();
                *self.running.lock().unwrap() = Some(process);
                drop(s);
                let root = self.root.clone();
                let session_copy = session.clone();
                std::thread::spawn(move || {
                    if let Err(error) =
                        crate::danmaku::prepare(&root, &item, &directory, &session_copy, &settings)
                    {
                        let _ = fs::write(directory.join("danmaku-error.log"), error.to_string());
                    }
                });
                self.prune_sessions(&session)?;
                Ok(())
            }
            Err(error) => {
                let mut s = self.state.lock().unwrap();
                s.phase = "failed".into();
                s.error = Some(format!("{error:#}"));
                Err(error)
            }
        }
    }
    fn prune_sessions(&self, active: &str) -> Result<()> {
        let dir = self.root.join("var/mobile-ts");
        if !dir.is_dir() {
            return Ok(());
        }
        let mut dirs: Vec<_> = fs::read_dir(dir)?
            .filter_map(|e| e.ok())
            .filter(|e| {
                e.file_type().is_ok_and(|f| f.is_dir() && !f.is_symlink())
                    && crate::model::session_id_valid(&e.file_name().to_string_lossy())
            })
            .collect();
        dirs.sort_by_key(|d| std::cmp::Reverse(d.metadata().and_then(|m| m.modified()).ok()));
        for d in dirs.into_iter().skip(3) {
            if d.file_name() != active {
                let _ = fs::remove_dir_all(d.path());
            }
        }
        Ok(())
    }
    pub fn stop(&self) -> Result<()> {
        let _guard = self.control.lock().unwrap();
        if let Some(mut p) = self.running.lock().unwrap().take() {
            p.stop();
        }
        let mut s = self.state.lock().unwrap();
        s.phase = "stopped".into();
        s.session = None;
        Ok(())
    }
    fn advance_if_owned(&self, previous: &str) -> Result<()> {
        let _guard = self.control.lock().unwrap();
        let (item, settings) = {
            let s = self.state.lock().unwrap();
            if s.session.as_deref() != Some(previous) || s.phase != "finished" {
                return Ok(());
            }
            let index = s
                .playlist
                .items
                .iter()
                .position(|i| Some(&i.id) == s.playlist.current_id.as_ref())
                .context("No current item")?;
            let Some(item) = s.playlist.items.get(index + 1) else {
                return Ok(());
            };
            (item.clone(), s.playlist.settings.clone())
        };
        let start = if settings.skip_intro {
            settings.intro
        } else {
            0.
        };
        self.start_locked(item, settings, start, None)
    }
    pub fn remove(&self, id: &str) -> Result<()> {
        let _guard = self.control.lock().unwrap();
        let mut s = self.state.lock().unwrap();
        let active = s.playlist.current_id.as_deref() == Some(id);
        s.playlist.items.retain(|i| i.id != id);
        if active {
            s.playlist.current_id = s.playlist.items.first().map(|i| i.id.clone());
            s.session = None;
            s.phase = "stopped".into();
        }
        self.persist(&s)?;
        drop(s);
        if active && let Some(mut p) = self.running.lock().unwrap().take() {
            p.stop();
        }
        Ok(())
    }
    pub fn clear(&self) -> Result<()> {
        self.stop()?;
        let _guard = self.control.lock().unwrap();
        let mut s = self.state.lock().unwrap();
        s.playlist.items.clear();
        s.playlist.current_id = None;
        self.persist(&s)
    }
    pub fn snapshot(&self) -> Value {
        let s = self.state.lock().unwrap();
        let mobile = s.active_output == "mobile";
        let mut phase = s.phase.clone();
        let mut position = s.start;
        let mut paused = false;
        if let Some(id) = &s.session {
            if let Some(v) = read_json(&self.root.join(format!("var/mpv-{id}.json")))
                && v["session_id"] == *id
            {
                position = v["position"].as_f64().unwrap_or(position);
                paused = v["paused"].as_bool().unwrap_or(false);
            }
            if mobile
                && phase == "preparing"
                && self
                    .root
                    .join(format!("var/mobile-ts/{id}/stream.ts"))
                    .metadata()
                    .is_ok_and(|m| m.len() >= 188 * 5)
            {
                phase = "ready".into();
            }
        }
        let active = ["ready", "preparing"].contains(&phase.as_str());
        let finished = phase == "finished";
        let media = if mobile && (phase == "ready" || finished) {
            s.session
                .as_ref()
                .map(|id| format!("/mobile-ts/{id}/stream.ts"))
        } else {
            None
        };
        let tracks = s
            .session
            .as_ref()
            .and_then(|id| read_json(&self.root.join(format!("var/mobile-ts/{id}/tracks.json"))));
        if finished {
            phase = "ready".into();
        }
        json!({"items":s.playlist.items,"current_id":s.playlist.current_id,"current":s.playlist.current(),"settings":s.playlist.settings,"streaming":active,"session_id":s.session,"playback_id":s.playlist.play_generation,"active_output":s.active_output,"start":s.start,"duration":s.duration,"position":position,"paused":paused,"last_error":s.error,"phase":phase,"mobile_url":media,"mobile_tracks":tracks})
    }
    pub fn rife_payload(&self) -> Value {
        let s = self.snapshot();
        let mut out = serde_json::Map::new();
        for key in [
            "session_id",
            "playback_id",
            "active_output",
            "start",
            "duration",
            "current",
            "last_error",
            "mobile_tracks",
            "mobile_url",
            "phase",
        ] {
            out.insert(key.into(), s[key].clone());
        }
        json!({"protocol":1,"playback":out})
    }
    pub fn monitor(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(Duration::from_millis(500));
                let Some(c) = weak.upgrade() else { break };
                let Ok(_serial) = c.control.try_lock() else {
                    continue;
                };
                let ended = {
                    let mut guard = c.running.lock().unwrap();
                    guard
                        .as_mut()
                        .and_then(|p| p.exit().ok().flatten())
                        .map(|ok| (ok, guard.as_ref().unwrap().session.clone()))
                };
                let snapshot = c.snapshot();
                if let Some(item_id) = snapshot["current"]["id"].as_str()
                    && snapshot["streaming"] == true
                    && snapshot["session_id"].is_string()
                {
                    let progress = crate::model::progress_path(&c.root, item_id);
                    let mut value = read_json(&progress).unwrap_or(json!({}));
                    if let Some(status) = read_json(&c.root.join(format!(
                        "var/mpv-{}.json",
                        snapshot["session_id"].as_str().unwrap_or("")
                    ))) && status["session_id"] == snapshot["session_id"]
                        && status["position"]
                            .as_f64()
                            .is_some_and(|p| p.is_finite() && p >= 0.)
                    {
                        value["position"] = status["position"].clone();
                    }
                    value["title"] = snapshot["current"]["title"].clone();
                    value["official_url"] = snapshot["current"]["source"].clone();
                    value["session_id"] = snapshot["session_id"].clone();
                    if !value.is_null() {
                        let _ = atomic_json(&progress, &value);
                    }
                }
                {
                    let mut guard = c.running.lock().unwrap();
                    if let Some(p) = guard.as_mut() {
                        for worker in &mut p.workers {
                            if worker
                                .try_wait()
                                .ok()
                                .flatten()
                                .is_some_and(|s| s.success())
                                && let Some(job) = read_json(&p.directory.join("subtitle-job.json"))
                            {
                                let paths = || {
                                    Some((
                                        PathBuf::from(job["temporary"].as_str()?),
                                        PathBuf::from(job["target"].as_str()?),
                                        PathBuf::from(job["cache"].as_str()?),
                                    ))
                                };
                                if let Some((temp, target, cache)) = paths()
                                    && temp.is_file()
                                    && fs::rename(&temp, &target).is_ok()
                                {
                                    let _ = fs::copy(&target, &cache);
                                    let _ = fs::remove_file(p.directory.join("subtitle-job.json"));
                                }
                            }
                        }
                    }
                }
                if let Some((success, id)) = ended {
                    let mut s = c.state.lock().unwrap();
                    if s.session.as_deref() == Some(&id) {
                        s.phase = if success { "finished" } else { "failed" }.into();
                        if !success {
                            s.error = Some(format!(
                                "Native pipeline exited; see var/mobile-ts/{id}/mpv.log"
                            ));
                        }
                    }
                    drop(s);
                    if let Some(mut p) = c.running.lock().unwrap().take() {
                        p.stop();
                    }
                    if success {
                        let c = c.clone();
                        std::thread::spawn(move || {
                            let _ = c.advance_if_owned(&id);
                        });
                    }
                }
                let _ = crate::danmaku::refresh_tracks(&c.root, &c.snapshot());
            }
        });
    }
    pub fn event(&self, body: Value) -> Result<()> {
        const EVENTS: &[&str] = &[
            "connected",
            "seek_sent",
            "render_failed",
            "subtitle_failed",
            "connect",
            "disconnect",
            "state_error",
            "seek_requested",
            "seek_accepted",
            "seek_failed",
            "load_requested",
            "load_dispatched",
            "playback_restart",
            "file_loaded",
            "end_file",
            "player_error",
            "seek_queued",
            "state_ready",
        ];
        let name = body["event"].as_str().context("Missing event")?;
        if !EVENTS.contains(&name) {
            bail!("Unknown rife client event");
        }
        let file = self.root.join("var/rife-client-events.jsonl");
        if file.metadata().is_ok_and(|m| m.len() > 2 * 1024 * 1024) {
            let _ = fs::rename(&file, file.with_extension("previous.jsonl"));
        }
        let mut clean = serde_json::Map::new();
        for key in [
            "event",
            "client_version",
            "client_time_ms",
            "session_id",
            "seconds",
            "detail",
        ] {
            let v = body[key].clone();
            clean.insert(
                key.into(),
                if let Some(s) = v.as_str() {
                    Value::String(s.chars().take(320).collect())
                } else {
                    v
                },
            );
        }
        writeln!(
            fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(file)?,
            "{}",
            Value::Object(clean)
        )?;
        Ok(())
    }
}
