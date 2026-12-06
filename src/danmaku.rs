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
    if let Some(v) = read_json(&root.join("var/danmaku-settings.json"))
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
    atomic_json(&root.join("var/danmaku-settings.json"), &v)?;
    Ok(v)
}
fn load(root: &Path, item: &Item) -> Result<Vec<Comment>> {
    let explicit = item.danmaku_url.as_ref().or(item.olink.as_ref());
    let source = if let Some(s) = explicit {
        s.clone()
    } else if online::official(&item.source) {
        item.source.clone()
    } else {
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
            .send()?
            .error_for_status()?
            .json()?;
        let ep = v["result"]["episodes"]
            .as_array()
            .context("No episode metadata")?
            .iter()
            .find(|e| string_id(&e["id"]) == number)
            .or_else(|| v["result"]["episodes"].as_array()?.first())
            .context("Missing episode CID")?;
        let cid = ep["cid"].as_u64().context("Missing episode CID")?;
        let data = online::client()?
            .get(format!("https://comment.bilibili.com/{cid}.xml"))
            .send()?
            .error_for_status()?
            .bytes()?;
        return parse(&data);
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
fn string_id(v: &Value) -> String {
    v.as_str()
        .map(String::from)
        .unwrap_or_else(|| v.to_string())
}
fn auto_bilibili(item: &Item) -> Result<Vec<Comment>> {
    // Require an unambiguous title/episode rather than attaching unrelated comments.
    let name = Path::new(&item.title)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(&item.title);
    let (title, episode) = if let Some((t, e)) = name.split_once(" - S") {
        let ep = e.split('E').nth(1).and_then(|e| {
            e.chars()
                .take_while(|c| c.is_ascii_digit())
                .collect::<String>()
                .parse::<u32>()
                .ok()
        });
        (t, ep)
    } else if let Some((t, e)) = name.split_once(" - ") {
        (
            t,
            e.split_whitespace()
                .next()
                .and_then(|s| s.parse::<u32>().ok()),
        )
    } else {
        return Ok(vec![]);
    };
    let Some(episode) = episode else {
        return Ok(vec![]);
    };
    let result = online::search("bilibili", title)?;
    let shows: Vec<_> = result["items"]
        .as_array()
        .context("No results")?
        .iter()
        .filter(|v| v["title"].as_str() == Some(title))
        .collect();
    if shows.len() != 1 {
        return Ok(vec![]);
    }
    let id = shows[0]["id"].as_str().context("No season")?;
    let data: Value = online::client()?
        .get("https://api.bilibili.com/pgc/view/web/season")
        .query(&[("season_id", id)])
        .send()?
        .error_for_status()?
        .json()?;
    let episodes = data["result"]["episodes"]
        .as_array()
        .context("No episodes")?;
    let ep = episodes
        .iter()
        .find(|e| e["title"].as_str().and_then(|s| s.parse::<u32>().ok()) == Some(episode))
        .context("Exact episode not found")?;
    let cid = ep["cid"].as_u64().context("No cid")?;
    let bytes = online::client()?
        .get(format!("https://comment.bilibili.com/{cid}.xml"))
        .send()?
        .error_for_status()?
        .bytes()?;
    parse(&bytes)
}
pub fn prepare(
    root: &Path,
    item: &Item,
    directory: &Path,
    session: &str,
    _settings: &Settings,
) -> Result<()> {
    let result = load(root, item);
    let s = settings(root);
    let rows = result.as_ref().map(|r| r.as_slice()).unwrap_or(&[]);
    let (ass, entries) = ass(rows, &s);
    let ass_path = directory.join("danmaku.ass");
    fs::write(&ass_path, ass)?;
    let data = directory.join("danmaku-data.json");
    atomic_json(&data, &json!({"entries":entries}))?;
    atomic_json(
        &directory.join("danmaku-control.json"),
        &json!({"revision":1,"data_revision":1,"ass_path":ass_path,"data_path":data,"settings":s,"state":if result.is_ok(){"ready"}else{"error"},"message":result.as_ref().err().map(|e|e.to_string()).unwrap_or_default(),"count":rows.len(),"scheduled":entries.len(),"session_id":session}),
    )?;
    Ok(())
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
    if let Some(control) = read_json(&dir.join("danmaku-control.json")) {
        let current = settings(root);
        if current != control["settings"] {
            // Refresh ASS from cached source data without refetching a provider.
            if let Some(data) = read_json(&dir.join("danmaku-data.json")) {
                let rows = data["entries"]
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
                atomic_json(&dir.join("danmaku-data.json"), &json!({"entries":entries}))?;
                atomic_json(&dir.join("danmaku-control.json"), &c)?;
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
        tracks["danmaku_delay"] = current["delay"].clone();
        tracks["danmaku_state"] = control["state"].clone();
    }
    let sub = dir.join("source-subtitles.mks");
    // Publish only after extraction has finished (FFmpeg releases the file handle).
    if tracks["subtitle_url"].is_null() && sub.metadata().is_ok_and(|m| m.len() > 0) {
        let previous = tracks["subtitle_bytes"].as_u64();
        let n = sub.metadata()?.len();
        tracks["subtitle_bytes"] = json!(n);
        if previous == Some(n) {
            let out = pipeline::command(root.join("runtime/mpv-native/ffprobe.exe"))
                .args([
                    "-v",
                    "error",
                    "-show_entries",
                    "format=duration",
                    "-of",
                    "json",
                ])
                .arg(&sub)
                .output()?;
            if out.status.success() {
                tracks["subtitle_url"] = json!(format!("/mobile-ts/{id}/source-subtitles.mks"));
                tracks["subtitle_state"] = json!("ready");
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
