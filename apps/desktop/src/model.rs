use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{fs, path::Path};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub output: String,
    pub intro: f64,
    pub outro: f64,
    pub skip_intro: bool,
    pub skip_outro: bool,
    pub model: String,
    pub scale_1080p: bool,
    pub max_source_fps: u32,
    pub interpolation: String,
    pub fxfg: u8,
    pub mobile_audio_output: String,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            output: "mpv".into(),
            intro: 0.,
            outro: 0.,
            skip_intro: false,
            skip_outro: false,
            model: "rife-v4.25".into(),
            scale_1080p: false,
            max_source_fps: 30,
            interpolation: "2.5x".into(),
            fxfg: 1,
            mobile_audio_output: "app".into(),
        }
    }
}
impl Settings {
    pub fn validate(&self) -> Result<()> {
        if !["mpv", "mobile"].contains(&self.output.as_str()) {
            bail!("Choose local MPV or mobile playback");
        }
        if !["app", "server"].contains(&self.mobile_audio_output.as_str()) {
            bail!("Choose APP or server audio output");
        }
        if !["rife-v4.25", "rife-v4.22-lite"].contains(&self.model.as_str()) {
            bail!("Unsupported interpolation model");
        }
        if !(1..=240).contains(&self.max_source_fps) {
            bail!("Source FPS threshold must be 1..240");
        }
        if !["2x", "2.5x", "3x", "3.5x", "4x"].contains(&self.interpolation.as_str()) {
            bail!("Choose 2x, 2.5x, 3x, 3.5x or 4x interpolation");
        }
        if !(1..=4).contains(&self.fxfg) {
            bail!("FXFG must be off (1), 2, 3 or 4");
        }
        if !self.intro.is_finite() || !self.outro.is_finite() || self.intro < 0. || self.outro < 0.
        {
            bail!("Invalid intro/outro duration");
        }
        Ok(())
    }
    pub fn patch(&self, patch: Value) -> Result<Self> {
        let mut value = serde_json::to_value(self)?;
        for (key, val) in patch
            .as_object()
            .ok_or_else(|| anyhow::anyhow!("Settings object required"))?
        {
            if value.get(key).is_none() {
                bail!("Unknown setting: {key}");
            }
            value[key] = val.clone();
        }
        let result: Self = serde_json::from_value(value)?;
        result.validate()?;
        Ok(result)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Item {
    pub id: String,
    pub source: String,
    pub title: String,
    #[serde(default = "url_kind")]
    pub kind: String,
    #[serde(default)]
    pub olink: Option<String>,
    #[serde(default)]
    pub danmaku_url: Option<String>,
    #[serde(default)]
    pub online_work: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_input: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub headers: Vec<String>,
    #[serde(default)]
    pub requested_start: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_proxy: Option<String>,
}
pub fn media_title(source: &str) -> String {
    let path = url::Url::parse(source)
        .ok()
        .filter(|url| matches!(url.scheme(), "http" | "https"))
        .map(|url| url.path().to_string())
        .unwrap_or_else(|| source.to_string());
    let name = path
        .rsplit(['/', '\\'])
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(&path);
    let bytes = name.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut offset = 0;
    while offset < bytes.len() {
        if bytes[offset] == b'%' && offset + 2 < bytes.len() {
            let hex = |byte: u8| (byte as char).to_digit(16);
            if let (Some(high), Some(low)) = (hex(bytes[offset + 1]), hex(bytes[offset + 2])) {
                decoded.push((high * 16 + low) as u8);
                offset += 3;
                continue;
            }
        }
        decoded.push(bytes[offset]);
        offset += 1;
    }
    String::from_utf8(decoded).unwrap_or_else(|_| name.to_string())
}
fn url_kind() -> String {
    "url".into()
}
impl Item {
    pub fn allows_intro_outro_skip(&self) -> bool {
        crate::sources::provider(&self.source).as_deref() != Some("hongguo")
    }

    pub fn new(source: String, title: Option<String>) -> Result<Self> {
        let source = source.trim().to_string();
        if source.is_empty() {
            bail!("Empty media source");
        }
        let kind = if source.starts_with("http://") || source.starts_with("https://") {
            "url"
        } else {
            if !Path::new(&source).is_file() {
                bail!("Media file does not exist: {source}");
            }
            "file"
        };
        let title = title
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| media_title(&source));
        Ok(Self {
            id: uuid::Uuid::new_v4().to_string(),
            source,
            title,
            kind: kind.into(),
            olink: None,
            danmaku_url: None,
            online_work: None,
            audio_input: None,
            headers: vec![],
            requested_start: 0.,
            http_proxy: None,
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Playlist {
    pub items: Vec<Item>,
    pub current_id: Option<String>,
    pub play_generation: u64,
    pub settings: Settings,
}
impl Playlist {
    pub fn load(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let mut p: Self = serde_json::from_slice(&fs::read(path)?)?;
        // Upgrade the retired backend setting while preserving all playback preferences.
        if p.settings.model == "distildrba-v2-lite" {
            p.settings.model = "rife-v4.25".into();
        }
        p.settings.validate()?;
        if !p.items.iter().any(|i| Some(&i.id) == p.current_id.as_ref()) {
            p.current_id = p.items.first().map(|i| i.id.clone());
        }
        Ok(p)
    }
    pub fn current(&self) -> Option<&Item> {
        self.items
            .iter()
            .find(|i| Some(&i.id) == self.current_id.as_ref())
    }
}

pub fn atomic_json(path: &Path, value: &impl Serialize) -> Result<()> {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p)?;
    }
    let temporary = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    fs::write(&temporary, serde_json::to_vec_pretty(value)?)?;
    #[cfg(windows)]
    if path.exists() {
        // Replace via the OS API so readers never observe a missing/truncated state file.
        use std::os::windows::ffi::OsStrExt;
        unsafe extern "system" {
            fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32;
        }
        let from: Vec<u16> = temporary.as_os_str().encode_wide().chain(Some(0)).collect();
        let to: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 1 | 8) } == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        return Ok(());
    }
    fs::rename(temporary, path)?;
    Ok(())
}
pub fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}
pub fn progress_path(root: &Path, id: &str) -> std::path::PathBuf {
    use sha2::{Digest, Sha256};
    root.join("user-data/playback-progress")
        .join(format!("{:x}.json", Sha256::digest(id.as_bytes())))
}
pub fn ratio(rate: f64, settings: &Settings) -> Result<(u32, u32)> {
    settings.validate()?;
    if !rate.is_finite() || rate <= 0. {
        bail!("Invalid source FPS");
    }
    if rate > f64::from(settings.max_source_fps) + 1e-6 {
        return Ok((1, 1));
    }
    Ok(match settings.interpolation.as_str() {
        "2x" => (2, 1),
        "2.5x" => (5, 2),
        "3x" => (3, 1),
        "3.5x" => (7, 2),
        "4x" => (4, 1),
        _ => unreachable!(),
    })
}
pub fn session_id_valid(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn extracts_decoded_filename_from_url_path() {
        assert_eq!(
            media_title(
                "http://media.test/d/本地/downloads/%E5%85%A8%E9%87%91%E5%B1%9E%E7%8B%82%E6%BD%AE%20-%20S01E01.mkv?token=secret#pos"
            ),
            "全金属狂潮 - S01E01.mkv"
        );
        assert_eq!(
            media_title("http://media.test/%E5%88%86%E9%9B%86%E4%B8%80.mkv"),
            "分集一.mkv"
        );
        assert_eq!(media_title("C:\\Media\\本地文件.mkv"), "本地文件.mkv");
        assert_eq!(
            media_title("https://media.test/A+B&C=D%20E.mkv?token=x"),
            "A+B&C=D E.mkv"
        );
    }
    #[test]
    fn defaults_and_exclusive_outputs() {
        let s = Settings::default();
        assert_eq!(s.max_source_fps, 30);
        assert_eq!(s.interpolation, "2.5x");
        assert_eq!(s.fxfg, 1);
        assert!(s.patch(serde_json::json!({"fxfg":5})).is_err());
        assert_eq!(s.model, "rife-v4.25");
        assert!(s.patch(serde_json::json!({"output":"both"})).is_err());
        assert_eq!(s.mobile_audio_output, "app");
        let old_settings: Settings =
            serde_json::from_value(serde_json::json!({"output":"mobile"})).unwrap();
        assert_eq!(old_settings.mobile_audio_output, "app");
        assert!(
            s.patch(serde_json::json!({"mobile_audio_output":"speaker"}))
                .is_err()
        );
        assert!(
            s.patch(serde_json::json!({"mobile_target_fps":70.5}))
                .is_err()
        );
    }
    #[test]
    fn migrates_legacy_playlist_and_serializes_shared_policy() {
        let path = std::env::temp_dir().join(format!("rife-migrate-{}.json", uuid::Uuid::new_v4()));
        fs::write(&path, r#"{"settings":{"model":"distildrba-v2-lite","local_target_fps":130,"mobile_target_fps":70,"mobile_audio_output":"server"}}"#).unwrap();
        let loaded = Playlist::load(&path).unwrap();
        assert_eq!(loaded.settings.model, "rife-v4.25");
        assert_eq!(loaded.settings.interpolation, "2.5x");
        assert_eq!(loaded.settings.max_source_fps, 30);
        assert_eq!(loaded.settings.mobile_audio_output, "server");
        let output = serde_json::to_value(&loaded.settings).unwrap();
        assert!(output.get("local_target_fps").is_none());
        assert!(output.get("mobile_target_fps").is_none());
        fs::remove_file(path).unwrap();
    }
    #[test]
    fn rates_match_native_contract() {
        let mut s = Settings::default();
        assert_eq!(ratio(24000. / 1001., &s).unwrap(), (5, 2));
        assert_eq!(ratio(30., &s).unwrap(), (5, 2));
        assert_eq!(ratio(30.01, &s).unwrap(), (1, 1));
        assert_eq!(ratio(60., &s).unwrap(), (1, 1));
        s.interpolation = "4x".into();
        assert_eq!(ratio(24., &s).unwrap(), (4, 1));
        s.interpolation = "2x".into();
        assert_eq!(ratio(24., &s).unwrap(), (2, 1));
        assert!(ratio(0., &s).is_err());
        for (mode, expected) in [("3x", (3, 1)), ("3.5x", (7, 2))] {
            let patched = s.patch(serde_json::json!({"interpolation":mode})).unwrap();
            assert_eq!(ratio(24., &patched).unwrap(), expected);
            assert_eq!(ratio(30., &patched).unwrap(), expected);
            assert_eq!(ratio(60., &patched).unwrap(), (1, 1));
            let restored: Settings =
                serde_json::from_value(serde_json::to_value(&patched).unwrap()).unwrap();
            assert_eq!(restored, patched);
        }
        assert!(s.patch(serde_json::json!({"interpolation":"5x"})).is_err());
        assert!(s.patch(serde_json::json!({"max_source_fps":0})).is_err());
        for name in ["rife-v4.25", "rife-v4.22-lite"] {
            assert!(s.patch(serde_json::json!({"model":name})).is_ok());
        }
    }
    #[test]
    fn intro_outro_skip_excludes_only_hongguo() {
        for (source, allowed) in [
            ("https://rife-source.invalid/hongguo/episode", false),
            ("https://rife-source.invalid/sorani/episode", true),
            ("https://www.bilibili.com/bangumi/play/ep123", true),
            ("https://example.test/hongguo/episode.mp4", true),
        ] {
            let item = Item::new(source.into(), None).unwrap();
            assert_eq!(item.allows_intro_outro_skip(), allowed, "{source}");
        }
        let mut item = Item::new("https://example.test/video.mp4".into(), None).unwrap();
        item.source = r"C:\videos\episode.mp4".into();
        item.kind = "file".into();
        assert!(item.allows_intro_outro_skip());
    }

    #[test]
    fn session_path_validation() {
        assert!(session_id_valid(&"a".repeat(32)));
        assert!(!session_id_valid("../stream.ts"));
    }
}
