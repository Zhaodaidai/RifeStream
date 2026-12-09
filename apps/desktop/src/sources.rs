//! guoapp adapters run in a bundled native helper; stable queue URLs resolve at play time.
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::Mutex,
};
const HOST: &str = "rife-source.invalid";
static BRIDGE: Mutex<Option<Bridge>> = Mutex::new(None);
struct Bridge {
    root: PathBuf,
    child: Child,
    _input: ChildStdin,
    request_url: String,
    client: reqwest::blocking::Client,
    login_url: String,
    sequence: u64,
}
impl Drop for Bridge {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
pub fn supported(provider: &str) -> bool {
    matches!(provider, "hongguo" | "sorani")
}
fn bridge(root: &Path, slot: &mut Option<Bridge>) -> Result<()> {
    if slot.as_ref().is_some_and(|b| b.root == root) {
        return Ok(());
    }
    let helper = root.join("runtime/sources/rife-sources.exe");
    ensure!(
        helper.is_file(),
        "站源运行库缺失，请重新打包：{}",
        helper.display()
    );
    let mut command = Command::new(helper);
    command
        .arg(root.join("user-data/guoapp"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let mut child = command.spawn()?;
    let input = child.stdin.take().context("站源输入不可用")?;
    let mut output = BufReader::new(child.stdout.take().context("站源输出不可用")?);
    let mut line = String::new();
    output.read_line(&mut line)?;
    let hello: Value = serde_json::from_str(&line).context("站源启动失败")?;
    *slot = Some(Bridge {
        root: root.into(),
        child,
        _input: input,
        request_url: hello["request_url"]
            .as_str()
            .context("站源请求入口缺失")?
            .into(),
        client: reqwest::blocking::Client::builder()
            .timeout(std::time::Duration::from_secs(75))
            .pool_max_idle_per_host(6)
            .build()?,
        login_url: hello["login_url"]
            .as_str()
            .context("登录入口不可用")?
            .into(),
        sequence: 0,
    });
    Ok(())
}
pub fn request(root: &Path, mut input: Value) -> Result<Value> {
    let started = std::time::Instant::now();
    let (client, endpoint) = {
        let mut slot = BRIDGE.lock().unwrap();
        if let Some(b) = slot.as_mut() {
            if b.child.try_wait()?.is_some() {
                *slot = None;
            }
        }
        bridge(root, &mut slot)?;
        let b = slot.as_mut().unwrap();
        b.sequence += 1;
        if input["sequence"].is_null() {
            input["sequence"] = json!(b.sequence);
        }
        (b.client.clone(), b.request_url.clone())
    };
    let ready = started.elapsed();
    let result = (|| -> Result<Value> {
        let envelope: Value = client
            .post(endpoint)
            .json(&input)
            .send()?
            .error_for_status()?
            .json()?;
        if envelope["ok"] != true {
            bail!("{}", envelope["error"].as_str().unwrap_or("站源请求失败"))
        }
        Ok(envelope["data"].clone())
    })();
    let record = json!({"action":input["action"],"background":input["background"]==true,"startup_wait_ms":ready.as_millis(),"total_ms":started.elapsed().as_millis(),"ok":result.is_ok()});
    let path = root.join("var/source-timings.jsonl");
    let _ = std::fs::create_dir_all(path.parent().unwrap());
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(f, "{record}");
    }
    result
}
pub fn login(root: &Path) -> Result<()> {
    let address = {
        let mut slot = BRIDGE.lock().unwrap();
        bridge(root, &mut slot)?;
        slot.as_ref().unwrap().login_url.clone()
    };
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        Command::new("rundll32.exe")
            .args(["url.dll,FileProtocolHandler", &address])
            .creation_flags(0x08000000)
            .spawn()?;
    }
    Ok(())
}
pub fn search(root: &Path, provider: &str, keyword: &str, page: u64) -> Result<Value> {
    ensure!(supported(provider), "未知站源");
    ensure!(keyword.chars().count() <= 100, "关键词最多100字");
    catalog(
        root,
        provider,
        keyword,
        page,
        if provider == "hongguo" {
            "short_play"
        } else {
            ""
        },
    )
}
pub fn categories(root: &Path, provider: &str) -> Result<Value> {
    ensure!(supported(provider), "未知站源");
    request(
        root,
        json!({"action":"categories","source":provider,"background":true}),
    )
}
pub fn catalog(
    root: &Path,
    provider: &str,
    keyword: &str,
    page: u64,
    category: &str,
) -> Result<Value> {
    ensure!(supported(provider), "未知站源");
    ensure!(keyword.chars().count() <= 100, "关键词最多100字");
    if provider == "hongguo" && category == "__recommendation" && keyword.trim().is_empty() {
        return request(
            root,
            json!({"action":"recommendations","source":"hongguo","category":"home_feed","command":if page>1 {"more"}else{""},"force":page==0}),
        );
    }
    if provider == "hongguo" && !keyword.trim().is_empty() {
        return request(
            root,
            json!({"action":"rifeSearch","source":provider,"query":keyword.trim(),"page":page.max(1)}),
        );
    }
    request(
        root,
        json!({"action":"catalog","source":provider,"query":keyword.trim(),"page":page.max(1),"category":category}),
    )
}

fn queue_url(provider: &str, task: &Value) -> String {
    format!(
        "https://{HOST}/{provider}/{}",
        URL_SAFE_NO_PAD.encode(task.to_string())
    )
}
pub fn episodes(root: &Path, provider: &str, id: &str) -> Result<Value> {
    ensure!(supported(provider), "未知站源");
    let id = if id.starts_with(&format!("{provider}:")) {
        id.to_owned()
    } else {
        format!("{provider}:{id}")
    };
    let detail = request(
        root,
        json!({"action":"detail","drama":{"id":id,"source":provider}}),
    )?;
    let items: Vec<_> = detail["chapters"].as_array().context("未返回分集")?.iter().enumerate().map(|(i,c)| {
  let task = json!({"action":"resolve","drama":detail["drama"],"chapter":c,"index":i+1,"force":true});
  json!({"title":c["title"],"label":c["title"],"url":queue_url(provider,&task)})
 }).collect();
    Ok(json!({"items":items}))
}
pub fn score(root: &Path, work: Value) -> Result<Value> {
    request(
        root,
        json!({"action":"rifeScore","drama":work,"background":true}),
    )
}
pub fn complete_search(root: &Path, q: &str) -> Result<Value> {
    request(
        root,
        json!({"action":"catalog","source":"hongguo","query":q,"page":1,"category":"short_play","background":true}),
    )
}
pub fn seasons(root: &Path, work: &Value) -> Result<Value> {
    request(
        root,
        json!({"action":"seasons","drama":work,"background":true}),
    )
}
fn source_task(source: &str) -> Result<Value> {
    let u = url::Url::parse(source)?;
    let provider = provider(source).context("无效站源")?;
    let encoded = u
        .path_segments()
        .context("无效分集")?
        .nth(1)
        .context("缺少分集")?;
    ensure!(encoded.len() <= 128 * 1024, "分集数据过大");
    let task: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(encoded)?)?;
    ensure!(
        task["action"] == "resolve" && task["drama"]["source"] == provider,
        "分集来源不匹配"
    );
    Ok(task)
}
pub fn danmaku(root: &Path, source: &str, duration: f64) -> Result<Vec<crate::danmaku::Comment>> {
    ensure!(
        provider(source).as_deref() == Some("hongguo"),
        "不是红果分集"
    );
    ensure!(
        duration.is_finite() && duration > 0. && duration <= 86400.,
        "弹幕时长无效"
    );
    collect_danmaku(source_task(source)?, duration, |input| request(root, input))
}
fn collect_danmaku(
    mut input: Value,
    duration: f64,
    mut fetch: impl FnMut(Value) -> Result<Value>,
) -> Result<Vec<crate::danmaku::Comment>> {
    input["action"] = json!("sourceDanmaku");
    let end = (duration * 1000.).ceil() as u64;
    input["durationMs"] = json!(end);
    let mut start = 0;
    let mut seen = std::collections::HashSet::new();
    let mut comments = Vec::new();
    for _ in 0..400 {
        if start >= end {
            break;
        }
        input["startMs"] = json!(start);
        let page = fetch(input.clone())?;
        let rows = page["items"].as_array().context("红果弹幕格式无效")?;
        for row in rows {
            let id = row["id"].as_str().context("弹幕缺少标识")?;
            let time = row["timeMs"].as_u64().context("弹幕时间无效")?;
            let text = row["text"].as_str().unwrap_or("").trim();
            if time >= start && time < end && !text.is_empty() && seen.insert(id.to_owned()) {
                comments.push(crate::danmaku::Comment {
                    time: time as f64 / 1000.,
                    text: text.chars().take(4096).collect(),
                    mode: 1,
                    color: 0xffffff,
                });
            }
        }
        ensure!(comments.len() <= 50000, "红果弹幕过多");
        let next = page["nextMs"].as_u64().context("弹幕分页缺少游标")?;
        ensure!(next > start && next <= end, "弹幕分页未前进");
        start = next;
    }
    ensure!(start >= end, "弹幕超过400个窗口");
    comments.sort_by(|a, b| a.time.total_cmp(&b.time));
    Ok(comments)
}
pub fn provider(source: &str) -> Option<String> {
    let url = url::Url::parse(source).ok()?;
    if url.host_str() != Some(HOST) {
        return None;
    }
    let p = url.path_segments()?.next()?;
    supported(p).then(|| p.into())
}
fn plan_video(plan: &Value) -> Result<String> {
    let video = plan
        .get("decryptedUrl")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| plan["url"].as_str())
        .context("未返回播放地址")?
        .to_owned();
    let parsed = url::Url::parse(&video)?;
    ensure!(["http", "https"].contains(&parsed.scheme()), "无效播放地址");
    Ok(video)
}
pub fn history_work(source: &str) -> Result<Value> {
    Ok(source_task(source)?["drama"].clone())
}
pub fn resolve(root: &Path, source: &str) -> Result<crate::online::Resolved> {
    let plan = request(root, source_task(source)?)?;
    Ok(crate::online::Resolved {
        video: plan_video(&plan)?,
        audio: None,
        headers: vec![],
    })
}
// Hold the original helper endpoint: cleanup must never restart or switch the bridge.
#[derive(Clone)]
pub struct PreloadTicket {
    client: reqwest::blocking::Client,
    endpoint: String,
    session: String,
}
impl PreloadTicket {
    pub fn new(root: &Path) -> Result<Self> {
        let mut slot = BRIDGE.lock().unwrap();
        bridge(root, &mut slot)?;
        let b = slot.as_ref().unwrap();
        Ok(Self {
            client: b.client.clone(),
            endpoint: b.request_url.clone(),
            session: format!("rife-preload:{}", uuid::Uuid::new_v4()),
        })
    }
    fn post(&self, input: &Value) -> Result<Value> {
        let envelope: Value = self
            .client
            .post(&self.endpoint)
            .json(input)
            .send()?
            .error_for_status()?
            .json()?;
        ensure!(
            envelope["ok"] == true,
            "{}",
            envelope["error"].as_str().unwrap_or("站源预加载失败")
        );
        Ok(envelope["data"].clone())
    }
    pub fn cancel(&self) {
        let ticket = self.clone();
        std::thread::spawn(move || {
            let _ =
                ticket.post(&json!({"action":"cancelRead","session":ticket.session,"sequence":2}));
        });
    }
    pub fn fetch(&self, source: &str) -> Result<Preloaded> {
        let mut task = source_task(source)?;
        task["action"] = json!("preload");
        task["background"] = json!(true);
        task["session"] = json!(self.session);
        task["sequence"] = json!(1);
        let plan = self.post(&task)?;
        let lease = PreloadLease {
            ticket: self.clone(),
            session: plan["session"].as_str().context("预加载缺少会话")?.into(),
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_millis() as u64;
        let ttl = plan["expiresAt"]
            .as_u64()
            .filter(|v| *v > 0)
            .map_or(120000, |expiry| {
                expiry.saturating_sub(now + 5000).min(120000)
            });
        ensure!(ttl > 0, "下一集播放凭证即将过期");
        Ok(Preloaded {
            video: plan_video(&plan)?,
            prefetched_bytes: plan["prefetchedBytes"].as_u64().unwrap_or(0),
            expires: std::time::Instant::now() + std::time::Duration::from_millis(ttl),
            _lease: lease,
        })
    }
}
pub struct Preloaded {
    pub video: String,
    pub prefetched_bytes: u64,
    pub expires: std::time::Instant,
    _lease: PreloadLease,
}
struct PreloadLease {
    ticket: PreloadTicket,
    session: String,
}
impl Drop for PreloadLease {
    fn drop(&mut self) {
        let ticket = self.ticket.clone();
        let session = self.session.clone();
        std::thread::spawn(move || {
            let _ = ticket.post(&json!({"action":"release","session":session}));
        });
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "live source latency benchmark"]
    fn live_source_latency_benchmark() {
        use std::time::Instant;
        let root = std::path::PathBuf::from(std::env::var("RIFE_BENCH_ROOT").unwrap());
        let label = std::env::var("RIFE_BENCH_LABEL").unwrap();
        let output = std::path::PathBuf::from(std::env::var("RIFE_BENCH_OUTPUT").unwrap());
        let fixture: Value = serde_json::from_slice(
            &std::fs::read(std::env::var("RIFE_BENCH_WORK").unwrap()).unwrap(),
        )
        .unwrap();
        let work = fixture["items"][0].clone();
        let id = work["id"].as_str().unwrap();
        let mut records = Vec::new();
        let t = Instant::now();
        let cat = categories(&root, "hongguo").unwrap();
        records.push(json!({"step":"categories","ms":t.elapsed().as_millis(),"count":cat["items"].as_array().unwrap().len()}));
        for pass in 0..2 {
            let t = Instant::now();
            let data = catalog(&root, "hongguo", "", 1, "__recommendation").unwrap();
            records.push(json!({"step":"recommendations","pass":pass,"ms":t.elapsed().as_millis(),"count":data["items"].as_array().unwrap().len()}));
            let t = Instant::now();
            let data = search(&root, "hongguo", "盛夏芬德拉", 1).unwrap();
            records.push(json!({"step":"search","pass":pass,"ms":t.elapsed().as_millis(),"count":data["items"].as_array().unwrap().len()}));
            let t = Instant::now();
            let data = episodes(&root, "hongguo", id).unwrap();
            let first = t.elapsed().as_millis();
            let season = seasons(&root, &work).unwrap();
            records.push(json!({"step":"episodes","pass":pass,"first_ms":first,"with_seasons_ms":t.elapsed().as_millis(),"count":data["items"].as_array().unwrap().len(),"seasons":season["items"].as_array().unwrap().len()}));
        }
        println!("SOURCE_LATENCY {label} {}", json!(records));
        std::fs::write(
            output,
            serde_json::to_vec_pretty(&json!({"label":label,"records":records})).unwrap(),
        )
        .unwrap();
    }
    #[test]
    fn hongguo_danmaku_windows_normalize_and_publish() {
        let mut starts = Vec::new();
        let rows=collect_danmaku(json!({}),65.,|v| {
            let start=v["startMs"].as_u64().unwrap();starts.push(start);
            Ok(json!({"items":[{"id":format!("{start}"),"timeMs":start+500,"text":"红果弹幕"},{"id":format!("{start}"),"timeMs":start+600,"text":"重复"}],"nextMs":(start+30000).min(65000)}))
        }).unwrap();
        assert_eq!(starts, vec![0, 30000, 60000]);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[1].time, 30.5);
        let (ass, entries) = crate::danmaku::ass(&rows, &json!({}));
        assert!(ass.contains("红果弹幕"));
        assert_eq!(entries.len(), 3);
        assert!(collect_danmaku(json!({}), 1., |_| Ok(json!({"items":[],"nextMs":0}))).is_err());
        println!(
            "HONGGUO_DANMAKU_WINDOWS starts=0,30000,60000 comments=3 duplicate_removed=true seconds=30.5 ass_and_native_entries=true cursor_guard=true"
        );
    }
    #[test]
    #[ignore = "requires bundled source helper and live Hongguo network"]
    fn live_hongguo_publishes_pc_and_mobile() {
        let package = std::path::PathBuf::from(std::env::var("RIFE_LIVE_PACKAGE").unwrap());
        let fixture: Value = serde_json::from_slice(
            &std::fs::read(std::env::var("RIFE_LIVE_DETAIL").unwrap()).unwrap(),
        )
        .unwrap();
        let root = std::env::temp_dir().join(format!("rife-hongguo-dm-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("runtime/sources")).unwrap();
        std::fs::copy(
            package.join("runtime/sources/rife-sources.exe"),
            root.join("runtime/sources/rife-sources.exe"),
        )
        .unwrap();
        let source = queue_url(
            "hongguo",
            &json!({"action":"resolve","drama":fixture["drama"],"chapter":fixture["chapters"][0],"index":1,"force":true}),
        );
        let item = crate::model::Item::new(source, Some("红果实网弹幕".into())).unwrap();
        let session = "0123456789abcdef0123456789abcdef";
        let dir = root.join("var/mobile-ts").join(session);
        std::fs::create_dir_all(&dir).unwrap();
        crate::model::atomic_json(
            &dir.join("tracks.json"),
            &json!({"session_id":session,"duration":90.,"timestamp_base":1.4}),
        )
        .unwrap();
        crate::danmaku::prepare(
            &root,
            &item,
            &dir,
            session,
            &crate::model::Settings::default(),
        )
        .unwrap();
        let document = crate::model::read_json(&dir.join("danmaku-data.json")).unwrap();
        let count = document["source_comments"].as_array().unwrap().len();
        assert!(count > 0);
        assert!(
            std::fs::read_to_string(dir.join("danmaku.ass"))
                .unwrap()
                .contains("Dialogue:")
        );
        crate::danmaku::refresh_tracks(&root, &json!({"session_id":session,"active_output":"mpv"}))
            .unwrap();
        let tracks = crate::model::read_json(&dir.join("tracks.json")).unwrap();
        assert!(
            tracks["danmaku_data_url"]
                .as_str()
                .unwrap()
                .contains("danmaku-data.json")
        );
        println!(
            "LIVE_HONGGUO_PUBLISHED comments={count} pc_native_document=true ass_fallback=true mobile_data_url={} evidence={}",
            tracks["danmaku_data_url"],
            dir.display()
        );
    }
    #[test]
    fn stable_queue_identity() {
        let task = json!({"action":"resolve","drama":{"source":"sorani","id":"sorani:1"},"chapter":{"id":"sorani:1:2"}});
        let source = queue_url("sorani", &task);
        assert_eq!(provider(&source).as_deref(), Some("sorani"));
        assert_eq!(provider("https://example.com/sorani/abc"), None);
        assert!(crate::model::Item::new(source.clone(), None).is_ok());
        assert_eq!(source, queue_url("sorani", &task));
    }
}
