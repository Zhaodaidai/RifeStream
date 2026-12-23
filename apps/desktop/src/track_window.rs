//! Session-owned byte windows for Bilibili DASH and remote Matroska.
use crate::pipeline::Media;
use anyhow::{Context, Result, ensure};
use axum::{
    Router,
    body::Body,
    http::{HeaderMap, StatusCode, header},
    response::Response,
    routing::get,
};
use bytes::Bytes;
use reqwest::Client;
use std::{net::TcpListener, sync::Arc, time::Duration};
use tokio::sync::oneshot;

const HEAD: u64 = 128 * 1024;
const VIDEO: u64 = 20 * 1024 * 1024;
const AUDIO: u64 = 256 * 1024;

// Top-level ISO BMFF sidx: byte offsets are relative to the end of the box.
// Seek to the preceding random access point, independently for each track.
fn segment(data: &[u8], seconds: f64) -> Option<u64> {
    let mut boxes = data;
    loop {
        let size = u32::from_be_bytes(boxes.get(..4)?.try_into().ok()?) as usize;
        let kind = boxes.get(4..8)?;
        let body = boxes.get(8..size)?;
        boxes = boxes.get(size..)?;
        if kind != b"sidx" {
            continue;
        }
        let mut b = body;
        fn take<const N: usize>(b: &mut &[u8]) -> Option<[u8; N]> {
            let (v, tail) = b.split_at_checked(N)?;
            *b = tail;
            v.try_into().ok()
        }
        let version = take::<4>(&mut b)?[0];
        take::<4>(&mut b)?;
        let scale = u32::from_be_bytes(take(&mut b)?);
        if scale == 0 || !seconds.is_finite() || seconds < 0. {
            return None;
        }
        let target = (seconds * scale as f64).floor() as u64;
        let mut number = || match version {
            0 => Some(u32::from_be_bytes(take(&mut b)?) as u64),
            1 => Some(u64::from_be_bytes(take(&mut b)?)),
            _ => None,
        };
        let mut pts = number()?;
        let mut pos = number()?.checked_add((data.len() - boxes.len()) as u64)?;
        take::<2>(&mut b)?;
        let count = u16::from_be_bytes(take(&mut b)?);
        let mut sync = None;
        for _ in 0..count {
            let len = u32::from_be_bytes(take(&mut b)?);
            let duration = u32::from_be_bytes(take(&mut b)?);
            let sap = u32::from_be_bytes(take(&mut b)?);
            if len == 0 || len >> 31 != 0 || duration == 0 {
                return None;
            }
            if sap >> 31 != 0 {
                sync = Some(pos);
            }
            pts = pts.checked_add(duration as u64)?;
            if target < pts {
                return sync;
            }
            pos = pos.checked_add(len as u64)?;
        }
        return None;
    }
}

struct Track {
    url: String,
    size: u64,
    head: Bytes,
    offset: u64,
    data: Bytes,
}

async fn fetch(
    c: &Client,
    url: &str,
    start: u64,
    end: u64,
    expected: Option<&Track>,
) -> Result<(reqwest::Response, u64)> {
    let req = c
        .get(url)
        .header(header::RANGE, format!("bytes={start}-{}", end - 1));
    let r = req.send().await?;
    ensure!(
        r.status() == StatusCode::PARTIAL_CONTENT,
        "range unavailable"
    );
    let range = r
        .headers()
        .get(header::CONTENT_RANGE)
        .context("no range")?
        .to_str()?;
    let total = range
        .rsplit_once('/')
        .context("range size")?
        .1
        .parse::<u64>()?;
    let stop = end.min(total);
    ensure!(
        start < stop
            && range == format!("bytes {start}-{}/{total}", stop - 1)
            && r.content_length() == Some(stop - start),
        "inconsistent range"
    );
    if let Some(t) = expected {
        ensure!(total == t.size, "track changed");
    }
    Ok((r, total))
}

impl Track {
    async fn warm(c: &Client, url: &str, seconds: f64, budget: u64) -> Result<Self> {
        let (r, size) = fetch(c, url, 0, HEAD, None).await?;
        let head = r.bytes().await?;
        let offset = segment(&head, seconds)
            .context("no direct segment index")?
            .max(head.len() as u64);
        ensure!(offset < size, "bad offset");
        let mut t = Self {
            url: url.into(),
            size,
            head,
            offset,
            data: Bytes::new(),
        };
        let end = offset.saturating_add(budget).min(size);
        let (r, _) = fetch(c, url, offset, end, Some(&t)).await?;
        t.data = r.bytes().await?;
        // Different CDN shards may give ranges of one signed URL different
        // ETags. Check exact ranges/size and that sidx points to a fragment.
        if offset > t.head.len() as u64 {
            ensure!(
                matches!(t.data.get(4..8), Some(b"moof" | b"styp")),
                "fragment mismatch"
            );
        }
        Ok(t)
    }

    // Return a cached slice, or the end of the gap before the next cached byte.
    fn piece(&self, pos: u64, end: u64) -> Result<Bytes, u64> {
        for (base, bytes) in [(0, &self.head), (self.offset, &self.data)] {
            if pos < base {
                return Err(base.min(end));
            }
            let limit = base + bytes.len() as u64;
            if pos < limit {
                return Ok(bytes.slice((pos - base) as usize..(limit.min(end) - base) as usize));
            }
        }
        Err(end)
    }
}

fn bounds(range: &str, size: u64) -> Option<(u64, u64)> {
    let (a, b) = range.strip_prefix("bytes=")?.split_once('-')?;
    let start = a.parse::<u64>().ok()?;
    let end = if b.is_empty() {
        size
    } else {
        b.parse::<u64>().ok()?.saturating_add(1).min(size)
    };
    (start < end).then_some((start, end))
}

// Aligned blocks share one in-flight read between MPV, audio and subtitles.
// Cancellation leaves the cell empty so another reader can take over.
const BLOCK: u64 = 512 * 1024;
const BLOCKS: usize = 96;
type Slot = Arc<tokio::sync::OnceCell<Bytes>>;
#[derive(Default)]
struct SharedBlocks(std::sync::Mutex<std::collections::VecDeque<(u64, Slot)>>);
impl SharedBlocks {
    fn slot(&self, base: u64) -> Slot {
        let mut slots = self.0.lock().unwrap();
        let cell = if let Some(i) = slots.iter().position(|(key, _)| *key == base) {
            slots.remove(i).unwrap().1
        } else {
            if slots.len() == BLOCKS {
                slots.pop_front();
            }
            Slot::default()
        };
        slots.push_back((base, cell.clone()));
        cell
    }
    async fn read(
        &self,
        track: &Track,
        client: &Client,
        first: u64,
        pos: u64,
        end: u64,
    ) -> Result<Bytes> {
        let base = first + (pos - first) / BLOCK * BLOCK;
        let limit = base.saturating_add(BLOCK).min(track.offset);
        let slot = self.slot(base);
        let data = slot
            .get_or_try_init(|| async {
                let (response, _) = fetch(client, &track.url, base, limit, Some(track)).await?;
                let bytes = response.bytes().await?;
                ensure!(bytes.len() as u64 == limit - base, "short MKV block");
                Ok::<_, anyhow::Error>(bytes)
            })
            .await?;
        Ok(data.slice((pos - base) as usize..(end.min(limit) - base) as usize))
    }
}

#[tokio::test]
async fn shared_blocks_coalesce_and_evict() {
    let cache = SharedBlocks::default();
    let a = cache.slot(0);
    let b = cache.slot(0);
    let calls = std::sync::atomic::AtomicUsize::new(0);
    let read = || async {
        calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        tokio::task::yield_now().await;
        Bytes::from_static(b"same")
    };
    let (x, y) = tokio::join!(a.get_or_init(read), b.get_or_init(read));
    assert_eq!(x, y);
    assert_eq!(calls.into_inner(), 1);
    for i in 1..=BLOCKS {
        cache.slot(i as u64 * BLOCK);
    }
    assert!(!cache.slot(0).initialized());
    assert_eq!(cache.0.lock().unwrap().len(), BLOCKS);
}

fn serve(
    track: Arc<Track>,
    client: Client,
    headers: HeaderMap,
    mime: &'static str,
    mkv: Option<(u64, Bytes, Arc<SharedBlocks>)>,
) -> Result<Response, StatusCode> {
    let size = track.size;
    let mut response = Response::builder()
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_TYPE, mime);
    let (start, end) = if let Some(h) = headers.get(header::RANGE) {
        let (a, b) = h
            .to_str()
            .ok()
            .and_then(|v| bounds(v, size))
            .ok_or(StatusCode::RANGE_NOT_SATISFIABLE)?;
        response = response
            .status(StatusCode::PARTIAL_CONTENT)
            .header(header::CONTENT_RANGE, format!("bytes {a}-{}/{size}", b - 1));
        (a, b)
    } else {
        (0, size)
    };
    let stream = async_stream::stream! {
        let mut pos = start;
        while pos < end {
            if let Some((offset, first, blocks)) = &mkv {
                if pos >= track.head.len() as u64 && pos < *offset {
                    static ZERO: [u8; 65536] = [0; 65536];
                    let n = (end.min(*offset) - pos).min(ZERO.len() as u64);
                    pos += n;
                    yield Ok::<_,std::io::Error>(Bytes::from_static(&ZERO[..n as usize]));
                    continue;
                }
                if pos >= *offset && pos < *offset + first.len() as u64 {
                    let stop = end.min(*offset + first.len() as u64);
                    let bytes = first.slice((pos-*offset) as usize..(stop-*offset) as usize);
                    pos = stop;
                    yield Ok(bytes);
                    continue;
                }
                let origin = *offset + first.len() as u64;
                if pos >= origin && pos < track.offset {
                    // A failed range falls through to the original streaming request.
                    // Overlap the next request with this one. The cell deduplicates
                    // read-ahead across readers, including the foreground request.
                    let next = origin + ((pos-origin)/BLOCK+1)*BLOCK;
                    if next < end.min(track.offset) {
                        let cell = blocks.slot(next);
                        if !cell.initialized() && Arc::strong_count(&cell)==2 {
                            let (cache,src,http)=(blocks.clone(),track.clone(),client.clone());
                            tokio::spawn(async move {
                                let _ = cache.read(&src,&http,origin,next,end).await;
                                drop(cell);
                            });
                        }
                    }
                    if let Ok(bytes) = blocks.read(&track,&client,origin,pos,end).await {
                        pos += bytes.len() as u64;
                        yield Ok(bytes);
                        continue;
                    }
                }
            }
            match track.piece(pos,end) {
                Ok(bytes) => {
                    // Bound each write so a demuxer seek can cancel a large response promptly.
                    let part = bytes.slice(..bytes.len().min(128*1024));
                    pos += part.len() as u64;
                    yield Ok::<_,std::io::Error>(part);
                }
                Err(stop) => {
                    // On open, FFmpeg reads the index and immediately seeks. Give
                    // it a chance to close the first request before fetching the gap.
                    if start == 0 && pos == track.head.len() as u64 && pos < track.offset {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                    let Ok((mut r, _)) = fetch(&client, &track.url, pos, stop, Some(&track)).await else {
                        yield Err(std::io::Error::other("upstream range unavailable")); return;
                    };
                    while let Ok(Some(chunk)) = r.chunk().await {
                        pos += chunk.len() as u64;
                        yield Ok(chunk);
                    }
                    if pos != stop {
                        yield Err(std::io::Error::other("short upstream range")); return;
                    }
                }
            }
        }
    };
    response
        .header(header::CONTENT_LENGTH, end - start)
        .body(Body::from_stream(stream))
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

pub struct Window {
    tracks: [Track; 2],
    client: Client,
    pub start: f64,
}

fn cdn(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|u| {
        u.scheme() == "https"
            && u.host_str().is_some_and(|h| h.ends_with(".bilivideo.com"))
            && u.path().ends_with(".m4s")
    })
}

impl Window {
    pub fn bytes(&self) -> u64 {
        self.tracks
            .iter()
            .map(|t| (t.head.len() + t.data.len()) as u64)
            .sum()
    }
    pub fn prepare(media: &Media, start: f64, valid: impl Fn() -> bool) -> Option<Self> {
        let audio = media.audio.as_deref()?;
        if media.http_proxy.is_some() || !cdn(audio) || !cdn(&media.video) {
            return None;
        }
        let mut headers = HeaderMap::new();
        for line in &media.headers {
            let (name, value) = line.split_once(':')?;
            let name = header::HeaderName::from_bytes(name.trim().as_bytes()).ok()?;
            if !matches!(name, header::USER_AGENT | header::ORIGIN | header::REFERER) {
                return None;
            }
            headers.append(name, value.trim().parse().ok()?);
        }
        let client = Client::builder()
            .default_headers(headers)
            .no_gzip()
            .no_deflate()
            .pool_max_idle_per_host(0)
            .connect_timeout(Duration::from_secs(6))
            .read_timeout(Duration::from_secs(12))
            .build()
            .ok()?;
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .ok()?;
        let (video, audio) = rt.block_on(async {
            let work = async {
                tokio::try_join!(
                    Track::warm(&client, &media.video, start, VIDEO),
                    Track::warm(&client, audio, start, AUDIO)
                )
            };
            let cancel = async {
                while valid() {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            };
            tokio::select! {
                result = tokio::time::timeout(Duration::from_secs(10), work) => result.ok()?.ok(),
                _ = cancel => None,
            }
        })?;
        Some(Self {
            tracks: [video, audio],
            client,
            start,
        })
    }

    // Created only when MPV consumes a prepared pair. Two fixed, random paths;
    // no URL or request headers can be supplied by a local caller.
    pub fn activate(self, media: &mut Media) -> Result<Lease> {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let key = uuid::Uuid::new_v4().simple();
        let mut app = Router::new();
        let [video, audio] = self.tracks;
        for (t, name, mime) in [(video, "v", "video/mp4"), (audio, "a", "audio/mp4")] {
            let track = Arc::new(t);
            let client = self.client.clone();
            app = app.route(
                &format!("/{key}/{name}.m4s"),
                get(move |headers: HeaderMap| {
                    let r = serve(track.clone(), client.clone(), headers, mime, None);
                    async move { r }
                }),
            );
        }
        let lease = run_relay(listener, app)?;
        media.video = format!("http://{addr}/{key}/v.m4s");
        media.audio = Some(format!("http://{addr}/{key}/a.m4s"));
        Ok(lease)
    }
}
fn run_relay(listener: TcpListener, app: Router) -> Result<Lease> {
    let (tx, rx) = oneshot::channel();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let listener = {
        let _guard = rt.enter();
        tokio::net::TcpListener::from_std(listener)?
    };
    std::thread::Builder::new()
        .name("rife-track-window".into())
        .spawn(move || {
            rt.block_on(async {
                tokio::select! {
                    _ = rx => (),
                    _ = axum::serve(listener, app).into_future() => (),
                }
            });
        })?;
    Ok(Lease { _shutdown: tx })
}

// Parse only top-level, known-size EBML elements. Never search inside a track or
// a payload for an Attachments signature. Unknown layouts use the original URL.
fn attachments(head: &[u8]) -> Option<(usize, usize)> {
    fn vint(data: &[u8], id: bool) -> Option<(usize, usize)> {
        let n = data.first()?.leading_zeros() as usize + 1;
        if n > 8 || (id && n > 4) {
            return None;
        }
        let raw = data.get(..n)?.iter().fold(0u64, |a, &b| a << 8 | b as u64);
        let value = if id {
            raw
        } else {
            raw & ((1u64 << (7 * n)) - 1)
        };
        Some((value.try_into().ok()?, n))
    }
    let mut pos = 0usize;
    let mut segment = false;
    while pos < head.len() {
        let (id, w) = vint(&head[pos..], true)?;
        let (size, n) = vint(head.get(pos + w..)?, false)?;
        let payload = pos + w + n;
        if id == 0x18538067 && !segment {
            segment = true;
            pos = payload;
            continue;
        }
        let end = payload.checked_add(size)?;
        if segment && id == 0x1941a469 {
            return (size >= 1024 * 1024 && size <= 256 * 1024 * 1024).then_some((pos, end));
        }
        if id == 0x1f43b675 {
            return None;
        }
        pos = end;
    }
    None
}

pub struct MkvRelay {
    pub source: String,
    pub local: String,
    _lease: Lease,
}

impl MkvRelay {
    pub fn open(source: &str) -> Option<Self> {
        let url = url::Url::parse(source).ok()?;
        if !matches!(url.scheme(), "http" | "https")
            || !url.path().to_ascii_lowercase().ends_with(".mkv")
        {
            return None;
        }
        let client = Client::builder()
            .no_gzip()
            .no_deflate()
            .connect_timeout(Duration::from_secs(5))
            .read_timeout(Duration::from_secs(15))
            .build()
            .ok()?;
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .ok()?;
        let track = rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(5), async {
                let (r, size) = fetch(&client, source, 0, HEAD, None).await.ok()?;
                let bytes = r.bytes().await.ok()?;
                let (pos, end) = attachments(&bytes)?;
                let end = end as u64;
                let tail = size.checked_sub(HEAD)?;
                if end + HEAD >= tail {
                    return None;
                }
                // EBML Void occupies exactly the same byte range; cue offsets stay valid.
                let mut head = bytes[..pos].to_vec();
                head.push(0xec);
                head.extend_from_slice(&((1u64 << 56) | (end - pos as u64 - 9)).to_be_bytes());
                let mut t = Track {
                    url: source.into(),
                    size,
                    head: head.into(),
                    offset: tail,
                    data: Bytes::new(),
                };
                let (first, last) = tokio::try_join!(
                    fetch(&client, source, end, end + HEAD, Some(&t)),
                    fetch(&client, source, tail, size, Some(&t))
                )
                .ok()?;
                let (first, last) = tokio::try_join!(first.0.bytes(), last.0.bytes()).ok()?;
                if !first.starts_with(&[0x1f, 0x43, 0xb6, 0x75]) {
                    return None;
                }
                t.data = last;
                Some((t, end, first))
            })
            .await
            .ok()
            .flatten()
        })?;
        let (t, end, first) = track;
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).ok()?;
        listener.set_nonblocking(true).ok()?;
        let addr = listener.local_addr().ok()?;
        let path = format!("/{}.mkv", uuid::Uuid::new_v4().simple());
        let t = Arc::new(t);
        let blocks = Arc::new(SharedBlocks::default());
        let app = Router::new().route(
            &path,
            get(move |headers: HeaderMap| {
                let r = serve(
                    t.clone(),
                    client.clone(),
                    headers,
                    "video/x-matroska",
                    Some((end, first.clone(), blocks.clone())),
                );
                async move { r }
            }),
        );
        Some(Self {
            source: source.into(),
            local: format!("http://{addr}{path}"),
            _lease: run_relay(listener, app).ok()?,
        })
    }
}

// Dropping the sender exits the runtime, including streams still reading upstream.
pub struct Lease {
    _shutdown: oneshot::Sender<()>,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn index_tracks_sap_and_rejects_truncation() {
        for version in [0u8, 1] {
            let mut b = vec![0, 0, 0, 8, b'f', b't', b'y', b'p'];
            let len = 32 + 8 * version as u32 + 3 * 12;
            b.extend(len.to_be_bytes());
            b.extend(b"sidx");
            b.extend([version, 0, 0, 0]);
            b.extend(1u32.to_be_bytes());
            b.extend(1000u32.to_be_bytes());
            for v in [0u32, 100] {
                if version == 1 {
                    b.extend([0; 4]);
                }
                b.extend(v.to_be_bytes());
            }
            b.extend([0, 0, 0, 3]);
            for sap in [0x90000000u32, 0, 0x90000000] {
                b.extend(200u32.to_be_bytes());
                b.extend(5000u32.to_be_bytes());
                b.extend(sap.to_be_bytes());
            }
            let first = 8 + len as u64 + 100;
            assert_eq!(segment(&b, 0.), Some(first));
            assert_eq!(segment(&b, 9.9), Some(first));
            assert_eq!(segment(&b, 10.), Some(first + 400));
            assert_eq!(segment(&b, 15.), None);
            for i in 0..b.len() {
                assert_eq!(segment(&b[..i], 0.), None);
            }
        }
    }
    #[test]
    fn mkv_attachment_boundaries_require_a_top_level_element() {
        let mut head = vec![0x1a, 0x45, 0xdf, 0xa3, 0x80, 0x18, 0x53, 0x80, 0x67, 0xff];
        let attachment = [0x19, 0x41, 0xa4, 0x69, 0x30, 0, 0];
        head.extend_from_slice(&attachment);
        assert_eq!(attachments(&head), Some((10, 17 + 1024 * 1024)));
        for n in 0..head.len() {
            assert_eq!(attachments(&head[..n]), None);
        }
        head.splice(10..10, [0x16, 0x54, 0xae, 0x6b, 0x87]);
        assert_eq!(attachments(&head), None);
        assert_eq!(attachments(&[0; 16]), None);
    }

    #[test]
    fn range_ends_and_holes_are_exact() {
        let t = Track {
            url: String::new(),
            size: 12,
            head: Bytes::from_static(b"abc"),
            offset: 6,
            data: Bytes::from_static(b"ghij"),
        };
        assert_eq!(bounds("bytes=2-6", 12), Some((2, 7)));
        assert_eq!(bounds("bytes=7-", 12), Some((7, 12)));
        assert_eq!(bounds("bytes=8-5", 12), None);
        assert_eq!(bounds("bytes=12-", 12), None);
        assert_eq!(bounds("bytes=1-2,4-5", 12), None);
        assert_eq!(t.piece(2, 7).unwrap(), "c");
        assert_eq!(t.piece(3, 7).unwrap_err(), 6);
        assert_eq!(t.piece(6, 7).unwrap(), "g");
        assert_eq!(t.piece(7, 12).unwrap(), "hij");
        assert_eq!(t.piece(10, 12).unwrap_err(), 12);
    }
}
