//! Display-paced Windows GPU overlay, owned by the existing MPV window.
//! MPV keeps video, audio, subtitles and controls; the server owns danmaku data/settings.
mod active;
mod clock;
mod gpu;
use active::ActiveWindow;
use anyhow::{Context, Result, bail};
use clock::Clock;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fs::{File, OpenOptions},
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::{BeginPaint, ClientToScreen, EndPaint, PAINTSTRUCT},
        System::{Com::*, LibraryLoader::GetModuleHandleW, Threading::*},
        UI::{Accessibility::*, HiDpi::*, WindowsAndMessaging::*},
    },
    core::{BOOL, w},
};

static OVERLAY: AtomicIsize = AtomicIsize::new(0);
static OWNER: AtomicIsize = AtomicIsize::new(0);
static WAKE_PENDING: AtomicBool = AtomicBool::new(false);
static WAKE_COUNT: AtomicU64 = AtomicU64::new(0);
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
    #[serde(rename = "fontSize")]
    pub font_size: f32,
    pub area: u32,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: true,
            font_size: 24.,
            area: 50,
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
#[derive(Default)]
struct Shared {
    clock: Clock,
    needs_frame_clock: bool,
    enabled: Option<bool>,
    context: Arc<Value>,
    dimensions: Arc<Value>,
    closed: bool,
    ended: bool,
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
#[cfg(test)]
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
        "user-data/rife-danmaku-enabled",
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
            if matches!(
                v["event"].as_str(),
                Some("end-file" | "start-file" | "file-loaded")
            ) {
                let mut s = shared.lock().unwrap();
                s.ended = v["event"] != "file-loaded";
                drop(s);
                wake();
            }
            if v["event"] != "property-change" {
                continue;
            }
            let mut s = shared.lock().unwrap();
            let name = v["name"].as_str().unwrap_or("");
            match name {
                "user-data/rife-danmaku-context" => s.context = Arc::new(v["data"].clone()),
                "osd-dimensions" => s.dimensions = Arc::new(v["data"].clone()),
                "user-data/rife-danmaku-enabled" => s.enabled = v["data"].as_bool(),
                _ => s.clock.update(name, &v["data"]),
            }
            // Context, seek, resize and pause events still wake the window immediately.
            if name == "time-pos" && !s.needs_frame_clock {
                continue;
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
    if h != 0 && !WAKE_PENDING.swap(true, Ordering::AcqRel) {
        unsafe {
            if PostMessageW(Some(HWND(h as _)), WAKE, WPARAM(0), LPARAM(0)).is_err() {
                WAKE_PENDING.store(false, Ordering::Release);
            } else {
                WAKE_COUNT.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}
unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WAKE => {
                WAKE_PENDING.store(false, Ordering::Release);
                LRESULT(0)
            }
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                let _ = BeginPaint(hwnd, &mut paint);
                let _ = EndPaint(hwnd, &paint);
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
// Hold the original process object for the whole session: PID reuse must not
// attach an overlay to another process after the player exits.
struct PlayerProcess(HANDLE);
impl PlayerProcess {
    fn open(pid: u32) -> Result<Option<Self>> {
        match unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) } {
            Ok(handle) => Ok(Some(Self(handle))),
            Err(error) if error.code() == ERROR_INVALID_PARAMETER.to_hresult() => Ok(None),
            Err(error) => Err(error).context("Cannot monitor MPV process lifetime"),
        }
    }
    fn running(&self, timeout: Duration) -> Result<bool> {
        match unsafe { WaitForSingleObject(self.0, timeout.as_millis() as u32) } {
            WAIT_TIMEOUT => Ok(true),
            WAIT_OBJECT_0 => Ok(false),
            _ => Err(std::io::Error::last_os_error()).context("Cannot wait for MPV process"),
        }
    }
}
impl Drop for PlayerProcess {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn connect_player(pipe: &str, player: &PlayerProcess) -> Result<Option<File>> {
    while player.running(Duration::ZERO)? {
        match OpenOptions::new().read(true).write(true).open(pipe) {
            Ok(file) => return Ok(Some(file)),
            Err(error) if matches!(error.raw_os_error(), Some(2 | 231)) => {
                // ERROR_FILE_NOT_FOUND / ERROR_PIPE_BUSY: MPV may still be
                // opening the stream or another IPC connection is being set up.
                if !player.running(Duration::from_millis(100))? {
                    return Ok(None);
                }
            }
            Err(error) => return Err(error).context("Cannot connect to MPV IPC"),
        }
    }
    Ok(None)
}

fn wait_for_window<T>(
    mut running: impl FnMut(Duration) -> Result<bool>,
    mut find: impl FnMut() -> Option<T>,
) -> Result<Option<T>> {
    // Stream probing, NVDEC and CUDA/FX initialization are not bounded by ten
    // seconds. Only the lifetime of the actual MPV process bounds this wait.
    while running(Duration::ZERO)? {
        if let Some(window) = find() {
            return Ok(Some(window));
        }
        if !running(Duration::from_millis(100))? {
            break;
        }
    }
    Ok(None)
}
fn owner_window(pid: u32, player: &PlayerProcess) -> Result<Option<HWND>> {
    wait_for_window(
        |timeout| player.running(timeout),
        || {
            let mut data = FindWindow {
                pid,
                found: HWND::default(),
            };
            unsafe {
                let _ = EnumWindows(Some(find_window), LPARAM(&mut data as *mut _ as isize));
            }
            (!data.found.0.is_null()).then_some(data.found)
        },
    )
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
        let x = n("ml") * sx;
        let y = n("mt") * sy;
        let width = (w as f32 - (n("ml") + n("mr")) * sx).max(1.);
        let height = (h as f32 - (n("mt") + n("mb")) * sy).max(1.);
        Self {
            x,
            y,
            width,
            height,
        }
    }
    // Font and scheduled coordinates always use the full video viewport.
    // The area setting only changes clipping, never the reference scale.
    fn font_pixels(self, font_size: f32) -> f32 {
        (font_size * self.height / 720.).max(1.)
    }
    fn danmaku_area(self, percent: u32) -> Self {
        let height = self.height * percent.clamp(10, 100) as f32 / 100.;
        Self {
            y: self.y + (self.height - height) / 2.,
            height,
            ..self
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
    let waiting = |stage: &str| {
        crate::model::atomic_json(
            &report,
            &json!({"renderer":"dcomp-d2d","state":"waiting","stage":stage,"pid":pid}),
        )
    };
    let stopped = || {
        crate::model::atomic_json(
            &report,
            &json!({"renderer":"dcomp-d2d","state":"stopped","pid":pid}),
        )
    };
    let Some(player) = PlayerProcess::open(pid)? else {
        stopped()?;
        return Ok(());
    };
    waiting("ipc")?;
    let Some(file) = connect_player(&pipe, &player)? else {
        stopped()?;
        return Ok(());
    };
    let writer = Arc::new(Mutex::new(file));
    waiting("window")?;
    let result = run_inner(pid, &writer, &report, args, &player);
    // Closing a player during startup or rendering is not a renderer failure.
    if !player.running(Duration::ZERO)? {
        stopped()?;
        return Ok(());
    }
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
fn run_inner(
    pid: u32,
    writer: &Writer,
    report: &std::path::Path,
    args: &[String],
    player: &PlayerProcess,
) -> Result<()> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
    }
    let Some(owner) = owner_window(pid, player)? else {
        return Ok(());
    };
    let hwnd = overlay_window(owner)?;
    OWNER.store(owner.0 as isize, Ordering::Relaxed);
    OVERLAY.store(hwnd.0 as isize, Ordering::Relaxed);
    let shared = Arc::new(Mutex::new(Shared::default()));
    let pipe = args.windows(2).find(|p| p[0] == "--ipc").unwrap()[1].clone();
    let Some(observation) = connect_player(&pipe, player)? else {
        return Ok(());
    };
    observe(observation, shared.clone())?;
    let mut renderer: Option<gpu::Renderer> = None;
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
    // Diagnostics and IPC writes never block the frame presentation thread.
    let (diagnostics, updates) = std::sync::mpsc::sync_channel::<Value>(1);
    let diagnostic_writer = writer.clone();
    let diagnostic_report = report.to_path_buf();
    std::thread::spawn(move || {
        while let Ok(value) = updates.recv() {
            let _ = crate::model::atomic_json(&diagnostic_report, &value);
            if send(
                &diagnostic_writer,
                json!(["set_property", "user-data/rife-danmaku-native", value]),
            )
            .is_err()
            {
                break;
            }
        }
    });
    let mut report_at = Instant::now();
    let mut frame_times = Vec::<f64>::with_capacity(512);
    let mut previous_frame = None::<Instant>;
    let mut submitted = 0u64;
    let mut context = Arc::new(Value::Null);
    let mut scene = Scene::default();
    let mut last_rect = RECT::default();
    let mut last_view = Viewport::default();
    let mut active_window = ActiveWindow::default();
    let mut dirty = true;
    let mut shown = false;
    let mut drawable = false;
    let mut scene_enabled = true;
    let mut last_moving = false;
    let mut last_time = f64::NAN;
    let mut message = MSG::default();
    let mut captures = 0;
    let mut present_pending = false;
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
        // A hidden/destroyed owner can stop signalling the presentation handle.
        if shared.lock().unwrap().closed || !unsafe { IsWindow(Some(owner)).as_bool() } {
            break;
        }
        // Wait BEFORE sampling the animation clock. IPC/UI wakeups must not
        // submit extra frames or disturb the display-paced cadence.
        if present_pending {
            if let Some(renderer) = &renderer {
                let event = unsafe {
                    MsgWaitForMultipleObjectsEx(
                        Some(&[renderer.frame_ready()]),
                        100,
                        QS_ALLINPUT,
                        MWMO_INPUTAVAILABLE,
                    )
                };
                if event == WAIT_FAILED {
                    bail!(
                        "DXGI frame wait failed: {}",
                        std::io::Error::last_os_error()
                    );
                }
                if event != WAIT_OBJECT_0 {
                    continue;
                }
            }
            present_pending = false;
        }
        let (clock, next_context, dimensions, closed, enabled, ended) = {
            let s = shared.lock().unwrap();
            (
                s.clock.clone(),
                s.context.clone(),
                s.dimensions.clone(),
                s.closed,
                s.enabled,
                s.ended,
            )
        };
        if closed || !unsafe { IsWindow(Some(owner)).as_bool() } {
            break;
        }
        let context_changed = !Arc::ptr_eq(&context, &next_context);
        if context_changed || scene_retry_at.is_some_and(|at| Instant::now() >= at) {
            context = next_context;
            let session = context["session"].as_str().unwrap_or("");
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
            scene_enabled = scene.settings.enabled;
            drawable = !scene.entries.is_empty();
            // A pending scene still needs clock events to drive the retry deadline.
            shared.lock().unwrap().needs_frame_clock = drawable || scene_retry_at.is_some();
            if let Some(renderer) = &mut renderer {
                renderer.invalidate_cache();
            }
            active_window = ActiveWindow::default();
            dirty = true;
        }
        let effective_enabled = enabled.unwrap_or(scene_enabled);
        if scene.settings.enabled != effective_enabled {
            scene.settings.enabled = effective_enabled;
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
            && !ended
            && drawable
            && enabled.unwrap_or(scene.settings.enabled);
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
        let changed = active_window.update(&scene, time);
        let indices = &active_window.indices;
        let moving = shown && clock.moving() && active_window.rolling;
        // During animation the DXGI handle already supplies the next wakeup.
        // Still accept source timestamps, but do not post one HWND message per video frame.
        shared.lock().unwrap().needs_frame_clock =
            !moving && (drawable || scene_retry_at.is_some());
        if shown && (dirty || changed || moving) {
            let capture_path = capture
                .as_deref()
                .filter(|_| captures == 0 && !indices.is_empty());
            // Keep the IPC bridge alive without allocating a D3D device for empty scenes.
            let renderer = match &mut renderer {
                Some(r) => r,
                slot @ None => slot.insert(gpu::Renderer::new(hwnd)?),
            };
            renderer.resize(width, height)?;
            renderer.draw(
                &scene,
                indices,
                time,
                viewport,
                dirty || changed,
                capture_path,
            )?;
            if capture_path.is_some() {
                captures += 1;
            }
            let now = Instant::now();
            if moving {
                if let Some(previous) = previous_frame {
                    frame_times.push(now.duration_since(previous).as_secs_f64() * 1000.);
                }
                previous_frame = Some(now);
            } else {
                previous_frame = None;
            }
            submitted += 1;
            present_pending = true;
            dirty = false;
        }
        if clock_changed || visibility_changed || report_at.elapsed() >= Duration::from_secs(1) {
            frame_times.sort_by(f64::total_cmp);
            let samples = frame_times.len();
            let percentile = |fraction: f64| {
                frame_times
                    .get(((samples.saturating_sub(1)) as f64 * fraction).round() as usize)
                    .copied()
                    .unwrap_or(0.)
            };
            let mean = if samples > 0 {
                frame_times.iter().sum::<f64>() / samples as f64
            } else {
                0.
            };
            let _ = diagnostics.try_send(json!({
                "renderer":"dcomp-d2d", "state":"ready", "pacing":"dxgi-waitable-vsync",
                "active":indices.len(), "moving":moving, "shown":shown, "position":time,
                "submitted":submitted, "wake_messages":WAKE_COUNT.load(Ordering::Relaxed), "samples":samples, "fps":if mean > 0. {1000./mean} else {0.},
                "interval_p50_ms":percentile(0.5), "interval_p95_ms":percentile(0.95),
                "interval_max_ms":frame_times.last().copied().unwrap_or(0.),
                "subpixel":"continuous-vector", "text":"directwrite-natural-symmetric-semibold", "fallback":false,
            }));
            report_at = Instant::now();
            frame_times.clear();
        }
        if !moving {
            previous_frame = None;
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
    drop(renderer);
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
            fx_sdr: true,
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
            fx_sdr: true,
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
    fn window_wait_outlives_slow_player_startup() {
        use std::cell::Cell;
        let elapsed = Cell::new(Duration::ZERO);
        let found = wait_for_window(
            |timeout| {
                elapsed.set(elapsed.get() + timeout);
                Ok(true)
            },
            || (elapsed.get() >= Duration::from_secs(15)).then_some(42),
        )
        .unwrap();
        assert_eq!(found, Some(42));
        assert!(elapsed.get() >= Duration::from_secs(15));
    }
    #[test]
    fn window_wait_cancels_when_player_exits_without_showing_a_window() {
        use std::cell::Cell;
        let elapsed = Cell::new(Duration::ZERO);
        let found = wait_for_window::<u32>(
            |timeout| {
                elapsed.set(elapsed.get() + timeout);
                Ok(elapsed.get() < Duration::from_millis(300))
            },
            || None,
        )
        .unwrap();
        assert_eq!(found, None);
        assert_eq!(elapsed.get(), Duration::from_millis(300));
    }
    #[test]
    fn window_wait_does_not_attach_after_process_exit() {
        let found = wait_for_window::<u32>(
            |_| Ok(false),
            || panic!("Must not enumerate windows of an exited player"),
        )
        .unwrap();
        assert_eq!(found, None);
    }
    #[test]
    fn viewport_follows_video_letterbox_and_dpi() {
        let viewport = Viewport::from_osd(
            1920,
            1080,
            &json!({"w":960,"h":540,"ml":0,"mr":0,"mt":67.5,"mb":67.5}),
        );
        assert_eq!(
            viewport,
            Viewport {
                x: 0.,
                y: 135.,
                width: 1920.,
                height: 810.
            }
        );
        for (percent, expected_height) in
            [(10, 81.), (25, 202.5), (50, 405.), (75, 607.5), (100, 810.)]
        {
            let area = viewport.danmaku_area(percent);
            assert_eq!(area.height, expected_height);
            assert!(
                (area.y - (viewport.y + (viewport.height - expected_height) / 2.)).abs() < 0.001
            );
            assert_eq!(area.x, viewport.x);
            assert_eq!(area.width, viewport.width);
        }
    }
    #[test]
    fn selection_uses_source_time_and_seek() {
        let s:Scene=serde_json::from_value(json!({"settings":{"delay":2},"entries":[{"time":1.,"end":9.,"text":"中文","mode":1,"color":16777215,"width":48.,"y":0.}]})).unwrap();
        let mut out = vec![];
        s.active(0., &mut out);
        assert!(out.is_empty());
        s.active(4., &mut out);
        assert_eq!(out, vec![0]);
        s.active(12., &mut out);
        assert!(out.is_empty());
        s.active(4., &mut out);
        assert_eq!(out, vec![0]);
    }
}
