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
            SubtitleJob::begin(&root, &dir, &media, start, cache.clone(), pending, &media).unwrap();

        let mut revision = 0;
        for name in ["preview.mks", "source-subtitles.mks"] {
            while !dir.join(name).exists() {
                assert!(timer.elapsed().as_secs() < 90, "timeout waiting for {name}");
                std::thread::sleep(Duration::from_millis(100));
                job.poll(&root, &dir);
            }
            if name == "preview.mks" {
                let current = job.full.as_ref().unwrap().child.id();
                assert_eq!(*pid.get_or_insert(current), current);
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
                SubtitleJob::begin(
                    &root,
                    &dir,
                    &media,
                    0.,
                    cache.clone(),
                    pending.take(),
                    &media
                )
                .is_none()
            );
        }
        fs::remove_dir_all(dir).unwrap();
    }
    fs::remove_file(cache).unwrap();
}

use std::time::Instant;

pub fn rolling_name(name: &str) -> bool {
    name.strip_prefix("ahead-")
        .and_then(|s| s.strip_suffix(".mks"))
        .is_some_and(|n| n.len() == 8 && n.bytes().all(|c| c.is_ascii_digit()))
}

// Preserve the previous files for in-flight HTTP ranges. Publish the pointer last.
fn publish_ahead(dir: &Path, temp: &Path, index: usize) -> anyhow::Result<()> {
    let name = format!("ahead-{index:08}.mks");
    fs::rename(temp, dir.join(&name))?;
    crate::model::atomic_json(&dir.join("ahead.json"), &name)
}

fn coverage(root: &Path, file: &Path) -> Option<f64> {
    let out = command(root.join("runtime/mpv-native/ffprobe.exe"))
        .args([
            "-v",
            "error",
            "-select_streams",
            "s",
            "-show_entries",
            "packet=pts_time,duration_time",
            "-of",
            "csv=p=0",
        ])
        .arg(file)
        .output()
        .ok()?;
    if !out.status.success() || !out.stderr.is_empty() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let (pts, duration) = line.split_once(',')?;
            let end =
                pts.parse::<f64>().ok()? + duration.parse::<f64>().unwrap_or(0.0).clamp(0.0, 6.0);
            end.is_finite().then_some(end)
        })
        .reduce(f64::max)
}

fn should_extend(until: f64, next: f64, clock: f64) -> bool {
    // Never wait for a whole window. Shorten the interval when running low.
    let step = ((until - clock) * 0.5).clamp(1.0, 60.0);
    next > until && (next >= until + step || until < clock + 8.0)
}

#[test]
fn rolling_subtitles_bridge_both_old_limits() {
    assert!(!should_extend(200., 198., 188.));
    assert!(should_extend(200., 204., 194.));
    assert!(should_extend(397., 399., 395.));
    assert!(!should_extend(397., 399., 210.));
    assert!(rolling_name("ahead-00000007.mks"));
    assert!(!rolling_name("ahead-../x.mks"));
    assert!(!rolling_name("ahead-00000007.tmp.mks"));
}

// One short, session-owned prefetch. Never publish partial data as a full cache.
pub struct NextCues {
    pub source: String,
    pub start: f64,
    file: PathBuf,
    child: Option<OwnedChild>,
    launched: Instant,
    until: Option<f64>,
}
impl Drop for NextCues {
    fn drop(&mut self) {
        self.child = None;
        let _ = fs::remove_file(&self.file);
    }
}
impl NextCues {
    pub fn launch(root: &Path, source: &str, start: f64) -> Self {
        let file = root
            .join("var")
            .join(format!("next-{}.mks", uuid::Uuid::new_v4()));
        let cached = super::subtitle_cache_path(root, source, &[]).is_ok_and(|p| p.is_file());
        let child = (!cached)
            .then(|| {
                command(root.join("runtime/mpv-native/ffmpeg.exe"))
                    .args([
                        "-nostdin",
                        "-v",
                        "error",
                        "-xerror",
                        "-copyts",
                        "-rw_timeout",
                        "8000000",
                        "-ss",
                    ])
                    .arg(format!("{:.3}", (start - 2.0).max(0.0)))
                    .args([
                        "-t", "32", "-i", source, "-map", "0:s", "-c", "copy", "-fs", "4194304",
                        "-f", "matroska",
                    ])
                    .arg(&file)
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .ok()
                    .map(OwnedChild)
            })
            .flatten();
        Self {
            source: source.to_owned(),
            start,
            file,
            child,
            launched: Instant::now(),
            until: None,
        }
    }
    pub fn poll(&mut self, root: &Path, blocked: bool) {
        let Some(child) = self.child.as_mut() else {
            return;
        };
        if let Ok(Some(status)) = child.try_wait() {
            if status.success() && self.file.metadata().is_ok_and(|m| m.len() < 4194304) {
                self.until = coverage(root, &self.file).filter(|&end| end > self.start);
            }
            self.child = None;
        } else if blocked || self.launched.elapsed().as_secs() >= 30 {
            self.child = None;
        }
    }
    pub fn seed(mut self, root: &Path, job: &mut SubtitleJob, dir: &Path) {
        self.poll(root, true);
        if self.source != job.source.video
            || self.start != job.start
            || !job.source.headers.is_empty()
            || job.source.http_proxy.is_some()
        {
            return;
        }
        if let Some(end) = self.until
            && fs::rename(&self.file, dir.join(super::CUE_FILES[0])).is_ok()
        {
            job.snapshot_index = 1;
            job.snapshot_until = end;
        }
    }
}

// Only the complete scan can survive a seek. Windows belong to one session.
pub struct SubtitleJob {
    cache: PathBuf,
    full: Option<Extraction>,
    window: Option<Extraction>,
    window_retries: u8,
    media: Media,
    source: Media,
    start: f64,
    cache_started: bool,
    snapshot_bytes: u64,
    snapshot_until: f64,
    snapshot_index: usize,
    clock: Instant,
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
    fn launch(root: &Path, dir: &Path, media: &Media, window: Option<f64>) -> io::Result<Self> {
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
        // One seek, then copy every subtitle track continuously to EOF.
        if let Some(start) = window {
            let from = (start - 2.0).max(0.0);
            if from > 0.0 {
                cmd.arg("-ss").arg(format!("{from:.3}"));
            }
        }
        cmd.args(["-i", &media.video, "-map", "0:s"]);
        // Font attachments can dwarf a preview. Keep them in the complete cache only.
        if window.is_none() {
            cmd.args(["-map", "0:t?"]);
        }
        let (temp, log) = if window.is_some() {
            // Flush complete Matroska clusters so early cues can be served before EOF.
            cmd.args([
                "-live",
                "1",
                "-max_interleave_delta",
                "100000",
                "-cluster_size_limit",
                "1",
                "-cluster_time_limit",
                "1",
                "-flush_packets",
                "1",
            ]);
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
        source: &Media,
    ) -> Option<Self> {
        let full = pending
            .filter(|job| job.cache == cache)
            .and_then(|job| job.full);
        if full.is_none() && subtitle_valid(root, &cache) && Self::publish(&cache, dir).is_ok() {
            return None;
        }
        let window = Extraction::launch(root, dir, media, Some(start)).ok();
        // Keep the playback scan uninterrupted while the font-inclusive cache warms.
        Some(Self {
            cache,
            full,
            window,
            window_retries: 1,
            media: media.clone(),
            source: source.clone(),
            start,
            cache_started: false,
            snapshot_bytes: 0,
            snapshot_until: start,
            snapshot_index: 0,
            clock: Instant::now(),
            retries: 1,
        })
    }

    fn publish(cache: &Path, dir: &Path) -> io::Result<()> {
        let temp = dir.join("complete.tmp.mks");
        fs::copy(cache, &temp)?;
        fs::rename(temp, dir.join("source-subtitles.mks"))
    }

    // Publish immutable files: libmpv can still be range-reading the previous URL.
    fn publish_cues(&mut self, root: &Path, dir: &Path) {
        let Some(job) = &self.window else { return };
        let Some(n) = job.temp.metadata().ok().map(|m| m.len()) else {
            return;
        };
        if n <= self.snapshot_bytes || n > 4 * 1024 * 1024 {
            return;
        }
        let temp = dir.join("cues.tmp.mks");
        if fs::copy(&job.temp, &temp).is_err() {
            return;
        }
        self.snapshot_bytes = n;
        let Some(until) = coverage(root, &temp) else {
            return;
        };
        let clock = self.start + self.clock.elapsed().as_secs_f64();
        if !should_extend(self.snapshot_until, until, clock) {
            return;
        }
        let published = if self.snapshot_index < super::CUE_FILES.len()
            && self.snapshot_until < self.start + 30.0
        {
            fs::rename(&temp, dir.join(super::CUE_FILES[self.snapshot_index])).is_ok()
        } else if !dir.join("preview.mks").exists() {
            fs::rename(&temp, dir.join("preview.mks")).is_ok()
        } else {
            publish_ahead(dir, &temp, self.snapshot_index).is_ok()
        };
        if published {
            self.snapshot_index += 1;
            self.snapshot_until = until;
        }
    }

    pub fn poll(&mut self, root: &Path, dir: &Path) {
        match Extraction::finish(&mut self.full, root, &self.cache) {
            Some(true) if Self::publish(&self.cache, dir).is_ok() => {
                self.window = None;
                self.cache_started = true;
                let _ = fs::remove_file(dir.join("cues.tmp.mks"));
                return;
            }
            Some(_) if self.retries > 0 => {
                self.retries -= 1;
                self.full = Extraction::launch(root, dir, &self.source, None).ok();
            }
            _ => {}
        }
        let result = Extraction::finish(&mut self.window, root, &dir.join("extended.mks"));
        if result == Some(false) && self.window_retries > 0 {
            self.window_retries -= 1;
            self.snapshot_bytes = 0;
            self.window = Extraction::launch(root, dir, &self.media, Some(self.start)).ok();
        }
        self.publish_cues(root, dir);
        if !self.cache_started
            && (self.window.is_none()
                || self.snapshot_until >= self.start + 30.0
                || self.clock.elapsed().as_secs() >= 12)
        {
            self.cache_started = true;
            if self.full.is_none() {
                self.full = Extraction::launch(root, dir, &self.source, None).ok();
            }
        }
    }
}
