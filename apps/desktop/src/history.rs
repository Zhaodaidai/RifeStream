use crate::{
    model::{Playlist, atomic_json, progress_path, read_json},
    online,
};
use anyhow::Result;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, fs, path::Path, time::SystemTime};

pub fn history(root: &Path) -> Result<Value> {
    let playlist = Playlist::load(&root.join("user-data/playlist.json"))?;
    let hidden = read_json(&root.join("var/playback-history-removals.json")).unwrap_or(json!({}));
    let mut groups = HashMap::<String, (u128, Value)>::new();
    let folder = root.join("user-data/playback-progress");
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
        let source_provider = crate::sources::provider(source);
        let category = if let Some(ref provider) = source_provider {
            provider.as_str()
        } else if online::official(source) {
            "platform"
        } else {
            "local"
        };
        let work = item
            .and_then(|i| i.online_work.as_ref())
            .filter(|work| work.is_object())
            .unwrap_or(&v["online_work"]);
        let fallback_series = title.split(" - ").next().unwrap_or(title).trim();
        let series = if category != "local" {
            work["title"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(fallback_series)
        } else {
            fallback_series
        };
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
        let work = item
            .and_then(|i| i.online_work.as_ref())
            .unwrap_or(&v["online_work"]);
        let cover = crate::artwork::cover(&json!({"online_work":work,"cover":v["cover"]}));
        let row = json!({"id":key,"title":title,"series":series,"episode":title.strip_prefix(series).unwrap_or(""),"position":position,"duration":v["duration"],"completed":v["completed"]==true,"category":category,"source":source,"item_id":item.map(|i|&i.id),"session_id":v["session_id"],"online_work":work,"cover":cover});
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn source_history_survives_queue_removal_and_separates_same_titles() {
        let root =
            std::env::temp_dir().join(format!("rife-sources-history-{}", uuid::Uuid::new_v4()));
        let c = crate::controller::Controller::open(root.clone()).unwrap();
        let mut ids = Vec::new();
        for provider in ["hongguo", "sorani"] {
            let source = format!("https://rife-source.invalid/{provider}/fixture");
            c.add_catalog(&[json!({"url":source,"title":"同名作品 - 第1集","online_work":{"title":"同名作品","provider":provider,"id":format!("{provider}:1")}})]).unwrap();
            let state = c.snapshot();
            let item = state["items"].as_array().unwrap().last().unwrap();
            let id = item["id"].as_str().unwrap().to_owned();
            atomic_json(&progress_path(&root,&id),&json!({"position":42.0,"duration":120.0,"title":item["title"],"official_url":source,"online_work":item["online_work"],"session_id":id})).unwrap();
            ids.push(id);
        }
        let result = history(&root).unwrap();
        assert_eq!(result["items"].as_array().unwrap().len(), 2);
        for provider in ["hongguo", "sorani"] {
            assert!(
                result["items"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|i| i["category"] == provider && i["position"] == 42.0 && i["duration"] == 120.0)
            );
        }
        for id in ids {
            c.remove(&id).unwrap();
        }
        assert_eq!(
            history(&root).unwrap()["items"].as_array().unwrap().len(),
            2
        );
        let _ = fs::remove_dir_all(root);
        println!(
            "SOURCE_HISTORY_VERIFIED hongguo=42 sorani=42 same_title=separate queue_removed=retained"
        );
    }
    #[test]
    fn retained_work_covers_and_platform_local_categories() {
        let root = std::env::temp_dir().join(format!("rife-history-{}", uuid::Uuid::new_v4()));
        let c = crate::controller::Controller::open(root.clone()).unwrap();
        let episode = json!({"url":"https://www.bilibili.com/bangumi/play/ep1","title":"凡人修仙传 - 1","online_work":{"title":"凡人修仙传","cover":"//i0.hdslb.com/cover.jpg","provider":"bilibili"}});
        c.add_catalog(std::slice::from_ref(&episode)).unwrap();
        let state = c.snapshot();
        let item = &state["items"][0];
        let id = item["id"].as_str().unwrap();
        atomic_json(&progress_path(&root,id),&json!({"position":12.,"title":item["title"],"official_url":item["source"],"online_work":item["online_work"]})).unwrap();
        let local = c
            .add(
                vec!["http://192.168.10.1/example.mkv".into()],
                vec![Some("本地测试".into())],
            )
            .unwrap();
        atomic_json(
            &progress_path(&root, &local[0].id),
            &json!({"position":34.,"title":"本地测试","official_url":local[0].source}),
        )
        .unwrap();
        let rows = history(&root).unwrap();
        assert_eq!(
            rows["items"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|r| r["category"] == "platform")
                .count(),
            1
        );
        assert_eq!(
            rows["items"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|r| r["category"] == "local")
                .count(),
            1
        );
        c.remove(id).unwrap();
        let old = history(&root).unwrap();
        let row = old["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["category"] == "platform")
            .unwrap();
        assert_eq!(row["cover"], "https://i0.hdslb.com/cover.jpg");
        fs::remove_dir_all(root).unwrap();
    }
}
