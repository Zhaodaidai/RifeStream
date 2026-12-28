use crate::model::{Item, Settings, atomic_json, ratio, read_json};
use anyhow::{Context, Result, bail};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Child, Command},
    thread,
    time::Duration,
};

pub fn command(exe: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut c = Command::new(exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x08000000);
    }
    c
}
fn subtitle_cache_path(root: &Path, video: &str, headers: &[String]) -> Result<PathBuf> {
    let key = Sha256::digest(serde_json::to_vec(&json!([video, headers]))?);
    Ok(root.join("var/mobile-subtitles").join(format!("{key:x}.mks")))
}

pub fn subtitle_valid(root: &Path, path: &Path) -> bool {
    if !path.metadata().is_ok_and(|m| m.len() > 0) {
        return false;
    }
    command(root.join("runtime/mpv-native/ffprobe.exe"))
        .args([
            "-v",
            "error",
            "-select_streams",
            "s",
            "-count_packets",
            "-show_entries",
            "stream=codec_type,nb_read_packets",
            "-of",
            "json",
        ])
        .arg(path)
        .output()
        .ok()
        .is_some_and(|out| {
            out.status.success()
                && out.stderr.is_empty()
                && serde_json::from_slice::<Value>(&out.stdout)
                    .ok()
                    .and_then(|v| v["streams"].as_array().cloned())
                    .is_some_and(|streams| {
                        streams.iter().any(|s| {
                            s["codec_type"] == "subtitle"
                                && s["nb_read_packets"]
                                    .as_str()
                                    .and_then(|n| n.parse::<u64>().ok())
                                    .is_some_and(|n| n > 0)
                        })
                    })
        })
}
pub fn hash(path: &Path) -> Result<String> {
    let mut f = fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = [0u8; 1024 * 64];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(format!("{:x}", h.finalize()))
}
pub fn check(root: &Path) -> Result<()> {
    for script in [
        "status.lua",
        "rife_queue.lua",
        "danmaku.lua",
    ] {
        let path = root.join("resources/mpv").join(script);
        if !path.is_file() {
            bail!("Missing player resource: {}", path.display());
        }
    }
    for name in [
        "mpv.exe",
        "ffmpeg.exe",
        "ffprobe.exe",
        "rife_cuda.dll",
        "frayxel_gpu.dll",
        "aji.dll",
        "aji_trt.dll",
        "nvinfer_11.dll",
        "cudart64_13.dll",
    ] {
        let p = root.join("runtime/mpv-native").join(name);
        if !p.is_file() {
            bail!("Missing native runtime: {}", p.display());
        }
        println!("OK {}", p.display());
    }
    let out = command(root.join("runtime/mpv-native/mpv.exe"))
        .args(["--no-config", "--vf=help"])
        .output()?;
    if !out.status.success()
        || !String::from_utf8_lossy(&out.stdout).contains("rife-cuda")
            && !String::from_utf8_lossy(&out.stderr).contains("rife-cuda")
    {
        bail!("MPV does not expose rife-cuda");
    }
    for model in ["rife-v4.25", "rife-v4.22-lite"] {
        println!("OK {}", rife_model(root, model)?.display());
    }
    println!(
        "OK native CUDA RIFE filter; native kernels enforced; no TensorRT engine builds or Python runtime"
    );
    Ok(())
}

#[derive(Clone, Debug, Serialize)]
pub struct Media {
    pub video: String,
    pub audio: Option<String>,
    pub headers: Vec<String>,
    pub http_proxy: Option<String>,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub duration: Option<f64>,
    pub has_audio: bool,
    pub has_subtitles: bool,
    #[serde(default)]
    pub fx_sdr: bool,
}
impl Media {
    fn factors(&self, settings: &Settings) -> Result<(u32, u32, u8, f64)> {
        let (n, d) = ratio(self.fps, settings)?;
        let fx = if settings.output == "mpv" && self.fx_sdr && n > d {
            settings.fxfg
        } else {
            1
        };
        let target = self.fps * f64::from(n) * f64::from(fx) / f64::from(d);
        Ok((n, d, fx, target))
    }
}
fn fx_supported(s: &Value) -> bool {
    matches!(s["pix_fmt"].as_str(), Some("yuv420p" | "yuvj420p" | "nv12" | "yuv420p10le" | "p010le"))
        && !matches!(s["color_transfer"].as_str(), Some("smpte2084" | "arib-std-b67"))
        && !matches!(s["color_space"].as_str(), Some("bt2020nc" | "bt2020c"))
}
fn rate(s: &str) -> f64 {
    let mut p = s.split('/');
    let n = p.next().and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.);
    n / p.next().and_then(|s| s.parse::<f64>().ok()).unwrap_or(1.)
}
#[derive(Debug, Serialize)]
struct MpvInput {
    format: &'static str,
    demuxer_options: BTreeMap<&'static str, &'static str>,
}
fn mpv_input(source: &str) -> MpvInput {
    // Inspect only the URL path: signed query parameters are not file extensions.
    let extension = match url::Url::parse(source) {
        Ok(url) if ["http", "https"].contains(&url.scheme()) =>
            Path::new(url.path()).extension().map(|s| s.to_string_lossy().to_ascii_lowercase()),
        _ => Path::new(source).extension().map(|s| s.to_string_lossy().to_ascii_lowercase()),
    };
    match extension.as_deref() {
        Some("mpd") => MpvInput {
            format: "dash",
            demuxer_options: BTreeMap::from([("protocol_whitelist", "file,http,https,tcp,tls,crypto")]),
        },
        Some("m3u8") => MpvInput {
            format: "",
            demuxer_options: BTreeMap::from([
                ("http_persistent", "0"), ("allowed_extensions", "ALL"), ("extension_picky", "0"),
            ]),
        },
        _ => MpvInput { format: "", demuxer_options: BTreeMap::new() },
    }
}
impl MpvInput {
    fn args(&self) -> Vec<String> {
        let mut args = vec![format!("--demuxer-lavf-format={}", self.format)];
        args.extend(self.demuxer_options.iter().map(|(k,v)| format!("--demuxer-lavf-o-append={k}={v}")));
        args
    }
}
fn input_format(source: &str) -> &'static str { mpv_input(source).format }
pub fn probe(
    root: &Path,
    video: String,
    audio: Option<String>,
    headers: Vec<String>,
    http_proxy: Option<String>,
) -> Result<Media> {
    let mut last = String::new();
    for attempt in 0..3 {
        let mut c = command(root.join("runtime/mpv-native/ffprobe.exe"));
        c.args(["-v", "warning", "-rw_timeout", "15000000"]);
        if !headers.is_empty() {
            c.args(["-headers", &(headers.join("\r\n") + "\r\n")]);
        }
        if let Some(proxy) = &http_proxy {
            c.args(["-http_proxy", proxy]);
        }
        // Some DASH hosts redirect or mislabel the manifest. Autoprobing can
        // consume the response before the DASH demuxer reads it.
        let format = input_format(&video);
        if !format.is_empty() {
            c.args([
                "-protocol_whitelist",
                "file,http,https,tcp,tls,crypto",
                "-f",
                format,
            ]);
        }
        let out = c
            .args(["-show_streams", "-show_format", "-of", "json", &video])
            .output()?;
        if out.status.success() {
            let v: Value = serde_json::from_slice(&out.stdout)?;
            let streams = v["streams"].as_array().context("ffprobe missing streams")?;
            let s = streams
                .iter()
                .find(|s| s["codec_type"] == "video")
                .context("No video stream")?;
            let fps = rate(s["avg_frame_rate"].as_str().unwrap_or("0/1"));
            let fps = if fps > 0. {
                fps
            } else {
                rate(s["r_frame_rate"].as_str().unwrap_or("0/1"))
            };
            if !fps.is_finite() || fps <= 0. {
                bail!("Invalid source FPS");
            }
            let width = s["width"].as_u64().context("Missing width")? as u32;
            let height = s["height"].as_u64().context("Missing height")? as u32;
            if width == 0 || height == 0 || !width.is_multiple_of(2) || !height.is_multiple_of(2) {
                bail!("Native filter requires positive even dimensions");
            }
            let duration = v["format"]["duration"]
                .as_str()
                .and_then(|s| s.parse::<f64>().ok())
                .filter(|d| d.is_finite() && *d > 0.);
            return Ok(Media {
                video,
                audio,
                headers,
                http_proxy,
                width,
                height,
                fps,
                duration,
                fx_sdr: fx_supported(s),
                has_audio: streams.iter().any(|s| s["codec_type"] == "audio"),
                has_subtitles: streams.iter().any(|s| s["codec_type"] == "subtitle"),
            });
        }
        last = String::from_utf8_lossy(&out.stderr).into();
        let transient = ["429", "500", "502", "503", "504"].iter().any(|s| {
            last.contains(&format!("HTTP error {s}"))
                || last.contains(&format!("Server returned {s}"))
        });
        if !transient || attempt == 2 {
            break;
        }
        thread::sleep(Duration::from_millis(500 * (attempt + 1)));
    }
    bail!(
        "ffprobe media request failed: {}",
        last.chars().take(1000).collect::<String>()
    )
}

pub fn dimensions(w: u32, h: u32, scale: bool) -> (u32, u32) {
    if !scale || w <= 1920 && h <= 1080 {
        return (w, h);
    }
    let s = (1920. / f64::from(w)).min(1080. / f64::from(h));
    (
        ((f64::from(w) * s / 2.).floor() as u32 * 2).max(2),
        ((f64::from(h) * s / 2.).floor() as u32 * 2).max(2),
    )
}
pub fn rife_model(root: &Path, model: &str) -> Result<PathBuf> {
    let file = match model {
        "rife-v4.25" => "rife_v4.25.onnx",
        "rife-v4.22-lite" => "rife_v4.22_lite.onnx",
        _ => bail!("Unsupported RIFE model: {model}"),
    };
    let path = root.join("resources/models/rife").join(file);
    if !path.is_file() {
        bail!("Missing bundled RIFE model: {}", path.display());
    }
    let manifest: Value =
        serde_json::from_slice(&fs::read(root.join("resources/models/rife/SHA256.json"))?)?;
    if manifest[file].as_str() != Some(hash(&path)?.as_str()) {
        bail!("RIFE model integrity check failed: {file}");
    }
    Ok(path)
}

pub fn rife_config(root: &Path, model: &str, session: &str) -> Result<PathBuf> {
    let code = match model {
        "rife-v4.25" => 425,
        "rife-v4.22-lite" => 4221,
        _ => bail!("Unsupported RIFE model"),
    };
    let dir = root.join("var/rife-config");
    fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{session}.conf"));
    fs::write(
        &path,
        format!(
            "[global]\nconfig_version=3\nbackend=TensorRT\nlogging=yes\nnative=on\nreuse_held_frames=no\n\n[slot_1]\nprofile_name=RIFE native\nchain_1_upscale=no\nchain_1_rife=yes\nchain_1_rife_model={code}\nchain_1_rife_factor_numerator=2\nchain_1_rife_factor_denominator=1\nchain_1_rife_before_upscale=yes\nchain_1_rife_scene_detect_threshold=0.15\n"
        ),
    )?;
    Ok(path)
}

pub struct OwnedChild(Child);
impl std::ops::Deref for OwnedChild {
    type Target = Child;
    fn deref(&self) -> &Child {
        &self.0
    }
}
impl std::ops::DerefMut for OwnedChild {
    fn deref_mut(&mut self) -> &mut Child {
        &mut self.0
    }
}
impl Drop for OwnedChild {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
mod subtitles;
pub use subtitles::{NextCues, SubtitleJob, rolling_name};
pub const CUE_FILES: [&str; 7] = [
    "cues-0.mks", "cues-1.mks", "cues-2.mks", "cues-3.mks",
    "cues-4.mks", "cues-5.mks", "cues-6.mks",
];

// Keep paused server audio from competing with the encoder during startup.
struct PendingAudio {
    media: Media,
    start: f64,
}

pub struct Playback {
    pending_audio: Option<PendingAudio>,
    audio_reader: Option<OwnedChild>,
    pub session: String,
    pub player: OwnedChild,
    pub mobile_audio: Option<OwnedChild>,
    pub mobile_audio_playing: bool,
    pub mux: Option<OwnedChild>,
    pub subtitles: Option<SubtitleJob>,
    pub danmaku: Option<OwnedChild>,
    pub directory: PathBuf,
    pub local_control: Option<PathBuf>,
}
impl Playback {
    pub fn poll_mobile(&mut self, root: &Path) {
        if let Some(job) = &mut self.subtitles {
            job.poll(root, &self.directory);
        }
        if self.pending_audio.is_some()
            && self.directory.join("stream.ts").metadata().is_ok_and(|m| m.len() >= 188 * 5)
            && let Some(audio) = self.pending_audio.take()
            && self.mobile_audio.is_none()
        {
            match start_mobile_audio(root, &audio.media, &self.session, audio.start, &self.directory) {
                Ok(child) => self.mobile_audio = Some(child),
                Err(error) => {
                    let _ = fs::write(self.directory.join("server-audio-error.log"), error.to_string());
                }
            }
        }
    }

    pub fn stop(&mut self) {
        let _ = self.player.kill();
        let _ = self.player.wait();
        if let Some(audio) = &mut self.mobile_audio {
            let _ = audio.kill();
            let _ = audio.wait();
        }
        self.audio_reader = None;
        if let Some(m) = &mut self.mux {
            let _ = m.kill();
            let _ = m.wait();
        }
        if let Some(overlay) = &mut self.danmaku {
            let _ = overlay.kill();
            let _ = overlay.wait();
        }
        self.subtitles = None;
    }
    pub fn exit(&mut self) -> Result<Option<bool>> {
        if let Some(status) = self.player.try_wait()? {
            if !status.success() {
                return Ok(Some(false));
            }
            return match &mut self.mux {
                Some(mux) => Ok(mux.try_wait()?.map(|s| s.success())),
                None => Ok(Some(true)),
            };
        }
        if let Some(m) = &mut self.mux
            && let Some(status) = m.try_wait()?
            && !status.success()
        {
            return Ok(Some(false));
        }
        Ok(None)
    }
}
impl Drop for Playback {
    fn drop(&mut self) {
        self.stop();
    }
}

// FFmpeg stops draining input 0 while opening and seeking the phone's audio input.
// Leave more time for the encoder write than for an individual remote audio read.
fn mobile_video_sink(port: u16, app_audio: bool) -> String {
    let timeout_us = if app_audio { 45_000_000 } else { 2_000_000 };
    format!("tcp://127.0.0.1:{port}?timeout={timeout_us}")
}

fn split_audio_input(mux: &mut Vec<String>) -> Result<Vec<String>> {
    let inputs: Vec<_> = mux.iter().enumerate().filter(|(_, v)| *v == "-i").map(|(i, _)| i).collect();
    let [video, audio] = inputs.as_slice() else { bail!("Expected video and audio inputs") };
    let mut reader = vec!["-hide_banner".into(), "-loglevel".into(), "error".into(), "-nostdin".into()];
    let pipe = ["-f", "s16le", "-ar", "48000", "-ac", "2", "-i", "pipe:0"];
    reader.extend(mux.splice(video + 2..audio + 2, pipe.map(String::from)));
    reader.extend(["-map", "0:a:0", "-vn", "-ar", "48000", "-ac", "2", "-f", "s16le", "pipe:1"].map(String::from));
    Ok(reader)
}

pub fn mux_args(
    media: &Media,
    start: f64,
    length: f64,
    input: &str,
    target: &Path,
    server_audio: bool,
) -> Vec<String> {
    let mut a = vec![
        "-hide_banner",
        "-loglevel",
        "warning",
        "-nostdin",
        "-analyzeduration",
        "1000000",
        "-probesize",
        "1000000",
        "-rw_timeout",
        "15000000",
    ]
    .into_iter()
    .map(String::from)
    .collect::<Vec<_>>();
    a.extend(["-i".into(), input.into()]);
    let audio = !server_audio && (media.audio.is_some() || media.has_audio);
    if audio {
        a.extend(["-rw_timeout".into(), "15000000".into()]);
        if start > 0. {
            a.extend(["-ss".into(), start.to_string()]);
        }
        if !media.headers.is_empty() {
            a.extend(["-headers".into(), media.headers.join("\r\n") + "\r\n"]);
        }
        if let Some(proxy) = &media.http_proxy {
            a.extend(["-http_proxy".into(), proxy.clone()]);
        }
        let format = input_format(media.audio.as_ref().unwrap_or(&media.video));
        if !format.is_empty() {
            a.extend([
                "-protocol_whitelist".into(),
                "file,http,https,tcp,tls,crypto".into(),
                "-f".into(),
                format.into(),
            ]);
        }
        a.extend([
            "-i".into(),
            media.audio.as_ref().unwrap_or(&media.video).clone(),
        ]);
    }
    a.extend(["-map", "0:v:0", "-c:v", "copy"].map(String::from));
    if audio {
        a.extend(
            [
                "-map",
                "1:a:0?",
                "-c:a",
                "aac",
                "-b:a",
                "160k",
                "-ac",
                "2",
                "-af",
                "asetpts=PTS-STARTPTS,aresample=async=1:first_pts=0",
            ]
            .map(String::from),
        );
    } else {
        a.push("-an".into());
    }
    if length > 0. {
        a.extend(["-t".into(), length.to_string()]);
    }
    a.extend(
        [
            "-shortest",
            "-max_muxing_queue_size",
            "1024",
            "-f",
            "mpegts",
            "-mpegts_flags",
            "+resend_headers",
            "-muxdelay",
            "0",
            "-muxpreload",
            "0",
            "-flush_packets",
            "1",
            "-y",
        ]
        .map(String::from),
    );
    a.push(target.to_string_lossy().into());
    a
}

pub fn start(
    root: &Path,
    item: &Item,
    settings: &Settings,
    media: &Media,
    session: &str,
    start: f64,
    pending: Option<SubtitleJob>,
    source: &Media,
) -> Result<Playback> {
    let (ow, oh) = dimensions(media.width, media.height, settings.scale_1080p);
    let (w, h) = (ow.div_ceil(64) * 64, oh.div_ceil(64) * 64);
    let model = rife_model(root, &settings.model)?;
    let config = rife_config(root, &settings.model, session)?;
    let mobile = settings.output == "mobile";
    let native = root.join("runtime/mpv-native");
    let (numerator, denominator, fxfg, target) = media.factors(settings)?;
    let length = if settings.skip_outro && item.allows_intro_outro_skip() {
        media
            .duration
            .map(|d| (d - settings.outro - start).max(0.))
            .unwrap_or(0.)
    } else {
        0.
    };
    let directory = root.join("var/mobile-ts").join(session);
    fs::create_dir_all(&directory)?;
    let local_control = (!mobile).then(|| root.join("var/local-mpv-command.json"));
    if !mobile {
        patch_uosc_queue_ui(root)?;
    }
    if !mobile {
        let _ = fs::remove_file(root.join("var/local-mpv-request.json"));
    }
    let mut env = BTreeMap::<String, String>::new();
    for (k, v) in [
        ("RIFE_NATIVE_DLL", native.join("rife_cuda.dll")),
        ("RIFE_NATIVE_MODEL", model.clone()),
        ("RIFE_AJI_DLL", native.join("aji.dll")),
        ("RIFE_NATIVE_CONFIG", config.clone()),
        (
            "RIFE_NATIVE_STATUS",
            root.join(format!("var/mpv-{session}.json")),
        ),
        (
            "RIFE_PROGRESS",
            if mobile {
                directory.join("encoder-progress.json")
            } else {
                crate::model::progress_path(root, &item.id)
            },
        ),
    ] {
        env.insert(k.into(), v.to_string_lossy().into());
    }
    for (k, v) in [
        ("RIFE_NATIVE_WIDTH", w.to_string()),
        ("RIFE_NATIVE_HEIGHT", h.to_string()),
        ("RIFE_OUTPUT_WIDTH", ow.to_string()),
        ("RIFE_OUTPUT_HEIGHT", oh.to_string()),
        ("RIFE_FXFG", fxfg.to_string()),
        ("RIFE_FACTOR_NUM", numerator.to_string()),
        ("RIFE_FACTOR_DEN", denominator.to_string()),
        ("RIFE_SCENE_MODE", "1".into()),
        ("RIFE_GPU", "0".into()),
        ("RIFE_NATIVE_SESSION", session.into()),
        (
            "RIFE_PROGRESS_METADATA",
            json!({"title":item.title,"official_url":item.source,"online_work":item.online_work})
                .to_string(),
        ),
    ] {
        env.insert(k.into(), v);
    }
    fs::create_dir_all(root.join("user-data/playback-progress"))?;
    let path = std::env::var_os("PATH").unwrap_or_default();
    env.insert(
        "PATH".into(),
        format!("{};{}", native.display(), path.to_string_lossy()),
    );
    let mut args = vec![
        format!("--config-dir={}", native.join("portable_config").display()),
        "--border=no".into(),
        "--osc=no".into(),
        "--osd-bar=no".into(),
        "--volume-max=100".into(),
        "--input-terminal=no".into(),
        format!("--keep-open={}", if mobile { "no" } else { "yes" }),
        "--ytdl=no".into(),
        "--vo=gpu-next".into(),
        "--gpu-api=vulkan".into(),
        "--hwdec=nvdec".into(),
        "--deinterlace=no".into(),
        "--hwdec-software-fallback=no".into(),
        // Local RIFE holds a pair. Keep the larger reserve for NVENC and
        // allow the old setting for drivers that need more decoder surfaces.
        if mobile || std::env::var("RIFE_MPV_EXTRA_FRAMES").as_deref() == Ok("16") {
            "--hwdec-extra-frames=16".into()
        } else {
            "--hwdec-extra-frames=8".into()
        },
        "--vf=@rife:rife-cuda".into(),
        "--cuda-decode-device=0".into(),
        format!("--start={start}"),
        format!("--force-media-title={}", item.title),
    ];
    if !mobile {
        // status.lua supplies playback progress; avoid terminal updates in mpv.log.
        args.push("--quiet".into());
        // An interrupted HTTP range followed by a transient 5xx must retry the
        // same byte offset, rather than make an uncached seek look like EOF.
        args.extend(
            [
                "--stream-lavf-o-append=reconnect=1",
                "--stream-lavf-o-append=reconnect_on_network_error=1",
                "--stream-lavf-o-append=reconnect_on_http_error=5xx",
                "--stream-lavf-o-append=reconnect_max_retries=4",
                "--stream-lavf-o-append=reconnect_delay_max=2",
                "--stream-lavf-o-append=reconnect_delay_total_max=8",
                "--stream-lavf-o-append=respect_retry_after=0",
            ]
            .map(String::from),
        );
    }
    args.extend(mpv_input(&media.video).args());
    if length > 0. {
        args.push(format!("--length={length}"));
    }
    if !mobile && let Some(audio) = &media.audio {
        args.push(format!("--audio-file={audio}"));
    }
    for header in &media.headers {
        args.push(format!("--http-header-fields-append={header}"));
    }
    if let Some(proxy) = &media.http_proxy {
        args.push(format!("--http-proxy={proxy}"));
    }
    args.push(format!(
        "--script={}",
        root.join("resources/mpv/status.lua").display()
    ));
    if !mobile {
        args.push(format!(
            "--script={}",
            root.join("resources/mpv/rife_queue.lua").display()
        ));
        args.push(format!(
            "--script={}",
            root.join("resources/mpv/danmaku.lua").display()
        ));
    }
    let mut mux = None;
    let mut pending_audio = None;
    let mut audio_reader = None;
    if mobile {
        args.retain(|s| !s.starts_with("--config-dir=") && !s.starts_with("--vo="));
        args.extend(
            [
                "--no-config",
                "--load-scripts=no",
                "--vo=null",
                "--sid=no",
                "--force-window=no",
                "--idle=no",
            ]
            .map(String::from),
        );
        // The frame producer is always silent. Server audio stays paused until
        // the APP reports playback progress and provides its source position.
        args.push("--audio=no".into());
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let port = listener.local_addr()?.port();
        drop(listener);
        let input = format!("tcp://127.0.0.1:{port}?listen=1&listen_timeout=45000");
        let log = fs::File::create(directory.join("ffmpeg.log"))?;
        let mut mux_cmd = command(native.join("ffmpeg.exe"));
        let mut mux_options = mux_args(
            media, start, length, &input, &directory.join("stream.ts"),
            settings.mobile_audio_output == "server",
        );
        // Open the remote audio input while MPV initializes NVDEC. A bounded OS
        // pipe backpressures the reader until the muxer has probed input zero.
        let audio_url = media.audio.as_ref().unwrap_or(&media.video);
        if settings.mobile_audio_output == "app" && (media.has_audio || media.audio.is_some())
            && (audio_url.starts_with("http://") || audio_url.starts_with("https://"))
        {
            let audio_args = split_audio_input(&mut mux_options)?;
            let mut reader = OwnedChild(command(native.join("ffmpeg.exe"))
                .args(audio_args)
                .stdout(std::process::Stdio::piped())
                .stderr(fs::File::create(directory.join("audio-reader.log"))?)
                .spawn()?);
            mux_cmd.stdin(reader.stdout.take().context("Missing audio pipe")?);
            audio_reader = Some(reader);
        }
        let mut child = mux_cmd.args(mux_options)
            .stdout(log.try_clone()?)
            .stderr(log)
            .spawn()?;
        // Keep the listener head start for fast local files and server audio.
        if audio_reader.is_none() {
            thread::sleep(Duration::from_millis(400));
        }
        if child.try_wait()?.is_some() {
            bail!("Mobile muxer exited before native player startup");
        }
        mux = Some(OwnedChild(child));
        for (k, v) in [
            ("RIFE_FRAME_SINK", "nvenc_ts".into()),
            (
                "RIFE_MOBILE_OUTPUT",
                mobile_video_sink(port, settings.mobile_audio_output == "app" && (media.has_audio || media.audio.is_some())),
            ),
            (
                "RIFE_MOBILE_TARGET_FPS",
                (target.ceil() as u32).clamp(1, 1000).to_string(),
            ),
            ("RIFE_MOBILE_START", start.to_string()),
            (
                "RIFE_MOBILE_END",
                if length > 0. {
                    (start + length).to_string()
                } else {
                    "0".into()
                },
            ),
        ] {
            env.insert(k.into(), v);
        }
        atomic_json(
            &directory.join("tracks.json"),
            &json!({"session_id":session,"revision":1,"state":"loading","source_start":start,"duration":media.duration,"timestamp_base":1.4,"subtitle_url":null,"danmaku_url":null}),
        )?;
        if settings.mobile_audio_output == "server" && (media.has_audio || media.audio.is_some()) {
            pending_audio = Some(PendingAudio { media: media.clone(), start });
        }
    } else {
        args.push(format!(
            "--input-ipc-server=\\\\.\\pipe\\rife-danmaku-{session}"
        ));
        env.insert(
            "RIFE_DANMAKU".into(),
            directory
                .join("danmaku-control.json")
                .to_string_lossy()
                .into(),
        );
        env.insert(
            "RIFE_LOCAL_CONTROL".into(),
            local_control.as_ref().unwrap().to_string_lossy().into(),
        );
        env.insert(
            "RIFE_LOCAL_REQUEST".into(),
            root.join("var/local-mpv-request.json")
                .to_string_lossy()
                .into(),
        );
        env.insert(
            "RIFE_LOCAL_QUEUE".into(),
            root.join("var/local-mpv-queue.json")
                .to_string_lossy()
                .into(),
        );
        atomic_json(
            local_control.as_ref().unwrap(),
            &json!({
                "revision":1,"session":session,"directory":directory,"item":item,"media":media,
                "input":mpv_input(&media.video),"start":start,"length":length,"model_path":model,"config_path":config,"fxfg":fxfg,"factor_num":numerator,"factor_den":denominator,
                "width":w,"height":h,"output_width":ow,"output_height":oh,
                "progress":crate::model::progress_path(root,&item.id),"target_fps":target,"root":root
            }),
        )?;
    }
    args.extend(["--".into(), media.video.clone()]);
    let log = fs::File::create(directory.join("mpv.log"))?;
    let mut player_command = command(native.join("mpv.exe"));
    if !mobile {
        player_command.env_remove("RIFE_FRAME_SINK");
    }
    let player = match player_command
        .args(&args)
        .envs(&env)
        // Test-only readbacks and extra sinks must never leak into desktop playback.
        .env_remove("RIFE_OUTPUT_AUDIT")
        .env_remove("RIFE_MODEL")
        .stdout(log.try_clone()?)
        .stderr(log)
        .spawn()
    {
        Ok(p) => OwnedChild(p),
        Err(err) => {
            if let Some(p) = &mut mux {
                let _ = p.kill();
                let _ = p.wait();
            }
            return Err(err.into());
        }
    };
    // Launch a small subtitle window alongside video startup, before the APP connects.
    let subtitles = if mobile && media.has_subtitles {
        let cached = subtitle_cache_path(root, &source.video, &source.headers)?;
        SubtitleJob::begin(root, &directory, media, start, cached, pending, source)
    } else {
        None
    };
    // One native compositor per MPV process; it follows queue context changes.
    let danmaku = if !mobile {
        let report = root.join(format!("var/pc-danmaku-{}.json", player.id()));
        let overlay_log = fs::File::create(directory.join("pc-danmaku.log"))?;
        match command(std::env::current_exe()?)
            .arg("--pc-danmaku")
            .arg("--pid")
            .arg(player.id().to_string())
            .arg("--ipc").arg(format!("\\\\.\\pipe\\rife-danmaku-{session}"))
            .arg("--report")
            .arg(report)
            .stdout(overlay_log.try_clone()?)
            .stderr(overlay_log)
            .spawn()
        {
            Ok(child) => Some(OwnedChild(child)),
            Err(error) => {
                let mut player = player;
                let _ = player.kill();
                let _ = player.wait();
                return Err(error).context("Unable to start native danmaku compositor");
            }
        }
    } else {
        None
    };
    atomic_json(
        &directory.join("launch.json"),
        &json!({"args":args,"environment":env}),
    )?;
    Ok(Playback {
        session: session.into(),
        player,
        pending_audio,
        audio_reader,
        mobile_audio: None,
        mobile_audio_playing: false,
        mux,
        subtitles,
        danmaku,
        directory,
        local_control,
    })
}

pub fn mobile_audio_pipe(session: &str) -> String {
    format!(r"\\.\pipe\rife-audio-{session}")
}

pub fn mobile_audio_args(media: &Media, start: f64, session: &str) -> Vec<String> {
    let mut args = vec![
        "--no-config".into(),
        "--no-video".into(),
        "--force-window=no".into(),
        "--idle=no".into(),
        "--input-terminal=no".into(),
        "--audio-buffer=0.04".into(),
        "--pause=yes".into(),
        format!("--input-ipc-server={}", mobile_audio_pipe(session)),
        format!("--start={start}"),
    ];
    let format = input_format(&media.video);
    if !format.is_empty() {
        args.push(format!("--demuxer-lavf-format={format}"));
        args.push(
            "--demuxer-lavf-o-append=protocol_whitelist=file,http,https,tcp,tls,crypto".into(),
        );
    }
    if let Some(audio) = &media.audio {
        args.push(format!("--audio-file={audio}"));
    }
    for header in &media.headers {
        args.push(format!("--http-header-fields-append={header}"));
    }
    if let Some(proxy) = &media.http_proxy {
        args.push(format!("--http-proxy={proxy}"));
    }
    args.push(media.video.clone());
    args
}

pub fn start_mobile_audio(
    root: &Path,
    media: &Media,
    session: &str,
    start: f64,
    directory: &Path,
) -> Result<OwnedChild> {
    let native = root.join("runtime/mpv-native");
    let log = fs::File::create(directory.join("server-audio-mpv.log"))?;
    let child = command(native.join("mpv.exe"))
        .args(mobile_audio_args(media, start, session))
        .stdout(log.try_clone()?)
        .stderr(log)
        .spawn()?;
    Ok(OwnedChild(child))
}

fn patch_uosc_queue_ui(root: &Path) -> Result<()> {
    let path = root.join("runtime/mpv-native/portable_config/scripts/uosc/main.lua");
    let Ok(mut source) = fs::read_to_string(&path) else {
        return Ok(());
    };
    if source.contains("rife_queue_show") {
        return Ok(());
    }
    let old = "bind_command('playlist', create_self_updating_menu_opener({";
    if !source.contains(old) {
        bail!("uosc playlist binding does not match the bundled version");
    }
    source = source.replacen(
        old,
        "bind_command('rife-native-playlist', create_self_updating_menu_opener({",
        1,
    );
    let marker = "bind_command('chapters', create_self_updating_menu_opener({";
    let bridge = "bind_command('playlist', function()\n\tif os.getenv('RIFE_LOCAL_CONTROL') then mp.commandv('script-message', 'rife_queue_show') else mp.command('script-binding uosc/rife-native-playlist') end\nend)\n";
    source = source.replacen(marker, &format!("{bridge}{marker}"), 1);
    for (command, message, original) in [
        (
            "next",
            "rife_queue_next",
            "bind_command('next', function() navigate_item(1) end)",
        ),
        (
            "prev",
            "rife_queue_prev",
            "bind_command('prev', function() navigate_item(-1) end)",
        ),
    ] {
        let replacement = format!(
            "bind_command('{command}', function() if os.getenv('RIFE_LOCAL_CONTROL') then mp.commandv('script-message', '{message}') else navigate_item({}) end end)",
            if command == "next" { 1 } else { -1 }
        );
        if !source.contains(original) {
            bail!("uosc {command} binding does not match the bundled version");
        }
        source = source.replacen(original, &replacement, 1);
    }
    let marker = "bind_command('items', function()";
    if !source.contains(marker) {
        bail!("uosc items binding does not match the bundled version");
    }
    source = source.replacen(marker, "bind_command('items', function()\n\tif os.getenv('RIFE_LOCAL_CONTROL') then mp.commandv('script-message', 'rife_queue_show'); return end", 1);
    fs::write(path, source)?;
    Ok(())
}

pub fn reload_local(
    root: &Path,
    item: &Item,
    settings: &Settings,
    media: &Media,
    session: &str,
    start: f64,
    playback: &mut Playback,
) -> Result<()> {
    if playback.mux.is_some()
        || playback.local_control.is_none()
        || playback.player.try_wait()?.is_some()
    {
        bail!("Local MPV session is not reusable");
    }
    let (ow, oh) = dimensions(media.width, media.height, settings.scale_1080p);
    let (w, h) = (ow.div_ceil(64) * 64, oh.div_ceil(64) * 64);
    let model = rife_model(root, &settings.model)?;
    let config = rife_config(root, &settings.model, session)?;
    let length = if settings.skip_outro && item.allows_intro_outro_skip() {
        media
            .duration
            .map(|d| (d - settings.outro - start).max(0.))
            .unwrap_or(0.)
    } else {
        0.
    };
    let directory = root.join("var/mobile-ts").join(session);
    fs::create_dir_all(&directory)?;
    let (numerator, denominator, fxfg, target) = media.factors(settings)?;
    let control = playback.local_control.as_ref().unwrap();
    let revision = read_json(control)
        .and_then(|v| v["revision"].as_u64())
        .unwrap_or(1)
        + 1;
    atomic_json(
        control,
        &json!({"revision":revision,"session":session,"directory":directory,
        "item":item,"media":media,"input":mpv_input(&media.video),"start":start,"length":length,"model_path":model,"config_path":config,
        "fxfg":fxfg,"factor_num":numerator,"factor_den":denominator,"width":w,"height":h,
        "output_width":ow,"output_height":oh,"progress":crate::model::progress_path(root,&item.id),
        "target_fps":target,"root":root}),
    )?;
    playback.subtitles = None;
    playback.session = session.into();
    playback.directory = directory;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires RIFE_SUBTITLE_TEST_ROOT and RIFE_SUBTITLE_TEST_FILE"]
    fn real_subtitle_cache_rejects_corruption_and_publishes_repaired_file() {
        let root = PathBuf::from(std::env::var("RIFE_SUBTITLE_TEST_ROOT").unwrap());
        let fresh = PathBuf::from(std::env::var("RIFE_SUBTITLE_TEST_FILE").unwrap());
        let session = uuid::Uuid::new_v4().simple().to_string();
        let dir = root.join("var/mobile-ts").join(&session);
        fs::create_dir_all(&dir).unwrap();
        let target = dir.join("source-subtitles.mks");
        fs::write(&target, b"nonempty but corrupted matroska").unwrap();
        assert!(!subtitle_valid(&root, &target));
        assert!(subtitle_valid(&root, &fresh));
        let snapshot = json!({"session_id":session});
        crate::danmaku::refresh_tracks(&root, &snapshot).unwrap();
        crate::danmaku::refresh_tracks(&root, &snapshot).unwrap();
        assert!(read_json(&dir.join("tracks.json")).unwrap()["subtitle_url"].is_null());
        fs::copy(&fresh, &target).unwrap();
        crate::danmaku::refresh_tracks(&root, &snapshot).unwrap();
        crate::danmaku::refresh_tracks(&root, &snapshot).unwrap();
        let tracks = read_json(&dir.join("tracks.json")).unwrap();
        assert_eq!(tracks["subtitle_state"], "ready");
        assert!(
            tracks["subtitle_url"]
                .as_str()
                .unwrap()
                .ends_with("source-subtitles.mks")
        );
        println!(
            "SUBTITLE_CACHE_VERIFIED corrupt=rejected repaired=ASS_ready publication=true original_source=unchanged"
        );
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn dash_input_format_uses_url_path_not_query() {
        assert_eq!(
            input_format("https://cdn.test/video.mpd?auth_key=signed"),
            "dash"
        );
        assert_eq!(input_format("https://cdn.test/VIDEO.MPD"), "dash");
        assert_eq!(
            input_format("E:\\portable\\var\\dash-manifests\\signed.mpd"),
            "dash"
        );
        assert_eq!(input_format("https://cdn.test/video.m3u8?file=x.mpd"), "");
        assert_eq!(input_format("https://cdn.test/video.mkv"), "");
    }
    #[test]
    fn startup_and_reload_share_structured_demuxer_options() {
        for source in ["https://cdn.test/video.M3U8?file=.mpd", "C:/media/video.m3u8"] {
            let input = mpv_input(source);
            let reload = serde_json::to_value(&input).unwrap();
            assert_eq!(reload["demuxer_options"]["http_persistent"], "0");
            assert_eq!(reload["demuxer_options"]["allowed_extensions"], "ALL");
            assert_eq!(reload["demuxer_options"]["extension_picky"], "0");
            assert_eq!(input.args().len(), 4);
            assert!(input.args().contains(&"--demuxer-lavf-o-append=http_persistent=0".into()));
        }
        let dash = mpv_input("https://cdn.test/video.mpd?auth=signed");
        assert_eq!(dash.format, "dash");
        assert_eq!(dash.demuxer_options["protocol_whitelist"], "file,http,https,tcp,tls,crypto");
        let plain = mpv_input("https://cdn.test/video.mkv?file=.m3u8");
        assert!(plain.demuxer_options.is_empty());
        assert_eq!(plain.format, "");
    }
    #[test]
    fn compressed_transport_has_no_hls() {
        let m = Media {
            video: "中文.mkv".into(),
            audio: None,
            headers: vec![],
            http_proxy: None,
            width: 1920,
            height: 1080,
            fps: 24.,
            duration: None,
            has_audio: true,
            has_subtitles: false,
            fx_sdr: true,
        };
        let settings = Settings { interpolation: "3x".into(), fxfg: 2, ..Settings::default() };
        assert_eq!(m.factors(&settings).unwrap(), (3, 1, 2, 144.));
        for fxfg in 1..=4 {
            let mut mobile = Settings { output: "mobile".into(), fxfg, ..settings.clone() };
            assert_eq!(m.factors(&mobile).unwrap(), (3, 1, 1, 72.));
            mobile.output = "mpv".into();
            assert_eq!(m.factors(&mobile).unwrap(), (3, 1, fxfg, 72. * f64::from(fxfg)));
        }
        let mut alternate = m.clone();
        alternate.fps = 24000. / 1001.;
        for fmt in ["yuv420p10le", "p010le", "nv12"] {
            alternate.fx_sdr = fx_supported(&json!({"pix_fmt":fmt,"color_space":"bt709"}));
            assert_eq!(alternate.factors(&settings).unwrap().2, 2);
            assert!((alternate.factors(&settings).unwrap().3 - 144000. / 1001.).abs() < 1e-8);
        }
        alternate.fps = 24.;
        alternate.fx_sdr = fx_supported(&json!({"pix_fmt":"yuv420p10le","color_transfer":"smpte2084"}));
        assert_eq!(alternate.factors(&settings).unwrap(), (3, 1, 1, 72.));
        alternate.fx_sdr = true;
        alternate.fps = 60.;
        assert_eq!(alternate.factors(&settings).unwrap(), (1, 1, 1, 60.));
        let a = mux_args(
            &m,
            391.266,
            0.,
            "tcp://127.0.0.1:1",
            Path::new("stream.ts"),
            false,
        );
        assert!(a.windows(2).any(|s| s == ["-c:v", "copy"]));
        assert!(a.contains(&"aac".into()));
        assert!(a.contains(&"mpegts".into()));
        assert!(!a.iter().any(|s| s.contains("hls")));
        assert_eq!(a.iter().filter(|arg| *arg == "-rw_timeout").count(), 2);
        assert_eq!(mobile_video_sink(1234, true), "tcp://127.0.0.1:1234?timeout=45000000");
        assert_eq!(mobile_video_sink(1234, false), "tcp://127.0.0.1:1234?timeout=2000000");
        assert!(a.contains(&"391.266".into()));
        let mut split = a.clone();
        let reader = split_audio_input(&mut split).unwrap();
        assert!(reader.windows(2).any(|s| s == ["-ss", "391.266"]));
        assert!(reader.windows(2).any(|s| s == ["-i", &m.video]));
        assert!(split.windows(2).any(|s| s == ["-i", "pipe:0"]));
        assert!(!split.contains(&m.video));
        assert!(!split.iter().any(|arg| arg == "-ss"));
        let dash = Media {
            video: "https://cdn.test/video.mpd?key=signed".into(),
            ..m.clone()
        };
        let a = mux_args(
            &dash,
            0.,
            0.,
            "tcp://127.0.0.1:1",
            Path::new("stream.ts"),
            false,
        );
        assert!(a.windows(3).any(|s| s == ["dash", "-i", &dash.video]));
        let separate_audio = Media {
            audio: Some("https://cdn.test/audio.m4a".into()),
            ..dash
        };
        let a = mux_args(
            &separate_audio,
            0.,
            0.,
            "tcp://127.0.0.1:1",
            Path::new("stream.ts"),
            false,
        );
        assert!(!a.windows(2).any(|s| s == ["-f", "dash"]));
        let silent = mux_args(
            &separate_audio,
            0.,
            0.,
            "tcp://127.0.0.1:1",
            Path::new("stream.ts"),
            true,
        );
        assert!(silent.contains(&"-an".into()));
        assert!(split_audio_input(&mut silent.clone()).is_err());
        assert!(!silent.contains(&"-c:a".into()));
        assert_eq!(mobile_audio_pipe("abc"), r"\\.\pipe\rife-audio-abc");
        let server_audio = mobile_audio_args(&separate_audio, 42.5, "abc");
        assert!(server_audio.contains(&"--no-video".into()));
        assert!(server_audio.contains(&"--pause=yes".into()));
        assert!(server_audio.contains(&"--audio-buffer=0.04".into()));
        assert!(server_audio.contains(&"--start=42.5".into()));
        assert!(server_audio.contains(&"--audio-file=https://cdn.test/audio.m4a".into()));
        assert!(
            server_audio
                .iter()
                .any(|arg| arg.starts_with("--input-ipc-server="))
        );
    }
    #[test]
    fn scaling_is_even() {
        assert_eq!(dimensions(2880, 2160, true), (1440, 1080));
        assert_eq!(dimensions(2880, 2160, false), (2880, 2160));
    }

    #[test]
    fn uosc_playlist_and_transport_bindings_route_to_rife_queue() {
        let root = std::env::temp_dir().join(format!("rife-uosc-{}", uuid::Uuid::new_v4()));
        let path = root.join("runtime/mpv-native/portable_config/scripts/uosc/main.lua");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "bind_command('playlist', create_self_updating_menu_opener({\n}))\nbind_command('chapters', create_self_updating_menu_opener({\n}))\nbind_command('items', function()\nend)\nbind_command('next', function() navigate_item(1) end)\nbind_command('prev', function() navigate_item(-1) end)\n").unwrap();
        patch_uosc_queue_ui(&root).unwrap();
        let changed = fs::read_to_string(&path).unwrap();
        assert!(changed.contains("rife_queue_show"));
        assert!(changed.contains("rife_queue_next"));
        assert!(changed.contains("rife_queue_prev"));
        patch_uosc_queue_ui(&root).unwrap();
        assert_eq!(changed, fs::read_to_string(&path).unwrap());
        fs::remove_dir_all(root).unwrap();
    }
}
