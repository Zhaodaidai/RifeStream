use crate::{
    model::{Playlist, atomic_json, progress_path, read_json},
    online,
};
use anyhow::Result;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, fs, path::Path, time::SystemTime};

pub fn history(root: &Path) -> Result<Value> {
    let playlist = Playlist::load(&root.join("var/playlist.json"))?;
    let hidden = read_json(&root.join("var/playback-history-removals.json")).unwrap_or(json!({}));
    let mut groups = HashMap::<String, (u128, Value)>::new();
    let folder = root.join("var/playback-progress");
    if !folder.is_dir() {
        return Ok(json!({"items":[]}));
    }
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().is_none_or(|e| e != "json") {
            continue;
        }
        let Some(v) = read_json(&path) else { continue };
        let Some(position) = v["position"].as_f64().filter(|p| p.is_finite() && *p >= 0.) else {
            continue;
        };
        let item = playlist
            .items
            .iter()
            .find(|i| progress_path(root, &i.id) == path);
        let title = item
            .map(|i| i.title.as_str())
            .or_else(|| v["title"].as_str())
            .unwrap_or("");
        if title.is_empty() {
            continue;
        }
        let source = item
            .map(|i| i.source.as_str())
            .or_else(|| v["official_url"].as_str())
            .unwrap_or("");
        let category = if online::official(source) {
            "platform"
        } else {
            "local"
        };
        let series = title.split(" - ").next().unwrap_or(title).trim();
        let key = format!(
            "{:x}",
            Sha256::digest(format!("{category}:{}", series.to_lowercase()).as_bytes())
        );
        let modified = entry
            .metadata()?
            .modified()?
            .duration_since(SystemTime::UNIX_EPOCH)?
            .as_nanos();
        if hidden[&key]["session_id"].is_string() && hidden[&key]["session_id"] == v["session_id"]
            || hidden[&key]["removed_at_ns"]
                .as_u64()
                .is_some_and(|t| modified <= u128::from(t))
        {
            continue;
        }
        let row = json!({"id":key,"title":title,"series":series,"episode":title.strip_prefix(series).unwrap_or(""),"position":position,"completed":v["completed"]==true,"category":category,"source":source,"item_id":item.map(|i|&i.id),"session_id":v["session_id"]});
        if groups.get(&key).is_none_or(|(t, _)| *t < modified) {
            groups.insert(key, (modified, row));
        }
    }
    let mut rows: Vec<_> = groups.into_values().collect();
    rows.sort_by_key(|(t, _)| std::cmp::Reverse(*t));
    Ok(json!({"items":rows.into_iter().map(|(_,v)|v).collect::<Vec<_>>()}))
}
pub fn remove(root: &Path, id: &str) -> Result<Value> {
    anyhow::ensure!(
        id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit()),
        "Invalid history ID"
    );
    let path = root.join("var/playback-history-removals.json");
    let mut v = read_json(&path).unwrap_or(json!({}));
    let history = history(root)?;
    let session = history["items"]
        .as_array()
        .and_then(|a| a.iter().find(|v| v["id"] == id))
        .map(|v| v["session_id"].clone())
        .unwrap_or(Value::Null);
    v[id] = json!({"removed_at_ns":SystemTime::now().duration_since(SystemTime::UNIX_EPOCH)?.as_nanos() as u64,"session_id":session});
    atomic_json(&path, &v)?;
    self::history(root)
}
