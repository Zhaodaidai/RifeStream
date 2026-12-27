pub(crate) mod layout;
pub use layout::AREA_PRESETS;
use crate::{
    model::{Item, Settings, atomic_json, read_json},
    online, pipeline,
};
use anyhow::{Context, Result, bail};
use layout::{Layout, REFERENCE_HEIGHT, REFERENCE_WIDTH};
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
                if f.len() < 4 {
                    continue;
                }
                let mode = f[1].parse::<u32>().unwrap_or(0);
                if ![1, 4, 5].contains(&mode) {
                    continue;
                }
                normal(
                    f[0].parse().unwrap_or(-1.),
                    r["m"].as_str().unwrap_or("").into(),
                    mode,
                    f[2].parse().unwrap_or(0xffffff),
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
fn rolling_lane_available(
    previous: Option<(f64, f64, f64)>,
    time: f64,
    velocity: f64,
    duration: f64,
    screen_width: f64,
) -> bool {
    let Some((started, width, previous_velocity)) = previous else {
        return true;
    };
    let elapsed = time - started;
    if elapsed < 0. {
        return false;
    }
    let gap = elapsed * previous_velocity - width - 24.;
    if gap < 0. {
        return false;
    }
    let relative_velocity = velocity - previous_velocity;
    if relative_velocity <= 0. {
        return true;
    }
    let previous_remaining = (screen_width + width) / previous_velocity - elapsed;
    let overlap_window = duration.min(previous_remaining);
    gap / relative_velocity >= overlap_window
}

pub fn ass(rows: &[Comment], settings: &Value) -> (String, Vec<Value>) {
    let layout = Layout::new(
        settings["fontSize"].as_f64().unwrap_or(24.),
        normalize_area(&settings["area"]),
    );
    let font = layout.font_size();
    let scroll_time = settings["scrollTime"].as_f64().unwrap_or(8.).clamp(4., 20.);
    let alpha = 0;
    let mut text = format!(
        "[Script Info]\nScriptType: v4.00+\nPlayResX: {REFERENCE_WIDTH}\nPlayResY: {REFERENCE_HEIGHT}\nWrapStyle: 2\nScaledBorderAndShadow: yes\n\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\nStyle: Danmaku,Microsoft YaHei,{font},&H{alpha:02X}FFFFFF,&H{alpha:02X}FFFFFF,&H{alpha:02X}000000,&HFF000000,0,0,0,0,100,100,0,0,1,1.2,0,7,0,0,0,1\n\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n"
    );
    let lanes = layout.lane_count();
    let mut moving = vec![(-1000f64, 0f64, 1f64); lanes];
    let mut fixed_top = vec![0f64; lanes];
    let mut fixed_bottom = vec![0f64; lanes];
    let mut entries = Vec::new();
    let rules: Vec<_> = settings["blockedWords"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let words = aho_corasick::AhoCorasick::new(
        rules
            .iter()
            .filter(|w| !w.is_empty() && !w.starts_with("r="))
            .map(|w| w.to_lowercase()),
    )
    .ok();
    let patterns = compile_patterns(&rules).ok();
    for c in rows {
        let plain = online::strip_tags(&c.text);
        if !rules.is_empty()
            && (words
                .as_ref()
                .is_some_and(|set| set.is_match(&plain.to_lowercase()))
                || patterns.as_ref().is_some_and(|set| set.is_match(&plain)))
        {
            continue;
        }
        let clean = plain
            .replace('\\', "＼")
            .replace('{', "｛")
            .replace('}', "｝")
            .replace(['\n', '\r'], " ");
        let width = clean
            .chars()
            .map(|c| if c.is_ascii() { font * 0.55 } else { font })
            .sum::<f64>();
        let duration = if c.mode == 1 { scroll_time } else { 4. };
        let velocity = (REFERENCE_WIDTH + width) / duration;
        let lane = if c.mode == 1 {
            moving
                .iter()
                .position(|&(started, width, previous_velocity)| {
                    rolling_lane_available(
                        (started >= 0.).then_some((started, width, previous_velocity)),
                        c.time,
                        velocity,
                        duration,
                        REFERENCE_WIDTH,
                    )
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
        let y = layout.row_y(c.mode, lane).expect("allocated lane");
        if c.mode == 1 {
            moving[lane] = (c.time, width, velocity);
        } else if c.mode == 5 {
            fixed_top[lane] = c.time + duration;
        } else {
            fixed_bottom[lane] = c.time + duration;
        }
        let position = if c.mode == 1 {
            format!("\\move({REFERENCE_WIDTH},{y:.2},{:.2},{y:.2})", -width)
        } else {
            format!("\\pos({:.2},{y:.2})", (REFERENCE_WIDTH - width) / 2.)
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

pub fn compile_patterns(rules: &[&str]) -> Result<regex::RegexSet> {
    let patterns = rules.iter().filter_map(|s| s.strip_prefix("r="));
    if patterns.clone().any(|pattern| pattern.trim().is_empty()) {
        bail!("正则表达式不能为空");
    }
    regex::RegexSet::new(patterns).context("正则表达式无效或过大")
}

fn read_blocked_words(path: &Path, incoming: &mut Vec<String>) -> Result<()> {
    use std::io::Read;
    let mut xml = String::new();
    let file = fs::File::open(path).context("无法打开文件")?;
    file.take(1024 * 1024 + 1)
        .read_to_string(&mut xml)
        .context("请使用 UTF-8 XML 文件")?;
    if xml.len() > 1024 * 1024 {
        bail!("文件超过 1 MiB");
    }
    let mut reader = Reader::from_str(xml.trim_start_matches('\u{feff}').trim());
    reader.config_mut().expand_empty_elements = true;
    let mut in_filters = false;
    let mut finished = false;
    loop {
        match reader.read_event().context("XML 格式错误")? {
            Event::Decl(_) if !in_filters && !finished => {}
            Event::Comment(_) => {}
            Event::Text(t) if t.decode()?.trim().is_empty() => {}
            Event::Start(e) if !in_filters && !finished && e.name().as_ref() == b"filters" => {
                in_filters = true;
            }
            Event::Start(e) if in_filters && e.name().as_ref() == b"item" => {
                let enabled = match e.try_get_attribute("enabled")? {
                    Some(attr) => matches!(attr.unescape_value()?.as_ref(), "true" | "1"),
                    None => true,
                };
                let mut text = String::new();
                loop {
                    match reader.read_event().context("XML 词条格式错误")? {
                        Event::Text(t) => text.push_str(&t.decode()?),
                        Event::CData(t) => text.push_str(&t.decode()?),
                        Event::GeneralRef(r) => {
                            text.push_str(&quick_xml::escape::unescape(&format!(
                                "&{};",
                                r.decode()?
                            ))?);
                        }
                        Event::Comment(_) => {}
                        Event::End(_) => break,
                        _ => bail!("无效的 XML 词条"),
                    }
                }
                if enabled {
                    let rule = text.trim();
                    if rule.contains(['\r', '\n']) {
                        bail!("屏蔽词不能包含换行");
                    }
                    if let Some(word) = rule.strip_prefix("t=") {
                        let word = word.trim();
                        if !word.is_empty() {
                            incoming.push(word.to_owned());
                        }
                    } else if let Some(pattern) = rule.strip_prefix("r=") {
                        let pattern = pattern.trim();
                        let pattern = pattern
                            .strip_prefix('/')
                            .and_then(|s| s.strip_suffix('/'))
                            .unwrap_or(pattern);
                        incoming.push(format!("r={pattern}"));
                    }
                }
            }
            Event::End(e) if e.name().as_ref() == b"filters" => {
                in_filters = false;
                finished = true;
            }
            Event::Eof if finished => break,
            _ => bail!("请使用完整的 filters 格式 XML 屏蔽列表"),
        }
    }
    Ok(())
}

// Commit only after every selected file and the combined regex set have passed validation.
pub fn import_blocked_words(
    paths: &[std::path::PathBuf],
    draft: &mut String,
) -> Result<(usize, usize)> {
    let mut incoming = Vec::new();
    for path in paths {
        read_blocked_words(path, &mut incoming)?;
    }
    if incoming.is_empty() {
        bail!("没有启用的文本或正则规则");
    }
    let current = normalize_words(draft.lines());
    let merged = normalize_words(
        current
            .iter()
            .copied()
            .chain(incoming.iter().map(String::as_str)),
    );
    compile_patterns(&merged)?;
    let added = merged.len() - current.len();
    *draft = merged.join("\n");
    Ok((added, incoming.len() - added))
}

pub fn normalize_words<'a>(lines: impl Iterator<Item = &'a str>) -> Vec<&'a str> {
    let mut seen = std::collections::HashSet::new();
    lines
        .map(str::trim)
        .filter(|word| {
            !word.is_empty()
                && seen.insert(if word.starts_with("r=") {
                    word.to_string()
                } else {
                    word.to_lowercase()
                })
        })
        .collect()
}

fn normalize_area(value: &Value) -> u32 {
    layout::normalize_area(value.as_f64().unwrap_or(50.))
}
pub fn settings(root: &Path) -> Value {
    let mut base =
        json!({"enabled":true,"fontSize":24,"area":50,"scrollTime":8.0,"blockedWords":[]});
    if let Some(v) = read_json(&root.join("user-data/danmaku-settings.json"))
        && let Some(o) = v.as_object()
    {
        let legacy_speed = o.get("speed").and_then(Value::as_f64);
        for (k, v) in o {
            if !matches!(k.as_str(), "speed" | "opacity" | "delay") {
                base[k] = v.clone();
            }
        }
        if !o.contains_key("scrollTime")
            && let Some(speed) = legacy_speed
        {
            base["scrollTime"] = json!((8. / speed.clamp(0.1, 2.)).clamp(4., 20.));
        }
    }
    base["area"] = json!(normalize_area(&base["area"]));
    base
}
pub fn save_settings(root: &Path, patch: Value) -> Result<Value> {
    let mut v = settings(root);
    let mut patch = patch;
    if let Some(object) = patch.as_object_mut() {
        object.remove("delay");
        object.remove("opacity");
        if let Some(legacy) = object.remove("speed").and_then(|v| v.as_f64()) {
            object
                .entry("scrollTime")
                .or_insert_with(|| json!((8. / legacy.clamp(0.1, 2.)).clamp(4., 20.)));
        }
    }
    for (k, val) in patch.as_object().context("Settings object required")? {
        if k == "area" {
            let area = val.as_f64().context("Expected numeric danmaku area")?;
            if !AREA_PRESETS.iter().any(|&preset| area == f64::from(preset)) {
                bail!("Danmaku area must be 10, 25, 50, 75 or 100 percent");
            }
            v[k] = json!(area as u32);
            continue;
        }
        if k == "blockedWords" {
            let words: Vec<String> = serde_json::from_value(val.clone())
                .context("blockedWords must be an array of strings")?;
            let rules = normalize_words(words.iter().flat_map(|s| s.lines()));
            compile_patterns(&rules)?;
            v[k] = json!(rules);
            continue;
        }
        if k == "enabled" {
            if !val.is_boolean() {
                bail!("enabled must be boolean");
            }
        } else {
            let (lo, hi) = match k.as_str() {
                "fontSize" => (12., 36.),
                "scrollTime" => (4., 20.),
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
        return auto_bilibili(item);
    };
    if let Some(cid) = source.strip_prefix("https://comment.bilibili.com/")
        .and_then(|path| path.strip_suffix(".xml"))
        .and_then(|id| id.parse::<u64>().ok())
    {
        return parse(&bilibili_comment_xml(cid)?);
    }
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
    let dotted = title.to_ascii_lowercase();
    if let Some(rest) = dotted.strip_prefix("ace.of.the.diamond.act.s02e") {
        let episode = rest.split('.').next()?.parse::<u32>().ok()?;
        return (1..=25).contains(&episode).then(|| ("钻石王牌 Act II 第二季".into(), episode));
    }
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
    let mut series = series.trim();
    while let Some((_, rest)) = series.strip_prefix('[').and_then(|s| s.split_once(']')) {
        series = rest.trim_start();
    }
    if series.is_empty() {
        return None;
    }
    let season = name
        .split_once(" - S")
        .and_then(|(_, s)| s.split_once('E'))
        .map(|(n, _)| n);
    let act_ii = series.eq_ignore_ascii_case("Ace of Diamond Act II")
        || series.eq_ignore_ascii_case("钻石王牌 Act II")
        || series == "钻石王牌 第三季";
    if act_ii && matches!(season, None | Some("1" | "01"))
        || series.eq_ignore_ascii_case("Ace of Diamond") && matches!(season, Some("3" | "03"))
    {
        return (1..=52).contains(&episode).then(|| ("钻石王牌 Act II".into(), episode));
    }
    if act_ii {
        return None;
    }
    let second = series.eq_ignore_ascii_case("Ace of Diamond S2")
        || series.eq_ignore_ascii_case("Ace of Diamond S02")
        || series == "钻石王牌 第二季";
    if second || series.eq_ignore_ascii_case("Ace of Diamond") {
        // Bilibili numbers season two continuously and omits the three recap episodes.
        return match (second, season, episode) {
            (false, None | Some("01" | "1"), 1..=75) => Some(("钻石王牌".into(), episode)),
            (true, None, 4..=51) | (_, Some("02" | "2"), 4..=51) => {
                Some(("钻石王牌 第二季".into(), episode + 75))
            }
            _ => None,
        };
    }
    Some((series.to_owned(), episode))
}
fn auto_bilibili(item: &Item) -> Result<Vec<Comment>> {
    // Require an unambiguous title/episode rather than attaching unrelated comments.
    let Some((title, episode)) = episode_query(&item.title) else {
        return Ok(vec![]);
    };
    if title == "钻石王牌 Act II 第二季" {
        // The 2026 sequel is a multipart upload, separate from the 2019 PGC listings.
        let view: Value = online::client()?
            .get("https://api.bilibili.com/x/web-interface/view?bvid=BV1abkezzEFJ")
            .send()?.error_for_status()?.json()?;
        let part = format!("第{episode}话");
        let cid = view["data"]["pages"].as_array().context("第四季分集表不可用")?
            .iter().find(|p| p["page"] == episode && p["part"] == part)
            .and_then(|p| p["cid"].as_u64()).context("第四季未找到对应分集")?;
        return parse(&bilibili_comment_xml(cid)?);
    }
    // Act II keeps its episode numbers across two separate Bilibili listings.
    if title == "钻石王牌 Act II" {
        let id = if episode <= 25 { "26809" } else { "28635" };
        return bilibili_season_comments(id, episode);
    }
    if title == "钻石王牌 第二季" && (79..=126).contains(&episode) {
        return bilibili_season_comments("4194", episode);
    }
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
    bilibili_season_comments(id, episode)
}
fn bilibili_season_comments(id: &str, episode: u32) -> Result<Vec<Comment>> {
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
    let scroll_time = settings["scrollTime"].as_f64().unwrap_or(8.).clamp(4., 20.);
    json!({"schema":1,"revision":revision,"settings":settings,
        "reference":{"width":REFERENCE_WIDTH,"height":REFERENCE_HEIGHT},
        "timing":{"rolling_ms":(scroll_time*1000.) as u64,"fixed_ms":4000},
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
                if message.contains("HTTP 401") || message.contains("HTTP 403") {
                    return;
                }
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
        tracks.as_object_mut().unwrap().remove("danmaku_delay");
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
        let ahead = read_json(&dir.join("ahead.json"));
        let rolling = ahead
            .as_ref()
            .and_then(Value::as_str)
            .filter(|s| pipeline::rolling_name(s));
        for name in ["extended.mks"]
            .into_iter()
            .chain(rolling)
            .chain(["preview.mks"])
            .chain(pipeline::CUE_FILES.into_iter().rev())
        {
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
    fn early_subtitles_advance_without_replacing_a_complete_window() {
        let root = std::env::temp_dir().join(format!("rife-cues-{}", uuid::Uuid::new_v4()));
        let dir = root.join("var/mobile-ts/testsession");
        fs::create_dir_all(&dir).unwrap();
        let state = json!({"session_id":"testsession", "active_output":"mobile"});
        for (file, expected) in [
            ("cues-0.mks", "cues-0.mks"),
            ("cues-2.mks", "cues-2.mks"),
            ("preview.mks", "preview.mks"),
            ("cues-3.mks", "preview.mks"),
            ("ahead-00000001.mks", "ahead-00000001.mks"),
            ("ahead-00000002.mks", "ahead-00000002.mks"),
            ("extended.mks", "extended.mks"),
            ("ahead-00000003.mks", "extended.mks"),
        ] {
            fs::write(dir.join(file), b"published").unwrap();
            if pipeline::rolling_name(file) {
                atomic_json(&dir.join("ahead.json"), &file).unwrap();
            }
            refresh_tracks(&root, &state).unwrap();
            let tracks = read_json(&dir.join("tracks.json")).unwrap();
            assert_eq!(
                tracks["subtitle_url"],
                format!("/mobile-ts/testsession/{expected}")
            );
        }
        fs::remove_dir_all(root).unwrap();
    }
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
    fn xml_import_merges_enabled_rules_and_preserves_draft_on_error() {
        let path = std::env::temp_dir().join(format!("words-{}.xml", uuid::Uuid::new_v4()));
        let mut draft = String::from("原词\nSpam");
        fs::write(
            &path,
            r#"<filters>
            <item enabled="true">t= spam </item><item enabled="false">t=停用</item>
            <item>r=/正则/</item><item>r=正则</item><item>u=用户</item><item>t=A&amp;B</item>
            <item><![CDATA[t=A&B]]></item><item>t=新词</item></filters>"#,
        )
        .unwrap();
        assert_eq!(
            import_blocked_words(std::slice::from_ref(&path), &mut draft).unwrap(),
            (3, 3)
        );
        assert_eq!(
            import_blocked_words(std::slice::from_ref(&path), &mut draft).unwrap(),
            (0, 6)
        );
        for invalid in [
            "<filters><item>t=半条</item>",
            "<other/>",
            "<filters/>",
            "<filters><item>r=[</item></filters>",
        ] {
            fs::write(&path, invalid).unwrap();
            assert!(import_blocked_words(std::slice::from_ref(&path), &mut draft).is_err());
            assert_eq!(draft, "原词\nSpam\nr=正则\nA&B\n新词");
        }
        fs::remove_file(path).unwrap();
    }
    #[test]
    fn blocked_words_refresh_and_restore_original_comments() {
        let root = std::env::temp_dir().join(format!("rife-words-{}", uuid::Uuid::new_v4()));
        let dir = root.join("var/mobile-ts/testsession");
        fs::create_dir_all(&dir).unwrap();
        let state = json!({"session_id":"testsession", "active_output":"pc"});
        let data = dir.join("danmaku-data.json");
        atomic_json(
            &dir.join("danmaku-control.json"),
            &json!({"revision":1,"settings":settings(&root),"count":3,"state":"ready"}),
        )
        .unwrap();
        atomic_json(
            &data,
            &json!({"source_comments":[{"time":1,"text":"有剧透"},{"time":1,"text":"Spam!"},{"time":1,"text":"保留"}]}),
        )
        .unwrap();
        save_settings(
            &root,
            json!({"area":100,"blockedWords":[" r=[剧劇]透 ","spam","SPAM",""]}),
        )
        .unwrap();
        assert!(save_settings(&root, json!({"blockedWords":[1]})).is_err());
        assert_eq!(
            settings(&root)["blockedWords"],
            json!(["r=[剧劇]透", "spam"])
        );
        refresh_tracks(&root, &state).unwrap();
        let doc = read_json(&data).unwrap();
        assert_eq!(doc["entries"].as_array().unwrap().len(), 1);
        assert_eq!(doc["entries"][0]["text"], "保留");
        assert_eq!(doc["entries"][0]["y"], 0.0);
        let text = fs::read_to_string(dir.join("danmaku.ass")).unwrap();
        assert!(text.contains("保留") && !text.contains("剧透") && !text.contains("Spam"));
        save_settings(&root, json!({"blockedWords":[]})).unwrap();
        refresh_tracks(&root, &state).unwrap();
        assert_eq!(
            read_json(&data).unwrap()["entries"]
                .as_array()
                .unwrap()
                .len(),
            3
        );
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn desktop_font_changes_refresh_ass_and_native_layout_in_place() {
        let root = std::env::temp_dir().join(format!("rife-font-{}", uuid::Uuid::new_v4()));
        let dir = root.join("var/mobile-ts/testsession");
        fs::create_dir_all(&dir).unwrap();
        let state = json!({"session_id":"testsession", "active_output":"pc"});
        let control = dir.join("danmaku-control.json");
        let data = dir.join("danmaku-data.json");
        atomic_json(
            &control,
            &json!({"revision":1,"settings":settings(&root),"count":2,"state":"ready"}),
        )
        .unwrap();
        atomic_json(
            &data,
            &json!({"source_comments":[{"time":1,"text":"AB"},{"time":1,"text":"CD"}]}),
        )
        .unwrap();
        // Desktop number_input serializes even whole numbers as floating point.
        for (i, size) in [12.0, 36.0, 25.0].into_iter().enumerate() {
            save_settings(&root, json!({"area":100,"fontSize":size})).unwrap();
            refresh_tracks(&root, &state).unwrap();
            let revision = i + 2;
            assert_eq!(read_json(&control).unwrap()["revision"], revision);
            let doc = read_json(&data).unwrap();
            assert_eq!(doc["revision"], revision);
            assert_eq!(doc["settings"]["fontSize"], size);
            let entries = &doc["entries"];
            assert!((entries[0]["width"].as_f64().unwrap() - size * 1.1).abs() < 0.001);
            assert!((entries[1]["y"].as_f64().unwrap() - size * 1.4).abs() < 0.001);
            let ass = fs::read_to_string(dir.join("danmaku.ass")).unwrap();
            assert!(ass.contains(&format!("Style: Danmaku,Microsoft YaHei,{size},")));
        }
        fs::remove_dir_all(root).unwrap();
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
        save_settings(&root, json!({"fontSize":26})).unwrap();
        refresh_tracks(&root, &state).unwrap();
        let next = read_json(&dir.join("tracks.json")).unwrap();
        assert_eq!(
            next["danmaku_data_url"],
            "/mobile-ts/testsession/danmaku-data.json?v=2"
        );
        assert!(next.get("danmaku_delay").is_none());
        assert!(
            read_json(&dir.join("danmaku-data.json")).unwrap()["settings"]
                .get("delay")
                .is_none()
        );
        let data = read_json(&dir.join("danmaku-data.json")).unwrap();
        assert!(data["settings"].get("opacity").is_none());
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
            json!({"enabled":true,"fontSize":12,"area":100,"scrollTime":4}),
        )
        .unwrap();
        refresh_tracks(&root, &state).unwrap();
        let data = read_json(&dir.join("danmaku-data.json")).unwrap();
        assert_eq!(data["source_comments"].as_array().unwrap().len(), 40);
        assert_eq!(data["entries"].as_array().unwrap().len(), 40);
        assert_eq!(data["timing"]["rolling_ms"], 4000);
        assert_eq!(data["timing"]["fixed_ms"], 4000);
        assert_eq!(data["schema"], 1);
        println!(
            "SHARED_PC_APP settings=persisted stale_session=rejected source_comments=40 recovered_entries=40 timing=4000/4000"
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
    fn rolling_lane_collision_uses_remaining_overlap_time() {
        let previous = (0., 100., 172.5);
        assert!(!rolling_lane_available(
            Some(previous),
            0.5,
            345.,
            4.,
            1280.
        ));
        assert!(rolling_lane_available(
            Some(previous),
            1.,
            86.25,
            16.,
            1280.
        ));
        assert!(rolling_lane_available(Some(previous), 7., 345., 4., 1280.));
        assert!(rolling_lane_available(None, 0., 345., 4., 1280.));
    }

    #[test]
    fn scroll_time_is_seconds_and_legacy_speed_is_migrated() {
        let root =
            std::env::temp_dir().join(format!("rife-danmaku-speed-{}", uuid::Uuid::new_v4()));
        atomic_json(
            &root.join("user-data/danmaku-settings.json"),
            &json!({"speed":0.5}),
        )
        .unwrap();
        let migrated = settings(&root);
        assert_eq!(migrated["scrollTime"], 16.);
        assert!(migrated.get("speed").is_none());
        let rolling = vec![Comment {
            time: 10.,
            text: "rolling".into(),
            mode: 1,
            color: 0xffffff,
        }];
        let (_, slow) = ass(&rolling, &json!({"scrollTime":16.}));
        let (_, fast) = ass(&rolling, &json!({"scrollTime":4.}));
        assert_eq!(slow[0]["end"].as_f64().unwrap() - 10., 16.);
        assert_eq!(fast[0]["end"].as_f64().unwrap() - 10., 4.);
        let fixed = vec![Comment {
            time: 10.,
            text: "fixed".into(),
            mode: 5,
            color: 0xffffff,
        }];
        let (_, fixed_entries) = ass(&fixed, &json!({"scrollTime":16.}));
        assert_eq!(fixed_entries[0]["end"].as_f64().unwrap() - 10., 4.);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn area_presets_migrate_legacy_settings_and_remove_display_delay() {
        let root = std::env::temp_dir().join(format!("rife-area-presets-{}", uuid::Uuid::new_v4()));
        let file = root.join("user-data/danmaku-settings.json");
        atomic_json(&file, &json!({"area":63.0,"delay":12.5,"opacity":30})).unwrap();
        let migrated = settings(&root);
        assert_eq!(migrated["area"], 75);
        assert!(migrated.get("delay").is_none());
        assert!(migrated.get("opacity").is_none());
        let rows: Vec<Comment> = (0..100)
            .map(|i| Comment {
                time: 1.,
                text: format!("row {i}"),
                mode: 5,
                color: 0xffffff,
            })
            .collect();
        let mut previous_count = 0;
        for area in AREA_PRESETS {
            let saved =
                save_settings(&root, json!({"area":area,"delay":19.,"opacity":20})).unwrap();
            assert_eq!(saved["area"], area);
            assert!(saved.get("delay").is_none());
            assert!(saved.get("opacity").is_none());
            assert_eq!(saved, settings(&root));
            let (_, entries) = ass(&rows, &saved);
            assert!(!entries.is_empty());
            assert!(entries.len() >= previous_count);
            previous_count = entries.len();
            let area_height = 720. * f64::from(area) / 100.;
            assert_eq!(entries[0]["y"], 0.);
            for entry in &entries {
                assert!(entry["y"].as_f64().unwrap() >= -0.001);
                assert!(entry["y"].as_f64().unwrap() + 24. * 1.4 <= area_height + 0.001);
            }
        }
        for area in [0., 9., 11., 30., 60., 99., 101., 25.5] {
            assert!(save_settings(&root, json!({"area":area})).is_err());
        }
        assert_eq!(settings(&root)["area"], 100);
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn display_area_starts_at_top_for_rolling_and_fixed_comments() {
        for area in AREA_PRESETS {
            let height = 720. * f64::from(area) / 100.;
            for mode in [1, 4, 5] {
                let rows: Vec<Comment> = (0..100).map(|i| Comment {
                    time: 1., text: format!("row {i}"), mode, color: 0xffffff,
                }).collect();
                let (_, entries) = ass(&rows, &json!({"area":area,"fontSize":24}));
                assert!(!entries.is_empty());
                let expected_first_y = if mode == 4 { height - 24. * 1.4 } else { 0. };
                assert!((entries[0]["y"].as_f64().unwrap() - expected_first_y).abs() < 0.001);
                for entry in entries {
                    let y = entry["y"].as_f64().unwrap();
                    assert!(y >= -0.001 && y + 24. * 1.4 <= height + 0.001);
                }
            }
        }
    }
    #[test]
    fn current_settings_round_trip_and_validation() {
        let root =
            std::env::temp_dir().join(format!("rife-danmaku-settings-{}", uuid::Uuid::new_v4()));
        let file = root.join("user-data/danmaku-settings.json");
        atomic_json(
            &file,
            &json!({"enabled":true,"fontSize":30,"area":25,"scrollTime":16,"delay":0.0}),
        )
        .unwrap();
        let mut loaded = settings(&root);
        loaded["fontSize"] = json!(32);
        let saved = save_settings(&root, loaded).unwrap();
        assert_eq!(saved["fontSize"], 32);
        assert_eq!(saved["area"], 25);
        assert_eq!(saved["scrollTime"], 16);
        assert_eq!(settings(&root), saved);
        assert!(save_settings(&root, json!({"typo_setting":1})).is_err());
        assert!(save_settings(&root, json!({"fontSize":99})).is_err());
        assert_eq!(settings(&root), saved);
        println!(
            "DANMAKU_ROUNDTRIP opacity_field=absent current_config=clean fontSize=32 area=25 scrollTime=16 persisted=true unknown_request=rejected invalid_value=rejected"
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
    fn release_names_match_first_season_only() {
        for n in 69..=75 {
            let name = format!("[Kamigami] Ace of Diamond - {n} [BD 1080p x265 Ma10p AAC].mkv");
            assert_eq!(episode_query(&name), Some(("钻石王牌".into(), n)));
        }
        assert_eq!(episode_query("Ace of Diamond - S02E01.mkv"), None);
        assert_eq!(episode_query("Ace of Diamond - 76.mkv"), None);
        assert_eq!(
            episode_query("[Group] 其他作品 - 03.mkv"),
            Some(("其他作品".into(), 3))
        );
    }
    #[test]
    #[ignore = "live Bilibili network"]
    fn live_diamond_episode() {
        let item = Item::new(
            "https://example.invalid/video.mkv".into(),
            Some("[Kamigami] Ace of Diamond - 72 [BD 1080p x265 Ma10p AAC].mkv".into()),
        )
        .unwrap();
        let root = std::env::temp_dir().join(format!("rife-diamond-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        prepare(&root, &item, &root, "test", &Settings::default()).unwrap();
        let control = read_json(&root.join("danmaku-control.json")).unwrap();
        assert!(control["scheduled"].as_u64().unwrap() > 0);
        println!(
            "comments={} scheduled={}",
            control["count"], control["scheduled"]
        );
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn diamond_second_season_uses_absolute_episode_numbers() {
        for n in 0..=52 {
            let name = format!(
                "[Kamigami] Ace of Diamond S2 - {n:02} [1920×1080 x264 AAC Sub(Chs,Cht,Jap)].mkv"
            );
            let expected = (4..=51)
                .contains(&n)
                .then(|| ("钻石王牌 第二季".into(), n + 75));
            assert_eq!(episode_query(&name), expected);
            assert_eq!(
                episode_query(&format!("Ace of Diamond - S02E{n:02}.mkv")),
                expected
            );
        }
    }
    #[test]
    #[ignore = "live Bilibili network"]
    fn live_diamond_second_season() {
        let mut item = Item::new(
            "https://example.invalid/video.mkv".into(),
            Some("[Kamigami] Ace of Diamond S2 - 07 [1080p].mkv".into()),
        )
        .unwrap();
        let auto = auto_bilibili(&item).unwrap();
        item.danmaku_url = Some("https://www.bilibili.com/bangumi/play/ep114186".into());
        let bound = load(Path::new("."), &item, None).unwrap();
        assert!(!auto.is_empty() && !bound.is_empty());
        println!("auto={} bound={}", auto.len(), bound.len());
    }
    #[test]
    fn diamond_act_ii_keeps_episode_numbers() {
        for n in 0..=53 {
            let expected = (1..=52).contains(&n).then(|| ("钻石王牌 Act II".into(), n));
            let name = format!("[Kamigami] Ace of Diamond Act II - {n:02} [1080p x265 Ma10p AAC].mkv");
            assert_eq!(episode_query(&name), expected);
            assert_eq!(episode_query(&format!("Ace of Diamond - S03E{n:02}.mkv")), expected);
        }
        assert_eq!(episode_query("Ace of Diamond Act II - S02E01.mkv"), None);
    }
    #[test]
    #[ignore = "live Bilibili network"]
    fn live_diamond_act_ii() {
        for n in [25, 26, 39] {
            let mut item = Item::new(
                "https://example.invalid/video.mkv".into(),
                Some(format!("[Kamigami] Ace of Diamond Act II - {n} [1080p].mkv")),
            ).unwrap();
            let auto = auto_bilibili(&item).unwrap();
            assert!(!auto.is_empty());
            println!("episode={n} auto={}", auto.len());
            if n == 39 {
                item.danmaku_url = Some("https://www.bilibili.com/bangumi/play/ep284614".into());
                let bound = load(Path::new("."), &item, None).unwrap();
                assert!(!bound.is_empty());
                println!("bound={}", bound.len());
            }
        }
    }
    #[test]
    #[ignore = "live Bilibili network"]
    fn live_diamond_fourth_bound() {
        let mut item = Item::new("https://example.invalid/video.mkv".into(), None).unwrap();
        item.danmaku_url = Some("https://comment.bilibili.com/44183980542.xml".into());
        item.title = "Ace.of.the.Diamond.act.S02E01.1080p.CATCHPLAY+.mkv".into();
        let auto = auto_bilibili(&item).unwrap();
        assert!(!auto.is_empty());
        let root = std::env::temp_dir().join(format!("rife-act2-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let rows = load(&root, &item, None).unwrap();
        assert!(!rows.is_empty());
        println!("auto={} bound={}", auto.len(), rows.len());
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn diamond_fourth_season_dotted_titles() {
        for n in 0..=26 {
            let title = format!("Ace.of.the.Diamond.act.S02E{n:02}.1080p.CATCHPLAY+.WEB-DL.AAC2.0.H.264-BlackTV.mkv");
            let expected = (1..=25).contains(&n).then(|| ("钻石王牌 Act II 第二季".into(), n));
            assert_eq!(episode_query(&title), expected);
        }
        assert_eq!(episode_query("Ace.of.the.Diamond.S02E01.mkv"), None);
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
