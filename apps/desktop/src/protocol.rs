use crate::{
    model::{Item, Playlist, atomic_json},
    pipeline::command,
};
use anyhow::{Context, Result, bail};
use base64::Engine;
use std::{io::Read, path::Path};

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct Request {
    pub video: String,
    pub title: Option<String>,
    pub audio: Option<String>,
    pub headers: Vec<String>,
    pub start: f64,
    pub proxy: Option<String>,
}

pub fn request(uri: &str) -> Result<Request> {
    let (video, title) = parse(uri)?;
    let mut request = Request {
        video,
        title,
        audio: None,
        headers: vec![],
        start: 0.,
        proxy: None,
    };
    if uri.to_lowercase().starts_with("ush://mpv?") {
        let raw = uri
            .split_once('?')
            .context("Missing payload")?
            .1
            .replace('+', "%2B");
        let raw = url::form_urlencoded::parse(format!("p={raw}").as_bytes())
            .next()
            .context("Missing payload")?
            .1
            .into_owned();
        let bytes = base64::engine::general_purpose::STANDARD.decode(raw)?;
        let mut text = String::new();
        flate2::read::GzDecoder::new(bytes.as_slice())
            .take(1024 * 1024)
            .read_to_string(&mut text)?;
        for arg in shell_words::split(&text)?.into_iter().skip(1) {
            if let Some(audio) = arg.strip_prefix("--audio-file=") {
                validate(audio)?;
                request.audio = Some(audio.into());
            } else if let Some(header) = arg.strip_prefix("--http-header-fields=") {
                let (name, value) = header.split_once(':').context("Invalid HTTP header")?;
                if !["user-agent", "referer", "origin"]
                    .contains(&name.trim().to_lowercase().as_str())
                    || value.contains(['\r', '\n'])
                {
                    bail!("Unsupported HTTP header");
                }
                request
                    .headers
                    .push(format!("{}: {}", name.trim(), value.trim()));
            } else if let Some(start) = arg.strip_prefix("--start=") {
                let value: f64 = start.parse()?;
                if !value.is_finite() || value < 0. {
                    bail!("Invalid start position");
                }
                request.start = value;
            } else if let Some(proxy) = arg.strip_prefix("--http-proxy=").or_else(|| {
                arg.strip_prefix("--ytdl-raw-options=proxy=[")
                    .and_then(|v| v.strip_suffix(']'))
            }) {
                let u = url::Url::parse(proxy)?;
                if !["http", "https", "socks5", "socks5h"].contains(&u.scheme()) {
                    bail!("Unsupported proxy URL");
                }
                request.proxy = Some(proxy.into());
            }
        }
    }
    Ok(request)
}

pub fn parse(uri: &str) -> Result<(String, Option<String>)> {
    if uri.to_lowercase().starts_with("ush://mpv?") {
        let raw = uri.split_once('?').context("Missing payload")?.1;
        let raw = raw.replace('+', "%2B");
        let decoded = url::form_urlencoded::parse(format!("p={raw}").as_bytes())
            .next()
            .map(|(_, v)| v.into_owned())
            .context("Missing payload")?;
        let bytes = base64::engine::general_purpose::STANDARD.decode(&decoded)?;
        let mut text = String::new();
        flate2::read::GzDecoder::new(bytes.as_slice())
            .take(1024 * 1024)
            .read_to_string(&mut text)?;
        let args = shell_words::split(&text)?;
        let source = args.first().context("Missing URL")?.to_string();
        validate(&source)?;
        let title = args
            .iter()
            .find_map(|s| s.strip_prefix("--force-media-title=").map(String::from));
        return Ok((source, title));
    }
    if let Some(payload) = uri.strip_prefix("mpv://") {
        let raw = payload.replace('+', "%2B");
        let source = url::form_urlencoded::parse(format!("p={raw}").as_bytes())
            .next()
            .context("Missing URL")?
            .1
            .into_owned();
        validate(&source)?;
        return Ok((source, None));
    }
    bail!("Only ush://MPV and mpv:// are supported")
}
fn validate(s: &str) -> Result<()> {
    let u = url::Url::parse(s)?;
    if !["http", "https"].contains(&u.scheme()) || u.host_str().is_none() {
        bail!("Invalid media URL");
    }
    Ok(())
}
pub fn run(root: &Path, args: &[String]) -> Result<()> {
    if args.first().is_some_and(|a| a == "install") {
        let exe = std::env::current_exe()?;
        let backup = root.join("var/protocol-backup");
        std::fs::create_dir_all(&backup)?;
        for scheme in ["mpv", "ush"] {
            let path = backup.join(format!("{scheme}.reg"));
            if !path.exists() {
                let _ = command("reg.exe")
                    .args(["export", &format!("HKCU\\Software\\Classes\\{scheme}")])
                    .arg(path)
                    .output();
            }
        }
        install_at("HKCU\\Software\\Classes", &exe, &["mpv", "ush"])?;
        println!("Registered mpv:// and ush:// to {}", exe.display());
        return Ok(());
    }
    let uri = args.first().context("Expected URI or install")?;
    let request = request(uri)?;
    let source = request.video.clone();
    let title = request.title.clone();
    let c = crate::online::client()?;
    if c.post("http://127.0.0.1:10000/api/items")
        .json(&serde_json::json!({"sources":[source.clone()],"title":title.clone(),"request":request,"play":true}))
        .send()
        .is_ok_and(|r| r.status().is_success())
    {
        return Ok(());
    }
    let path = root.join("user-data/playlist.json");
    let mut p = Playlist::load(&path)?;
    if !p.items.iter().any(|i| i.source == source) {
        let mut item = Item::new(source, title)?;
        item.audio_input = request.audio;
        item.headers = request.headers;
        item.requested_start = request.start;
        item.http_proxy = request.proxy;
        p.current_id = Some(item.id.clone());
        p.items.push(item);
    } else {
        let item = p.items.iter_mut().find(|i| i.source == source).unwrap();
        item.audio_input = request.audio;
        item.headers = request.headers;
        item.requested_start = request.start;
        item.http_proxy = request.proxy;
        p.current_id = Some(item.id.clone());
    }
    atomic_json(&path, &p)?;
    command(std::env::current_exe()?)
        .arg("--open-item")
        .arg(p.current_id.as_deref().unwrap_or_default())
        .spawn()?;
    Ok(())
}
fn install_at(prefix: &str, exe: &Path, schemes: &[&str]) -> Result<()> {
    let value = format!("\"{}\" protocol \"%1\"", exe.display());
    for scheme in schemes {
        let key = format!("{prefix}\\{scheme}");
        for (path, name, data) in [
            (key.clone(), None, format!("URL:rife {scheme}")),
            (key.clone(), Some("URL Protocol"), String::new()),
            (format!("{key}\\shell\\open\\command"), None, value.clone()),
        ] {
            let mut c = command("reg.exe");
            c.args(["add", &path]);
            if let Some(name) = name {
                c.args(["/v", name]);
            } else {
                c.arg("/ve");
            }
            let out = c.args(["/t", "REG_SZ", "/d", &data, "/f"]).output()?;
            if !out.status.success() {
                bail!(
                    "Protocol registration failed: {}",
                    String::from_utf8_lossy(&out.stderr)
                );
            }
        }
        let out = command("reg.exe")
            .args(["query", &format!("{key}\\shell\\open\\command"), "/ve"])
            .output()?;
        if !out.status.success() || !String::from_utf8_lossy(&out.stdout).contains(&value) {
            bail!("Protocol command verification failed");
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn encoded_uri() {
        let (url, _) = parse("mpv://https%3A%2F%2Fexample.com%2Fa%3Ftoken%3Da%2Bb").unwrap();
        assert_eq!(url, "https://example.com/a?token=a+b");
        assert!(parse("mpv://file%3A%2F%2Fc%3A").is_err());
    }
    #[test]
    fn compressed_options_are_preserved() {
        use std::io::Write;
        let mut zip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        zip.write_all(br#"https://example.com/video.mpd --audio-file=https://example.com/audio.m4a --http-header-fields='Referer: https://example.com/' --start=391.266 --http-proxy=http://127.0.0.1:8080"#).unwrap();
        let payload = base64::engine::general_purpose::STANDARD.encode(zip.finish().unwrap());
        let r = request(&format!("ush://MPV?{payload}")).unwrap();
        assert_eq!(r.audio.as_deref(), Some("https://example.com/audio.m4a"));
        assert_eq!(r.start, 391.266);
        assert_eq!(r.headers, vec!["Referer: https://example.com/"]);
        assert_eq!(r.proxy.as_deref(), Some("http://127.0.0.1:8080"));
    }
    #[cfg(windows)]
    #[test]
    fn registry_install_verified_in_isolated_key() {
        let key = format!("HKCU\\Software\\RifeProtocolTest-{}", uuid::Uuid::new_v4());
        let exe = std::env::current_exe().unwrap();
        let result = install_at(&key, &exe, &["mpv", "ush"]);
        let out = command("reg.exe")
            .args(["delete", &key, "/f"])
            .output()
            .unwrap();
        assert!(out.status.success());
        assert!(result.is_ok(), "{result:?}");
    }
}
