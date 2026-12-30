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
    preload: Mutex<NextPreload>,
}
impl Drop for Controller {
    fn drop(&mut self) {
        self.danmaku_generation.fetch_add(1, Ordering::Relaxed);
        if let Some(job) = self.preload.get_mut().unwrap().job.take() {
            if let Some(ticket) = job.ticket {
                ticket.cancel();
            }
        }
    }
}
#[derive(Default)]
struct NextPreload {
    revision: u64,
    job: Option<PreloadJob>,
    active: Option<crate::sources::Preloaded>,
    relay: Option<crate::track_window::Lease>,
    mkv: Option<crate::track_window::MkvRelay>,
    cues: Option<pipeline::NextCues>,
    hits: u64,
}
struct PreloadJob {
    revision: u64,
    owner: String,
    item: Item,
    ticket: Option<crate::sources::PreloadTicket>,
    ready: Option<PreparedNext>,
    loading: bool,
    waiter: Option<std::sync::mpsc::Sender<()>>,
    retry_at: std::time::Instant,
    error: Option<String>,
}
struct PreparedNext {
    media: Media,
    // Bilibili has signed direct tracks, not a source-helper lease.
    plan: Option<crate::sources::Preloaded>,
    window: Option<crate::track_window::Window>,
    expires: std::time::Instant,
}
fn bili_episode(source: &str) -> bool {
    source.strip_prefix("https://www.bilibili.com/bangumi/play/ep")
        .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
}

fn track_ttl(video: &str, audio: Option<&str>, now: u64) -> Duration {
    // Both tracks must still be usable. Leave a margin for MPV opening and seeking.
    let seconds = std::iter::once(video).chain(audio).map(|track| {
        url::Url::parse(track).ok()
            .and_then(|u| u.query_pairs().find(|(k, _)| k == "deadline")
                .and_then(|(_, v)| v.parse::<u64>().ok()))
            .map_or(120, |deadline| deadline.saturating_sub(now.saturating_add(90)))
    }).min().unwrap_or(0);
    Duration::from_secs(seconds.min(3600))
}

fn progress_completed(progress: &Value) -> bool {
    progress["completed"] == true || progress["duration"].as_f64()
        .filter(|d| d.is_finite() && *d > 0.)
        .is_some_and(|d| progress["position"].as_f64().is_some_and(|p| p.is_finite() && p >= d))
}
fn preload_due(position: f64, duration: f64, paused: bool, buffering: bool) -> bool {
    position.is_finite()
        && duration.is_finite()
        && duration > 0.
        && position >= 2.
        && position < duration
        && !paused
        && !buffering
        && (position >= duration / 2. || duration - position <= 45.)
}
impl NextPreload {
    fn clear_job(&mut self) {
        self.revision += 1;
        if let Some(job) = self.job.take() {
            if let Some(ticket) = job.ticket {
                ticket.cancel();
            }
        }
    }
    fn take(&mut self, item: &Item) -> Option<PreparedNext> {
        let ready = self
            .job
            .as_mut()
            .filter(|job| job.item.id == item.id && job.item.source == item.source)
            .and_then(|job| job.ready.take())
            .filter(|ready| std::time::Instant::now() < ready.expires);
        self.clear_job();
        if ready.is_some() {
            self.hits += 1;
        }
        ready
    }
    fn status(&self) -> Value {
        match &self.job {
            Some(job) => {
                let ready = job.ready.as_ref().filter(|r| std::time::Instant::now() < r.expires);
                let window = ready.and_then(|r| r.window.as_ref());
                let bytes = window.map_or_else(
                    || ready.and_then(|r| r.plan.as_ref()).map_or(0, |p| p.prefetched_bytes),
                    |w| w.bytes(),
                );
                json!({"item_id":job.item.id,"title":job.item.title,
                    "phase":if job.loading {"loading"} else if ready.is_some() {"ready"} else if job.error.is_some() {"failed"} else {"waiting"},
                    "prefetched_bytes":bytes,"buffer_start":window.map(|w|w.start),"reused":self.hits})
            }
            None => json!({"phase":"idle","reused":self.hits}),
        }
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
            preload: Mutex::new(NextPreload::default()),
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
        let (settings, output_changed) = {
            let mut s = self.state.lock().unwrap();
            let previous = s.playlist.settings.clone();
            s.playlist.settings = s.playlist.settings.patch(patch)?;
            self.persist(&s)?;
            if previous.skip_intro != s.playlist.settings.skip_intro
                || previous.intro != s.playlist.settings.intro
                || previous.output != s.playlist.settings.output
            {
                let mut preload = self.preload.lock().unwrap();
                if preload.job.as_ref().is_some_and(|j| bili_episode(&j.item.source)) {
                    preload.clear_job();
                }
            }
            (
                s.playlist.settings.clone(),
                previous.output != s.playlist.settings.output,
            )
        };
        if output_changed {
            let handoff = {
                let s = self.state.lock().unwrap();
                if s.session.is_some()
                    && s.active_output != settings.output
                    && matches!(s.phase.as_str(), "ready" | "preparing" | "finished")
                {
                    s.playlist
                        .current()
                        .cloned()
                        .zip(s.media.clone())
                        .map(|(item, media)| (item, media, s.active_output == "mpv"))
                } else {
                    None
                }
            };
            if let Some((item, media, was_local)) = handoff {
                // An already closed local player must stay idle. A finished mobile
                // encoder may still have buffered media playing on the phone.
                let local_alive = {
                    let mut running = self.running.lock().unwrap();
                    match running.as_mut() {
                        Some(p) if p.local_control.is_some() => p.player.try_wait()?.is_none(),
                        _ => !was_local,
                    }
                };
                if local_alive {
                    let position = self.snapshot()["position"].as_f64().unwrap_or(0.);
                    self.start_locked(item, settings.clone(), position, Some(media))?;
                }
            }
        }
        Ok(settings)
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
    // Build the entire series in source order, so both APP and MPV use the same next/previous queue.
    fn queue_catalog_locked(&self, rows: &[Value], index: usize) -> Result<Item> {
        if index >= rows.len() {
            bail!("所选分集不存在");
        }
        let mut state = self.state.lock().unwrap();
        let mut items = Vec::with_capacity(rows.len());
        let mut seen = std::collections::HashSet::new();
        let mut selected = None;
        for (position, row) in rows.iter().enumerate() {
            let source = row["url"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .context("分集缺少播放地址")?
                .trim();
            let existing = items
                .iter()
                .find(|i: &&Item| i.source == source)
                .or_else(|| state.playlist.items.iter().find(|i| i.source == source));
            let mut item = match existing {
                Some(item) => item.clone(),
                None => Item::new(source.into(), row["title"].as_str().map(str::to_owned))?,
            };
            if let Some(title) = row["title"].as_str().filter(|s| !s.trim().is_empty()) {
                item.title = title.into();
            }
            if row["online_work"].is_object() {
                item.online_work = Some(row["online_work"].clone());
            }
            if position == index {
                selected = Some(item.clone());
            }
            if seen.insert(source.to_owned()) {
                items.push(item);
            }
        }
        let selected = selected.context("所选分集不存在")?;
        let previous_items = std::mem::replace(&mut state.playlist.items, items);
        let previous_current = state.playlist.current_id.replace(selected.id.clone());
        if let Err(error) = self.persist(&state) {
            state.playlist.items = previous_items;
            state.playlist.current_id = previous_current;
            return Err(error);
        }
        let mut preload = self.preload.lock().unwrap();
        if preload
            .job
            .as_ref()
            .is_some_and(|job| job.item.id != selected.id || job.item.source != selected.source)
        {
            preload.clear_job();
        }
        Ok(selected)
    }
    pub fn play_catalog(&self, rows: &[Value], index: usize) -> Result<()> {
        let _guard = self.control.lock().unwrap();
        let item = self.queue_catalog_locked(rows, index)?;
        self.play_item_locked(item, None)
    }
    pub fn play(&self, id: Option<String>, offset: i64, start: Option<f64>) -> Result<()> {
        let _guard = self.control.lock().unwrap();
        let item = {
            let s = self.state.lock().unwrap();
            let selected = id.as_ref().or(s.playlist.current_id.as_ref());
            let index = s.playlist.items.iter()
                .position(|i| Some(&i.id) == selected)
                .context("Selected media no longer exists")?;
            s.playlist
                .items
                .get((index as i64 + offset).max(0) as usize)
                .context("No next episode")?
                .clone()
        };
        // Repeated play for the live selection is idempotent. Explicit seek and
        // output handoff use their own paths and must still be applied.
        if start.is_none() && offset == 0 {
            let same = {
                let s = self.state.lock().unwrap();
                s.playlist.current_id.as_deref() == Some(item.id.as_str())
                    && s.active_output == s.playlist.settings.output
                    && matches!(s.phase.as_str(), "ready" | "preparing")
                    && !read_json(&crate::model::progress_path(&self.root, &item.id))
                        .is_some_and(|v| progress_completed(&v))
            };
            if same {
                let mut running = self.running.lock().unwrap();
                if let Some(p) = running.as_mut()
                    && p.player.try_wait()?.is_none()
                {
                    return Ok(());
                }
            }
        }
        self.play_item_locked(item, start)
    }
    fn play_item_locked(&self, item: Item, start: Option<f64>) -> Result<()> {
        let settings = self.state.lock().unwrap().playlist.settings.clone();
        let start = self.item_start(&item, &settings, start);
        self.start_locked(item, settings, start, None)
    }
    fn item_start(&self, item: &Item, settings: &Settings, start: Option<f64>) -> f64 {
        let saved = read_json(&crate::model::progress_path(&self.root, &item.id))
            .filter(|v| !progress_completed(v))
            .and_then(|v| v["position"].as_f64())
            .filter(|p| p.is_finite() && *p >= 0.)
            .unwrap_or(0.);
        start
            .unwrap_or(saved.max(item.requested_start))
            .max(if settings.skip_intro && item.allows_intro_outro_skip() {
                settings.intro
            } else {
                0.
            })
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
    fn resolve_item(&self, item: &Item) -> Result<Media> {
        self.resolve_for_output(item, false, &mut None)
    }
    fn resolve_for_output(&self, item: &Item, mobile: bool, mkv: &mut Option<crate::track_window::MkvRelay>) -> Result<Media> {
        let resolved = crate::online::resolve(&self.root, &item.source)?;
        let mut headers = resolved.headers;
        headers.extend(item.headers.clone());
        if mobile && headers.is_empty() && item.http_proxy.is_none() && item.audio_input.is_none()
            && resolved.audio.is_none()
            && let Some(relay) = crate::track_window::MkvRelay::open(&resolved.video)
            && let Ok(mut media) = pipeline::probe(&self.root, relay.local.clone(), None, vec![], None)
        {
            media.video = resolved.video;
            *mkv = Some(relay);
            return Ok(media);
        }
        pipeline::probe(
            &self.root,
            resolved.video,
            item.audio_input.clone().or(resolved.audio),
            headers,
            item.http_proxy.clone(),
        )
    }
    fn poll_next_cues(&self, snapshot: &Value) {
        let position = snapshot["position"].as_f64().unwrap_or_default();
        let duration = snapshot["duration"].as_f64().unwrap_or_default();
        let blocked = snapshot["phase"] != "ready" || snapshot["paused"] == true;
        let candidate = {
            let state = self.state.lock().unwrap();
            state.playlist.items.iter()
                .position(|i| Some(&i.id) == state.playlist.current_id.as_ref())
                .and_then(|i| state.playlist.items.get(i + 1))
                .filter(|item| state.active_output == "mobile" && item.headers.is_empty()
                    && item.http_proxy.is_none() && item.audio_input.is_none())
                .map(|item| (item.clone(), state.playlist.settings.clone()))
        };
        let mut pre = self.preload.lock().unwrap();
        let Some((next, settings)) = candidate else {
            pre.cues = None;
            return;
        };
        if let Some(job) = pre.cues.as_mut() {
            if job.source == next.source {
                job.poll(&self.root, blocked);
                return;
            }
            pre.cues = None;
        }
        drop(pre);
        if !preload_due(position, duration, blocked, false)
            || position < snapshot["start"].as_f64().unwrap_or(0.) + 5.0
            || !url::Url::parse(&next.source).is_ok_and(|u| {
                matches!(u.scheme(), "http" | "https") && u.path().to_ascii_lowercase().ends_with(".mkv")
            })
        {
            return;
        }
        let start = self.item_start(&next, &settings, None);
        let job = pipeline::NextCues::launch(&self.root, &next.source, start);
        self.preload.lock().unwrap().cues = Some(job);
    }
    fn poll_next_preload(self: &Arc<Self>) {
        let snapshot = self.snapshot();
        self.poll_next_cues(&snapshot);
        let (owner, item, blocked, bili) = {
            let state = self.state.lock().unwrap();
            let candidate = state
                .playlist
                .items
                .iter()
                .position(|item| Some(&item.id) == state.playlist.current_id.as_ref())
                .and_then(|index| state.playlist.items.get(index + 1))
                .filter(|item| crate::sources::provider(&item.source).is_some()
                    || (state.active_output == "mpv" && bili_episode(&item.source)
                        && state.playlist.current().is_some_and(|i| bili_episode(&i.source))))
                .cloned();
            let owner = state.session.clone();
            let mut blocked = snapshot["paused"] == true || snapshot["phase"] != "ready";
            if state.active_output == "mpv" {
                blocked |= self
                    .local_playback_status(&state)
                    .is_none_or(|v| v["buffering"] == true || v["seeking"] == true);
            }
            let bili = candidate.as_ref().is_some_and(|i| bili_episode(&i.source));
            (owner, candidate, blocked, bili)
        };
        let mut preload = self.preload.lock().unwrap();
        let Some((owner, item)) = owner.zip(item) else {
            preload.clear_job();
            return;
        };
        if preload.job.as_ref().is_some_and(|job| {
            job.owner != owner || job.item.id != item.id || job.item.source != item.source
        }) {
            preload.clear_job();
        }
        if !bili && blocked && preload.job.as_ref().is_some_and(|job| job.loading) {
            preload.clear_job();
        }
        let position = snapshot["position"].as_f64().unwrap_or(0.);
        let duration = snapshot["duration"].as_f64().unwrap_or(0.);
        if bili {
            // Start only after playback has actually advanced, even with skip-intro.
            if blocked || position < snapshot["start"].as_f64().unwrap_or(0.) + 1.0
                || position >= duration { return; }
        } else if !preload_due(position, duration, blocked, false) {
            return;
        }
        if let Some(job) = preload.job.as_ref() {
            if job.loading
                || job
                    .ready
                    .as_ref()
                    .is_some_and(|r| std::time::Instant::now() < r.expires)
                || std::time::Instant::now() < job.retry_at
            {
                return;
            }
        }
        preload.clear_job();
        let revision = preload.revision;
        preload.job = Some(PreloadJob {
            revision,
            owner: owner.clone(),
            item: item.clone(),
            ticket: None,
            ready: None,
            loading: true,
            waiter: None,
            retry_at: std::time::Instant::now(),
            error: None,
        });
        drop(preload);
        let weak = Arc::downgrade(self);
        let root = self.root.clone();
        std::thread::spawn(move || {
            // Like upstream, debounce near the trigger point before occupying a network lane.
            std::thread::sleep(Duration::from_millis(600));
            let valid = || {
                weak.upgrade().is_some_and(|c| {
                    c.preload
                        .lock()
                        .unwrap()
                        .job
                        .as_ref()
                        .is_some_and(|j| j.revision == revision)
                })
            };
            if !valid() {
                return;
            }
            let result = (|| -> Result<PreparedNext> {
                if bili {
                    let media = weak.upgrade().context("播放器已关闭")?.resolve_item(&item)?;
                    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH)?.as_secs();
                    let ttl = track_ttl(&media.video, media.audio.as_deref(), now);
                    if ttl.is_zero() { bail!("下一集音视频地址即将过期"); }
                    return Ok(PreparedNext {
                        media, plan: None, window: None, expires: std::time::Instant::now() + ttl,
                    });
                }
                let ticket = crate::sources::PreloadTicket::new(&root)?;
                if let Some(c) = weak.upgrade() {
                    let mut state = c.preload.lock().unwrap();
                    let job = state
                        .job
                        .as_mut()
                        .filter(|j| j.revision == revision)
                        .context("预加载任务已取消")?;
                    job.ticket = Some(ticket.clone());
                } else {
                    bail!("播放器已关闭");
                }
                let plan = ticket.fetch(&item.source)?;
                if !valid() {
                    bail!("预加载任务已取消");
                }
                let media = pipeline::probe(
                    &root,
                    plan.video.clone(),
                    item.audio_input.clone(),
                    item.headers.clone(),
                    item.http_proxy.clone(),
                )?;
                if !valid() {
                    bail!("预加载任务已取消");
                }
                Ok(PreparedNext { media, window: None, expires: plan.expires, plan: Some(plan) })
            })();
            // Publish direct URLs first. Switching during prefetch never has to
            // wait for the media bytes, and invalidates the background worker.
            let mut warm = None;
            if let Some(c) = weak.upgrade() {
                let state = c.state.lock().unwrap();
                let owns = state.session.as_deref() == Some(&owner)
                    && state
                        .playlist
                        .items
                        .iter()
                        .position(|i| Some(&i.id) == state.playlist.current_id.as_ref())
                        .and_then(|index| state.playlist.items.get(index + 1))
                        .is_some_and(|next| next.id == item.id && next.source == item.source);
                let mut preload = c.preload.lock().unwrap();
                if owns && let Some(job) = preload.job.as_mut().filter(|j| j.revision == revision) {
                    job.loading = false;
                    if let Some(waiter) = job.waiter.take() {
                        let _ = waiter.send(());
                    }
                    job.ticket = None;
                    match result {
                        Ok(ready) => {
                            if bili {
                                warm = Some((ready.media.clone(), state.playlist.settings.clone()));
                            }
                            job.ready = Some(ready);
                            job.error = None;
                        }
                        Err(error) => {
                            job.error = Some(if bili { "下一集解析失败".into() } else { format!("{error:#}") });
                            job.retry_at = std::time::Instant::now() + Duration::from_secs(if bili { 300 } else { 30 });
                        }
                    }
                }
            }
            if let Some((media, settings)) = warm {
                let Some(c) = weak.upgrade() else { return };
                let start = c.item_start(&item, &settings, None);
                drop(c);
                if let Some(window) = crate::track_window::Window::prepare(&media, start, valid)
                    && let Some(c) = weak.upgrade()
                {
                    let mut p = c.preload.lock().unwrap();
                    if let Some(ready) = p.job.as_mut().filter(|j| j.revision == revision)
                        .and_then(|j| j.ready.as_mut())
                    {
                        ready.window = Some(window);
                    }
                }
            }
        });
    }
    #[track_caller]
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
        // Keep the trigger site with each new session for real playback diagnosis.
        let caller = std::panic::Location::caller();
        let trace = json!({"at":std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis(),"item":item.id,"start":start,"caller":format!("{}:{}",caller.file(),caller.line())});
        use std::io::Write as _;
        if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(self.root.join("var/playback-starts.jsonl")) {
            let _ = writeln!(f,"{trace}");
        }
        let keep_active = cached.is_some();
        let cues = if keep_active {
            self.preload.lock().unwrap().cues = None;
            None
        } else {
            self.preload.lock().unwrap().cues.take().filter(|c| settings.output == "mobile" && c.source == item.source && c.start == start)
        };
        let mut prepared = if keep_active {
            None
        } else {
            // If Next was pressed during the lookup, join it without holding
            // state/preload locks. Bound the wait before the normal fallback.
            let pending = self.preload.lock().unwrap().job.as_mut()
                .filter(|j| j.loading && j.item.id == item.id && j.item.source == item.source
                    && bili_episode(&item.source))
                .map(|j| {
                    let (tx, rx) = std::sync::mpsc::channel();
                    j.waiter = Some(tx);
                    rx
                });
            if let Some(rx) = pending {
                let _ = rx.recv_timeout(Duration::from_secs(4));
            }
            self.preload.lock().unwrap().take(&item)
        };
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
        let mut relay = None;
        let mut mkv = None;
        let result = (|| -> Result<(Media, Option<Playback>)> {
            let media = match cached {
                Some(m) => m,
                None => match prepared.as_ref() {
                    Some(ready) => ready.media.clone(),
                    None => self.resolve_for_output(&item, settings.output == "mobile", &mut mkv)?,
                },
            };
            // Store only original URLs in State for seeks and output handoff.
            let mut input = media.clone();
            if settings.output == "mobile" {
                if keep_active {
                    mkv = self.preload.lock().unwrap().mkv.take().filter(|r| r.source == media.video);
                }
                if let Some(r) = &mkv {
                    input.video = r.local.clone();
                }
            }
            if settings.output == "mpv" {
                if let Some(window) = prepared.as_mut().and_then(|r| r.window.take())
                    && window.start == start
                {
                    relay = window.activate(&mut input).ok();
                }
                let mut running = self.running.lock().unwrap();
                if let Some(process) = running.as_mut()
                    && process.local_control.is_some()
                    && process.player.try_wait()?.is_none()
                {
                    pipeline::reload_local(
                        &self.root, &item, &settings, &input, &session, start, process,
                    )?;
                    return Ok((media, None));
                }
            }
            let mut pending = None;
            if let Some(mut old) = self.running.lock().unwrap().take() {
                pending = old.subtitles.take();
                old.stop();
            }
            let mut process = pipeline::start(&self.root, &item, &settings, &input, &session, start, pending, &media)?;
            if let (Some(cues), Some(job)) = (cues, process.subtitles.as_mut()) {
                cues.seed(&self.root, job, &process.directory);
            }
            Ok((media, Some(process)))
        })();
        match result {
            Ok((media, process)) => {
                {
                    let mut p = self.preload.lock().unwrap();
                    p.relay = relay;
                    p.mkv = mkv;
                    if !keep_active {
                        p.active = prepared.take().and_then(|ready| ready.plan);
                    }
                }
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
                if prepared.take().is_some() {
                    return self.start_locked(item, settings, start, None);
                }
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
            if s.phase == "stopped" && s.session.is_none() {
                return Ok(());
            }
            if s.active_output != "mobile"
                || s.session.as_deref() != Some(session)
                || s.playlist.play_generation != playback
            {
                bail!("Playback session changed; stale stop ignored");
            }
        }
        self.stop_locked()
    }
    fn stop_locked(&self) -> Result<()> {
        {
            let mut preload = self.preload.lock().unwrap();
            preload.clear_job();
            preload.active = None;
            preload.relay = None;
            preload.mkv = None;
            preload.cues = None;
        }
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
        let start = if settings.skip_intro && item.allows_intro_outro_skip() {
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
        self.preload.lock().unwrap().clear_job();
        s.playlist.items.retain(|i| i.id != id);
        if active {
            s.playlist.current_id = s.playlist.items.first().map(|i| i.id.clone());
            s.session = None;
            s.phase = "stopped".into();
        }
        self.persist(&s)?;
        drop(s);
        if active {
            if let Some(mut p) = self.running.lock().unwrap().take() {
                p.stop();
            }
            let mut preload = self.preload.lock().unwrap();
            preload.active = None;
            preload.relay = None;
            preload.mkv = None;
            preload.cues = None;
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
    // The byte stream needs ownership/liveness only. Avoid serializing the whole
    // playlist and reading tracks/danmaku JSON for every 64 KiB of media.
    pub fn media_stream_state(&self, session: &str) -> Option<bool> {
        let s = self.state.lock().unwrap();
        if s.session.as_deref() != Some(session)
            || s.active_output != "mobile"
            || matches!(s.phase.as_str(), "failed" | "stopped")
        {
            return None;
        }
        Some(matches!(s.phase.as_str(), "ready" | "preparing"))
    }
    pub fn snapshot(&self) -> Value {
        let s = self.state.lock().unwrap();
        let mobile = s.active_output == "mobile";
        let mut phase = s.phase.clone();
        let mut position = s.start;
        let mut paused = false;
        let mut hwdec = Value::Null;
        if let Some(id) = &s.session {
            if !mobile && let Some(v) = self.local_playback_status(&s) {
                position = v["position"].as_f64().unwrap_or(position);
                paused = v["paused"].as_bool().unwrap_or(false);
                hwdec = v["hwdec"].clone();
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
            phase = if mobile { "ready" } else { "stopped" }.into();
        }
        let next_preload = self.preload.lock().unwrap().status();
        json!({"next_preload":next_preload,"items":s.playlist.items,"current_id":s.playlist.current_id,"current":s.playlist.current(),"settings":s.playlist.settings,"streaming":active,"session_id":s.session,"playback_id":s.playlist.play_generation,"active_output":s.active_output,"start":s.start,"duration":s.duration,"position":position,"paused":paused,"last_error":s.error,"phase":phase,"mobile_url":media,"mobile_tracks":tracks,"danmaku_settings":crate::danmaku::settings(&self.root),"hwdec":hwdec})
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
            "hwdec",
            "next_preload",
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
        let completed = s.duration.is_some_and(|d| d.is_finite() && d > 0. && position >= d);
        if moved && let Some(item) = s.playlist.current() {
            atomic_json(
                &crate::model::progress_path(&self.root, &item.id),
                &json!({
                    "position":if completed { 0. } else { position },"duration":s.duration,"session_id":s.session,"title":item.title,
                    "official_url":item.source,"online_work":item.online_work,"completed":completed
                }),
            )?;
        }
        *previous = Some(sample);
        Ok(())
    }
    // Lua removes its live status on shutdown. Its session-owned history remains
    // authoritative, including intentional backward seeks.
    fn local_playback_status(&self, state: &State) -> Option<Value> {
        let session = state.session.as_ref()?;
        self.local_status(session)
            .filter(|v| v["session_id"] == *session)
            .or_else(|| {
                let item = state.playlist.current()?;
                read_json(&crate::model::progress_path(&self.root, &item.id))
                    .filter(|v| v["session_id"] == *session)
            })
            .filter(|v| {
                v["position"]
                    .as_f64()
                    .is_some_and(|p| p.is_finite() && p >= 0.)
            })
    }
    fn finish_playback(&self, success: bool, local_mpv: bool, id: &str) {
        let mut s = self.state.lock().unwrap();
        if s.session.as_deref() != Some(id) {
            return;
        }
        if local_mpv {
            if let Some(v) = self.local_playback_status(&s) {
                s.start = v["position"].as_f64().unwrap_or(s.start);
            }
            let mut preload = self.preload.lock().unwrap();
            preload.clear_job();
            preload.relay = None;
            preload.mkv = None;
            preload.cues = None;
            // Release the closed player while retaining its last confirmed clock.
            s.session = None;
        }
        s.phase = if !success {
            "failed"
        } else if local_mpv {
            "stopped"
        } else {
            "finished"
        }
        .into();
        if !success {
            s.error = Some(format!(
                "播放管线异常退出，请查看 var/mobile-ts/{id}/mpv.log 和 ffmpeg.log"
            ));
        }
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
    fn play_local_request(&self, id: String, owner: String) -> Result<()> {
        // Revalidate ownership after taking the playback lock. A queued task must
        // never replace a newer episode selected while it was waiting.
        let _guard = self.control.lock().unwrap();
        let item = {
            let s = self.state.lock().unwrap();
            if s.active_output != "mpv" || s.session.as_deref() != Some(owner.as_str())
                || s.playlist.current_id.as_deref() == Some(id.as_str()) {
                return Ok(());
            }
            s.playlist.items.iter().find(|item| item.id == id).cloned()
        };
        if let Some(item) = item { self.play_item_locked(item, None)?; }
        Ok(())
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
                        let owner = request["session"].as_str().unwrap_or_default().to_owned();
                        let controller = c.clone();
                        std::thread::spawn(move || {
                            let _ = controller.play_local_request(id, owner);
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
                if ended.is_none() && let Some(p) = c.running.lock().unwrap().as_mut() {
                    p.poll_mobile(&c.root);
                }
                if let Some((success, local_mpv, id)) = ended {
                    c.finish_playback(success, local_mpv, &id);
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
                c.poll_next_preload();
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
            "subtitle_loaded",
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
            &json!({"session_id":id,"position":12.,"paused":true,"hwdec":"nvdec"}),
        )
        .unwrap();
        for _ in 0..10 {
            assert_eq!(c.snapshot()["position"], 12.);
            assert_eq!(c.snapshot()["hwdec"], "nvdec");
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
    #[test]
    fn media_stream_ownership_liveness_and_cost() {
        let root = std::env::temp_dir().join(format!("rife-stream-state-{}", uuid::Uuid::new_v4()));
        let c = Controller::open(root.clone()).unwrap();
        {
            let mut s = c.state.lock().unwrap();
            s.session = Some("owned".into());
            s.active_output = "mobile".into();
        }
        for (phase, expected) in [
            ("preparing", Some(true)),
            ("ready", Some(true)),
            ("finished", Some(false)),
            ("failed", None),
            ("stopped", None),
        ] {
            c.state.lock().unwrap().phase = phase.into();
            assert_eq!(c.media_stream_state("owned"), expected);
            assert_eq!(c.media_stream_state("stale"), None);
        }
        c.state.lock().unwrap().phase = "ready".into();
        let t = std::time::Instant::now();
        for _ in 0..10000 {
            std::hint::black_box(c.snapshot());
        }
        println!("BASELINE snapshot_10000_us={}", t.elapsed().as_micros());
        let t = std::time::Instant::now();
        for _ in 0..10000 {
            assert_eq!(
                std::hint::black_box(c.media_stream_state("owned")),
                Some(true)
            );
        }
        println!("MODIFIED stream_state_10000_us={}", t.elapsed().as_micros());
        c.state.lock().unwrap().active_output = "mpv".into();
        assert_eq!(c.media_stream_state("owned"), None);
        drop(c);
        fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(test)]
mod local_exit_regression {
    use super::*;
    #[test]
    fn local_close_probe() {
        let root = std::env::temp_dir().join(format!("rife-close-{}", uuid::Uuid::new_v4()));
        let c = Controller::open(root.clone()).unwrap();
        let item = c
            .add(vec!["https://example.test/episode.mkv".into()], vec![])
            .unwrap()
            .remove(0);
        {
            let mut s = c.state.lock().unwrap();
            s.session = Some("close-test".into());
            s.active_output = "mpv".into();
            s.start = 2.;
            s.phase = "ready".into();
        }
        let path = root.join("var/mpv-close-test.json");
        atomic_json(
            &path,
            &json!({"session_id":"close-test","position":123.,"paused":false}),
        )
        .unwrap();
        atomic_json(
            &crate::model::progress_path(&root, &item.id),
            &json!({"session_id":"close-test","position":123.}),
        )
        .unwrap();
        let before = c.snapshot()["position"].clone();
        fs::remove_file(path).unwrap();
        c.state.lock().unwrap().phase = "finished".into();
        let after = c.snapshot();
        println!(
            "LOCAL_CLOSE before={} after={} phase={} streaming={}",
            before, after["position"], after["phase"], after["streaming"]
        );
        assert_eq!(after["position"], 123.);
        assert_eq!(after["phase"], "stopped");
        assert_eq!(after["streaming"], false);
        // A backward seek is valid progress; never clamp to a historical maximum.
        atomic_json(
            &crate::model::progress_path(&root, &item.id),
            &json!({"session_id":"close-test","position":45.}),
        )
        .unwrap();
        c.finish_playback(true, true, "stale-session");
        assert_eq!(
            c.state.lock().unwrap().session.as_deref(),
            Some("close-test")
        );
        c.finish_playback(true, true, "close-test");
        let closed = c.snapshot();
        assert_eq!(closed["position"], 45.);
        assert_eq!(closed["phase"], "stopped");
        assert!(closed["session_id"].is_null());
        assert_eq!(closed["streaming"], false);
        println!(
            "LOCAL_EXIT phase={} position={} session={} backward_seek_preserved=true",
            closed["phase"], closed["position"], closed["session_id"]
        );
        // History from a different playback must not leak into this session.
        {
            let mut s = c.state.lock().unwrap();
            s.session = Some("new-session".into());
            s.start = 7.;
            s.phase = "ready".into();
        }
        assert_eq!(c.snapshot()["position"], 7.);
        c.finish_playback(false, true, "new-session");
        assert_eq!(c.snapshot()["phase"], "failed");
        fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(test)]
mod output_handoff_tests {
    use super::*;
    #[test]
    #[ignore = "requires RIFE_SWITCH_FIXTURE_EXE process fixture; does not test video rendering"]
    fn switches_live_output_in_both_directions() {
        let exe = std::env::var("RIFE_SWITCH_FIXTURE_EXE").unwrap();
        let root = std::env::temp_dir().join(format!("rife-handoff-{}", uuid::Uuid::new_v4()));
        let runtime = root.join("runtime/mpv-native");
        fs::create_dir_all(&runtime).unwrap();
        fs::copy(&exe, runtime.join("mpv.exe")).unwrap();
        fs::copy(&exe, runtime.join("ffmpeg.exe")).unwrap();
        let models = root.join("resources/models/rife");
        fs::create_dir_all(&models).unwrap();
        let model = models.join("rife_v4.25.onnx");
        fs::write(&model, b"process-fixture-only").unwrap();
        atomic_json(
            &models.join("SHA256.json"),
            &json!({"rife_v4.25.onnx":pipeline::hash(&model).unwrap()}),
        )
        .unwrap();
        let c = Controller::open(root.clone()).unwrap();
        let item = c
            .add(vec!["https://example.test/episode.mkv".into()], vec![])
            .unwrap()
            .remove(0);
        let media = Media {
            video: item.source.clone(),
            audio: None,
            headers: vec![],
            http_proxy: None,
            width: 320,
            height: 180,
            fps: 24.,
            duration: Some(900.),
            has_audio: false,
            has_subtitles: false,
            fx_sdr: true,
        };
        c.start_locked(item.clone(), Settings::default(), 10., Some(media))
            .unwrap();
        let session = c.snapshot()["session_id"].as_str().unwrap().to_string();
        atomic_json(
            &root.join(format!("var/mpv-{session}.json")),
            &json!({"session_id":session,"position":123.25,"paused":false}),
        )
        .unwrap();
        let mut old = c.running.lock().unwrap().as_ref().unwrap().player.id();
        c.settings(json!({"output":"mobile"})).unwrap();
        let mobile = c.snapshot();
        assert_eq!(mobile["active_output"], "mobile");
        assert_eq!(mobile["start"], 123.25);
        assert_eq!(mobile["current_id"], item.id);
        assert_ne!(mobile["session_id"], session);
        assert!(
            pipeline::command("tasklist")
                .args(["/FI", &format!("PID eq {old}"), "/FO", "CSV", "/NH"])
                .output()
                .unwrap()
                .stdout
                .windows(old.to_string().len())
                .all(|v| v != old.to_string().as_bytes())
        );
        println!("HANDOFF mpv_to_APP position=123.25 same_item=true old_process_exited=true");
        let mobile_session = mobile["session_id"].as_str().unwrap();
        c.mobile_progress(json!({"session_id":mobile_session,"playback_id":mobile["playback_id"],"position":125.5,"paused":false})).unwrap();
        old = c.running.lock().unwrap().as_ref().unwrap().player.id();
        c.settings(json!({"output":"mpv"})).unwrap();
        let local = c.snapshot();
        assert_eq!(local["active_output"], "mpv");
        assert_eq!(local["start"], 125.5);
        assert_eq!(local["current_id"], item.id);
        assert_ne!(local["session_id"], mobile_session);
        assert!(
            c.running
                .lock()
                .unwrap()
                .as_mut()
                .unwrap()
                .player
                .try_wait()
                .unwrap()
                .is_none()
        );
        assert!(
            pipeline::command("tasklist")
                .args(["/FI", &format!("PID eq {old}"), "/FO", "CSV", "/NH"])
                .output()
                .unwrap()
                .stdout
                .windows(old.to_string().len())
                .all(|v| v != old.to_string().as_bytes())
        );
        assert!(c.mobile_progress(json!({"session_id":mobile_session,"playback_id":mobile["playback_id"],"position":1.,"paused":true})).is_err());
        let generation = local["playback_id"].clone();
        c.settings(json!({"output":"mpv"})).unwrap();
        assert_eq!(c.snapshot()["playback_id"], generation);
        println!(
            "HANDOFF APP_to_mpv position=125.5 same_item=true old_process_exited=true new_process_alive=true stale_progress_rejected=true duplicate_output_no_restart=true"
        );
        c.stop().unwrap();
        c.settings(json!({"output":"mobile"})).unwrap();
        assert!(c.snapshot()["session_id"].is_null());
        assert!(c.running.lock().unwrap().is_none());
        println!("HANDOFF idle_output_change_does_not_play=true");
        drop(c);
        let _ = fs::remove_dir_all(root);
    }
}

#[cfg(test)]
mod episode_queue_tests {
    use super::*;

    #[test]
    fn clicking_episode_builds_ordered_series_queue_and_preserves_ids() {
        let root = std::env::temp_dir().join(format!("rife-series-queue-{}", uuid::Uuid::new_v4()));
        let c = Controller::open(root.clone()).unwrap();
        let old = c
            .add(
                vec![
                    "https://media.test/old.mp4".into(),
                    "https://media.test/ep2.mp4".into(),
                ],
                vec![Some("旧队列".into()), Some("第二集".into())],
            )
            .unwrap();
        let rows:Vec<Value>=(1..=3).map(|i|json!({"id":format!("ep{i}"),"title":format!("第{i}集"),"url":format!("https://media.test/ep{i}.mp4"),"online_work":{"title":"连续剧"}})).collect();
        let selected = {
            let _guard = c.control.lock().unwrap();
            c.queue_catalog_locked(&rows, 1).unwrap()
        };
        assert_eq!(selected.id, old[1].id);
        assert_eq!(selected.online_work.as_ref().unwrap()["title"], "连续剧");
        let state = c.state.lock().unwrap();
        assert_eq!(state.playlist.items.len(), 3);
        assert_eq!(
            state
                .playlist
                .items
                .iter()
                .map(|item| item.title.as_str())
                .collect::<Vec<_>>(),
            vec!["第1集", "第2集", "第3集"]
        );
        assert_eq!(state.playlist.items[1].id, old[1].id);
        assert_eq!(state.playlist.current().unwrap().id, selected.id);
        drop(state);
        let persisted: Playlist =
            serde_json::from_slice(&fs::read(root.join("user-data/playlist.json")).unwrap())
                .unwrap();
        assert_eq!(persisted.items.len(), 3);
        assert_eq!(persisted.current().unwrap().title, "第2集");
        fs::remove_dir_all(root).unwrap();
        println!(
            "SERIES_QUEUE ordered=3 replaces_old=true starts_selected=2 preserves_episode_id=true metadata=true persisted=true"
        );
    }
}

#[cfg(test)]
mod preload_tests {
    use super::*;
    #[test]
    fn completed_episodes_restart_but_unfinished_episodes_resume() {
        let root = std::env::temp_dir().join(format!("rife-completed-start-{}", uuid::Uuid::new_v4()));
        let c = Controller::open(root.clone()).unwrap();
        let item = Item::new("https://test.invalid/episode.mp4".into(), None).unwrap();
        let path = crate::model::progress_path(&root, &item.id);
        let mut settings = Settings::default();
        for record in [
            json!({"position":899.5,"duration":900.,"completed":true}),
            json!({"position":900.,"duration":900.}),
            json!({"position":901.,"duration":900.}),
            json!({"position":0.,"duration":900.,"completed":true})
        ] {
            atomic_json(&path, &record).unwrap();
            assert_eq!(c.item_start(&item, &settings, None), 0.);
            settings.skip_intro = true;
            settings.intro = 15.;
            assert_eq!(c.item_start(&item, &settings, None), 15.);
            assert_eq!(c.item_start(&item, &settings, Some(120.)), 120.);
            settings.skip_intro = false;
        }
        atomic_json(&path, &json!({"position":450.,"duration":900.,"completed":false})).unwrap();
        assert_eq!(c.item_start(&item, &settings, None), 450.);
        atomic_json(&path, &json!({"position":450.})).unwrap();
        assert_eq!(c.item_start(&item, &settings, None), 450.);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn phone_completion_clears_saved_clock_but_preserves_live_clock_and_history() {
        let root = std::env::temp_dir().join(format!("rife-mobile-completed-{}", uuid::Uuid::new_v4()));
        let c = Controller::open(root.clone()).unwrap();
        let item = c.add(vec!["https://test.invalid/episode.mp4".into()], vec![Some("测试剧集".into())]).unwrap().remove(0);
        {
            let mut s = c.state.lock().unwrap();
            s.session = Some("complete-session".into());
            s.playlist.play_generation = 1;
            s.active_output = "mobile".into();
            s.duration = Some(900.);
        }
        let report = |position| json!({"session_id":"complete-session","playback_id":1,"position":position,"paused":true});
        c.mobile_progress(report(450.)).unwrap();
        assert_eq!(c.item_start(&item, &Settings::default(), None), 450.);
        c.mobile_progress(report(900.)).unwrap();
        let path = crate::model::progress_path(&root, &item.id);
        let saved = read_json(&path).unwrap();
        assert_eq!(saved["position"], 0.);
        assert_eq!(saved["completed"], true);
        assert_eq!(c.snapshot()["position"], 900.);
        assert_eq!(c.item_start(&item, &Settings::default(), None), 0.);
        assert_eq!(crate::history::history(&root).unwrap()["items"][0]["completed"], true);
        // An actual backward seek is a new unfinished viewing position.
        c.mobile_progress(report(40.)).unwrap();
        assert_eq!(read_json(&path).unwrap()["completed"], false);
        assert_eq!(c.item_start(&item, &Settings::default(), None), 40.);
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn hongguo_ignores_intro_skip_but_preserves_resume_and_requested_start() {
        let root = std::env::temp_dir().join(format!("rife-hongguo-start-{}", uuid::Uuid::new_v4()));
        let c = Controller::open(root.clone()).unwrap();
        let mut item = Item::new("https://rife-source.invalid/hongguo/episode".into(), None).unwrap();
        let settings = Settings {
            skip_intro: true,
            intro: 90.,
            skip_outro: true,
            outro: 90.,
            ..Settings::default()
        };
        assert_eq!(c.item_start(&item, &settings, None), 0.);
        assert_eq!(c.item_start(&item, &settings, Some(5.)), 5.);
        atomic_json(&crate::model::progress_path(&root, &item.id), &json!({"position":12.})).unwrap();
        assert_eq!(c.item_start(&item, &settings, None), 12.);
        item.requested_start = 20.;
        assert_eq!(c.item_start(&item, &settings, None), 20.);
        assert!(settings.skip_intro && settings.skip_outro);
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn next_episode_start_uses_playback_rules() {
        let root = std::env::temp_dir().join(format!("rife-next-start-{}", uuid::Uuid::new_v4()));
        let c = Controller::open(root.clone()).unwrap();
        let mut item = Item::new("https://www.bilibili.com/bangumi/play/ep3854822".into(), None).unwrap();
        let mut settings = Settings::default();
        assert_eq!(c.item_start(&item, &settings, None), 0.);
        settings.intro = 179.;
        settings.skip_intro = true;
        assert_eq!(c.item_start(&item, &settings, None), 179.);
        atomic_json(&crate::model::progress_path(&root, &item.id), &json!({"position":328.5})).unwrap();
        assert_eq!(c.item_start(&item, &settings, None), 328.5);
        item.requested_start = 410.;
        assert_eq!(c.item_start(&item, &settings, None), 410.);
        assert_eq!(c.item_start(&item, &settings, Some(200.)), 200.);
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn bili_preload_requires_episode_and_fresh_audio_and_video() {
        assert!(bili_episode("https://www.bilibili.com/bangumi/play/ep3854822"));
        assert!(!bili_episode("https://www.bilibili.com/bangumi/play/ep"));
        assert!(!bili_episode("https://example.test/bangumi/play/ep123"));
        let video = "https://cdn.test/v?deadline=8000";
        assert_eq!(track_ttl(video, Some("https://cdn.test/a?deadline=1200"), 1000).as_secs(), 110);
        assert!(track_ttl(video, Some("https://cdn.test/a?deadline=1080"), 1000).is_zero());
        assert_eq!(track_ttl(video, None, 1000).as_secs(), 3600);
        assert_eq!(track_ttl("https://cdn.test/v", None, 1000).as_secs(), 120);
    }
    #[test]
    fn next_episode_preload_trigger_and_cancel_guards() {
        assert!(!preload_due(1., 90., false, false));
        assert!(!preload_due(40., 120., false, false));
        assert!(preload_due(60., 120., false, false));
        assert!(preload_due(80., 120., false, false));
        assert!(!preload_due(80., 120., true, false));
        assert!(!preload_due(80., 120., false, true));
        assert!(!preload_due(120., 120., false, false));
        assert!(!preload_due(f64::NAN, 120., false, false));
        let mut preload = NextPreload::default();
        let item = Item::new("https://test.invalid/next.mp4".into(), None).unwrap();
        preload.job = Some(PreloadJob {
            revision: 0,
            owner: "old".into(),
            item,
            ticket: None,
            ready: None,
            loading: true,
            waiter: None,
            retry_at: std::time::Instant::now(),
            error: None,
        });
        preload.clear_job();
        assert!(preload.job.is_none());
        assert_eq!(preload.revision, 1);
        println!(
            "NEXT_PRELOAD trigger=half_or_45s paused=blocked buffering=blocked eof=blocked cancellation=revision_guard"
        );
    }
    #[test]
    #[ignore = "requires live Hongguo helper, media fixture and ffprobe"]
    fn live_next_episode_preload_reuses_bytes_and_media() {
        use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
        let root = PathBuf::from(std::env::var("RIFE_PRELOAD_ROOT").unwrap());
        let fixture: Value = serde_json::from_slice(
            &fs::read(std::env::var("RIFE_PRELOAD_DETAIL").unwrap()).unwrap(),
        )
        .unwrap();
        let detail = fixture.get("data").unwrap_or(&fixture);
        let rows:Vec<_>=detail["chapters"].as_array().unwrap()[..2].iter().enumerate().map(|(i,chapter)| {
            let task=json!({"action":"resolve","drama":detail["drama"],"chapter":chapter,"index":i+1,"force":true});
            json!({"url":format!("https://rife-source.invalid/hongguo/{}",URL_SAFE_NO_PAD.encode(task.to_string())),"title":format!("第{}集",i+1)})
        }).collect();
        let c = Arc::new(Controller::open(root.clone()).unwrap());
        let first = {
            let _guard = c.control.lock().unwrap();
            c.queue_catalog_locked(&rows, 0).unwrap()
        };
        {
            let mut state = c.state.lock().unwrap();
            state.session = Some("preload-live".into());
            state.phase = "ready".into();
            state.active_output = "mobile".into();
            state.duration = Some(90.);
            state.start = 60.;
        }
        c.poll_next_preload();
        let t = std::time::Instant::now();
        loop {
            let status = c.snapshot()["next_preload"].clone();
            if status["phase"] == "ready" {
                break;
            }
            assert!(t.elapsed() < Duration::from_secs(40), "{status}");
            std::thread::sleep(Duration::from_millis(20));
        }
        let status = c.snapshot()["next_preload"].clone();
        let bytes = status["prefetched_bytes"].as_u64().unwrap();
        assert!(bytes > 0);
        let next = {
            let _guard = c.control.lock().unwrap();
            c.queue_catalog_locked(&rows, 1).unwrap()
        };
        let ready = c.preload.lock().unwrap().take(&next).unwrap();
        assert!(ready.media.fps > 0.);
        assert!(ready.media.width > 0);
        let plan = ready.plan.unwrap();
        assert_eq!(ready.media.video, plan.video);
        let url = plan.video.clone();
        let response = reqwest::blocking::Client::new()
            .get(&url)
            .header("Range", "bytes=0-4095")
            .send()
            .unwrap();
        assert!(response.status().is_success());
        assert_eq!(response.bytes().unwrap().len(), 4096);
        let elapsed = t.elapsed().as_millis();
        assert_ne!(first.id, next.id);
        c.preload.lock().unwrap().active = Some(plan);
        c.stop().unwrap();
        assert!(c.preload.lock().unwrap().active.is_none());
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            let response = reqwest::blocking::get(&url).unwrap();
            if !response.status().is_success() {
                break;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(20));
        }
        println!(
            "LIVE_NEXT_PRELOAD bytes={bytes} prepare_ms={elapsed} metadata_ready=true consumes_exact_next=true prefix_read=4096 stopped_release=true"
        );
        fs::write(std::env::var("RIFE_PRELOAD_OUTPUT").unwrap(),serde_json::to_vec_pretty(&json!({"bytes":bytes,"prepare_ms":elapsed,"metadata_ready":true,"consumes_exact_next":true,"prefix_read":4096,"stopped_release":true})).unwrap()).unwrap();
    }
}

#[cfg(test)]
mod load_request_tests {
    use super::*;
    #[test]
    fn stale_unknown_and_current_local_requests_do_not_start_playback() {
        let root = std::env::temp_dir().join(format!("rife-load-{}", uuid::Uuid::new_v4()));
        let c = Controller::open(root.clone()).unwrap();
        let item = c.add(vec!["https://example.test/episode.mkv".into()], vec![]).unwrap().remove(0);
        {
            let mut s = c.state.lock().unwrap();
            s.session = Some("current-owner".into());
            s.active_output = "mpv".into();
            s.phase = "ready".into();
        }
        c.play_local_request(item.id.clone(), "old-owner".into()).unwrap();
        c.play_local_request("missing".into(), "current-owner".into()).unwrap();
        c.play_local_request(item.id, "current-owner".into()).unwrap();
        assert_eq!(c.snapshot()["session_id"], "current-owner");
        assert!(!root.join("var/playback-starts.jsonl").exists());
        assert!(c.play(Some("missing".into()), 0, None).is_err());
        println!("LOAD_GUARDS stale_owner=ignored unknown_item=ignored current_item=ignored invalid_explicit_id=rejected starts=0");
        fs::remove_dir_all(root).unwrap();
    }
}
