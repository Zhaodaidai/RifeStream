use crate::model::{atomic_json, read_json};
use anyhow::{Context, Result, bail};
use reqwest::blocking::Client;
use serde_json::{Value, json};
use std::{path::Path, time::Duration};

pub fn client() -> Result<Client> {
    Ok(Client::builder().timeout(Duration::from_secs(20)).user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36").build()?)
}
pub struct Resolved {
    pub video: String,
    pub audio: Option<String>,
    pub headers: Vec<String>,
}
fn resolver_user_agent(source: &str, manifest: &str) -> &'static str {
    if source.contains("bilibili.com/") && manifest.contains("platform=android_tv_yst") {
        "Mozilla/5.0 BiliDroid/1.5.7 (linux; android)"
    } else if source.contains("mgtv.com/") {
        "mgtv"
    } else {
        "Mozilla/5.0"
    }
}
fn tv_dash_inputs(manifest: &str) -> Result<Option<(String, Option<String>)>> {
    use quick_xml::{Reader, events::Event};
    // On-demand TV DASH wraps complete video/audio files in SegmentBase.
    // Open those signed files directly so all readers use the same headers,
    // without fetching the redirecting manifest a second time.
    let mut reader = Reader::from_str(manifest);
    let mut kind = String::new();
    let mut video = None;
    let mut audio = None;
    let mut segment_base = false;
    let mut unsupported = false;
    loop {
        match reader.read_event()? {
            Event::Start(e) if e.local_name().as_ref() == b"AdaptationSet" => {
                kind.clear();
                for attribute in e.attributes() {
                    let attribute = attribute?;
                    if attribute.key.as_ref() == b"mimeType" {
                        kind = attribute
                            .decode_and_unescape_value(reader.decoder())?
                            .into_owned();
                    }
                }
            }
            Event::Start(e) if e.local_name().as_ref() == b"BaseURL" => {
                let raw = reader.read_text(e.name())?;
                let value = quick_xml::escape::unescape(&raw)?.trim().to_string();
                match url::Url::parse(&value) {
                    Ok(url) if ["http", "https"].contains(&url.scheme()) => {}
                    _ => return Ok(None),
                }
                let slot = if kind.starts_with("video/") {
                    &mut video
                } else if kind.starts_with("audio/") {
                    &mut audio
                } else {
                    return Ok(None);
                };
                if slot.replace(value).is_some() {
                    return Ok(None);
                }
            }
            Event::Start(e) | Event::Empty(e) => match e.local_name().as_ref() {
                b"SegmentBase" => segment_base = true,
                b"SegmentTemplate" | b"SegmentList" => unsupported = true,
                _ => {}
            },
            Event::End(e) if e.local_name().as_ref() == b"AdaptationSet" => kind.clear(),
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(video
        .filter(|_| segment_base && !unsupported)
        .map(|video| (video, audio)))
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
    let cfg = read_json(&root.join("user-data/resolvers.json")).unwrap_or(json!({}));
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
    atomic_json(&root.join("user-data/resolvers.json"), &v)?;
    Ok(v)
}
pub fn resolve(root: &Path, source: &str) -> Result<Resolved> {
    if crate::sources::provider(source).is_some() {
        return crate::sources::resolve(root, source);
    }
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
            // TV DASH fragments require the same client identity used to resolve
            // their signed URLs. Keep that header for probing and MPV playback.
            let manifest = if source.contains("bilibili.com/") && u.path().ends_with(".mpd") {
                c.get(direct).send()?.error_for_status()?.text()?
            } else {
                String::new()
            };
            let mut headers = vec![format!(
                "User-Agent: {}",
                resolver_user_agent(source, &manifest)
            )];
            if endpoint.contains("vip-api.1ljx.com") {
                headers.push("Origin: finder.qq.com".into());
            }
            let direct_inputs = if manifest.contains("platform=android_tv_yst") {
                tv_dash_inputs(&manifest)?
            } else {
                None
            };
            let (video, manifest_audio) = direct_inputs.unwrap_or_else(|| (direct.into(), None));
            Ok(Resolved {
                video,
                audio: payload["audio"]
                    .as_str()
                    .map(String::from)
                    .or(manifest_audio),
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
    if provider == "bilibili" {
        return crate::bilibili::search(keyword);
    }
    crate::catalog::search(provider, keyword)
}
pub fn episodes(provider: &str, id: &str) -> Result<Value> {
    if provider == "bilibili" {
        return crate::bilibili::episodes(id);
    }
    crate::catalog::episodes(provider, id)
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

#[cfg(test)]
mod live_tests {
    #[test]
    fn tv_dash_uses_complete_files_and_preserves_signed_audio() {
        let manifest = r#"<MPD><Period><AdaptationSet mimeType="video/mp4"><Representation><BaseURL>https://cdn.test/video.m4s?platform=android_tv_yst&amp;signature=abc</BaseURL><SegmentBase indexRange="0-100"/></Representation></AdaptationSet><AdaptationSet mimeType="audio/mp4"><Representation><BaseURL>https://cdn.test/audio.m4s?signature=xyz</BaseURL><SegmentBase/></Representation></AdaptationSet></Period></MPD>"#;
        let (video, audio) = super::tv_dash_inputs(manifest).unwrap().unwrap();
        assert_eq!(
            video,
            "https://cdn.test/video.m4s?platform=android_tv_yst&signature=abc"
        );
        assert_eq!(
            audio.as_deref(),
            Some("https://cdn.test/audio.m4s?signature=xyz")
        );
        assert!(
            super::tv_dash_inputs(&manifest.replace("https://cdn.test/video.m4s", "relative.m4s"))
                .unwrap()
                .is_none()
        );
        assert!(
            super::tv_dash_inputs(&manifest.replace("SegmentBase", "SegmentTemplate"))
                .unwrap()
                .is_none()
        );
        assert!(super::tv_dash_inputs("<MPD/>").unwrap().is_none());
    }
    #[test]
    fn resolver_preserves_tv_dash_client_identity() {
        let source = "https://www.bilibili.com/bangumi/play/ep785563";
        assert!(
            super::resolver_user_agent(
                source,
                "<BaseURL>https://cdn/video?platform=android_tv_yst&amp;x=1</BaseURL>"
            )
            .contains("BiliDroid")
        );
        assert_eq!(super::resolver_user_agent(source, ""), "Mozilla/5.0");
        assert_eq!(
            super::resolver_user_agent("https://www.mgtv.com/b/1", ""),
            "mgtv"
        );
        assert_eq!(
            super::resolver_user_agent("https://v.qq.com/x/1", "platform=android_tv_yst"),
            "Mozilla/5.0"
        );
    }
    #[test]
    #[ignore = "requires live Bilibili network"]
    fn fanren_search() {
        let result = super::search("bilibili", "凡人修仙传").unwrap();
        println!("LIVE_SEARCH={result}");
        assert!(result["items"].as_array().unwrap().iter().any(|r| {
            r["title"]
                .as_str()
                .is_some_and(|t| t.contains("凡人修仙传"))
        }));
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join("var/gpu-dual-output-design/native-ui-fixes/live-fixture");
        std::fs::create_dir_all(&root).unwrap();
        let work = result["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["title"] == "凡人修仙传")
            .unwrap();
        let episodes = crate::artwork::decorate(
            super::episodes("bilibili", work["id"].as_str().unwrap()).unwrap(),
            work,
            "bilibili",
        );
        assert!(!episodes["items"].as_array().unwrap().is_empty());
        let bitmap = crate::artwork::load(&root, work).unwrap();
        assert!(bitmap.size().0 > 0 && bitmap.size().1 > 0);
        println!(
            "LIVE_EPISODES={} COVER_DECODED={:?}",
            episodes["items"].as_array().unwrap().len(),
            bitmap.size()
        );
        let c = std::sync::Arc::new(crate::controller::Controller::open(root.clone()).unwrap());
        let row = &episodes["items"][0];
        c.add_catalog(std::slice::from_ref(row)).unwrap();
        let item = c.snapshot()["items"][0].clone();
        crate::model::atomic_json(&crate::model::progress_path(&root,item["id"].as_str().unwrap()),&serde_json::json!({"title":item["title"],"official_url":item["source"],"online_work":item["online_work"],"position":18.5,"session_id":"cover-test"})).unwrap();
        let local = c
            .add(
                vec!["http://192.168.10.1:5244/example.mkv".into()],
                vec![Some("本地视频测试".into())],
            )
            .unwrap();
        crate::model::atomic_json(&crate::model::progress_path(&root,&local[0].id),&serde_json::json!({"title":local[0].title,"official_url":local[0].source,"position":32.0,"session_id":"local-cover-test"})).unwrap();
        let history = crate::history::history(&root).unwrap();
        let platform = history["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["category"] == "platform")
            .unwrap();
        assert!(!crate::artwork::cover(platform).is_empty());
        assert!(
            history["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["category"] == "local")
        );
        crate::model::atomic_json(
            &root.join("search.json"),
            &serde_json::json!({"tab":1,"items":result["items"]}),
        )
        .unwrap();
        crate::model::atomic_json(
            &root.join("history.json"),
            &serde_json::json!({"tab":3,"items":history["items"]}),
        )
        .unwrap();
        crate::desktop::render_catalog_preview(
            c.clone(),
            10000,
            &root.join("search.png"),
            1,
            result,
        )
        .unwrap();
        crate::desktop::render_catalog_preview(
            c.clone(),
            10000,
            &root.join("history.png"),
            3,
            history,
        )
        .unwrap();
        crate::desktop::render_catalog_preview(
            c,
            10000,
            &root.join("playlist.png"),
            0,
            serde_json::json!({"items":[]}),
        )
        .unwrap();
    }
}
