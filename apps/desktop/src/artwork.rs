//! Background cover fetch/decode: no network or image decoding on the UI thread.
use crate::model::{atomic_json, read_json};
use anyhow::{Context, Result};
use cpui::Bitmap;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex},
    time::{Duration, Instant},
};
pub fn normalize(raw: &str) -> String {
    let raw = raw.trim();
    // CMS upload paths are served by the API host; site pages return 404 for these assets.
    let repaired = raw
        .strip_prefix("https://www.sorani.net/sorani-cms/uploads/")
        .map(|p| format!("https://api.sorani.cc/sorani-cms/uploads/{p}"));
    let raw = repaired.as_deref().unwrap_or(raw);
    let raw = if raw.starts_with("//") {
        format!("https:{raw}")
    } else {
        raw.into()
    };
    url::Url::parse(&raw)
        .ok()
        .filter(|u| ["http", "https"].contains(&u.scheme()) && u.host_str().is_some())
        .map(|mut u| {
            if u.scheme() == "http" {
                let _ = u.set_scheme("https");
            }
            u.to_string()
        })
        .unwrap_or_default()
}
pub fn cover(row: &Value) -> String {
    for value in [
        &row["cover"],
        &row["online_work"]["cover"],
        &row["work"]["cover"],
    ] {
        let value = normalize(value.as_str().unwrap_or(""));
        if !value.is_empty() {
            return value;
        }
    }
    String::new()
}
pub fn decorate(mut episodes: Value, work: &Value, provider: &str) -> Value {
    let mut metadata = work.clone();
    metadata["provider"] = json!(provider);
    metadata["cover"] = json!(cover(work));
    metadata.as_object_mut().map(|m| m.remove("episodes"));
    if let Some(rows) = episodes["items"].as_array_mut() {
        for row in rows {
            row["online_work"] = metadata.clone();
            row["cover"] = metadata["cover"].clone();
            let series = work["title"].as_str().unwrap_or("");
            let title = row["title"].as_str().unwrap_or("");
            if !series.is_empty() && !title.starts_with(series) {
                row["title"] = json!(format!("{series} - {title}"));
            }
        }
    }
    episodes
}
fn key(raw: &str) -> String {
    format!("{:x}", Sha256::digest(raw.as_bytes()))
}
fn discover(source: &str) -> Result<String> {
    anyhow::ensure!(
        crate::online::official(source),
        "No platform cover metadata"
    );
    let url = url::Url::parse(source)?;
    if url.host_str() == Some("www.bilibili.com") {
        let tail = url.path().rsplit('/').next().unwrap_or("");
        let (id, episode) = if let Some(id) = tail.strip_prefix("ep") {
            (id, true)
        } else {
            (tail.strip_prefix("ss").context("No season ID")?, false)
        };
        return Ok(normalize(
            crate::bilibili::season(id, episode)?["cover"]
                .as_str()
                .unwrap_or(""),
        ));
    }
    let mut text = String::new();
    crate::online::client()?
        .get(source)
        .send()?
        .error_for_status()?
        .take(2 * 1024 * 1024)
        .read_to_string(&mut text)?;
    for tag in text.split('<').filter(|t| t.starts_with("meta ")) {
        if !tag.contains("og:image") {
            continue;
        }
        if let Some(tail) = tag.split_once("content=").map(|(_, t)| t) {
            let quote = tail.chars().next().unwrap_or(' ');
            if let Some(value) = tail.get(1..).and_then(|t| t.split(quote).next()) {
                return Ok(normalize(&value.replace("&amp;", "&")));
            }
        }
    }
    anyhow::bail!("Platform did not provide a cover")
}
pub fn load(root: &Path, row: &Value) -> Result<Bitmap> {
    load_with_client(root, row, &mut None)
}
mod thumbnail;
fn load_with_client(
    root: &Path,
    row: &Value,
    client: &mut Option<reqwest::blocking::Client>,
) -> Result<Bitmap> {
    let mut url = cover(row);
    let source = row["source"].as_str().or(row["url"].as_str()).unwrap_or("");
    let metadata = root
        .join("var/cover-cache")
        .join(format!("{}.json", key(source)));
    if url.is_empty() {
        url = read_json(&metadata)
            .and_then(|v| v["cover"].as_str().map(String::from))
            .unwrap_or_default();
    }
    let discovered = url.is_empty();
    if discovered {
        url = discover(source)?;
    }
    anyhow::ensure!(!url.is_empty(), "Empty cover URL");
    let cache = root
        .join("var/cover-cache")
        .join(format!("{}.image", key(&url)));
    // Only decoded images enter the disk cache. A broken hit falls through to fetch.
    if let Ok(bytes) = fs::read(&cache)
        && let Ok(bitmap) = thumbnail::decode(&cache, &bytes)
    {
        if discovered {
            let _ = atomic_json(&metadata, &json!({"cover":url}));
        }
        return Ok(bitmap);
    }
    let mut bytes = {
        let mut bytes = Vec::new();
        if client.is_none() {
            *client = Some(crate::online::client()?);
        }
        let mut response = client.as_ref().unwrap()
            .get(&url)
            .header(
                "Referer",
                if url.contains("sorani.") {
                    "https://www.sorani.net/"
                } else if url.contains("fqnovelpic.com") {
                    "https://hongguoduanju.com/"
                } else if url.contains("hdslb.com") {
                    "https://www.bilibili.com/"
                } else {
                    "https://v.qq.com/"
                },
            )
            .timeout(Duration::from_secs(10))
            .send()?
            .error_for_status()?
            .take(4 * 1024 * 1024 + 1);
        response.read_to_end(&mut bytes)?;
        anyhow::ensure!(bytes.len() <= 4 * 1024 * 1024, "Cover exceeds 4 MiB");
        bytes
    };
    if bytes.get(4..8) == Some(b"ftyp") {
        use std::process::{Command, Stdio};
        fs::create_dir_all(cache.parent().unwrap())?;
        let input = cache.with_extension(format!("{}.heic", uuid::Uuid::new_v4()));
        fs::write(&input, &bytes)?;
        let input_name = input.to_string_lossy();
        let mut command = Command::new(root.join("runtime/mpv-native/ffmpeg.exe"));
        command
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-i",
                input_name.as_ref(),
                "-frames:v",
                "1",
                "-vf",
                "scale=400:-2",
                "-f",
                "image2pipe",
                "-vcodec",
                "png",
                "pipe:1",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        let output = command.output();
        let _ = fs::remove_file(&input);
        let output = output?;
        anyhow::ensure!(
            output.status.success() && !output.stdout.is_empty(),
            "Cover decode failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        bytes = output.stdout;
    }
    let bitmap = thumbnail::decode(&cache, &bytes)?;
    if fs::create_dir_all(cache.parent().unwrap()).is_ok() {
        let temp = cache.with_extension(uuid::Uuid::new_v4().to_string());
        if fs::write(&temp, &bytes).and_then(|_| fs::rename(&temp, &cache)).is_err() {
            let _ = fs::remove_file(temp);
        }
        if !source.is_empty() {
            let _ = atomic_json(&metadata, &json!({"cover":url}));
        }
    }
    Ok(bitmap)
}
const MEMORY_LIMIT: usize = 64 * 1024 * 1024;
const MAX_PENDING: usize = 48;
type Job = (String, Value);

#[derive(Default)]
struct ImageCache {
    entries: HashMap<String, (Bitmap, u64)>,
    failed: HashMap<String, Instant>,
    clock: u64,
    bytes: usize,
    frame: VecDeque<Job>,
    pending: VecDeque<Job>,
    active: HashSet<String>,
    closed: bool,
}

fn bitmap_bytes(bitmap: &Bitmap) -> usize {
    let (w, h) = bitmap.size();
    w as usize * h as usize * 4
}

impl ImageCache {
    fn store(&mut self, key: String, bitmap: Bitmap) {
        self.clock += 1;
        self.failed.remove(&key);
        self.bytes += bitmap_bytes(&bitmap);
        if let Some((old, _)) = self.entries.insert(key, (bitmap, self.clock)) {
            self.bytes -= bitmap_bytes(&old);
        }
        while self.bytes > MEMORY_LIMIT || self.entries.len() > 256 {
            let oldest = self.entries.iter().min_by_key(|(_, (_, tick))| tick).unwrap().0.clone();
            let (old, _) = self.entries.remove(&oldest).unwrap();
            self.bytes -= bitmap_bytes(&old);
        }
    }

    fn lookup(&mut self, key: String, url: &str, source: &str) -> Option<Bitmap> {
        self.clock += 1;
        if let Some((bitmap, last)) = self.entries.get_mut(&key) {
            *last = self.clock;
            return Some(bitmap.clone());
        }
        if self.failed.get(&key).is_some_and(|t| t.elapsed() < Duration::from_secs(30)) {
            return None;
        }
        self.failed.remove(&key);
        if self.frame.len() < MAX_PENDING && !self.active.contains(&key)
            && !self.frame.iter().any(|(id, _)| id == &key)
        {
            self.frame.push_back((key, json!({"source":source, "cover":url})));
        }
        None
    }

    // A frame describes the full viewport in priority order. Discard queued jobs for
    // old views; keep running requests so returning to the same URL never duplicates one.
    fn publish(&mut self) {
        self.frame.retain(|(key, _)| !self.active.contains(key)
            && !self.entries.contains_key(key) && !self.failed.contains_key(key));
        std::mem::swap(&mut self.pending, &mut self.frame);
        self.frame.clear();
    }

    fn next(&mut self) -> Option<Job> {
        let job = self.pending.pop_front()?;
        self.active.insert(job.0.clone());
        Some(job)
    }
}

#[derive(Default)]
struct Workers {
    cache: Mutex<ImageCache>,
    ready: Condvar,
    waker: Mutex<Option<cpui::Waker>>,
}

pub struct Covers(Arc<Workers>);

impl Drop for Covers {
    fn drop(&mut self) {
        self.0.cache.lock().unwrap().closed = true;
        self.0.ready.notify_all();
    }
}

impl Covers {
    pub fn preload(&self, root: &Path, row: &Value) -> Result<()> {
        let bitmap = load(root, row)?;
        let mut key = cover(row);
        if key.is_empty() {
            key = row["source"].as_str().or(row["url"].as_str()).unwrap_or("").to_owned();
        }
        self.0.cache.lock().unwrap().store(key, bitmap);
        Ok(())
    }
    pub fn new(root: PathBuf) -> Self {
        let workers = Arc::new(Workers::default());
        for _ in 0..4 {
            let shared = workers.clone();
            let root = root.clone();
            std::thread::spawn(move || {
                let mut client = None;
                loop {
                    let mut cache = shared.cache.lock().unwrap();
                    while !cache.closed && cache.pending.is_empty() {
                        cache = shared.ready.wait(cache).unwrap();
                    }
                    if cache.closed { return; }
                    let (key, row) = cache.next().unwrap();
                    drop(cache);
                    let result = load_with_client(&root, &row, &mut client);
                    if let Err(e) = &result {
                        let _ = fs::create_dir_all(root.join("var/cover-cache"));
                        let _ = fs::write(root.join("var/cover-cache/last-error.txt"), format!("{key}: {e:#}"));
                    }
                    let mut cache = shared.cache.lock().unwrap();
                    cache.active.remove(&key);
                    match result {
                        Ok(bitmap) => cache.store(key, bitmap),
                        Err(_) => {
                            if cache.failed.len() >= 256 {
                                let oldest = cache.failed.iter().min_by_key(|(_, t)| **t).unwrap().0.clone();
                                cache.failed.remove(&oldest);
                            }
                            cache.failed.insert(key, Instant::now());
                        }
                    }
                    drop(cache);
                    if let Some(waker) = shared.waker.lock().unwrap().as_ref() { waker.wake(); }
                }
            });
        }
        Self(workers)
    }
    pub fn set_waker(&self, waker: cpui::Waker) {
        *self.0.waker.lock().unwrap() = Some(waker);
    }
    pub fn finish_frame(&self) {
        let mut cache = self.0.cache.lock().unwrap();
        cache.publish();
        if !cache.pending.is_empty() { self.0.ready.notify_all(); }
    }
    pub fn get(&self, row: &Value) -> Option<Bitmap> {
        let url = cover(row);
        let source = row["source"].as_str().or(row["url"].as_str()).unwrap_or("");
        if url.is_empty() && !crate::online::official(source) { return None; }
        let key = if url.is_empty() { source.to_owned() } else { url.clone() };
        self.0.cache.lock().unwrap().lookup(key, &url, source)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scrolling_drops_stale_work_and_coalesces_active_urls() {
        let mut cache = ImageCache::default();
        for i in 0..100 {
            cache.lookup(format!("old-{i}"), "", "");
        }
        cache.publish();
        assert_eq!(cache.pending.len(), MAX_PENDING);
        let (running, _) = cache.next().unwrap();
        for key in ["visible", "visible", running.as_str(), "edge"] {
            cache.lookup(key.into(), "", "");
        }
        cache.publish();
        assert_eq!(cache.next().unwrap().0, "visible");
        assert_eq!(cache.next().unwrap().0, "edge");
        assert!(cache.next().is_none());
        assert!(cache.active.contains(&running));
    }
    #[test]
    fn thumbnails_recover_from_corruption_and_original_change() {
        let root = std::env::temp_dir().join(format!("rife-thumb-{}", uuid::Uuid::new_v4()));
        let file = root.join("test.image");
        let derived = root.join("thumb-v1/test.rgba");
        let make = |color| {
            let mut data = Vec::new();
            png::Encoder::new(&mut data, 640, 920).write_header().unwrap()
                .write_image_data(&vec![color; 640 * 920]).unwrap();
            data
        };
        let bytes = make(43);
        let first = thumbnail::decode(&file, &bytes).unwrap();
        assert_eq!(first.size(), (320, 460));
        let mut broken = fs::read(&derived).unwrap();
        broken[100] ^= 0xff;
        fs::write(&derived, broken).unwrap();
        assert!(first == thumbnail::decode(&file, &bytes).unwrap());
        assert!(first != thumbnail::decode(&file, &make(98)).unwrap());
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn bitmap_budget_evicts_cold_images_first() {
        let mut cache = ImageCache::default();
        let bitmap = Bitmap::from_rgba(320, 460, vec![0; 320 * 460 * 4]).unwrap();
        let count = MEMORY_LIMIT / bitmap_bytes(&bitmap);
        for i in 0..count { cache.store(i.to_string(), bitmap.clone()); }
        cache.lookup("0".into(), "", "");
        cache.store("new".into(), bitmap);
        assert!(cache.bytes <= MEMORY_LIMIT);
        assert!(cache.entries.contains_key("0"));
        assert!(!cache.entries.contains_key("1"));
    }
    #[test]
    fn disk_hit_does_not_rewrite_or_connect() {
        let root = std::env::temp_dir().join(format!("rife-hit-{}", uuid::Uuid::new_v4()));
        let cache = root.join("var/cover-cache");
        fs::create_dir_all(&cache).unwrap();
        let url = "https://cover.test/poster.png";
        let file = cache.join(format!("{}.image", key(url)));
        let mut bytes = Vec::new();
        png::Encoder::new(&mut bytes, 1, 1).write_header().unwrap()
            .write_image_data(&[42]).unwrap();
        fs::write(&file, bytes).unwrap();
        let old = std::time::SystemTime::now() - Duration::from_secs(3600);
        fs::File::options().write(true).open(&file).unwrap().set_modified(old).unwrap();
        let before = fs::metadata(&file).unwrap().modified().unwrap();
        let mut client = None;
        load_with_client(&root, &json!({"cover":url}), &mut client).unwrap();
        assert!(client.is_none());
        assert_eq!(fs::metadata(&file).unwrap().modified().unwrap(), before);
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn full_cover_cache_retains_visible_images() {
        let root = std::env::temp_dir().join(format!("rife-cover-cache-{}", uuid::Uuid::new_v4()));
        let cache = root.join("var/cover-cache");
        fs::create_dir_all(&cache).unwrap();
        let mut bytes = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut bytes, 1, 1);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            enc.write_header()
                .unwrap()
                .write_image_data(&[10, 20, 30, 255])
                .unwrap();
        }
        let covers = Covers::new(root.clone());
        let mut rows = Vec::new();
        for i in 0..257 {
            let row = json!({"id":i.to_string(),"cover":format!("https://cover.test/{i}.png")});
            fs::write(
                cache.join(format!("{}.image", key(row["cover"].as_str().unwrap()))),
                &bytes,
            )
            .unwrap();
            if i < 256 {
                covers.preload(&root, &row).unwrap();
            }
            rows.push(row);
        }
        let first = covers.get(&rows[0]).unwrap();
        covers.get(&rows[256]);
        covers.finish_frame();
        let deadline = Instant::now() + Duration::from_secs(3);
        while covers.get(&rows[256]).is_none() {
            assert!(Instant::now() < deadline, "worker did not finish disk hit");
            std::thread::sleep(Duration::from_millis(2));
        }
        let retained = covers.get(&rows[0]);
        println!(
            "COVER_CACHE_THRESHOLD count=257 visible_retained={} full_cache_reset={}",
            retained.is_some(),
            retained.is_none()
        );
        assert_eq!(
            retained,
            Some(first),
            "cache capacity must not clear visible covers"
        );
        drop(covers);
        let _ = fs::remove_dir_all(root);
    }
    #[test]
    fn cover_metadata_survives_episode_selection() {
        let v = decorate(
            json!({"items":[{"title":"第1集","url":"https://www.bilibili.com/bangumi/play/ep1"}]}),
            &json!({"title":"凡人修仙传","cover":"//i0.hdslb.com/a.jpg","id":"28747"}),
            "bilibili",
        );
        assert_eq!(v["items"][0]["title"], "凡人修仙传 - 第1集");
        assert_eq!(cover(&v["items"][0]), "https://i0.hdslb.com/a.jpg");
        assert_eq!(v["items"][0]["online_work"]["provider"], "bilibili");
        assert!(normalize("javascript:bad").is_empty());
    }
}
