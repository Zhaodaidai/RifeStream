//! CPU policy only: GPU allocations, stream ownership and pixels never cross here.
use std::{
    ffi::{CStr, c_char, c_void},
    io::Write,
    time::Instant,
};
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Frame {
    y: u64,
    uv: u64,
    y_pitch: i32,
    uv_pitch: i32,
    width: i32,
    height: i32,
    full_range: i32,
    matrix: i32,
    bit_depth: i32,
}
#[repr(C)]
#[derive(Default, Debug)]
pub struct Plan {
    pub order: [i32; 4],
    pub first: i32,
    pub prepare: i32,
    pub rebind: i32,
    pub window: i32,
    pub timestep: f32,
}
struct Cache {
    previous: [Frame; 4],
    order: [i32; 4],
    sequence: Option<u64>,
    bound: i32,
}
impl Default for Cache {
    fn default() -> Self {
        Self {
            previous: [Frame::default(); 4],
            order: [0, 1, 2, 3],
            sequence: None,
            bound: -1,
        }
    }
}
impl Cache {
    fn plan(&mut self, seq: u64, frames: &[Frame; 4], fraction: f32) -> Plan {
        let prepare = self.sequence != Some(seq);
        let mut first = 4;
        if prepare {
            let reuse = self.sequence.is_some_and(|s| s != u64::MAX && s + 1 == seq)
                && self.previous[1..] == frames[..3];
            first = if reuse {
                self.order.rotate_left(1);
                3
            } else {
                0
            };
            self.previous = *frames;
            self.sequence = Some(seq);
            self.bound = -1;
        }
        let window = if fraction < 0.5 { 0 } else { 1 };
        let rebind = fraction != 0. && self.bound != window;
        if rebind {
            self.bound = window;
        }
        Plan {
            order: self.order,
            first,
            prepare: prepare as i32,
            rebind: rebind as i32,
            window,
            timestep: if window == 0 { 1. + fraction } else { fraction },
        }
    }
}
#[unsafe(no_mangle)]
pub extern "C" fn rife_core_create() -> *mut c_void {
    Box::into_raw(Box::new(Cache::default())).cast()
}
/// # Safety
/// Handle must be live and exclusively accessed; frames and out point to four ABI frames and one plan.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rife_core_plan(
    handle: *mut c_void,
    seq: u64,
    frames: *const Frame,
    fraction: f32,
    out: *mut Plan,
) -> i32 {
    if handle.is_null() || frames.is_null() || out.is_null() || !(0. ..1.).contains(&fraction) {
        return -1;
    }
    unsafe {
        *out = (&mut *handle.cast::<Cache>()).plan(seq, &*frames.cast::<[Frame; 4]>(), fraction);
    }
    0
}
/// # Safety
/// Handle came from rife_core_create and is destroyed once, with no concurrent calls.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rife_core_destroy(handle: *mut c_void) {
    if !handle.is_null() {
        unsafe {
            drop(Box::from_raw(handle.cast::<Cache>()));
        }
    }
}
struct Trace {
    path: std::path::PathBuf,
    previous: Instant,
    stages: Vec<(String, f64)>,
}
#[unsafe(no_mangle)]
pub extern "C" fn rife_trace_create() -> *mut c_void {
    let Some(path) = std::env::var_os("RIFE_STARTUP_NATIVE").filter(|p| !p.is_empty()) else {
        return std::ptr::null_mut();
    };
    Box::into_raw(Box::new(Trace {
        path: path.into(),
        previous: Instant::now(),
        stages: Vec::with_capacity(12),
    }))
    .cast()
}
/// # Safety
/// Optional handle is a live Trace; name is a valid terminated UTF-8/ASCII string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rife_trace_mark(handle: *mut c_void, name: *const c_char) {
    if handle.is_null() || name.is_null() {
        return;
    }
    let t = unsafe { &mut *handle.cast::<Trace>() };
    let elapsed = t.previous.elapsed().as_secs_f64() * 1000.;
    let name = unsafe { CStr::from_ptr(name) }.to_string_lossy();
    // Stage names are internal ASCII identifiers, never arbitrary user strings.
    if name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        t.stages.push((name.into_owned(), elapsed));
    }
    t.previous = Instant::now();
}
/// # Safety
/// Optional handle is a live Trace.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rife_trace_publish(handle: *mut c_void) -> i32 {
    if handle.is_null() {
        return 0;
    }
    let t = unsafe { &*handle.cast::<Trace>() };
    let result = (|| -> std::io::Result<()> {
        let mut f = std::io::BufWriter::new(std::fs::File::create(&t.path)?);
        write!(f, "{{\"version\":1,\"stages\":[")?;
        for (i, (name, ms)) in t.stages.iter().enumerate() {
            if i != 0 {
                write!(f, ",")?;
            }
            write!(f, "{{\"name\":\"{name}\",\"duration_ms\":{ms}}}")?;
        }
        write!(f, "]}}")?;
        f.flush()
    })();
    if result.is_ok() { 0 } else { -1 }
}
/// # Safety
/// Handle came from rife_trace_create and is destroyed once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rife_trace_destroy(handle: *mut c_void) {
    if !handle.is_null() {
        unsafe {
            drop(Box::from_raw(handle.cast::<Trace>()));
        }
    }
}
/// # Safety
/// path is a terminated UTF-8 string; data/len are writable output slots.
/// Returned handle owns the bytes until rife_engine_destroy, without a second buffer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rife_engine_read(
    path: *const c_char,
    data: *mut *const u8,
    len: *mut usize,
) -> *mut c_void {
    if path.is_null() || data.is_null() || len.is_null() {
        return std::ptr::null_mut();
    }
    unsafe {
        *data = std::ptr::null();
        *len = 0;
    }
    let Ok(path) = unsafe { CStr::from_ptr(path) }.to_str() else {
        return std::ptr::null_mut();
    };
    let Ok(bytes) = std::fs::read(path) else {
        return std::ptr::null_mut();
    };
    unsafe {
        *data = bytes.as_ptr();
        *len = bytes.len();
    }
    Box::into_raw(Box::new(bytes)).cast()
}
/// # Safety
/// Optional handle came from rife_engine_read and is destroyed once, after TensorRT deserialization.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rife_engine_destroy(handle: *mut c_void) {
    if !handle.is_null() {
        unsafe {
            drop(Box::from_raw(handle.cast::<Vec<u8>>()));
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn engine_bytes_utf8_path_and_trace_publish() {
        let dir = std::env::temp_dir().join(format!("rife-core-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let engine = dir.join("引擎.bin");
        std::fs::write(&engine, b"engine-fixture").unwrap();
        let path = std::ffi::CString::new(engine.to_str().unwrap()).unwrap();
        let (mut data, mut len) = (std::ptr::null(), 0);
        unsafe {
            let h = rife_engine_read(path.as_ptr(), &mut data, &mut len);
            assert!(!h.is_null());
            assert_eq!(std::slice::from_raw_parts(data, len), b"engine-fixture");
            rife_engine_destroy(h);
            let t = Box::into_raw(Box::new(Trace {
                path: dir.join("诊断.json"),
                previous: Instant::now(),
                stages: Vec::new(),
            }))
            .cast();
            rife_trace_mark(t, c"engine_file_read".as_ptr());
            assert_eq!(rife_trace_publish(t), 0);
            rife_trace_destroy(t);
        }
        let trace = std::fs::read_to_string(dir.join("诊断.json")).unwrap();
        assert!(trace.contains("engine_file_read"));
        assert!(trace.starts_with("{\"version\":1"));
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn schedule_reuse_reset_rebind() {
        let mut c = Cache::default();
        let mut frames = [Frame::default(); 4];
        for (i, f) in frames.iter_mut().enumerate() {
            f.y = i as u64 + 1;
        }
        assert_eq!(c.plan(1, &frames, 0.).first, 0);
        assert_eq!(c.plan(1, &frames, 0.25).rebind, 1);
        assert_eq!(c.plan(1, &frames, 0.3).rebind, 0);
        assert_eq!(c.plan(1, &frames, 0.5).rebind, 1);
        frames.rotate_left(1);
        frames[3].y = 5;
        let p = c.plan(2, &frames, 0.);
        assert_eq!(p.first, 3);
        assert_eq!(p.order, [1, 2, 3, 0]);
        assert_eq!(c.plan(4, &frames, 0.).first, 0);
        assert_eq!(c.plan(3, &frames, 0.).first, 0);
    }
    #[test]
    fn descriptor_changes_and_wrap_do_not_reuse() {
        let mut c = Cache::default();
        let mut frames = [Frame::default(); 4];
        c.plan(0, &frames, 0.);
        frames[0].bit_depth = 10;
        assert_eq!(c.plan(1, &frames, 0.).first, 0);
        c.plan(u64::MAX, &frames, 0.);
        assert_eq!(c.plan(0, &frames, 0.).first, 0);
    }
    #[test]
    fn ffi_layout_and_validation() {
        assert_eq!(std::mem::size_of::<Frame>(), 48);
        assert_eq!(std::mem::size_of::<Plan>(), 36);
        let h = rife_core_create();
        let f = [Frame::default(); 4];
        let mut p = Plan::default();
        unsafe {
            assert_eq!(rife_core_plan(h, 0, f.as_ptr(), f32::NAN, &mut p), -1);
            assert_eq!(rife_core_plan(h, 0, f.as_ptr(), 0., &mut p), 0);
            rife_core_destroy(h);
        }
    }
}
