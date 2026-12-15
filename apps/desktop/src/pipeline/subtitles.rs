use super::{Media, OwnedChild, command, input_format, subtitle_valid};
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Stdio,
};

#[cfg(test)]
#[test]
#[ignore = "requires RIFE_SUBTITLE_TEST_ROOT and a throttled seekable RIFE_SUBTITLE_TEST_URL with cues at 244s and 600s"]
fn progressive_subtitles_survive_seek() {
    use crate::{danmaku::refresh_tracks, model::read_json, pipeline::probe};
    use std::time::{Duration, Instant};
    let root = PathBuf::from(std::env::var("RIFE_SUBTITLE_TEST_ROOT").unwrap());
    let url = std::env::var("RIFE_SUBTITLE_TEST_URL").unwrap();
    let media = probe(&root, url, None, vec![], None).unwrap();
    let session = || uuid::Uuid::new_v4().simple().to_string();
    let cache = root
        .join("var/mobile-subtitles")
        .join(format!("{}.mks", session()));
    let mut pending = None;
    let mut pid = None;
    let timer = Instant::now();
    for start in [244., 600.] {
        let id = session();
        let dir = root.join("var/mobile-ts").join(&id);
        fs::create_dir_all(&dir).unwrap();
        let mut job =
            SubtitleJob::begin(&root, &dir, &media, start, cache.clone(), pending).unwrap();
        let current = job.full.as_ref().unwrap().child.id();
        assert_eq!(*pid.get_or_insert(current), current);
        let mut revision = 0;
        for name in ["preview.mks", "extended.mks", "source-subtitles.mks"] {
            while !dir.join(name).exists() {
                assert!(timer.elapsed().as_secs() < 90, "timeout waiting for {name}");
                std::thread::sleep(Duration::from_millis(100));
                job.poll(&root, &dir);
            }
            refresh_tracks(&root, &serde_json::json!({"session_id":id})).unwrap();
            let tracks = read_json(&dir.join("tracks.json")).unwrap();
            assert_eq!(tracks["subtitle_url"], format!("/mobile-ts/{id}/{name}"));
            let next = tracks["revision"].as_u64().unwrap();
            assert!(next > revision);
            revision = next;
            println!("{start}s {name} {:?}", timer.elapsed());
            if start == 244. {
                break;
            }
        }
        pending = Some(job);
        if start == 600. {
            assert!(
                SubtitleJob::begin(&root, &dir, &media, 0., cache.clone(), pending.take())
                    .is_none()
            );
        }
        fs::remove_dir_all(dir).unwrap();
    }
    fs::remove_file(cache).unwrap();
}

// Only the complete scan can survive a seek. Windows belong to one session.
pub struct SubtitleJob {
    cache: PathBuf,
    full: Option<Extraction>,
    window: Option<Extraction>,
    media: Media,
    start: f64,
    extended: bool,
    retries: u8,
}

struct Extraction {
    child: OwnedChild,
    temp: PathBuf,
}

impl Drop for Extraction {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_file(&self.temp);
    }
}

impl Extraction {
    fn launch(
        root: &Path,
        dir: &Path,
        media: &Media,
        window: Option<(f64, f64)>,
    ) -> io::Result<Self> {
        let mut cmd = command(root.join("runtime/mpv-native/ffmpeg.exe"));
        cmd.args([
            "-v",
            "error",
            "-nostdin",
            "-y",
            "-xerror",
            "-copyts",
            "-rw_timeout",
            "15000000",
        ]);
        if !media.headers.is_empty() {
            cmd.args(["-headers", &(media.headers.join("\r\n") + "\r\n")]);
        }
        if let Some(proxy) = &media.http_proxy {
            cmd.args(["-http_proxy", proxy]);
        }
        let format = input_format(&media.video);
        if !format.is_empty() {
            cmd.args([
                "-protocol_whitelist",
                "file,http,https,tcp,tls,crypto",
                "-f",
                format,
            ]);
        }
        // Include cues that span the seek point. With -copyts the output cutoff
        // is an absolute source timestamp, including on a resumed episode.
        if let Some((start, _)) = window
            && start > 12.0
        {
            cmd.arg("-ss").arg(format!("{:.3}", start - 12.0));
        }
        cmd.args(["-i", &media.video]);
        if let Some((start, length)) = window {
            cmd.arg("-to").arg(format!("{:.3}", start + length));
        }
        let (temp, log) = if window.is_some() {
            (dir.join("preview.tmp.mks"), dir.join("preview.log"))
        } else {
            let cache = root.join("var/mobile-subtitles");
            fs::create_dir_all(&cache)?;
            (
                cache.join(format!("{}.tmp.mks", uuid::Uuid::new_v4())),
                dir.join("subtitles.log"),
            )
        };
        let child = cmd
            .args([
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
            .arg(&temp)
            .stdout(Stdio::null())
            .stderr(fs::File::create(log)?)
            .spawn()?;
        Ok(Self {
            child: OwnedChild(child),
            temp,
        })
    }

    fn finish(slot: &mut Option<Self>, root: &Path, target: &Path) -> Option<bool> {
        let status = slot.as_mut()?.child.try_wait().ok()??;
        let job = slot.take()?;
        Some(
            status.success()
                && job.temp.metadata().is_ok_and(|m| m.len() < 134217728)
                && subtitle_valid(root, &job.temp)
                && fs::rename(&job.temp, target).is_ok(),
        )
    }
}

impl SubtitleJob {
    pub fn begin(
        root: &Path,
        dir: &Path,
        media: &Media,
        start: f64,
        cache: PathBuf,
        pending: Option<Self>,
    ) -> Option<Self> {
        let full = pending
            .filter(|job| job.cache == cache)
            .and_then(|job| job.full);
        if full.is_none() && subtitle_valid(root, &cache) && Self::publish(&cache, dir).is_ok() {
            return None;
        }
        let window = Extraction::launch(root, dir, media, Some((start, 40.0))).ok();
        let full = full.or_else(|| Extraction::launch(root, dir, media, None).ok());
        Some(Self {
            cache,
            full,
            window,
            media: media.clone(),
            start,
            extended: false,
            retries: 1,
        })
    }

    fn publish(cache: &Path, dir: &Path) -> io::Result<()> {
        let temp = dir.join("complete.tmp.mks");
        fs::copy(cache, &temp)?;
        fs::rename(temp, dir.join("source-subtitles.mks"))
    }

    pub fn poll(&mut self, root: &Path, dir: &Path) {
        match Extraction::finish(&mut self.full, root, &self.cache) {
            Some(true) if Self::publish(&self.cache, dir).is_ok() => {
                self.window = None;
                return;
            }
            Some(_) if self.retries > 0 => {
                self.retries -= 1;
                self.full = Extraction::launch(root, dir, &self.media, None).ok();
            }
            _ => {}
        }
        let name = if self.extended {
            "extended.mks"
        } else {
            "preview.mks"
        };
        if Extraction::finish(&mut self.window, root, &dir.join(name)).is_some()
            && !self.extended
            && self.media.duration.is_none_or(|d| d > self.start + 40.0)
        {
            self.extended = true;
            self.window =
                Extraction::launch(root, dir, &self.media, Some((self.start, 240.0))).ok();
        }
    }
}
