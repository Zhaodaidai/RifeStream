use crate::{
    model::{Item, Settings, atomic_json, read_json},
    online, pipeline,
};
use anyhow::{Context, Result, bail};
use quick_xml::{Reader, events::Event};
use serde_json::{Value, json};
use std::{fs, path::Path};

#[derive(Clone, Debug)]
pub struct Comment {
    pub time: f64,
    pub text: String,
    pub mode: u32,
    pub color: u32,
}
pub fn parse(data: &[u8]) -> Result<Vec<Comment>> {
    if data.len() > 8 * 1024 * 1024 {
        bail!("Danmaku exceeds 8 MiB");
    }
    let text = std::str::from_utf8(data)?
        .trim_start_matches('\u{feff}')
        .trim();
    let mut rows = Vec::new();
    let normal = |t: f64, text: String, mode: u32, color: u32| {
        if t.is_finite() && t >= 0. && !text.trim().is_empty() {
            Some(Comment {
                time: t,
                text: text.chars().take(4096).collect(),
                mode: if [4, 5].contains(&mode) { mode } else { 1 },
                color: color.min(0xffffff),
            })
        } else {
            None
        }
    };
    if text.starts_with('<') {
        if text.to_uppercase().contains("<!ENTITY") || text.to_uppercase().contains("<!DOCTYPE") {
            bail!("DTD/entities are not supported");
        }
        let mut reader = Reader::from_str(text);
        let mut fields = String::new();
        let mut content = String::new();
        let mut in_d = false;
        loop {
            match reader.read_event()? {
                Event::Start(e) if e.name().as_ref() == b"d" => {
                    fields = e
                        .attributes()
                        .filter_map(|a| a.ok())
                        .find(|a| a.key.as_ref() == b"p")
                        .map(|a| String::from_utf8_lossy(&a.value).into_owned())
                        .unwrap_or_default();
                    content.clear();
                    in_d = true;
                }
                Event::Text(e) if in_d => {
                    content.push_str(&quick_xml::escape::unescape(&e.decode()?)?);
                }
                Event::GeneralRef(e) if in_d => {
                    content.push_str(&quick_xml::escape::unescape(&format!("&{};", e.decode()?))?);
                }
                Event::End(e) if e.name().as_ref() == b"d" => {
                    let f: Vec<_> = fields.split(',').collect();
                    if f.len() >= 4
                        && let Some(c) = normal(
                            f[0].parse().unwrap_or(-1.),
                            content.clone(),
                            f[1].parse().unwrap_or(1),
                            f[3].parse().unwrap_or(0xffffff),
                        )
                    {
                        rows.push(c);
                    }
                    in_d = false;
                }
                Event::Eof => break,
                _ => {}
            }
            if rows.len() > 50000 {
                bail!("Too many comments");
            }
        }
    } else {
        let v: Value = serde_json::from_str(text)?;
        let a = v
            .as_array()
            .or_else(|| v["comments"].as_array())
            .or_else(|| v["danmuku"].as_array())
            .context("Danmaku JSON missing comments")?;
        if a.len() > 50000 {
            bail!("Too many comments");
        }
        for r in a {
            let num = |v: &Value| {
                v.as_f64()
                    .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
                    .unwrap_or(-1.)
            };
            let c = if let Some(a) = r.as_array() {
                if a.len() < 5 {
                    continue;
                }
                normal(
                    num(&a[0]),
                    a[4].as_str().unwrap_or("").into(),
                    match a[1].as_str() {
                        Some("top") => 5,
                        Some("bottom") => 4,
                        _ => 1,
                    },
                    a[2].as_str()
                        .and_then(|s| u32::from_str_radix(s.trim_start_matches('#'), 16).ok())
                        .or_else(|| a[2].as_u64().map(|n| n as u32))
                        .unwrap_or(0xffffff),
                )
            } else if let Some(fields) = r["p"].as_str() {
                let f: Vec<_> = fields.split(',').collect();
                if f.len() < 4 { continue; }
                let mode = f[1].parse::<u32>().unwrap_or(0);
                if ![1, 4, 5].contains(&mode) { continue; }
                normal(f[0].parse().unwrap_or(-1.), r["m"].as_str().unwrap_or("").into(),
                    mode, f[2].parse().unwrap_or(0xffffff))
            } else {
                normal(
                    num(&r["time"]),
                    r["text"].as_str().unwrap_or("").into(),
                    r["mode"].as_u64().unwrap_or(1) as u32,
                    r["color"].as_u64().unwrap_or(0xffffff) as u32,
                )
            };
            if let Some(c) = c {
                rows.push(c);
            }
        }
    }
    rows.sort_by(|a, b| a.time.total_cmp(&b.time));
    Ok(rows)
}
pub fn stamp(t: f64) -> String {
    let n = (t.max(0.) * 100. + 1e-6).floor() as u64;
    format!(
        "{}:{:02}:{:02}.{:02}",
        n / 360000,
        n / 6000 % 60,
        n / 100 % 60,
        n % 100
    )
}
pub fn ass(rows: &[Comment], settings: &Value) -> (String, Vec<Value>) {
    let font = settings["fontSize"].as_u64().unwrap_or(24).clamp(12, 36) as f64;
    let speed = settings["speed"].as_f64().unwrap_or(1.).clamp(0.1, 2.);
    let area = settings["area"].as_f64().unwrap_or(50.).clamp(25., 100.);
    let alpha = (255.
        * (1.
            - settings["opacity"]
                .as_f64()
                .unwrap_or(100.)
                .clamp(10., 100.)
                / 100.))
        .round() as u32;
    let mut text = format!(
        "[Script Info]\nScriptType: v4.00+\nPlayResX: 1280\nPlayResY: 720\nWrapStyle: 2\nScaledBorderAndShadow: yes\n\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\nStyle: Danmaku,Microsoft YaHei,{font},&H{alpha:02X}FFFFFF,&H{alpha:02X}FFFFFF,&H{alpha:02X}000000,&HFF000000,0,0,0,0,100,100,0,0,1,1.2,0,7,0,0,0,1\n\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n"
    );
    let lanes = ((720. * area / 100.) / (font * 1.4)).floor().max(1.) as usize;
    let mut moving = vec![(-1000f64, 0f64, 1f64); lanes];
    let mut fixed_top = vec![0f64; lanes];
    let mut fixed_bottom = vec![0f64; lanes];
    let mut entries = Vec::new();
    for c in rows {
        let clean = online::strip_tags(&c.text)
            .replace('\\', "＼")
            .replace('{', "｛")
            .replace('}', "｝")
            .replace(['\n', '\r'], " ");
        let width = clean
            .chars()
            .map(|c| if c.is_ascii() { font * 0.55 } else { font })
            .sum::<f64>();
        let duration = if c.mode == 1 { 8. / speed } else { 4. / speed };
        let velocity = (1280. + width) / duration;
        let lane = if c.mode == 1 {
            moving.iter().position(|&(t, w, v)| {
                c.time >= t + (w + 24.) / v.max(1.)
                    && (velocity <= v || c.time >= t + duration - (1280. - 24.) / velocity)
            })
        } else {
            let lanes = if c.mode == 5 {
                &fixed_top
            } else {
                &fixed_bottom
            };
            lanes.iter().position(|&t| t <= c.time)
        };
        let Some(lane) = lane else { continue };
        let y = if c.mode == 4 {
            720. - font * 1.4 * (lane + 1) as f64
        } else {
            font * 1.4 * lane as f64
        };
        if c.mode == 1 {
            moving[lane] = (c.time, width, velocity);
        } else if c.mode == 5 {
            fixed_top[lane] = c.time + duration;
        } else {
            fixed_bottom[lane] = c.time + duration;
        }
        let position = if c.mode == 1 {
            format!("\\move(1280,{y:.2},{:.2},{y:.2})", -width)
        } else {
            format!("\\pos({:.2},{y:.2})", (1280. - width) / 2.)
        };
        let color = format!(
            "{:02X}{:02X}{:02X}",
            c.color & 255,
            c.color >> 8 & 255,
            c.color >> 16 & 255
        );
        text.push_str(&format!(
            "Dialogue: 0,{},{},Danmaku,,0,0,0,,{{\\an7\\q2\\c&H{color}&{position}}}{clean}\n",
            stamp(c.time),
            stamp(c.time + duration)
        ));
        entries.push(json!({"time":c.time,"end":c.time+duration,"text":clean,"mode":c.mode,"color":c.color,"width":width,"y":y}));
    }
    (text, entries)
}

pub fn settings(root: &Path) -> Value {
    let mut base =
        json!({"enabled":true,"opacity":100,"fontSize":24,"area":50,"speed":1.0,"delay":0.0});
    if let Some(v) = read_json(&root.join("user-data/danmaku-settings.json"))
        && let Some(o) = v.as_object()
    {
        for (k, v) in o {
            base[k] = v.clone();
        }
    }
    base
}
pub fn save_settings(root: &Path, patch: Value) -> Result<Value> {
    let mut v = settings(root);
    for (k, val) in patch.as_object().context("Settings object required")? {
        if k == "enabled" {
            if !val.is_boolean() {
                bail!("enabled must be boolean");
            }
        } else {
            let (lo, hi) = match k.as_str() {
                "opacity" => (10., 100.),
                "fontSize" => (12., 36.),
                "area" => (25., 100.),
                "speed" => (0.1, 2.),
                "delay" => (-120., 120.),
                _ => bail!("Unknown danmaku setting"),
            };
            let n = val.as_f64().context("Expected number")?;
            if !n.is_finite() || n < lo || n > hi {
                bail!("Invalid danmaku setting");
            }
        }
        v[k] = val.clone();
    }
    atomic_json(&root.join("user-data/danmaku-settings.json"), &v)?;
    Ok(v)
}
fn decode_comment_body(encoding: &str, bytes: &[u8]) -> Result<Vec<u8>> {
    if encoding.is_empty() || encoding.eq_ignore_ascii_case("identity") {
        return Ok(bytes.to_vec());
    }
    if encoding.eq_ignore_ascii_case("deflate") {
        use std::io::Read;
        let mut decoded = Vec::new();
        if flate2::read::ZlibDecoder::new(bytes)
            .read_to_end(&mut decoded)
            .is_ok()
        {
            return Ok(decoded);
        }
        decoded.clear();
        flate2::read::DeflateDecoder::new(bytes)
            .read_to_end(&mut decoded)
            .context("B 站弹幕 XML 的 deflate 数据损坏")?;
        return Ok(decoded);
    }
    anyhow::bail!("B 站弹幕 CDN 返回不支持的内容编码：{encoding}")
}
fn bilibili_comment_xml(cid: u64) -> Result<Vec<u8>> {
    // Bilibili's comment CDN labels raw DEFLATE as RFC1950 `deflate` on some edges.
    // Disable reqwest's strict automatic decoder and accept both zlib and raw DEFLATE.
    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36")
        .no_gzip()
        .no_deflate()
        .build()?;
    let response = client
        .get(format!("https://comment.bilibili.com/{cid}.xml"))
        .header(reqwest::header::ACCEPT_ENCODING, "identity")
        .header(reqwest::header::REFERER, "https://www.bilibili.com/")
        .send()?
        .error_for_status()?;
    let encoding = response
        .headers()
        .get(reqwest::header::CONTENT_ENCODING)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("identity")
        .to_owned();
    let bytes = response.bytes()?;
    decode_comment_body(&encoding, &bytes)
}

fn load(root: &Path, item: &Item, duration: Option<f64>) -> Result<Vec<Comment>> {
    let explicit = item.danmaku_url.as_ref().or(item.olink.as_ref());
    if explicit.is_none() && crate::sources::provider(&item.source).as_deref() == Some("hongguo") {
        return crate::sources::danmaku(root, &item.source, duration.unwrap_or(600.));
    }
    let source = if let Some(s) = explicit {
        s.clone()
    } else if online::official(&item.source) {
        item.source.clone()
    } else {
        if root.join("user-data/dandanplay.json").is_file() {
            return auto_dandanplay(root, item, duration);
        }
        return auto_bilibili(item);
    };
    if source.contains("bilibili.com/bangumi/play/") {
        let u = url::Url::parse(&source)?;
        let part = u.path().rsplit('/').next().unwrap_or("");
        let key = if part.starts_with("ep") {
            "ep_id"
        } else {
            "season_id"
        };
        let number = part.trim_start_matches("ep").trim_start_matches("ss");
        let v: Value = online::client()?
            .get("https://api.bilibili.com/pgc/view/web/season")
            .query(&[(key, number)])
            .send()
            .context("B 站分集接口请求失败")?
            .error_for_status()
            .context("B 站分集接口 HTTP 错误")?
            .json()
            .context("B 站分集接口响应解码失败")?;
        let ep = v["result"]["episodes"]
            .as_array()
            .context("No episode metadata")?
            .iter()
            .find(|e| string_id(&e["id"]) == number)
            .or_else(|| v["result"]["episodes"].as_array()?.first())
            .context("Missing episode CID")?;
        let cid = ep["cid"].as_u64().context("Missing episode CID")?;
        let data = bilibili_comment_xml(cid).context("B 站弹幕 XML 下载失败")?;
        return parse(&data).context("B 站弹幕 XML 解析失败");
    }
    let source = if online::official(&source) {
        format!(
            "https://dmku.byteamone.cn/dmku/class/barrage.php?url={}",
            url::form_urlencoded::byte_serialize(source.as_bytes()).collect::<String>()
        )
    } else {
        source
    };
    let url = url::Url::parse(&source)?;
    if !["https", "http"].contains(&url.scheme()) || !url.username().is_empty() {
        bail!("Invalid danmaku URL");
    }
    let cache = root.join("var/danmaku-rust-cache");
    fs::create_dir_all(&cache)?;
    use sha2::{Digest, Sha256};
    let path = cache.join(format!("{:x}.json", Sha256::digest(source.as_bytes())));
    let bytes = online::client()?
        .get(source)
        .send()?
        .error_for_status()?
        .bytes()?;
    let rows = parse(&bytes)?;
    fs::write(path, &bytes)?;
    Ok(rows)
}
// Protocol reference: Animeko DandanplayClient; independently implemented in Rust.
fn dandan_signature(id: &str, secret: &str, timestamp: &str, path: &str) -> String {
    use sha2::{Digest, Sha256};
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(
        Sha256::digest(format!("{id}{timestamp}{path}{secret}").as_bytes()))
}
fn dandan_response(response: reqwest::blocking::Response) -> Result<Value> {
    let status = response.status();
    if !status.is_success() {
        let reason = response.headers().get("X-Error-Message")
            .and_then(|v| v.to_str().ok()).unwrap_or("HTTP request failed");
        bail!("弹弹play HTTP {status}: {reason}");
    }
    use std::io::Read;
    let mut bytes = Vec::new();
    response.take(8 * 1024 * 1024 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > 8 * 1024 * 1024 { bail!("Danmaku exceeds 8 MiB"); }
    let value: Value = serde_json::from_slice(&bytes)?;
    if value["success"] == false || value["errorCode"].as_i64().is_some_and(|c| c != 0) {
        bail!("弹弹play: {}", value["errorMessage"].as_str().unwrap_or("API error"));
    }
    Ok(value)
}
fn matched_dandan_episode(value: &Value) -> Result<&Value> {
    let matches = value["matches"].as_array().context("弹弹play未找到匹配剧集")?;
    if value["isMatched"] != true || matches.len() != 1 {
        bail!("弹弹play分集匹配不唯一，请指定分集弹幕链接");
    }
    let matched = &matches[0];
    if matched["episodeId"].as_u64().is_none_or(|id| id == 0) {
        bail!("弹弹play剧集 ID 无效");
    }
    Ok(matched)
}
fn auto_dandanplay(root: &Path, item: &Item, duration: Option<f64>) -> Result<Vec<Comment>> {
    let cfg = read_json(&root.join("user-data/dandanplay.json")).context("缺少弹弹play配置")?;
    let id = cfg["app_id"].as_str().filter(|s| !s.is_empty()).context("缺少弹弹play App ID")?;
    let secret = cfg["app_secret"].as_str().filter(|s| !s.is_empty()).context("缺少弹弹play密钥")?;
    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(60)).connect_timeout(std::time::Duration::from_secs(15))
        .user_agent("dandanplay/15.10.0.0 (uwp) anixplayer/15.10.0.0").build()?;
    let authorize = |request: reqwest::blocking::RequestBuilder, path: &str| -> Result<_> {
        let timestamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_secs().to_string();
        Ok(request.header("X-Auth", "1").header("Referer", "").header("X-AppId", id).header("X-Timestamp", &timestamp)
            .header("X-Signature", dandan_signature(id, secret, &timestamp, path)))
    };
    let path = "/api/v2/match";
    let result = dandan_response(authorize(client.post(format!("https://api.dandanplay.net{path}"))
        .json(&json!({"fileName":item.title,"videoDuration":duration.unwrap_or(0.) as u64,"matchMode":"fileNameOnly"})), path)?.send()?)?;
    let matched = matched_dandan_episode(&result)?;
    let episode = matched["episodeId"].as_u64().unwrap();
    let cache = root.join("var/danmaku-rust-cache/dandanplay");
    fs::create_dir_all(&cache)?;
    let file = cache.join(format!("{episode}.json"));
    let fresh = fs::metadata(&file).and_then(|m| m.modified()).ok()
        .and_then(|t| t.elapsed().ok()).is_some_and(|age| age.as_secs() < 86400);
    let value = if fresh {
        read_json(&file).context("弹弹play缓存损坏")?
    } else {
        let path = format!("/api/v2/comment/{episode}");
        let value = dandan_response(authorize(client.get(format!("https://api.dandanplay.net{path}"))
            .query(&[("chConvert", "0"), ("withRelated", "true")]), &path)?.send()?)?;
        parse(&serde_json::to_vec(&value)?)?;
        atomic_json(&file, &value)?;
        value
    };
    let mut rows = parse(&serde_json::to_vec(&value)?)?;
    let shift = matched["shift"].as_f64().filter(|v| v.is_finite()).unwrap_or(0.);
    for row in &mut rows { row.time = (row.time + shift).max(0.); }
    atomic_json(&root.join("var/dandanplay-match.json"), &json!({"provider":"dandanplay","item_id":item.id,
        "file_name":item.title,"anime_title":matched["animeTitle"],"episode_title":matched["episodeTitle"],
        "episode_id":episode,"shift":shift,"count":rows.len()}))?;
    Ok(rows)
}
fn string_id(v: &Value) -> String {
    v.as_str()
        .map(String::from)
        .unwrap_or_else(|| v.to_string())
}
fn episode_query(title: &str) -> Option<(String, u32)> {
    let decoded;
    let title = if title.contains('%') {
        decoded = crate::model::media_title(title);
        decoded.as_str()
    } else {
        title
    };
    let name = Path::new(title)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(title);
    let (series, episode) = if let Some((series, suffix)) = name.split_once(" - S") {
        let episode = suffix
            .split('E')
            .nth(1)?
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect::<String>()
            .parse()
            .ok()?;
        (series, episode)
    } else if let Some((series, suffix)) = name.split_once(" - ") {
        (series, suffix.split_whitespace().next()?.parse().ok()?)
    } else {
        return None;
    };
    Some((series.to_owned(), episode))
}
fn auto_bilibili(item: &Item) -> Result<Vec<Comment>> {
    // Require an unambiguous title/episode rather than attaching unrelated comments.
    let Some((title, episode)) = episode_query(&item.title) else {
        return Ok(vec![]);
    };
    let result = online::search("bilibili", &title).context("B 站番剧搜索失败（弹幕自动匹配）")?;
    let shows: Vec<_> = result["items"]
        .as_array()
        .context("No results")?
        .iter()
        .filter(|v| v["title"].as_str() == Some(title.as_str()))
        .collect();
    if shows.len() != 1 {
        return Ok(vec![]);
    }
    let id = shows[0]["id"].as_str().context("No season")?;
    let data: Value = online::client()?
        .get("https://api.bilibili.com/pgc/view/web/season")
        .query(&[("season_id", id)])
        .send()
        .context("B 站番剧分集请求失败（弹幕自动匹配）")?
        .error_for_status()
        .context("B 站番剧分集 HTTP 错误（弹幕自动匹配）")?
        .json()
        .context("B 站番剧分集响应解码失败（弹幕自动匹配）")?;
    let episodes = data["result"]["episodes"]
        .as_array()
        .context("No episodes")?;
    let ep = episodes
        .iter()
        .find(|e| e["title"].as_str().and_then(|s| s.parse::<u32>().ok()) == Some(episode))
        .context("Exact episode not found")?;
    let cid = ep["cid"].as_u64().context("No cid")?;
    let bytes = bilibili_comment_xml(cid).context("B 站自动匹配弹幕 XML 下载失败")?;
    parse(&bytes).context("B 站自动匹配弹幕 XML 解析失败")
}
// One versioned native document feeds Windows and Android. Retain unscheduled source
// comments so later font/area changes never progressively discard comments.
fn native_document(rows: &[Comment], settings: &Value, revision: u64, entries: &[Value]) -> Value {
    let speed = settings["speed"].as_f64().unwrap_or(1.).clamp(0.1, 2.);
    json!({"schema":1,"revision":revision,"settings":settings,
        "reference":{"width":1280,"height":720},
        "timing":{"rolling_ms":(8000./speed) as u64,"fixed_ms":(4000./speed) as u64},
        "entries":entries,"source_comments":rows.iter().map(|c|json!({"time":c.time,"text":c.text,"mode":c.mode,"color":c.color})).collect::<Vec<_>>()})
}
pub fn prepare(
    root: &Path,
    item: &Item,
    directory: &Path,
    session: &str,
    _settings: &Settings,
) -> Result<()> {
    let duration = read_json(&directory.join("tracks.json"))
        .and_then(|v| v["duration"].as_f64())
        .or_else(|| {
            read_json(&root.join("var/local-mpv-command.json"))
                .filter(|v| v["session"] == session)
                .and_then(|v| v["media"]["duration"].as_f64())
        });
    let result = load(root, item, duration);
    let revision = read_json(&directory.join("danmaku-control.json"))
        .and_then(|v| v["revision"].as_u64())
        .unwrap_or(0)
        + 1;
    let s = settings(root);
    let rows = result.as_ref().map(|r| r.as_slice()).unwrap_or(&[]);
    let (ass, entries) = ass(rows, &s);
    let ass_path = directory.join("danmaku.ass");
    fs::write(&ass_path, ass)?;
    let data = directory.join("danmaku-data.json");
    atomic_json(&data, &native_document(rows, &s, revision, &entries))?;
    atomic_json(
        &directory.join("danmaku-control.json"),
        &json!({"revision":revision,"data_revision":revision,"ass_path":ass_path,"data_path":data,"settings":s,"state":if result.is_ok(){"ready"}else{"error"},"message":result.as_ref().err().map(|e|format!("{e:#}")).unwrap_or_default(),"count":rows.len(),"scheduled":entries.len(),"session_id":session}),
    )?;
    result.map(|_| ())
}
pub fn prepare_with_retry(
    root: &Path,
    item: &Item,
    directory: &Path,
    session: &str,
    settings: &Settings,
    is_current: impl Fn() -> bool,
) {
    let mut attempt = 0u32;
    while is_current() {
        match prepare(root, item, directory, session, settings) {
            Ok(()) => return,
            Err(error) => {
                let message = format!("{error:#}");
                let _ = fs::write(directory.join("danmaku-error.log"), &message);
                // Credential errors require corrected configuration, not background retries.
                if message.contains("Invalid Signature") || message.contains("HTTP 401") || message.contains("HTTP 403") { return; }
            }
        }
        // Keep playback/control threads free; stop retrying as soon as the session changes.
        let seconds = (2u64 << attempt.min(4)).min(30);
        attempt = attempt.saturating_add(1);
        for _ in 0..seconds * 10 {
            if !is_current() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
}
pub fn refresh_tracks(root: &Path, snapshot: &Value) -> Result<()> {
    let Some(id) = snapshot["session_id"].as_str() else {
        return Ok(());
    };
    let dir = root.join("var/mobile-ts").join(id);
    let mut tracks=read_json(&dir.join("tracks.json")).unwrap_or(json!({"session_id":id,"revision":1,"timestamp_base":1.4,"subtitle_url":null,"danmaku_url":null}));
    let before = tracks.clone();
    if snapshot["active_output"] == "mobile"
        && tracks["timestamp_probed"] != true
        && dir
            .join("stream.ts")
            .metadata()
            .is_ok_and(|m| m.len() > 188 * 5)
    {
        let out = pipeline::command(root.join("runtime/mpv-native/ffprobe.exe"))
            .args([
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_entries",
                "stream=start_time",
                "-of",
                "json",
            ])
            .arg(dir.join("stream.ts"))
            .output()?;
        if out.status.success()
            && let Ok(v) = serde_json::from_slice::<Value>(&out.stdout)
            && let Some(base) = v["streams"][0]["start_time"]
                .as_str()
                .and_then(|s| s.parse::<f64>().ok())
        {
            tracks["timestamp_base"] = json!(base);
            tracks["timestamp_probed"] = json!(true);
        }
    }
    if let Some(request) = read_json(&dir.join("danmaku-control.request.json")) {
        let _ = fs::remove_file(dir.join("danmaku-control.request.json"));
        if request["session_id"] == id && request["settings"]["enabled"].is_boolean() {
            save_settings(root, json!({"enabled":request["settings"]["enabled"]}))?;
        }
    }
    if let Some(mut control) = read_json(&dir.join("danmaku-control.json")) {
        let current = settings(root);
        if current != control["settings"] {
            // Refresh ASS from cached source data without refetching a provider.
            if let Some(data) = read_json(&dir.join("danmaku-data.json")) {
                let rows = data
                    .get("source_comments")
                    .unwrap_or(&data["entries"])
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .map(|v| Comment {
                                time: v["time"].as_f64().unwrap_or(0.),
                                text: v["text"].as_str().unwrap_or("").into(),
                                mode: v["mode"].as_u64().unwrap_or(1) as u32,
                                color: v["color"].as_u64().unwrap_or(0xffffff) as u32,
                            })
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                let (text, entries) = ass(&rows, &current);
                fs::write(dir.join("danmaku.ass"), text)?;
                let mut c = control.clone();
                c["settings"] = current.clone();
                c["revision"] = json!(c["revision"].as_u64().unwrap_or(0) + 1);
                c["data_revision"] = c["revision"].clone();
                c["scheduled"] = json!(entries.len());
                atomic_json(
                    &dir.join("danmaku-data.json"),
                    &native_document(
                        &rows,
                        &current,
                        c["revision"].as_u64().unwrap_or(1),
                        &entries,
                    ),
                )?;
                atomic_json(&dir.join("danmaku-control.json"), &c)?;
                control = c;
            }
        }
        tracks["danmaku_url"] =
            if current["enabled"] != false && control["count"].as_u64().unwrap_or(0) > 0 {
                json!(format!(
                    "/mobile-ts/{id}/danmaku.ass?v={}",
                    control["revision"]
                ))
            } else {
                Value::Null
            };
        tracks["danmaku_data_url"] = if tracks["danmaku_url"].is_null() {
            Value::Null
        } else {
            json!(format!(
                "/mobile-ts/{id}/danmaku-data.json?v={}",
                control["revision"]
            ))
        };
        tracks["danmaku_delay"] = current["delay"].clone();
        tracks["danmaku_state"] = control["state"].clone();
    }
    let sub = dir.join("source-subtitles.mks");
    // Preview files are validated and atomically renamed by the extraction job.
    if tracks["subtitle_state"] != "ready" && sub.metadata().is_ok_and(|m| m.len() > 0) {
        let previous = tracks["subtitle_bytes"].as_u64();
        let n = sub.metadata()?.len();
        tracks["subtitle_bytes"] = json!(n);
        if previous != Some(n) {
            if pipeline::subtitle_valid(root, &sub) {
                tracks["subtitle_url"] = json!(format!("/mobile-ts/{id}/source-subtitles.mks"));
                tracks["subtitle_state"] = json!("ready");
            }
        }
    } else if tracks["subtitle_state"] != "ready" {
        for name in ["extended.mks", "preview.mks"] {
            if dir.join(name).is_file() {
                tracks["subtitle_url"] = json!(format!("/mobile-ts/{id}/{name}"));
                tracks["subtitle_state"] = json!("preview");
                break;
            }
        }
    }
    if tracks != before {
        tracks["revision"] = json!(tracks["revision"].as_u64().unwrap_or(0) + 1);
        atomic_json(&dir.join("tracks.json"), &tracks)?;
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn provider_failure_recovers_in_same_session_for_pc_and_app() {
        use std::{
            io::{Read, Write},
            net::TcpListener,
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let provider = std::thread::spawn(move || {
            for attempt in 0..3 {
                let (mut socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                    .unwrap();
                let mut request = [0; 8192];
                let _ = socket.read(&mut request).unwrap();
                let (status, body) = if attempt < 2 {
                    ("503 Service Unavailable", "temporary")
                } else {
                    (
                        "200 OK",
                        "<i><d p=\"1,1,25,16777215,0,0,0,0\">恢复弹幕</d></i>",
                    )
                };
                write!(
                    socket,
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        let root = std::env::temp_dir().join(format!("rife-retry-{}", uuid::Uuid::new_v4()));
        let dir = root.join("var/mobile-ts/retry-session");
        fs::create_dir_all(&dir).unwrap();
        let mut item = Item::new("https://example.test/video.mkv".into(), None).unwrap();
        item.danmaku_url = Some(format!("http://{address}/comments"));
        let snapshot = json!({"session_id":"retry-session"});
        assert!(prepare(&root, &item, &dir, "retry-session", &Settings::default()).is_err());
        refresh_tracks(&root, &snapshot).unwrap();
        let failed = read_json(&dir.join("danmaku-control.json")).unwrap();
        assert_eq!(failed["state"], "error");
        assert!(read_json(&dir.join("tracks.json")).unwrap()["danmaku_data_url"].is_null());
        prepare_with_retry(
            &root,
            &item,
            &dir,
            "retry-session",
            &Settings::default(),
            || true,
        );
        refresh_tracks(&root, &snapshot).unwrap();
        let ready = read_json(&dir.join("danmaku-control.json")).unwrap();
        assert_eq!(ready["state"], "ready");
        assert_eq!(ready["count"], 1);
        assert!(ready["revision"].as_u64().unwrap() > failed["revision"].as_u64().unwrap());
        let data = read_json(&dir.join("danmaku-data.json")).unwrap();
        assert_eq!(data["entries"][0]["text"], "恢复弹幕");
        let tracks = read_json(&dir.join("tracks.json")).unwrap();
        assert!(tracks["danmaku_data_url"].as_str().unwrap().contains("v=3"));
        assert_eq!(ready["data_revision"], data["revision"]);
        provider.join().unwrap();
        println!(
            "DANMAKU_RETRY_VERIFIED provider=503,503,200 same_session=true pc_revision=3 app_url_revision=3 count=1 replay=false"
        );
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn cancelled_session_does_not_fetch_or_publish() {
        let root = std::env::temp_dir().join(format!("rife-retry-cancel-{}", uuid::Uuid::new_v4()));
        let item = Item::new("https://example.test/video.mkv".into(), None).unwrap();
        prepare_with_retry(
            &root,
            &item,
            &root,
            "cancelled",
            &Settings::default(),
            || false,
        );
        assert!(!root.exists());
    }
    #[test]
    fn native_mobile_data_revisions_follow_settings_and_disable() {
        let root =
            std::env::temp_dir().join(format!("rife-native-danmaku-{}", uuid::Uuid::new_v4()));
        let dir = root.join("var/mobile-ts/testsession");
        fs::create_dir_all(&dir).unwrap();
        let initial = settings(&root);
        let (_, entries) = ass(
            &[Comment {
                time: 1.25,
                text: "中文弹幕".into(),
                mode: 5,
                color: 0xff0000,
            }],
            &initial,
        );
        atomic_json(
            &dir.join("danmaku-data.json"),
            &json!({"entries":entries,"settings":initial}),
        )
        .unwrap();
        atomic_json(
            &dir.join("danmaku-control.json"),
            &json!({"revision":1,"settings":initial,"count":1,"state":"ready"}),
        )
        .unwrap();
        let state = json!({"session_id":"testsession", "active_output":"mobile"});
        refresh_tracks(&root, &state).unwrap();
        let first = read_json(&dir.join("tracks.json")).unwrap();
        assert_eq!(
            first["danmaku_data_url"],
            "/mobile-ts/testsession/danmaku-data.json?v=1"
        );
        save_settings(&root, json!({"opacity":60,"delay":2.0})).unwrap();
        refresh_tracks(&root, &state).unwrap();
        let next = read_json(&dir.join("tracks.json")).unwrap();
        assert_eq!(
            next["danmaku_data_url"],
            "/mobile-ts/testsession/danmaku-data.json?v=2"
        );
        assert_eq!(next["danmaku_delay"], 2.0);
        let data = read_json(&dir.join("danmaku-data.json")).unwrap();
        assert_eq!(data["settings"]["opacity"], 60);
        assert_eq!(data["entries"][0]["text"], "中文弹幕");
        refresh_tracks(&root, &state).unwrap();
        assert_eq!(next, read_json(&dir.join("tracks.json")).unwrap());
        save_settings(&root, json!({"enabled":false})).unwrap();
        refresh_tracks(&root, &state).unwrap();
        assert!(read_json(&dir.join("tracks.json")).unwrap()["danmaku_data_url"].is_null());
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn shared_settings_preserve_source_and_reject_stale_pc_toggle() {
        let root = std::env::temp_dir().join(format!("rife-pc-settings-{}", uuid::Uuid::new_v4()));
        let dir = root.join("var/mobile-ts/testsession");
        fs::create_dir_all(&dir).unwrap();
        let initial = settings(&root);
        let rows = (0..40)
            .map(|i| Comment {
                time: 1.,
                text: format!("测试{i}"),
                mode: 5,
                color: 0xffffff,
            })
            .collect::<Vec<_>>();
        let (_, entries) = ass(&rows, &initial);
        assert!(entries.len() < rows.len());
        atomic_json(
            &dir.join("danmaku-data.json"),
            &native_document(&rows, &initial, 1, &entries),
        )
        .unwrap();
        atomic_json(&dir.join("danmaku-control.json"), &json!({"revision":1,"settings":initial,"count":40,"state":"ready","session_id":"testsession","data_path":dir.join("danmaku-data.json")})).unwrap();
        let state = json!({"session_id":"testsession","active_output":"local"});
        atomic_json(
            &dir.join("danmaku-control.request.json"),
            &json!({"session_id":"oldsession","settings":{"enabled":false}}),
        )
        .unwrap();
        refresh_tracks(&root, &state).unwrap();
        assert_eq!(settings(&root)["enabled"], true);
        atomic_json(
            &dir.join("danmaku-control.request.json"),
            &json!({"session_id":"testsession","settings":{"enabled":false}}),
        )
        .unwrap();
        refresh_tracks(&root, &state).unwrap();
        assert_eq!(settings(&root)["enabled"], false);
        save_settings(
            &root,
            json!({"enabled":true,"fontSize":12,"area":100,"speed":2}),
        )
        .unwrap();
        refresh_tracks(&root, &state).unwrap();
        let data = read_json(&dir.join("danmaku-data.json")).unwrap();
        assert_eq!(data["source_comments"].as_array().unwrap().len(), 40);
        assert_eq!(data["entries"].as_array().unwrap().len(), 40);
        assert_eq!(data["timing"]["rolling_ms"], 4000);
        assert_eq!(data["timing"]["fixed_ms"], 2000);
        assert_eq!(data["schema"], 1);
        println!(
            "SHARED_PC_APP settings=persisted stale_session=rejected source_comments=40 recovered_entries=40 timing=4000/2000"
        );
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn bilibili_deflate_accepts_zlib_and_raw_streams() {
        use std::io::Write;
        let source = b"<i><d p=\"12.5,1,25,16777215\">hello</d></i>";
        let mut zlib = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        zlib.write_all(source).unwrap();
        let zlib = zlib.finish().unwrap();
        let mut raw =
            flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        raw.write_all(source).unwrap();
        let raw = raw.finish().unwrap();
        for bytes in [&zlib, &raw] {
            assert_eq!(decode_comment_body("deflate", bytes).unwrap(), source);
            assert_eq!(
                parse(&decode_comment_body("deflate", bytes).unwrap())
                    .unwrap()
                    .len(),
                1
            );
        }
        assert_eq!(decode_comment_body("identity", source).unwrap(), source);
    }
    #[test]
    fn current_settings_round_trip_and_validation() {
        let root =
            std::env::temp_dir().join(format!("rife-danmaku-settings-{}", uuid::Uuid::new_v4()));
        let file = root.join("user-data/danmaku-settings.json");
        atomic_json(
            &file,
            &json!({"enabled":true,"opacity":100,"fontSize":30,"area":25,"speed":0.5,"delay":0.0}),
        )
        .unwrap();
        let mut loaded = settings(&root);
        loaded["fontSize"] = json!(32);
        let saved = save_settings(&root, loaded).unwrap();
        assert_eq!(saved["fontSize"], 32);
        assert_eq!(saved["area"], 25);
        assert_eq!(saved["speed"], 0.5);
        assert_eq!(settings(&root), saved);
        assert!(save_settings(&root, json!({"typo_setting":1})).is_err());
        assert!(save_settings(&root, json!({"fontSize":99})).is_err());
        assert_eq!(settings(&root), saved);
        println!(
            "DANMAKU_ROUNDTRIP current_config=clean fontSize=32 area=25 speed=0.5 persisted=true unknown_request=rejected invalid_value=rejected"
        );
        let _ = fs::remove_dir_all(root);
    }
    #[test]
    #[ignore = "live Bilibili network"]
    fn live_bilibili_auto_match_returns_comments() {
        let item = Item::new(
            "https://example.invalid/video.mkv".into(),
            Some("%E5%85%A8%E9%87%91%E5%B1%9E%E7%8B%82%E6%BD%AE%20-%20S01E09%20-%20%E5%8D%B1%E9%99%A9%E8%97%8F%E8%BA%AB%E5%A4%84.mkv".into()),
        )
        .unwrap();
        let rows = auto_bilibili(&item).unwrap();
        assert!(!rows.is_empty());
        let root = std::env::temp_dir().join(format!("rife-bili-danmaku-{}", uuid::Uuid::new_v4()));
        let dir = root.join("session");
        fs::create_dir_all(&dir).unwrap();
        prepare(&root, &item, &dir, "live-test", &Settings::default()).unwrap();
        let control = crate::model::read_json(&dir.join("danmaku-control.json")).unwrap();
        let data = crate::model::read_json(&dir.join("danmaku-data.json")).unwrap();
        assert_eq!(control["state"], "ready");
        assert_eq!(control["count"].as_u64().unwrap() as usize, rows.len());
        assert!(!data["entries"].as_array().unwrap().is_empty());
        assert!(
            fs::read_to_string(dir.join("danmaku.ass"))
                .unwrap()
                .contains("Dialogue:")
        );
        println!(
            "LIVE_BILIBILI_DANMAKU source_comments={} scheduled={} state={}",
            rows.len(),
            control["scheduled"],
            control["state"]
        );
        let _ = fs::remove_dir_all(root);
    }
    #[test]
    fn encoded_filename_decodes_before_episode_matching() {
        let item = Item::new(
            "https://media.example/video.mkv".into(),
            Some("%E5%85%A8%E9%87%91%E5%B1%9E%E7%8B%82%E6%BD%AE%20-%20S01E01%20-%20%E6%88%91%E5%96%9C%E6%AC%A2%E7%9A%84%E4%BA%BA%E6%98%AF%E4%B8%AA%E4%B8%AD%E5%A3%AB.mkv".into()),
        ).unwrap();
        assert_eq!(episode_query(&item.title), Some(("全金属狂潮".into(), 1)));
        assert_eq!(
            episode_query("凡人修仙传 - 153 重返天南1"),
            Some(("凡人修仙传".into(), 153))
        );
    }
    #[test]
    fn xml_and_ass_preserve_timeline() {
        let r = parse(b"<i><d p=\"12.3,1,25,16711680\">hello &amp; world</d></i>").unwrap();
        assert_eq!(r.len(), 1);
        let (a, e) = ass(&r, &json!({}));
        assert!(a.contains("0:00:12.30"));
        assert!(a.contains("hello & world"));
        assert_eq!(e.len(), 1);
        assert!(parse(b"<!ENTITY x SYSTEM 'secret'><i/>").is_err());
    }
}

#[cfg(test)]
mod dandanplay_tests {
    use super::*;
    #[test]
    fn protocol_comments_match_and_signature() {
        let comments = br#"{"comments":[{"p":"12.5,1,16711680,user","m":"hello"},{"p":"13,5,16777215,user","m":"top"},{"p":"14,7,0,user","m":"unsupported"}]}"#;
        let rows = parse(comments).unwrap();
        assert_eq!(rows.len(), 2); assert_eq!(rows[0].time, 12.5);
        assert_eq!(rows[0].color, 0xff0000); assert_eq!(rows[1].mode, 5);
        let (ass, entries) = ass(&rows, &json!({}));
        assert!(ass.contains("hello")); assert_eq!(entries.len(), 2);
        assert!(matched_dandan_episode(&json!({"isMatched":false,"matches":[]})).is_err());
        assert!(matched_dandan_episode(&json!({"isMatched":true,"matches":[{"episodeId":1},{"episodeId":2}]})).is_err());
        assert_eq!(matched_dandan_episode(&json!({"isMatched":true,"matches":[{"episodeId":33}]})).unwrap()["episodeId"],33);
        assert_eq!(dandan_signature("fixture-id","fixture-secret","1700000000","/api/v2/match"), "Swu3hk3AZx1EUSou7fgnOFJ80KWgclCiKXbtmDYCGsU=");
        println!("DANDAN_PROTOCOL parsed=2 unsupported_skipped=true ass=2 ambiguous=rejected signature=verified");
    }
    #[test]
    #[ignore = "live Dandanplay API with local credentials"]
    fn live_playlist_episode() {
        let root = std::path::PathBuf::from(std::env::var("RIFE_DANDAN_TEST_ROOT").unwrap());
        let playlist = read_json(&root.join("user-data/playlist.json")).unwrap();
        let id = std::env::var("RIFE_DANDAN_TEST_ITEM").unwrap();
        let item: Item = serde_json::from_value(playlist["items"].as_array().unwrap().iter().find(|i|i["id"]==id).unwrap().clone()).unwrap();
        let rows = auto_dandanplay(&root,&item,Some(1441.086)).unwrap();
        assert!(!rows.is_empty()); println!("LIVE_DANDANPLAY comments={}",rows.len());
    }
}
