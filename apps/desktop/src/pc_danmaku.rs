//! Display-paced Windows GPU overlay, owned by the existing MPV window.
//! MPV keeps video, audio, subtitles and controls; the server owns danmaku data/settings.
mod gpu;
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fs::{File, OpenOptions},
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicIsize, Ordering},
    },
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{
            Dwm::DwmFlush,
            Gdi::{ClientToScreen, ValidateRect},
        },
        System::{Com::*, LibraryLoader::GetModuleHandleW},
        UI::{Accessibility::*, HiDpi::*, WindowsAndMessaging::*},
    },
    core::{BOOL, w},
};

static OVERLAY: AtomicIsize = AtomicIsize::new(0);
static OWNER: AtomicIsize = AtomicIsize::new(0);
const WAKE: u32 = WM_APP + 91;

#[derive(Clone, Debug, Deserialize)]
pub struct Entry {
    pub time: f64,
    pub end: f64,
    pub text: String,
    pub mode: u32,
    pub color: u32,
    pub width: f32,
    pub y: f32,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub enabled: bool,
    pub opacity: f32,
    #[serde(rename = "fontSize")]
    pub font_size: f32,
    pub delay: f64,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: true,
            opacity: 100.,
            font_size: 24.,
            delay: 0.,
        }
    }
}
#[derive(Default, Deserialize)]
pub struct Scene {
    pub settings: Settings,
    pub entries: Vec<Entry>,
}
impl Scene {
    fn load(context: &Value) -> Result<Self> {
        let control: Value = serde_json::from_slice(&std::fs::read(
            context["path"].as_str().context("missing control path")?,
        )?)?;
        if control["session_id"] != context["session"] {
            bail!("Stale danmaku session");
        }
        let mut scene: Self = serde_json::from_slice(&std::fs::read(
            control["data_path"].as_str().context("missing data path")?,
        )?)?;
        scene.settings = serde_json::from_value(control["settings"].clone())?;
        scene.entries.retain(|e| {
            e.time.is_finite()
                && e.end.is_finite()
                && e.end > e.time
                && e.end - e.time <= 80.
                && e.y.is_finite()
                && e.width.is_finite()
        });
        scene.entries.sort_by(|a, b| a.time.total_cmp(&b.time));
        Ok(scene)
    }
    fn active(&self, time: f64, indices: &mut Vec<usize>) {
        indices.clear();
        if !self.settings.enabled {
            return;
        }
        let time = time - self.settings.delay;
        let start = self.entries.partition_point(|e| e.time < time - 80.);
        for (index, e) in self.entries.iter().enumerate().skip(start) {
            if e.time > time {
                break;
            }
            if time < e.end {
                indices.push(index);
            }
        }
    }
}
// Membership changes only at a birth/death boundary, not at every display tick.
#[derive(Default)]
struct ActiveWindow {
    from: f64,
    until: f64,
    scans: u64,
    rolling: bool,
}
impl ActiveWindow {
    fn update(&mut self, scene: &Scene, time: f64, indices: &mut Vec<usize>) {
        if time >= self.from && time < self.until {
            return;
        }
        scene.active(time, indices);
        self.scans += 1;
        self.from = time;
        let source = time - scene.settings.delay;
        let next = scene.entries.partition_point(|e| e.time <= source);
        self.until = scene
            .entries
            .get(next)
            .map_or(f64::INFINITY, |e| e.time + scene.settings.delay);
        self.rolling = false;
        for &i in indices.iter() {
            let e = &scene.entries[i];
            self.until = self.until.min(e.end + scene.settings.delay);
            self.rolling |= e.mode == 1;
        }
    }
}
#[derive(Clone)]
struct Clock {
    position: f64,
    at: Instant,
    paused: bool,
    buffering: bool,
    seeking: bool,
    idle: bool,
    speed: f64,
}
impl Default for Clock {
    fn default() -> Self {
        Self {
            position: 0.,
            at: Instant::now(),
            paused: true,
            buffering: false,
            seeking: false,
            idle: true,
            speed: 1.,
        }
    }
}
impl Clock {
    fn moving(&self) -> bool {
        !self.paused && !self.buffering && !self.seeking && !self.idle
    }
    fn time(&self) -> f64 {
        self.position
            + if self.moving() {
                self.at.elapsed().as_secs_f64() * self.speed
            } else {
                0.
            }
    }
    fn update(&mut self, name: &str, data: &Value) {
        let now = self.time();
        self.at = Instant::now();
        self.position = now;
        match name {
            "time-pos" => {
                if let Some(p) = data.as_f64().filter(|v| v.is_finite()) {
                    self.position = p;
                }
            }
            "pause" => self.paused = data.as_bool().unwrap_or(true),
            "paused-for-cache" => self.buffering = data.as_bool().unwrap_or(false),
            "seeking" => self.seeking = data.as_bool().unwrap_or(false),
            "idle-active" => self.idle = data.as_bool().unwrap_or(true),
            "speed" => {
                self.speed = data
                    .as_f64()
                    .filter(|s| s.is_finite() && *s > 0.)
                    .unwrap_or(1.)
            }
            _ => {}
        }
    }
}
#[derive(Default)]
struct Shared {
    clock: Clock,
    context: Arc<Value>,
    dimensions: Arc<Value>,
    closed: bool,
}
type Writer = Arc<Mutex<File>>;
fn send_reply(writer: &Writer, command: Value) -> Result<Value> {
    let mut writer = writer
        .lock()
        .map_err(|_| anyhow::anyhow!("IPC writer poisoned"))?;
    // Serialize once: File writes are synchronous named-pipe syscalls on Windows.
    let mut payload = serde_json::to_vec(&json!({"command":command}))?;
    payload.push(b'\n');
    writer.write_all(&payload)?;
    writer.flush()?;
    // Synchronous Windows named-pipe handles serialize I/O. Drain each command
    // response here; property observations use a distinct client connection.
    let mut reader = BufReader::new(&mut *writer);
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            bail!("MPV IPC closed");
        }
        if let Ok(reply) = serde_json::from_str::<Value>(&line)
            && reply.get("error").is_some()
        {
            if reply["error"] != "success" {
                bail!("MPV command failed: {}", reply["error"]);
            }
            return Ok(reply);
        }
    }
}
fn send(writer: &Writer, command: Value) -> Result<()> {
    send_reply(writer, command).map(|_| ())
}
fn connect(pipe: &str) -> Result<File> {
    for _ in 0..100 {
        match OpenOptions::new().read(true).write(true).open(pipe) {
            Ok(f) => return Ok(f),
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    }
    bail!("Cannot connect to MPV IPC {pipe}")
}
pub fn sync_mobile_audio(session: &str, position: f64, paused: bool) -> Result<Option<f64>> {
    let received = std::time::Instant::now();
    let pipe = crate::pipeline::mobile_audio_pipe(session);
    let mut file = None;
    for _ in 0..10 {
        match OpenOptions::new().read(true).write(true).open(&pipe) {
            Ok(open) => {
                file = Some(open);
                break;
            }
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
    let writer =
        Arc::new(Mutex::new(file.with_context(|| {
            format!("Cannot connect to mobile audio MPV IPC {pipe}")
        })?));
    if paused {
        send(&writer, json!(["set_property", "pause", true]))?;
        send(&writer, json!(["set_property", "speed", 1.0]))?;
        return Ok(None);
    }
    let was_paused = send_reply(&writer, json!(["get_property", "pause"]))?["data"]
        .as_bool()
        .unwrap_or(true);
    let reply = send_reply(&writer, json!(["get_property", "time-pos"]))?;
    let Some(actual) = reply["data"].as_f64() else {
        return Ok(None);
    };
    let target = position + received.elapsed().as_secs_f64();
    let drift = target - actual;
    if was_paused || crate::controller::mobile_audio_drift_needs_correction(target, actual) {
        send(&writer, json!(["seek", target, "absolute+exact"]))?;
        send(&writer, json!(["set_property", "speed", 1.0]))?;
    } else {
        send(
            &writer,
            json!([
                "set_property",
                "speed",
                crate::controller::mobile_audio_sync_speed(drift)
            ]),
        )?;
    }
    if was_paused {
        send(&writer, json!(["set_property", "pause", false]))?;
    }
    Ok(Some(drift))
}
fn observe(mut file: File, shared: Arc<Mutex<Shared>>) -> Result<()> {
    for (id, name) in [
        "time-pos",
        "pause",
        "paused-for-cache",
        "seeking",
        "idle-active",
        "speed",
        "osd-dimensions",
        "user-data/rife-danmaku-context",
    ]
    .iter()
    .enumerate()
    {
        serde_json::to_writer(&mut file, &json!({"command":["observe_property",id,name]}))?;
        file.write_all(b"\n")?;
    }
    std::thread::spawn(move || {
        for line in BufReader::new(file).lines() {
            let Ok(line) = line else { break };
            let Ok(v) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if v["event"] != "property-change" {
                continue;
            }
            let mut s = shared.lock().unwrap();
            let name = v["name"].as_str().unwrap_or("");
            match name {
                "user-data/rife-danmaku-context" => s.context = Arc::new(v["data"].clone()),
                "osd-dimensions" => s.dimensions = Arc::new(v["data"].clone()),
                _ => s.clock.update(name, &v["data"]),
            }
            drop(s);
            wake();
        }
        shared.lock().unwrap().closed = true;
        wake();
    });
    Ok(())
}
fn wake() {
    let h = OVERLAY.load(Ordering::Relaxed);
    if h != 0 {
        unsafe {
            let _ = PostMessageW(Some(HWND(h as _)), WAKE, WPARAM(0), LPARAM(0));
        }
    }
}
unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_PAINT => {
                let _ = ValidateRect(Some(hwnd), None);
                LRESULT(0)
            }
            WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_TIMER => {
                let _ = KillTimer(Some(hwnd), 1);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}
unsafe extern "system" fn location_event(
    _: HWINEVENTHOOK,
    _: u32,
    hwnd: HWND,
    _: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    if hwnd.0 as isize == OWNER.load(Ordering::Relaxed) {
        wake();
    }
}
struct FindWindow {
    pid: u32,
    found: HWND,
}
unsafe extern "system" fn find_window(hwnd: HWND, param: LPARAM) -> BOOL {
    unsafe {
        let data = &mut *(param.0 as *mut FindWindow);
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == data.pid
            && IsWindowVisible(hwnd).as_bool()
            && GetWindow(hwnd, GW_OWNER).unwrap_or_default().0.is_null()
        {
            data.found = hwnd;
            return BOOL(0);
        }
        BOOL(1)
    }
}
fn owner_window(pid: u32) -> Result<HWND> {
    for _ in 0..100 {
        let mut data = FindWindow {
            pid,
            found: HWND::default(),
        };
        unsafe {
            let _ = EnumWindows(Some(find_window), LPARAM(&mut data as *mut _ as isize));
        }
        if !data.found.0.is_null() {
            return Ok(data.found);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    bail!("MPV window not found for pid {pid}")
}
fn rect(owner: HWND) -> Result<RECT> {
    unsafe {
        let mut rect = RECT::default();
        GetClientRect(owner, &mut rect)?;
        let mut p = POINT::default();
        ClientToScreen(owner, &mut p).ok()?;
        rect.right += p.x;
        rect.bottom += p.y;
        rect.left = p.x;
        rect.top = p.y;
        Ok(rect)
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Viewport {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}
impl Viewport {
    fn from_osd(w: u32, h: u32, d: &Value) -> Self {
        let sx = w as f32 / d["w"].as_f64().unwrap_or(w as f64).max(1.) as f32;
        let sy = h as f32 / d["h"].as_f64().unwrap_or(h as f64).max(1.) as f32;
        let n = |key: &str| d[key].as_f64().unwrap_or(0.).max(0.) as f32;
        Self {
            x: n("ml") * sx,
            y: n("mt") * sy,
            width: (w as f32 - (n("ml") + n("mr")) * sx).max(1.),
            height: (h as f32 - (n("mt") + n("mb")) * sy).max(1.),
        }
    }
}
fn overlay_window(owner: HWND) -> Result<HWND> {
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = w!("RifeNativeDanmaku");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance.into(),
            lpszClassName: class,
            ..Default::default()
        });
        let hwnd = CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP
                | WS_EX_LAYERED
                | WS_EX_TRANSPARENT
                | WS_EX_NOACTIVATE
                | WS_EX_TOOLWINDOW,
            class,
            w!("rife 弹幕"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            Some(owner),
            None,
            Some(instance.into()),
            None,
        )?;
        // HTTRANSPARENT only retries windows on the same thread. MPV is another
        // process: layered + transparent makes USER32 skip this HWND for input.
        SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA)?;
        Ok(hwnd)
    }
}

pub fn run(args: &[String]) -> Result<()> {
    let arg = |key: &str| {
        args.windows(2)
            .find(|p| p[0] == key)
            .map(|p| p[1].clone())
            .with_context(|| format!("Missing {key}"))
    };
    let pid = arg("--pid")?.parse::<u32>()?;
    let pipe = arg("--ipc")?;
    let report = PathBuf::from(arg("--report")?);
    let writer = Arc::new(Mutex::new(connect(&pipe)?));
    let result = run_inner(pid, &writer, &report, args);
    if let Err(e) = &result {
        let _ = send(
            &writer,
            json!([
                "script-message-to",
                "danmaku",
                "rife-native-failed",
                e.to_string()
            ]),
        );
        let _ = crate::model::atomic_json(
            &report,
            &json!({"renderer":"dcomp-d2d","state":"failed","error":e.to_string()}),
        );
    }
    result
}
fn run_inner(pid: u32, writer: &Writer, report: &std::path::Path, args: &[String]) -> Result<()> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
    }
    let owner = owner_window(pid)?;
    let hwnd = overlay_window(owner)?;
    OWNER.store(owner.0 as isize, Ordering::Relaxed);
    OVERLAY.store(hwnd.0 as isize, Ordering::Relaxed);
    let shared = Arc::new(Mutex::new(Shared::default()));
    let pipe = args.windows(2).find(|p| p[0] == "--ipc").unwrap()[1].clone();
    observe(connect(&pipe)?, shared.clone())?;
    let mut renderer = gpu::Renderer::new(hwnd)?;
    let hooks = unsafe {
        [
            SetWinEventHook(
                EVENT_OBJECT_LOCATIONCHANGE,
                EVENT_OBJECT_LOCATIONCHANGE,
                None,
                Some(location_event),
                pid,
                0,
                WINEVENT_OUTOFCONTEXT,
            ),
            SetWinEventHook(
                EVENT_SYSTEM_MINIMIZESTART,
                EVENT_SYSTEM_MINIMIZEEND,
                None,
                Some(location_event),
                pid,
                0,
                WINEVENT_OUTOFCONTEXT,
            ),
        ]
    };
    send(
        writer,
        json!(["set_property", "user-data/rife-pc-danmaku-alive", true]),
    )?;
    let mut context = Arc::new(Value::Null);
    let mut scene = Scene::default();
    let mut last_rect = RECT::default();
    let mut last_view = Viewport::default();
    let mut indices = Vec::new();
    let mut previous = Vec::new();
    let mut active_window = ActiveWindow::default();
    let mut last_report = Instant::now() - Duration::from_secs(2);
    let mut frames = 0u64;
    let mut samples = 0u64;
    let started = Instant::now();
    let mut dirty = true;
    let mut shown = false;
    let mut last_moving = false;
    let mut last_time = f64::NAN;
    let mut session = String::new();
    let mut message = MSG::default();
    let mut captures = 0;
    let mut scene_retry_at: Option<Instant> = None;
    let capture = args
        .windows(2)
        .find(|p| p[0] == "--capture")
        .map(|p| PathBuf::from(&p[1]));
    loop {
        unsafe {
            for _ in 0..64 {
                if !PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                    break;
                }
                if message.message == WM_QUIT {
                    return Ok(());
                }
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
                if matches!(
                    message.message,
                    WM_PAINT | WM_SIZE | WM_DPICHANGED | WM_DISPLAYCHANGE
                ) {
                    dirty = true;
                }
            }
        }
        let (clock, next_context, dimensions, closed) = {
            let s = shared.lock().unwrap();
            (
                s.clock.clone(),
                s.context.clone(),
                s.dimensions.clone(),
                s.closed,
            )
        };
        if closed || !unsafe { IsWindow(Some(owner)).as_bool() } {
            break;
        }
        samples += 1;
        let context_changed = !Arc::ptr_eq(&context, &next_context);
        if context_changed || scene_retry_at.is_some_and(|at| Instant::now() >= at) {
            context = next_context;
            session = context["session"].as_str().unwrap_or("").into();
            scene = match if session.is_empty() {
                Ok(Scene::default())
            } else {
                Scene::load(&context)
            } {
                Ok(s) => {
                    scene_retry_at = None;
                    s
                }
                Err(e) => {
                    scene_retry_at = Some(Instant::now() + Duration::from_secs(1));
                    let _ = crate::model::atomic_json(
                        report,
                        &json!({"state":"waiting","error":e.to_string()}),
                    );
                    Scene::default()
                }
            };
            renderer.invalidate_cache();
            previous.clear();
            active_window = ActiveWindow::default();
            dirty = true;
        }
        let r = rect(owner)?;
        let width = (r.right - r.left).max(1) as u32;
        let height = (r.bottom - r.top).max(1) as u32;
        let viewport = Viewport::from_osd(width, height, &dimensions);
        if r != last_rect {
            unsafe {
                SetWindowPos(
                    hwnd,
                    None,
                    r.left,
                    r.top,
                    width as i32,
                    height as i32,
                    SWP_NOACTIVATE | SWP_NOZORDER,
                )?;
            }
            renderer.resize(width, height)?;
            last_rect = r;
            dirty = true;
        }
        if viewport != last_view {
            // Position/letterbox changes only move textures; the renderer tracks actual font pixels.
            last_view = viewport;
            dirty = true;
        }
        let visible = unsafe { IsWindowVisible(owner).as_bool() && !IsIconic(owner).as_bool() }
            && !clock.idle
            && scene.settings.enabled
            && scene.settings.opacity > 0.;
        let visibility_changed = visible != shown;
        if visibility_changed {
            unsafe {
                let _ = ShowWindow(hwnd, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE });
            }
            shown = visible;
            dirty = true;
        }
        let time = clock.time();
        let clock_changed = last_moving != clock.moving();
        let stationary_changed = !clock.moving() && last_time != time;
        if clock_changed || stationary_changed {
            dirty = true;
        }
        last_moving = clock.moving();
        last_time = time;
        active_window.update(&scene, time, &mut indices);
        let moving = shown && clock.moving() && active_window.rolling;
        if shown && (dirty || previous != indices || moving) {
            let capture_path = capture
                .as_deref()
                .filter(|_| captures == 0 && !indices.is_empty());
            renderer.draw(&scene, &indices, time, viewport, capture_path)?;
            if capture_path.is_some() {
                captures += 1;
            }
            frames += 1;
            previous.clone_from(&indices);
            dirty = false;
        }
        if last_report.elapsed() >= Duration::from_secs(1)
            || clock_changed
            || context_changed
            || visibility_changed
            || stationary_changed
        {
            let (cache_bytes, rasterizations, cache_hits, vector_fallbacks, cached_phases) =
                renderer.cache_stats();
            let stats = json!({"cache_bytes":cache_bytes,"rasterizations":rasterizations,"cache_hits":cache_hits,"vector_fallbacks":vector_fallbacks,"subpixel_phases":cached_phases,"renderer":"dcomp-d2d","state":"ready","session":session,"frames":frames,"samples":samples,
                "active":indices.len(),"selection_scans":active_window.scans,"paused":!clock.moving(),"visible":shown,"position":time,"cache":renderer.cache_count(),
                "elapsed":started.elapsed().as_secs_f64(),"hwnd":hwnd.0 as usize,"owner":owner.0 as usize});
            crate::model::atomic_json(report, &stats)?;
            send(
                writer,
                json!(["set_property", "user-data/rife-danmaku", stats]),
            )?;
            last_report = Instant::now();
        }
        if moving {
            unsafe {
                DwmFlush()?;
            }
        } else {
            unsafe {
                if !GetMessageW(&mut message, None, 0, 0).as_bool() {
                    break;
                }
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
                if matches!(
                    message.message,
                    WM_PAINT | WM_SIZE | WM_DPICHANGED | WM_DISPLAYCHANGE
                ) {
                    dirty = true;
                }
            }
        }
    }
    unsafe {
        for hook in hooks {
            let _ = UnhookWinEvent(hook);
        }
        let _ = DestroyWindow(hwnd);
        CoUninitialize();
    }
    OVERLAY.store(0, Ordering::Relaxed);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires RIFE_AUDIO_PROBE_ROOT with bundled MPV and probe.wav"]
    fn server_audio_real_mpv_clock() {
        struct Child(std::process::Child);
        impl Drop for Child {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let root = std::path::PathBuf::from(std::env::var_os("RIFE_AUDIO_PROBE_ROOT").unwrap());
        let wav = std::env::var_os("RIFE_AUDIO_PROBE_FILE").unwrap();
        let session = format!("probe-{}", uuid::Uuid::new_v4());
        let media = crate::pipeline::Media {
            video: std::path::PathBuf::from(wav).to_string_lossy().into(),
            audio: None,
            headers: vec![],
            http_proxy: None,
            width: 0,
            height: 0,
            fps: 0.0,
            duration: Some(30.0),
            has_audio: true,
            has_subtitles: false,
        };
        let mut args = crate::pipeline::mobile_audio_args(&media, 0.0, &session);
        args.insert(0, "--ao=null".into());
        let _child = Child(
            crate::pipeline::command(root.join("mpv.exe"))
                .args(args)
                .spawn()
                .unwrap(),
        );
        let file = connect(&crate::pipeline::mobile_audio_pipe(&session)).unwrap();
        let writer = Arc::new(Mutex::new(file));
        for _ in 0..50 {
            if send_reply(&writer, json!(["get_property", "time-pos"]))
                .is_ok_and(|v| v["data"].as_f64().is_some())
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        fn property(writer: &Writer, name: &str) -> Value {
            send_reply(writer, json!(["get_property", name])).unwrap()["data"].clone()
        }
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(property(&writer, "pause"), true);
        assert!(property(&writer, "time-pos").as_f64().unwrap() < 0.1);
        assert_eq!(property(&writer, "audio-buffer"), 0.04);
        println!("PREWARM pause=true position<0.1 audio-buffer=0.04 ao=null");
        // MPV supports one active IPC client per pipe; release the query client.
        drop(writer);
        let first_drift = sync_mobile_audio(&session, 5.0, false).unwrap();
        println!("FIRST_SYNC drift={first_drift:?}");
        std::thread::sleep(Duration::from_millis(120));
        let pause_drift = sync_mobile_audio(&session, 5.12, true).unwrap();
        println!("PAUSE_SYNC drift={pause_drift:?}");
        let writer = Arc::new(Mutex::new(
            connect(&crate::pipeline::mobile_audio_pipe(&session)).unwrap(),
        ));
        let paused = send_reply(&writer, json!(["get_property", "pause"])).unwrap();
        let position = send_reply(&writer, json!(["get_property", "time-pos"])).unwrap()["data"]
            .as_f64()
            .unwrap();
        assert_eq!(paused["data"], true);
        assert!((position - 5.12).abs() < 0.4, "position={position}");
        println!("ALIGNED position={position:.3} target=5.120 tolerance=0.400; PAUSE=true");
        drop(writer);
        sync_mobile_audio(&session, 10.0, false).unwrap();
        std::thread::sleep(Duration::from_millis(120));
        let writer = Arc::new(Mutex::new(
            connect(&crate::pipeline::mobile_audio_pipe(&session)).unwrap(),
        ));
        let position = send_reply(&writer, json!(["get_property", "time-pos"])).unwrap()["data"]
            .as_f64()
            .unwrap();
        assert!((position - 10.12).abs() < 0.25, "position={position}");
        println!("RESUME position={position:.3} target=10.120 tolerance=0.250");
    }
    #[test]
    #[ignore = "requires RIFE_AUDIO_PROBE_ROOT with bundled MPV and RIFE_AUDIO_PROBE_FILE"]
    fn server_audio_baseline_mpv_clock() {
        struct Child(std::process::Child);
        impl Drop for Child {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let root = std::path::PathBuf::from(std::env::var_os("RIFE_AUDIO_PROBE_ROOT").unwrap());
        let wav = std::env::var_os("RIFE_AUDIO_PROBE_FILE").unwrap();
        let session = format!("baseline-{}", uuid::Uuid::new_v4());
        let media = crate::pipeline::Media {
            video: std::path::PathBuf::from(wav).to_string_lossy().into(),
            audio: None,
            headers: vec![],
            http_proxy: None,
            width: 0,
            height: 0,
            fps: 0.0,
            duration: Some(30.0),
            has_audio: true,
            has_subtitles: false,
        };
        let mut args = crate::pipeline::mobile_audio_args(&media, 5.0, &session);
        args.retain(|arg| arg != "--pause=yes" && arg != "--audio-buffer=0.04");
        args.insert(0, "--ao=null".into());
        let _child = Child(
            crate::pipeline::command(root.join("mpv.exe"))
                .args(args)
                .spawn()
                .unwrap(),
        );
        let file = connect(&crate::pipeline::mobile_audio_pipe(&session)).unwrap();
        let writer = Arc::new(Mutex::new(file));
        std::thread::sleep(Duration::from_millis(200));
        let paused = send_reply(&writer, json!(["get_property", "pause"])).unwrap();
        let position = send_reply(&writer, json!(["get_property", "time-pos"])).unwrap()["data"]
            .as_f64()
            .unwrap();
        assert_eq!(paused["data"], false);
        assert!(position > 5.05, "position={position}");
        println!(
            "BASELINE immediate-unpaused position={position:.3} target=5.000 wait=200ms ao=null"
        );
    }
    #[test]
    fn cached_membership_matches_full_scan_and_reuses_stable_intervals() {
        let scene: Scene = serde_json::from_value(json!({"settings":{"delay":2},"entries":[
            {"time":1.,"end":9.,"text":"中文","mode":1,"color":0,"width":48.,"y":0.},
            {"time":4.,"end":6.,"text":"固定","mode":5,"color":0,"width":48.,"y":0.}]}))
        .unwrap();
        let mut window = ActiveWindow::default();
        let (mut actual, mut expected) = (vec![], vec![]);
        for i in 0..10000 {
            let t = 3. + i as f64 / 10000.;
            window.update(&scene, t, &mut actual);
            scene.active(t, &mut expected);
            assert_eq!(actual, expected);
        }
        assert_eq!(window.scans, 1);
        for t in [6., 8., 11., 0., 3., 100., 4.] {
            window.update(&scene, t, &mut actual);
            scene.active(t, &mut expected);
            assert_eq!(actual, expected);
        }
        println!(
            "ACTIVE_WINDOW stable_frames=10000 full_scans_before=10000 cached_scans=1 boundaries_and_rewind=match"
        );
    }
    #[test]
    fn clock_pause_buffer_seek_and_speed() {
        let mut c = Clock::default();
        c.update("idle-active", &json!(false));
        c.update("pause", &json!(false));
        c.update("time-pos", &json!(100.));
        c.at -= Duration::from_secs(2);
        assert!((c.time() - 102.).abs() < 0.05);
        c.update("pause", &json!(true));
        let p = c.time();
        c.at -= Duration::from_secs(10);
        assert_eq!(c.time(), p);
        c.update("time-pos", &json!(4.));
        assert_eq!(c.time(), 4.);
        c.update("pause", &json!(false));
        c.update("speed", &json!(2.));
        c.at -= Duration::from_secs(1);
        assert!((c.time() - 6.).abs() < 0.05);
        c.update("paused-for-cache", &json!(true));
        let p = c.time();
        c.at -= Duration::from_secs(5);
        assert_eq!(c.time(), p);
    }
    #[test]
    fn viewport_follows_video_letterbox_and_dpi() {
        assert_eq!(
            Viewport::from_osd(
                1920,
                1080,
                &json!({"w":960,"h":540,"ml":0,"mr":0,"mt":67.5,"mb":67.5})
            ),
            Viewport {
                x: 0.,
                y: 135.,
                width: 1920.,
                height: 810.
            }
        );
    }
    #[test]
    fn selection_uses_source_delay_and_seek() {
        let s:Scene=serde_json::from_value(json!({"settings":{"delay":2},"entries":[{"time":1.,"end":9.,"text":"中文","mode":1,"color":16777215,"width":48.,"y":0.}]})).unwrap();
        let mut out = vec![];
        s.active(2., &mut out);
        assert!(out.is_empty());
        s.active(4., &mut out);
        assert_eq!(out, vec![0]);
        s.active(12., &mut out);
        assert!(out.is_empty());
        s.active(4., &mut out);
        assert_eq!(out, vec![0]);
    }
}
