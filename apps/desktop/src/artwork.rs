//! Background cover fetch/decode: no network or image decoding on the UI thread.
use crate::model::{atomic_json, read_json};
use anyhow::{Context, Result};
use cpui::Bitmap;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    time::Duration,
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
    if url.is_empty() {
        url = discover(source)?;
    }
    anyhow::ensure!(!url.is_empty(), "Empty cover URL");
    let cache = root
        .join("var/cover-cache")
        .join(format!("{}.image", key(&url)));
    let mut bytes = if cache.is_file() {
        fs::read(&cache)?
    } else {
        let mut bytes = Vec::new();
        let mut response = crate::online::client()?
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
    let bitmap = Bitmap::from_png(&bytes)
        .or_else(|_| Bitmap::from_jpeg(&bytes))
        .or_else(|_| Bitmap::from_webp(&bytes))
        .map_err(|e| anyhow::anyhow!("Invalid cover image: {e}"))?;
    fs::create_dir_all(cache.parent().unwrap())?;
    fs::write(&cache, &bytes)?;
    if !source.is_empty() {
        atomic_json(&metadata, &json!({"cover":url}))?;
    }
    Ok(bitmap)
}
#[derive(Default)]
struct ImageCache {
    entries: HashMap<String, (Option<Bitmap>, u64)>,
    clock: u64,
}
type Images = Arc<Mutex<ImageCache>>;
pub struct Covers {
    images: Images,
    queue: mpsc::SyncSender<(String, Value)>,
    waker: Arc<Mutex<Option<cpui::Waker>>>,
}
impl Covers {
    pub fn preload(&self, root: &Path, row: &Value) -> Result<()> {
        let bitmap = load(root, row)?;
        let url = cover(row);
        let key = if url.is_empty() {
            row["source"]
                .as_str()
                .or(row["url"].as_str())
                .unwrap_or("")
                .into()
        } else {
            url
        };
        let mut cache = self.images.lock().unwrap();
        cache.clock += 1;
        let tick = cache.clock;
        cache.entries.insert(key, (Some(bitmap), tick));
        Ok(())
    }
    pub fn new(root: PathBuf) -> Self {
        let images: Images = Arc::new(Mutex::new(ImageCache::default()));
        let shared = images.clone();
        let waker: Arc<Mutex<Option<cpui::Waker>>> = Arc::new(Mutex::new(None));
        let notify = waker.clone();
        let (queue, rx) = mpsc::sync_channel::<(String, Value)>(128);
        std::thread::spawn(move || {
            while let Ok((key, row)) = rx.recv() {
                let result = load(&root, &row);
                if let Err(e) = &result {
                    let _ = fs::create_dir_all(root.join("var/cover-cache"));
                    let _ = fs::write(
                        root.join("var/cover-cache/last-error.txt"),
                        format!("{key}: {e:#}"),
                    );
                }
                if let Some(entry) = shared.lock().unwrap().entries.get_mut(&key) {
                    entry.0 = result.ok();
                }
                if let Some(waker) = notify.lock().unwrap().as_ref() {
                    waker.wake();
                }
            }
        });
        Self {
            images,
            queue,
            waker,
        }
    }
    pub fn set_waker(&self, waker: cpui::Waker) {
        *self.waker.lock().unwrap() = Some(waker);
    }
    pub fn get(&self, row: &Value) -> Option<Bitmap> {
        let url = cover(row);
        let source = row["source"].as_str().or(row["url"].as_str()).unwrap_or("");
        if url.is_empty() && !crate::online::official(source) {
            return None;
        }
        let key = if url.is_empty() { source.into() } else { url };
        let mut images = self.images.lock().unwrap();
        images.clock += 1;
        let tick = images.clock;
        if let Some((bitmap, last)) = images.entries.get_mut(&key) {
            *last = tick;
            return bitmap.clone();
        }
        if self.queue.try_send((key.clone(), row.clone())).is_ok() {
            if images.entries.len() >= 256 {
                if let Some(oldest) = images
                    .entries
                    .iter()
                    .min_by_key(|(_, (_, tick))| tick)
                    .map(|(key, _)| key.clone())
                {
                    images.entries.remove(&oldest);
                }
            }
            images.entries.insert(key, (None, tick));
        }
        None
    }
}
#[cfg(test)]
mod tests {
    use super::*;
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
