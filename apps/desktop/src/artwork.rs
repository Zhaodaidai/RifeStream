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
    let bytes = if cache.is_file() {
        fs::read(&cache)?
    } else {
        let mut bytes = Vec::new();
        let mut response = crate::online::client()?
            .get(&url)
            .header(
                "Referer",
                if url.contains("hdslb.com") {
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
    let bitmap = Bitmap::from_png(&bytes)
        .or_else(|_| Bitmap::from_jpeg(&bytes))
        .or_else(|_| Bitmap::from_webp(&bytes))
        .map_err(|e| anyhow::anyhow!("Invalid cover image: {e}"))?;
    fs::create_dir_all(cache.parent().unwrap())?;
    if !cache.is_file() {
        fs::write(&cache, &bytes)?;
    }
    if !source.is_empty() {
        atomic_json(&metadata, &json!({"cover":url}))?;
    }
    Ok(bitmap)
}
type Images = Arc<Mutex<HashMap<String, Option<Bitmap>>>>;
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
        self.images.lock().unwrap().insert(key, Some(bitmap));
        Ok(())
    }
    pub fn new(root: PathBuf) -> Self {
        let images: Images = Arc::new(Mutex::new(HashMap::new()));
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
                shared.lock().unwrap().insert(key, result.ok());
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
        if let Some(bitmap) = images.get(&key) {
            return bitmap.clone();
        }
        if images.len() >= 256 {
            images.clear();
        }
        if self.queue.try_send((key.clone(), row.clone())).is_ok() {
            images.insert(key, None);
        }
        None
    }
}
#[cfg(test)]
mod tests {
    use super::*;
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
