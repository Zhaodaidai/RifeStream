use crate::model::{atomic_json, read_json};
use anyhow::{Context, Result, bail};
use reqwest::blocking::Client;
use serde_json::{Value, json};
use std::{path::Path, time::Duration};

pub fn client() -> Result<Client> {
    Ok(Client::builder().timeout(Duration::from_secs(20)).user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/140.0.0.0 Safari/537.36").build()?)
}
pub struct Resolved {
    pub video: String,
    pub audio: Option<String>,
    pub headers: Vec<String>,
}
pub fn official(source: &str) -> bool {
    url::Url::parse(source)
        .ok()
        .and_then(|u| u.host_str().map(String::from))
        .is_some_and(|h| {
            [
                "www.bilibili.com",
                "bilibili.com",
                "v.qq.com",
                "www.iqiyi.com",
                "v.youku.com",
                "www.mgtv.com",
            ]
            .contains(&h.as_str())
        })
}
pub fn config(root: &Path) -> Value {
    let cfg = read_json(&root.join("var/resolvers.json")).unwrap_or(json!({}));
    if cfg["endpoint"].is_string() {
        return cfg;
    }
    let keys = &cfg["keys"];
    let key = |route: &str| {
        std::env::var(if route == "coffee" {
            "RIFE_COFFEE_KEY"
        } else {
            "RIFE_VIP_KEY"
        })
        .ok()
        .or_else(|| keys[route].as_str().map(String::from))
        .or_else(|| {
            std::fs::read_to_string(root.join(if route == "coffee" {
                "var/coffee.key"
            } else {
                "var/vip-api.key"
            }))
            .ok()
        })
        .unwrap_or_default()
        .trim()
        .trim_start_matches('\u{feff}')
        .to_string()
    };
    let active = cfg["active"].as_str().unwrap_or("coffee");
    let k = key(active);
    let coffee = key("coffee");
    let make = |base: &str, k: &str, quality: &str| {
        if k.is_empty() {
            String::new()
        } else {
            format!(
                "{base}?{quality}key={}&url=",
                url::form_urlencoded::byte_serialize(k.as_bytes()).collect::<String>()
            )
        }
    };
    json!({"endpoint":make(if active=="vip"{"https://vip-api.1ljx.com/api/"}else{"https://coffee.1ljx.com:32000/api/"},&k,"4k&"),"fallback_endpoint":if cfg["fallback"]!=false{make("https://coffee.1ljx.com:32000/api/",&coffee,"")}else{String::new()}})
}
pub fn save_config(root: &Path, v: Value) -> Result<Value> {
    for key in ["endpoint", "fallback_endpoint"] {
        let s = v[key].as_str().unwrap_or("");
        if key == "fallback_endpoint" && s.is_empty() {
            continue;
        }
        let u = url::Url::parse(s)?;
        if !["http", "https"].contains(&u.scheme())
            || u.host_str().is_none()
            || !u.username().is_empty()
            || !s.ends_with("url=")
        {
            bail!("Resolver must be a full HTTP URL ending in ?url= or &url=");
        }
    }
    let v = json!({"endpoint":v["endpoint"],"fallback_endpoint":v["fallback_endpoint"].as_str().unwrap_or("")});
    atomic_json(&root.join("var/resolvers.json"), &v)?;
    Ok(v)
}
pub fn resolve(root: &Path, source: &str) -> Result<Resolved> {
    if !official(source) {
        return Ok(Resolved {
            video: source.into(),
            audio: None,
            headers: vec![],
        });
    }
    let cfg = config(root);
    let c = client()?;
    let mut errors = Vec::new();
    for key in ["endpoint", "fallback_endpoint"] {
        let endpoint = cfg[key].as_str().unwrap_or("");
        if endpoint.is_empty() {
            continue;
        }
        let quoted = url::form_urlencoded::byte_serialize(source.as_bytes()).collect::<String>();
        let result = (|| -> Result<Resolved> {
            let payload: Value = c
                .get(format!("{endpoint}{quoted}"))
                .send()?
                .error_for_status()?
                .json()?;
            if payload["code"] != 200 && payload["code"] != "200" {
                bail!("Resolver did not return code 200");
            }
            let direct = payload["url"]
                .as_str()
                .context("Resolver missing media URL")?;
            let u = url::Url::parse(direct)?;
            if !["http", "https"].contains(&u.scheme()) || official(direct) {
                bail!("Resolver returned a page instead of media");
            }
            let mut headers = vec![
                if source.contains("mgtv.com") {
                    "User-Agent: mgtv"
                } else {
                    "User-Agent: Mozilla/5.0"
                }
                .into(),
            ];
            if endpoint.contains("vip-api.1ljx.com") {
                headers.push("Origin: finder.qq.com".into());
            }
            Ok(Resolved {
                video: direct.into(),
                audio: payload["audio"].as_str().map(String::from),
                headers,
            })
        })();
        match result {
            Ok(v) => return Ok(v),
            Err(e) => errors.push(e.to_string()),
        }
    }
    bail!(
        "Official media resolution failed: {}",
        if errors.is_empty() {
            "configure resolver in desktop settings".into()
        } else {
            errors.join("; ")
        }
    )
}

pub fn search(provider: &str, keyword: &str) -> Result<Value> {
    let c = client()?;
    if provider == "bilibili" {
        let mut rows = Vec::new();
        for kind in ["media_bangumi", "media_ft"] {
            let v: Value = c
                .get("https://api.bilibili.com/x/web-interface/search/type")
                .query(&[("search_type", kind), ("keyword", keyword)])
                .header("Referer", "https://www.bilibili.com/")
                .send()?
                .error_for_status()?
                .json()?;
            if let Some(items) = v["data"]["result"].as_array() {
                for item in items {
                    rows.push(json!({"id":item["season_id"].to_string(),"title":strip_tags(item["title"].as_str().unwrap_or("")),"cover":item["cover"],"provider":"bilibili"}));
                }
            }
        }
        return Ok(json!({"items":rows}));
    }
    crate::catalog::search(provider, keyword)
}
pub fn episodes(provider: &str, id: &str) -> Result<Value> {
    if provider != "bilibili" {
        return crate::catalog::episodes(provider, id);
    }
    let v: Value = client()?
        .get("https://api.bilibili.com/pgc/view/web/season")
        .query(&[("season_id", id)])
        .send()?
        .error_for_status()?
        .json()?;
    let rows=v["result"]["episodes"].as_array().context("No episodes returned")?.iter().map(|i|json!({"url":i["link"],"title":format!("{} {}",i["title"].as_str().unwrap_or(""),i["long_title"].as_str().unwrap_or("")),"id":i["id"]})).collect::<Vec<_>>();
    Ok(json!({"items":rows}))
}
pub fn strip_tags(text: &str) -> String {
    let mut inside = false;
    text.chars()
        .filter(|c| {
            if *c == '<' {
                inside = true;
                false
            } else if *c == '>' {
                inside = false;
                false
            } else {
                !inside
            }
        })
        .collect::<String>()
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
}
