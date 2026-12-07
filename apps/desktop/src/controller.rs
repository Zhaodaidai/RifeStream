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
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime},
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
    mobile_progress: Mutex<Option<MobileProgress>>,
    native_status: Mutex<Option<NativeStatus>>,
    danmaku_generation: Arc<AtomicU64>,
}
impl Drop for Controller {
    fn drop(&mut self) {
        self.danmaku_generation.fetch_add(1, Ordering::Relaxed);
    }
}
#[derive(Clone, PartialEq)]
struct MobileProgress {
    session: String,
    generation: u64,
    position: f64,
    paused: bool,
}
pub const MOBILE_AUDIO_DRIFT_THRESHOLD_SEC: f64 = 0.25;
fn mobile_audio_should_start(
    server_audio: bool,
    media_has_audio: bool,
    previous: Option<&MobileProgress>,
    sample: &MobileProgress,
) -> bool {
    if !server_audio || !media_has_audio {
        return false;
    }
    !sample.paused
        && previous.is_some_and(|p| {
            p.session == sample.session
                && p.generation == sample.generation
                && (p.paused || (!p.paused && sample.position > p.position))
        })
}
pub fn mobile_audio_drift_needs_correction(app_position: f64, server_position: f64) -> bool {
    app_position.is_finite()
        && server_position.is_finite()
        && (app_position - server_position).abs() > MOBILE_AUDIO_DRIFT_THRESHOLD_SEC
}
pub fn mobile_audio_sync_speed(drift: f64) -> f64 {
    if !drift.is_finite() || drift.abs() <= 0.04 {
        1.0
    } else {
        1.0 + (drift * 0.2).clamp(-0.03, 0.03)
    }
}
struct NativeStatus {
    path: PathBuf,
    modified: SystemTime,
    length: u64,
    value: Value,
}
fn should_auto_advance(success: bool, local_mpv: bool) -> bool {
    success && !local_mpv
}
impl Controller {
    pub fn open(root: PathBuf) -> Result<Self> {
        fs::create_dir_all(root.join("var"))?;
        let playlist_path = root.join("user-data/playlist.json");
        let mut playlist = Playlist::load(&playlist_path)?;
        let mut repaired_titles = false;
        for item in &mut playlist.items {
            let previous = item
                .source
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or(&item.source);
            if item.title == previous {
                let decoded = crate::model::media_title(&item.source);
                if decoded != item.title {
                    item.title = decoded;
                    repaired_titles = true;
                }
            }
        }
        if repaired_titles {
            atomic_json(&playlist_path, &playlist)?;
        }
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
            mobile_progress: Mutex::new(None),
            native_status: Mutex::new(None),
            danmaku_generation: Arc::new(AtomicU64::new(0)),
        })
    }
    fn persist(&self, s: &State) -> Result<()> {
        atomic_json(&self.root.join("user-data/playlist.json"), &s.playlist)?;
        atomic_json(
            &self.root.join("var/local-mpv-queue.json"),
            &json!({
                "current_id": s.playlist.current_id,
                "items": s.playlist.items.iter().map(|i| json!({"id":i.id,"title":i.title})).collect::<Vec<_>>()
            }),
        )
    }
    pub fn add(&self, sources: Vec<String>, titles: Vec<Option<String>>) -> Result<Vec<Item>> {
        let _guard = self.control.lock().unwrap();
        let mut s = self.state.lock().unwrap();
        let mut added = Vec::new();
        for (n, source) in sources.into_iter().enumerate() {
            if let Some(item) = s.playlist.items.iter().find(|i| i.source == source.trim()) {
                let mut item = item.clone();
                if item.title
                    == item
                        .source
                        .rsplit(['/', '\\'])
                        .next()
                        .unwrap_or(&item.source)
                {
                    item.title = crate::model::media_title(&item.source);
                    if let Some(existing) = s.playlist.items.iter_mut().find(|v| v.id == item.id) {
                        existing.title = item.title.clone();
                    }
                    self.persist(&s)?;
                }
                added.push(item);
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
    pub fn add_catalog(&self, rows: &[Value]) -> Result<()> {
        let mut metadata = Vec::new();
        for row in rows {
            if let Some(url) = row["url"].as_str() {
                metadata.push((
                    url.to_string(),
                    row["title"].as_str().map(String::from),
                    row["online_work"].clone(),
                ));
            }
        }
        self.add(
            metadata.iter().map(|m| m.0.clone()).collect(),
            metadata.iter().map(|m| m.1.clone()).collect(),
        )?;
        let _guard = self.control.lock().unwrap();
        let mut state = self.state.lock().unwrap();
        for (url, _, work) in metadata {
            if work.is_object()
                && let Some(item) = state.playlist.items.iter_mut().find(|i| i.source == url)
            {
                item.online_work = Some(work);
            }
        }
        self.persist(&state)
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
        let generation = self.danmaku_generation.fetch_add(1, Ordering::Relaxed) + 1;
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
        let result = (|| -> Result<(Media, Option<Playback>)> {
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
            if settings.output == "mpv" {
                let mut running = self.running.lock().unwrap();
                if let Some(process) = running.as_mut()
                    && process.local_control.is_some()
                    && process.player.try_wait()?.is_none()
                {
                    pipeline::reload_local(
                        &self.root, &item, &settings, &media, &session, start, process,
                    )?;
                    return Ok((media, None));
                }
            }
            if let Some(mut old) = self.running.lock().unwrap().take() {
                old.stop();
            }
            let process = pipeline::start(&self.root, &item, &settings, &media, &session, start)?;
            Ok((media, Some(process)))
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
                let directory = if let Some(process) = process {
                    let directory = process.directory.clone();
                    *self.running.lock().unwrap() = Some(process);
                    directory
                } else {
                    self.root.join("var/mobile-ts").join(&session)
                };
                drop(s);
                let root = self.root.clone();
                let session_copy = session.clone();
                let active = self.danmaku_generation.clone();
                std::thread::spawn(move || {
                    crate::danmaku::prepare_with_retry(
                        &root,
                        &item,
                        &directory,
                        &session_copy,
                        &settings,
                        || active.load(Ordering::Relaxed) == generation,
                    );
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
        self.stop_locked()
    }
    pub fn mobile_stop(&self, session: &str, playback: u64) -> Result<()> {
        let _guard = self.control.lock().unwrap();
        {
            let s = self.state.lock().unwrap();
            if s.phase == "stopped" && s.session.is_none() { return Ok(()); }
            if s.active_output != "mobile" || s.session.as_deref() != Some(session)
                || s.playlist.play_generation != playback {
                bail!("Playback session changed; stale stop ignored");
            }
        }
        self.stop_locked()
    }
    fn stop_locked(&self) -> Result<()> {
        self.danmaku_generation.fetch_add(1, Ordering::Relaxed);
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
            if !mobile
                && let Some(v) = self.local_status(id)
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
        if mobile {
            // The encoder clock may run ahead of a paused or buffered phone.
            // Never expose that production position as the viewer's playback position.
            position = s.start;
            if let Some(v) = self.mobile_progress.lock().unwrap().as_ref()
                && Some(v.session.as_str()) == s.session.as_deref()
                && v.generation == s.playlist.play_generation
            {
                position = v.position;
                paused = v.paused;
            } else {
                paused = false;
            }
        }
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
        json!({"items":s.playlist.items,"current_id":s.playlist.current_id,"current":s.playlist.current(),"settings":s.playlist.settings,"streaming":active,"session_id":s.session,"playback_id":s.playlist.play_generation,"active_output":s.active_output,"start":s.start,"duration":s.duration,"position":position,"paused":paused,"last_error":s.error,"phase":phase,"mobile_url":media,"mobile_tracks":tracks,"danmaku_settings":crate::danmaku::settings(&self.root)})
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
            "position",
            "paused",
        ] {
            out.insert(key.into(), s[key].clone());
        }
        let state = self.state.lock().unwrap();
        let index = state
            .playlist
            .items
            .iter()
            .position(|i| Some(&i.id) == state.playlist.current_id.as_ref());
        out.insert(
            "queue".into(),
            json!({
                "can_previous": index.is_some_and(|i| i > 0),
                "can_next": index.is_some_and(|i| i + 1 < state.playlist.items.len())
            }),
        );
        json!({"protocol":1,"playback":out})
    }
    pub fn mobile_progress(&self, body: Value) -> Result<()> {
        let position = body["position"]
            .as_f64()
            .filter(|p| p.is_finite() && *p >= 0.)
            .context("Invalid playback position")?;
        let paused = body["paused"].as_bool().context("Missing paused state")?;
        let s = self.state.lock().unwrap();
        if s.active_output != "mobile"
            || s.session.is_none()
            || body["session_id"].as_str() != s.session.as_deref()
            || body["playback_id"].as_u64() != Some(s.playlist.play_generation)
        {
            bail!("Playback session changed; discard stale progress");
        }
        let position = s.duration.map_or(position, |d| position.min(d));
        let sample = MobileProgress {
            session: s.session.clone().unwrap(),
            generation: s.playlist.play_generation,
            position,
            paused,
        };
        let mut previous = self.mobile_progress.lock().unwrap();
        if previous.as_ref() == Some(&sample) {
            return Ok(());
        }
        #[cfg(windows)]
        if s.playlist.settings.mobile_audio_output == "server"
            && let Some(playback) = self.running.lock().unwrap().as_mut()
            && playback.session == sample.session
        {
            if playback
                .mobile_audio
                .as_mut()
                .is_some_and(|audio| audio.try_wait().ok().flatten().is_some())
            {
                playback.mobile_audio = None;
                playback.mobile_audio_playing = false;
            }
            if playback.mobile_audio.is_none()
                && s.media.as_ref().is_some_and(|media| {
                    mobile_audio_should_start(
                        true,
                        media.has_audio || media.audio.is_some(),
                        previous.as_ref(),
                        &sample,
                    )
                })
            {
                if let (Some(item), Some(media)) = (s.playlist.current(), s.media.as_ref()) {
                    match pipeline::start_mobile_audio(
                        &self.root,
                        media,
                        &sample.session,
                        sample.position,
                        &playback.directory,
                    ) {
                        Ok(audio) => playback.mobile_audio = Some(audio),
                        Err(error) => {
                            let _ = fs::write(
                                playback.directory.join("server-audio-error.log"),
                                format!("{}: {error}", item.title),
                            );
                        }
                    }
                }
            }
            if playback.mobile_audio.is_some() {
                if mobile_audio_should_start(true, true, previous.as_ref(), &sample) {
                    playback.mobile_audio_playing = true;
                }
                if playback.mobile_audio_playing
                    && let Err(error) = crate::pc_danmaku::sync_mobile_audio(
                        &sample.session,
                        sample.position,
                        sample.paused,
                    )
                {
                    let _ = fs::write(
                        playback.directory.join("server-audio-sync-error.log"),
                        error.to_string(),
                    );
                }
            }
        }
        let moved = previous.as_ref().is_none_or(|p| {
            p.session != sample.session
                || p.generation != sample.generation
                || p.position != position
        });
        if moved && let Some(item) = s.playlist.current() {
            atomic_json(
                &crate::model::progress_path(&self.root, &item.id),
                &json!({
                    "position":position,"session_id":s.session,"title":item.title,
                    "official_url":item.source,"online_work":item.online_work,"completed":false
                }),
            )?;
        }
        *previous = Some(sample);
        Ok(())
    }
    fn local_status(&self, session: &str) -> Option<Value> {
        let path = self.root.join(format!("var/mpv-{session}.json"));
        let metadata = fs::metadata(&path).ok()?;
        let modified = metadata.modified().ok()?;
        let length = metadata.len();
        let mut cache = self.native_status.lock().unwrap();
        if cache
            .as_ref()
            .is_none_or(|v| v.path != path || v.modified != modified || v.length != length)
        {
            *cache = Some(NativeStatus {
                value: read_json(&path)?,
                path,
                modified,
                length,
            });
        }
        cache.as_ref().map(|v| v.value.clone())
    }
    pub fn rife_queue_step(&self, offset: i64, session: &str, playback: u64) -> Result<()> {
        if !matches!(offset, -1 | 1) {
            bail!("Invalid queue direction");
        }
        let id = {
            let s = self.state.lock().unwrap();
            if s.active_output != "mobile"
                || s.session.as_deref() != Some(session)
                || s.playlist.play_generation != playback
            {
                bail!("Playback session changed; refresh before changing episode");
            }
            let index = s
                .playlist
                .items
                .iter()
                .position(|i| Some(&i.id) == s.playlist.current_id.as_ref())
                .context("No current episode")?;
            let target = index as i64 + offset;
            s.playlist
                .items
                .get(usize::try_from(target).unwrap_or(usize::MAX))
                .context("No previous or next episode")?
                .id
                .clone()
        };
        self.play(Some(id), 0, None)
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
                let request_path = c.root.join("var/local-mpv-request.json");
                if let Some(request) = read_json(&request_path) {
                    let state = c.state.lock().unwrap();
                    let owned = state.active_output == "mpv"
                        && request["session"].as_str() == state.session.as_deref();
                    let id = request["id"].as_str().map(String::from);
                    drop(state);
                    let _ = fs::remove_file(&request_path);
                    if owned && let Some(id) = id {
                        let controller = c.clone();
                        std::thread::spawn(move || {
                            let _ = controller.play(Some(id), 0, None);
                        });
                    }
                }
                let ended = {
                    let mut guard = c.running.lock().unwrap();
                    guard.as_mut().and_then(|p| {
                        p.exit()
                            .ok()
                            .flatten()
                            .map(|success| (success, p.local_control.is_some(), p.session.clone()))
                    })
                };
                // Progress has one writer per output: MPV Lua locally, APP samples remotely.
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
                                    && pipeline::subtitle_valid(&c.root, &temp)
                                    && fs::rename(&temp, &target).is_ok()
                                {
                                    let _ = fs::copy(&target, &cache);
                                    let _ = fs::remove_file(p.directory.join("subtitle-job.json"));
                                }
                            }
                        }
                    }
                }
                if let Some((success, local_mpv, id)) = ended {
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
                    if should_auto_advance(success, local_mpv) {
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

#[cfg(test)]
mod exit_policy_tests {
    use super::should_auto_advance;

    #[test]
    fn closing_local_mpv_does_not_open_the_next_episode() {
        assert!(!should_auto_advance(true, true));
        assert!(should_auto_advance(true, false));
        assert!(!should_auto_advance(false, false));
    }
}

#[cfg(test)]
mod progress_tests {
    use super::*;
    #[test]
    fn server_audio_pause_follows_app_and_seek_sessions() {
        let current = MobileProgress {
            session: "a".into(),
            generation: 1,
            position: 10.,
            paused: false,
        };
        let paused = MobileProgress {
            paused: true,
            ..current.clone()
        };
        assert!(!mobile_audio_should_start(true, true, None, &current));
        assert!(!mobile_audio_should_start(
            true,
            true,
            Some(&current),
            &paused
        ));
        assert!(mobile_audio_should_start(
            true,
            true,
            Some(&paused),
            &current
        ));
        assert!(!mobile_audio_should_start(
            false,
            true,
            Some(&paused),
            &current
        ));
        assert!(!mobile_audio_should_start(
            true,
            false,
            Some(&paused),
            &current
        ));
        let after_seek = MobileProgress {
            session: "b".into(),
            generation: 2,
            ..paused.clone()
        };
        assert!(!mobile_audio_should_start(
            true,
            true,
            Some(&paused),
            &after_seek
        ));
        let after_seek_playing = MobileProgress {
            paused: false,
            ..after_seek
        };
        assert!(!mobile_audio_should_start(
            true,
            true,
            Some(&paused),
            &after_seek_playing
        ));
        assert!(mobile_audio_should_start(
            true,
            true,
            Some(&MobileProgress {
                position: 20.,
                ..after_seek_playing.clone()
            }),
            &MobileProgress {
                position: 20.5,
                ..after_seek_playing
            }
        ));
        assert!(!mobile_audio_drift_needs_correction(10.2, 10.0));
        assert!(mobile_audio_drift_needs_correction(10.3, 10.0));
        assert_eq!(mobile_audio_sync_speed(0.02), 1.0);
        assert_eq!(mobile_audio_sync_speed(0.2), 1.03);
        assert_eq!(mobile_audio_sync_speed(-0.2), 0.97);
        assert_eq!(mobile_audio_sync_speed(f64::NAN), 1.0);
    }
    #[test]
    fn opening_playlist_repairs_only_derived_encoded_titles() {
        let root = std::env::temp_dir().join(format!("rife-title-repair-{}", uuid::Uuid::new_v4()));
        let path = root.join("user-data/playlist.json");
        let source = "http://media.test/downloads/%E5%85%A8%E9%87%91%E5%B1%9E%E7%8B%82%E6%BD%AE%20-%20S01E01.mkv";
        let legacy_title = source.rsplit('/').next().unwrap();
        crate::model::atomic_json(
            &path,
            &json!({"items":[
            {"id":"legacy","source":source,"title":legacy_title,"kind":"url"},
            {"id":"manual","source":source,"title":"My custom name","kind":"url"}
        ],"settings":Settings::default()}),
        )
        .unwrap();
        let controller = Controller::open(root.clone()).unwrap();
        let state = controller.state.lock().unwrap();
        assert_eq!(state.playlist.items[0].title, "全金属狂潮 - S01E01.mkv");
        assert_eq!(state.playlist.items[1].title, "My custom name");
        drop(state);
        let persisted: Playlist = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert_eq!(persisted.items[0].title, "全金属狂潮 - S01E01.mkv");
        let _ = fs::remove_dir_all(root);
    }
    #[test]
    fn unchanged_phone_progress_writes_once() {
        let root = std::env::temp_dir().join(format!("rife-progress-opt-{}", uuid::Uuid::new_v4()));
        let c = Controller::open(root.clone()).unwrap();
        let item = c
            .add(
                vec!["http://example.test/episode.mkv".into()],
                vec![Some("进度测试".into())],
            )
            .unwrap()
            .remove(0);
        {
            let mut s = c.state.lock().unwrap();
            s.session = Some("a".repeat(32));
            s.playlist.play_generation = 1;
            s.active_output = "mobile".into();
            s.duration = Some(900.);
        }
        let path = crate::model::progress_path(&root, &item.id);
        let mut versions = std::collections::HashSet::new();
        for _ in 0..10 {
            c.mobile_progress(
                json!({"session_id":"a".repeat(32),"playback_id":1,"position":115.,"paused":true}),
            )
            .unwrap();
            versions.insert(fs::metadata(&path).unwrap().modified().unwrap());
            std::thread::sleep(Duration::from_millis(5));
        }
        println!(
            "PROGRESS_WRITES repeated_paused_samples=10 history_versions={}",
            versions.len()
        );
        let first = *versions.iter().next().unwrap();
        let no_redundant_writes = versions.len() == 1;
        c.mobile_progress(
            json!({"session_id":"a".repeat(32),"playback_id":1,"position":115.,"paused":false}),
        )
        .unwrap();
        let pause_only_no_write = fs::metadata(&path).unwrap().modified().unwrap() == first;
        c.mobile_progress(
            json!({"session_id":"a".repeat(32),"playback_id":1,"position":116.,"paused":false}),
        )
        .unwrap();
        assert_eq!(c.snapshot()["position"], 116.);
        assert_eq!(read_json(&path).unwrap()["position"], 116.);
        let metadata = read_json(&path).unwrap();
        fs::remove_dir_all(root).unwrap();
        assert!(
            no_redundant_writes,
            "identical progress must not rewrite history"
        );
        assert!(pause_only_no_write);
        assert_eq!(metadata["title"], "进度测试");
    }
    #[test]
    fn local_status_cache_refreshes_and_mobile_ignores_encoder_clock() {
        let root = std::env::temp_dir().join(format!("rife-status-cache-{}", uuid::Uuid::new_v4()));
        let c = Controller::open(root.clone()).unwrap();
        let id = "b".repeat(32);
        {
            let mut s = c.state.lock().unwrap();
            s.session = Some(id.clone());
            s.active_output = "mpv".into();
            s.start = 2.;
        }
        let path = root.join(format!("var/mpv-{id}.json"));
        atomic_json(
            &path,
            &json!({"session_id":id,"position":12.,"paused":true}),
        )
        .unwrap();
        for _ in 0..10 {
            assert_eq!(c.snapshot()["position"], 12.);
        }
        assert!(c.native_status.lock().unwrap().is_some());
        std::thread::sleep(Duration::from_millis(5));
        atomic_json(
            &path,
            &json!({"session_id":id,"position":123.,"paused":false}),
        )
        .unwrap();
        assert_eq!(c.snapshot()["position"], 123.);
        {
            c.state.lock().unwrap().active_output = "mobile".into();
        }
        assert_eq!(c.snapshot()["position"], 2.);
        fs::remove_dir_all(root).unwrap();
    }
}
