use crate::model::{Item, Settings, atomic_json, factor, read_json};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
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
    for name in [
        "mpv.exe",
        "ffmpeg.exe",
        "ffprobe.exe",
        "distildrba_cuda.dll",
        "trtexec.exe",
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
        || !String::from_utf8_lossy(&out.stdout).contains("distildrba-cuda")
            && !String::from_utf8_lossy(&out.stderr).contains("distildrba-cuda")
    {
        bail!("MPV does not expose distildrba-cuda");
    }
    println!("OK native CUDA filter; Rust controller does not invoke Python");
    Ok(())
}

#[derive(Clone, Debug)]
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
}
fn rate(s: &str) -> f64 {
    let mut p = s.split('/');
    let n = p.next().and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.);
    n / p.next().and_then(|s| s.parse::<f64>().ok()).unwrap_or(1.)
}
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
            factor(fps, 130)?;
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
pub fn engine(root: &Path, w: u32, h: u32) -> Result<PathBuf> {
    let dir = root.join(".engines/native");
    fs::create_dir_all(&dir)?;
    let gpu = command("nvidia-smi.exe")
        .args([
            "--id=0",
            "--query-gpu=uuid,driver_version",
            "--format=csv,noheader",
        ])
        .output()?;
    if !gpu.status.success() {
        bail!("nvidia-smi failed");
    }
    let identity = String::from_utf8(gpu.stdout)?.trim().to_string();
    let trtexec = root.join("runtime/mpv-native/trtexec.exe");
    let trt_hash = hash(&trtexec)?;
    let manifests: Vec<_> = fs::read_dir(&dir)?
        .filter_map(|p| p.ok().map(|p| p.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .collect();
    let mut onnx_digest = None;
    for path in manifests {
        let Some(m) = read_json(&path) else { continue };
        let c = &m["configuration"];
        if c["abi"] != 2
            || c["width"] != w
            || c["height"] != h
            || c["model"] != "distildrba-v2-lite"
        {
            continue;
        }
        onnx_digest = c["onnx"].as_str().map(String::from);
        let file = path.with_extension("engine");
        if c["gpu"] == identity
            && c["trtexec"] == trt_hash
            && file.is_file()
            && m["sha256"].as_str() == Some(hash(&file)?.as_str())
        {
            return Ok(file);
        }
    }
    // ONNX is a model asset, never exported by a Python subprocess at runtime.
    let named = dir.join(format!("distildrba-{w}x{h}.onnx"));
    let onnx = if named.is_file() {
        named
    } else {
        let expected = onnx_digest.context(format!(
            "Missing ONNX asset for {w}x{h}; install distildrba-{w}x{h}.onnx in .engines/native"
        ))?;
        fs::read_dir(&dir)?
            .filter_map(|p| p.ok().map(|p| p.path()))
            .find(|p| {
                p.extension().is_some_and(|e| e == "onnx")
                    && hash(p).ok().as_ref() == Some(&expected)
            })
            .context("Cached ONNX digest not found")?
    };
    let config = json!({"abi":2,"model":"distildrba-v2-lite","width":w,"height":h,"gpu":identity,"onnx":hash(&onnx)?,"trtexec":trt_hash,"precision":"fp16-fp32-io","workspace":0});
    let key = format!("{:x}", Sha256::digest(serde_json::to_vec(&config)?));
    let target = dir.join(format!("distildrba-v2-lite-{}.engine", &key[..32]));
    let tmp = target.with_extension("tmp.engine");
    let out = command(&trtexec)
        .args([
            format!("--onnx={}", onnx.display()),
            format!("--saveEngine={}", tmp.display()),
            "--device=0".into(),
            "--fp16".into(),
            "--noTF32".into(),
            "--skipInference".into(),
        ])
        .output()?;
    fs::write(
        root.join("var/tensorrt-build.log"),
        [out.stdout, out.stderr].concat(),
    )?;
    if !out.status.success() || !tmp.is_file() {
        bail!("TensorRT engine build failed; see var/tensorrt-build.log");
    }
    fs::rename(tmp, &target)?;
    atomic_json(
        &target.with_extension("json"),
        &json!({"configuration":config,"sha256":hash(&target)?}),
    )?;
    Ok(target)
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
pub struct Playback {
    pub session: String,
    pub player: OwnedChild,
    pub mux: Option<OwnedChild>,
    pub workers: Vec<OwnedChild>,
    pub directory: PathBuf,
}
impl Playback {
    pub fn stop(&mut self) {
        let _ = self.player.kill();
        let _ = self.player.wait();
        if let Some(m) = &mut self.mux {
            let _ = m.kill();
            let _ = m.wait();
        }
        for w in &mut self.workers {
            let _ = w.kill();
            let _ = w.wait();
        }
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

pub fn mux_args(media: &Media, start: f64, length: f64, input: &str, target: &Path) -> Vec<String> {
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
    let audio = media.audio.is_some() || media.has_audio;
    if audio {
        if start > 0. {
            a.extend(["-ss".into(), start.to_string()]);
        }
        if !media.headers.is_empty() {
            a.extend(["-headers".into(), media.headers.join("\r\n") + "\r\n"]);
        }
        if let Some(proxy) = &media.http_proxy {
            a.extend(["-http_proxy".into(), proxy.clone()]);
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
) -> Result<Playback> {
    let (ow, oh) = dimensions(media.width, media.height, settings.scale_1080p);
    let (w, h) = (ow.div_ceil(64) * 64, oh.div_ceil(64) * 64);
    let engine = engine(root, w, h)?;
    let mobile = settings.output == "mobile";
    let native = root.join("runtime/mpv-native");
    let target = if mobile {
        settings.mobile_target_fps
    } else {
        settings.local_target_fps
    };
    let length = if settings.skip_outro {
        media
            .duration
            .map(|d| (d - settings.outro - start).max(0.))
            .unwrap_or(0.)
    } else {
        0.
    };
    let directory = root.join("var/mobile-ts").join(session);
    fs::create_dir_all(&directory)?;
    let mut env = BTreeMap::<String, String>::new();
    for (k, v) in [
        ("DISTILDRBA_NATIVE_DLL", native.join("distildrba_cuda.dll")),
        ("DISTILDRBA_NATIVE_ENGINE", engine),
        (
            "DISTILDRBA_NATIVE_STATUS",
            root.join(format!("var/mpv-{session}.json")),
        ),
        ("DISTILDRBA_THUMBFAST_MPV", native.join("mpv.exe")),
        (
            "DISTILDRBA_PROGRESS",
            crate::model::progress_path(root, &item.id),
        ),
    ] {
        env.insert(k.into(), v.to_string_lossy().into());
    }
    for (k, v) in [
        ("DISTILDRBA_NATIVE_WIDTH", w.to_string()),
        ("DISTILDRBA_NATIVE_HEIGHT", h.to_string()),
        ("DISTILDRBA_OUTPUT_WIDTH", ow.to_string()),
        ("DISTILDRBA_OUTPUT_HEIGHT", oh.to_string()),
        ("RIFE_FACTOR", factor(media.fps, target)?.to_string()),
        ("RIFE_SCENE_MODE", "1".into()),
        ("RIFE_GPU", "0".into()),
        ("DISTILDRBA_NATIVE_SESSION", session.into()),
        (
            "DISTILDRBA_PROGRESS_METADATA",
            json!({"title":item.title,"official_url":item.source}).to_string(),
        ),
    ] {
        env.insert(k.into(), v);
    }
    fs::create_dir_all(root.join("var/playback-progress"))?;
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
        "--keep-open=no".into(),
        "--ytdl=no".into(),
        "--vo=gpu-next".into(),
        "--gpu-api=vulkan".into(),
        "--hwdec=nvdec".into(),
        "--deinterlace=no".into(),
        "--hwdec-software-fallback=no".into(),
        "--hwdec-extra-frames=16".into(),
        "--vf=distildrba-cuda".into(),
        "--cuda-decode-device=0".into(),
        format!("--start={start}"),
        format!("--force-media-title={}", item.title),
    ];
    if length > 0. {
        args.push(format!("--length={length}"));
    }
    if media
        .video
        .split('?')
        .next()
        .unwrap_or("")
        .ends_with(".m3u8")
    {
        args.extend(
            [
                "--demuxer-lavf-o-append=http_persistent=0",
                "--demuxer-lavf-o-append=allowed_extensions=ALL",
                "--demuxer-lavf-o-append=extension_picky=0",
            ]
            .map(String::from),
        );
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
        root.join("native/mpv/status.lua").display()
    ));
    let mut mux = None;
    let mut workers = Vec::new();
    if mobile {
        args.retain(|s| !s.starts_with("--config-dir=") && !s.starts_with("--vo="));
        args.extend(
            [
                "--no-config",
                "--load-scripts=no",
                "--vo=null",
                "--audio=no",
                "--sid=no",
                "--force-window=no",
                "--idle=no",
            ]
            .map(String::from),
        );
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let port = listener.local_addr()?.port();
        drop(listener);
        let input = format!("tcp://127.0.0.1:{port}?listen=1&listen_timeout=15000");
        let log = fs::File::create(directory.join("ffmpeg.log"))?;
        let mut child = command(native.join("ffmpeg.exe"))
            .args(mux_args(
                media,
                start,
                length,
                &input,
                &directory.join("stream.ts"),
            ))
            .stdout(log.try_clone()?)
            .stderr(log)
            .spawn()?;
        thread::sleep(Duration::from_millis(400));
        if child.try_wait()?.is_some() {
            bail!("Mobile muxer exited before native player startup");
        }
        mux = Some(OwnedChild(child));
        for (k, v) in [
            ("DISTILDRBA_FRAME_SINK", "nvenc_ts".into()),
            (
                "DISTILDRBA_MOBILE_OUTPUT",
                format!("tcp://127.0.0.1:{port}?timeout=2000000"),
            ),
            (
                "DISTILDRBA_MOBILE_TARGET_FPS",
                settings.mobile_target_fps.to_string(),
            ),
            ("DISTILDRBA_MOBILE_START", start.to_string()),
            (
                "DISTILDRBA_MOBILE_END",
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
            &json!({"session_id":session,"revision":1,"state":"loading","source_start":start,"duration":media.duration,"timestamp_base":1.4,"subtitle_url":null,"danmaku_url":null,"danmaku_delay":0.0}),
        )?;
        if media.has_subtitles {
            let cached = root.join("var/mobile-subtitles").join(format!(
                "{:x}.mks",
                Sha256::digest(serde_json::to_vec(&json!([media.video, media.headers]))?)
            ));
            fs::create_dir_all(cached.parent().unwrap())?;
            let target = directory.join("source-subtitles.mks");
            if cached.is_file() {
                fs::copy(&cached, &target)?;
            } else {
                let log = fs::File::create(directory.join("subtitles.log"))?;
                let mut c = command(native.join("ffmpeg.exe"));
                c.args([
                    "-v",
                    "error",
                    "-nostdin",
                    "-y",
                    "-copyts",
                    "-rw_timeout",
                    "15000000",
                ]);
                if !media.headers.is_empty() {
                    c.args(["-headers", &(media.headers.join("\r\n") + "\r\n")]);
                }
                let temporary = directory.join("source-subtitles.tmp.mks");
                atomic_json(
                    &directory.join("subtitle-job.json"),
                    &json!({"cache":cached,"temporary":temporary,"target":target}),
                )?;
                workers.push(OwnedChild(
                    c.args([
                        "-i",
                        &media.video,
                        "-map",
                        "0:s",
                        "-map",
                        "0:t?",
                        "-c",
                        "copy",
                        "-vn",
                        "-an",
                        "-fs",
                        "134217728",
                        "-f",
                        "matroska",
                    ])
                    .arg(&temporary)
                    .stdout(Stdio::null())
                    .stderr(log)
                    .spawn()?,
                ));
            }
        }
    } else {
        for script in ["danmaku.lua", "thumbfast/thumbfast.lua"] {
            args.push(format!(
                "--script={}",
                root.join("native/mpv").join(script).display()
            ));
        }
        args.extend(
            [
                "--script-opts-append=thumbfast-network=yes",
                "--script-opts-append=thumbfast-max_width=320",
                "--script-opts-append=thumbfast-max_height=180",
                "--script-opts-append=thumbfast-direct_io=yes",
            ]
            .map(String::from),
        );
        env.insert(
            "DISTILDRBA_DANMAKU".into(),
            directory
                .join("danmaku-control.json")
                .to_string_lossy()
                .into(),
        );
    }
    args.extend(["--".into(), media.video.clone()]);
    let log = fs::File::create(directory.join("mpv.log"))?;
    let player = match command(native.join("mpv.exe"))
        .args(&args)
        .envs(&env)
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
            for p in &mut workers {
                let _ = p.kill();
            }
            return Err(err.into());
        }
    };
    atomic_json(
        &directory.join("launch.json"),
        &json!({"args":args,"environment":env}),
    )?;
    Ok(Playback {
        session: session.into(),
        player,
        mux,
        workers,
        directory,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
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
        };
        let a = mux_args(&m, 391.266, 0., "tcp://127.0.0.1:1", Path::new("stream.ts"));
        assert!(a.windows(2).any(|s| s == ["-c:v", "copy"]));
        assert!(a.contains(&"aac".into()));
        assert!(a.contains(&"mpegts".into()));
        assert!(!a.iter().any(|s| s.contains("hls")));
        assert!(a.contains(&"391.266".into()));
    }
    #[test]
    fn scaling_is_even() {
        assert_eq!(dimensions(2880, 2160, true), (1440, 1080));
        assert_eq!(dimensions(2880, 2160, false), (2880, 2160));
    }
}
