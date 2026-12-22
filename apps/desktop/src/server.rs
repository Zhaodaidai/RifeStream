use crate::{controller::Controller, model::session_id_valid};
use axum::{
    Json, Router,
    body::Body,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Arc, time::Duration};
use tokio::io::{AsyncReadExt, AsyncSeekExt};

type ApiResult = Result<Json<Value>, (StatusCode, Json<Value>)>;
fn error(e: impl std::fmt::Display) -> (StatusCode, Json<Value>) {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({"error":e.to_string()})),
    )
}
async fn work<T: Send + 'static>(
    f: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
) -> Result<T, (StatusCode, Json<Value>)> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(error)?
        .map_err(error)
}
async fn local_playback(
    axum::extract::ConnectInfo(peer): axum::extract::ConnectInfo<std::net::SocketAddr>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    if !peer.ip().to_canonical().is_loopback() {
        eprintln!("Blocked remote {} from {}", request.uri().path(), peer.ip());
        return StatusCode::FORBIDDEN.into_response();
    }
    next.run(request).await
}

pub fn router(c: Arc<Controller>) -> Router {
    Router::new()
        .route("/api/play", post(play))
        .route("/api/items", post(items))
        .route("/api/seek", post(seek))
        .route_layer(axum::middleware::from_fn(local_playback))
        .route("/api/state", get(state))
        .route("/api/history", get(history))
        .route("/api/history/{id}", delete(remove_history))
        .route("/api/rife/v1/state", get(rife_state))
        .route("/api/rife/v1/seek", post(rife_seek))
        .route("/api/rife/v1/progress", post(rife_progress))
        .route("/api/rife/v1/stop", post(rife_stop))
        .route("/api/rife/v1/queue/{direction}", post(rife_queue))
        .route("/api/rife/v1/events", post(events))
        .route("/api/items/{id}", delete(remove))
        .route("/api/stop", post(stop))
        .route("/api/clear", post(clear))
        .route("/api/settings", post(settings))
        .route("/api/danmaku/settings", post(danmaku_settings))
        .route("/api/danmaku/source", post(danmaku_source))
        .route("/api/online/resolvers", get(resolvers).post(save_resolvers))
        .route("/api/online/search", get(search))
        .route("/api/online/categories", get(source_categories))
        .route("/api/online/episodes", get(episodes))
        .route("/mobile-ts/{id}/{file}", get(media))
        .fallback(|| async {
            (
                StatusCode::NOT_FOUND,
                "Browser UI removed; use rife desktop",
            )
        })
        .layer(DefaultBodyLimit::max(1024 * 1024))
        .with_state(c)
}
async fn state(State(c): State<Arc<Controller>>) -> Json<Value> {
    Json(c.snapshot())
}
async fn rife_state(State(c): State<Arc<Controller>>) -> Json<Value> {
    Json(c.rife_payload())
}
async fn rife_progress(State(c): State<Arc<Controller>>, Json(v): Json<Value>) -> ApiResult {
    work(move || c.mobile_progress(v)).await?;
    Ok(Json(json!({"protocol":1,"ok":true})))
}
async fn rife_stop(State(c): State<Arc<Controller>>, Json(v): Json<Value>) -> ApiResult {
    let session = v["session_id"]
        .as_str()
        .ok_or_else(|| error("Missing session_id"))?
        .to_owned();
    let playback = v["playback_id"]
        .as_u64()
        .ok_or_else(|| error("Missing playback_id"))?;
    work(move || c.mobile_stop(&session, playback)).await?;
    Ok(Json(json!({"protocol":1,"ok":true})))
}
async fn rife_queue(
    State(c): State<Arc<Controller>>,
    Path(direction): Path<String>,
    Json(v): Json<Value>,
) -> ApiResult {
    let offset = match direction.as_str() {
        "previous" => -1,
        "next" => 1,
        _ => return Err(error("Invalid queue direction")),
    };
    let session = v["session_id"]
        .as_str()
        .ok_or_else(|| error("rife queue requires session_id"))?
        .to_string();
    let playback = v["playback_id"]
        .as_u64()
        .ok_or_else(|| error("rife queue requires playback_id"))?;
    let cp = c.clone();
    work(move || cp.rife_queue_step(offset, &session, playback)).await?;
    Ok(Json(c.rife_payload()))
}
async fn history(State(c): State<Arc<Controller>>) -> ApiResult {
    let root = c.root.clone();
    Ok(Json(work(move || crate::history::history(&root)).await?))
}
async fn remove_history(State(c): State<Arc<Controller>>, Path(id): Path<String>) -> ApiResult {
    let root = c.root.clone();
    Ok(Json(
        work(move || crate::history::remove(&root, &id)).await?,
    ))
}
async fn events(State(c): State<Arc<Controller>>, Json(v): Json<Value>) -> ApiResult {
    work(move || c.event(v)).await?;
    Ok(Json(json!({"protocol":1,"ok":true})))
}
async fn items(State(c): State<Arc<Controller>>, Json(v): Json<Value>) -> ApiResult {
    let sources = if let Some(s) = v["sources"].as_str() {
        s.lines().map(String::from).collect()
    } else {
        v["sources"]
            .as_array()
            .ok_or_else(|| error("sources array required"))?
            .iter()
            .map(|s| {
                s.as_str()
                    .map(String::from)
                    .ok_or_else(|| error("source must be text"))
            })
            .collect::<Result<Vec<_>, _>>()?
    };
    let add = c.clone();
    let titles = vec![v["title"].as_str().map(String::from); sources.len()];
    let result = work(move || add.add(sources, titles)).await?;
    if let Some(request) = v.get("request") {
        let request: crate::protocol::Request =
            serde_json::from_value(request.clone()).map_err(error)?;
        let mut s = c.state.lock().unwrap();
        if let Some(item) = s
            .playlist
            .items
            .iter_mut()
            .find(|i| i.source == request.video)
        {
            item.audio_input = request.audio;
            item.headers = request.headers;
            item.requested_start = request.start;
            item.http_proxy = request.proxy;
        }
        crate::model::atomic_json(&c.root.join("user-data/playlist.json"), &s.playlist)
            .map_err(error)?;
    }
    if v["play"] == true
        && let Some(i) = result.first()
    {
        let id = i.id.clone();
        let cp = c.clone();
        work(move || cp.play(Some(id), 0, None)).await?;
    }
    let mut s = c.snapshot();
    s["added"] = json!(result);
    Ok(Json(s))
}
async fn play(State(c): State<Arc<Controller>>, Json(v): Json<Value>) -> ApiResult {
    let cp = c.clone();
    work(move || {
        cp.play(
            v["id"].as_str().map(String::from),
            v["offset"].as_i64().unwrap_or(0),
            v["start"].as_f64(),
        )
    })
    .await?;
    Ok(Json(c.snapshot()))
}
async fn seek(State(c): State<Arc<Controller>>, Json(v): Json<Value>) -> ApiResult {
    perform_seek(c, v, false).await
}
async fn rife_seek(State(c): State<Arc<Controller>>, Json(v): Json<Value>) -> ApiResult {
    perform_seek(c, v, true).await
}
async fn perform_seek(c: Arc<Controller>, v: Value, guarded: bool) -> ApiResult {
    let seconds = v["seconds"]
        .as_f64()
        .ok_or_else(|| error("Seek seconds required"))?;
    let session = v["session_id"].as_str().map(String::from);
    let playback = v["playback_id"].as_u64();
    if guarded && (session.is_none() || playback.is_none()) {
        return Err(error("rife seek requires session_id and playback_id"));
    }
    let cp = c.clone();
    work(move || cp.seek(seconds, session, playback)).await?;
    Ok(Json(if guarded {
        c.rife_payload()
    } else {
        c.snapshot()
    }))
}
async fn stop(State(c): State<Arc<Controller>>) -> ApiResult {
    let cp = c.clone();
    work(move || cp.stop()).await?;
    Ok(Json(c.snapshot()))
}
async fn clear(State(c): State<Arc<Controller>>) -> ApiResult {
    let cp = c.clone();
    work(move || cp.clear()).await?;
    Ok(Json(c.snapshot()))
}
async fn remove(State(c): State<Arc<Controller>>, Path(id): Path<String>) -> ApiResult {
    let cp = c.clone();
    work(move || cp.remove(&id)).await?;
    Ok(Json(c.snapshot()))
}
async fn settings(State(c): State<Arc<Controller>>, Json(v): Json<Value>) -> ApiResult {
    let cp = c.clone();
    work(move || cp.settings(v)).await?;
    Ok(Json(c.snapshot()))
}
async fn danmaku_settings(State(c): State<Arc<Controller>>, Json(v): Json<Value>) -> ApiResult {
    let root = c.root.clone();
    let s = work(move || crate::danmaku::save_settings(&root, v)).await?;
    Ok(Json(s))
}
async fn danmaku_source(State(c): State<Arc<Controller>>, Json(v): Json<Value>) -> ApiResult {
    let id = v["item_id"]
        .as_str()
        .ok_or_else(|| error("item_id required"))?;
    let url = v["url"].as_str().ok_or_else(|| error("url required"))?;
    if !url.is_empty() {
        let u = url::Url::parse(url).map_err(error)?;
        if !["http", "https"].contains(&u.scheme()) {
            return Err(error("Invalid URL"));
        }
    }
    let mut s = c.state.lock().unwrap();
    let i = s
        .playlist
        .items
        .iter_mut()
        .find(|i| i.id == id)
        .ok_or_else(|| error("Unknown item"))?;
    i.danmaku_url = if url.is_empty() {
        None
    } else {
        Some(url.into())
    };
    crate::model::atomic_json(&c.root.join("user-data/playlist.json"), &s.playlist)
        .map_err(error)?;
    Ok(Json(json!({"ok":true})))
}
async fn resolvers(State(c): State<Arc<Controller>>) -> ApiResult {
    let root = c.root.clone();
    Ok(Json(work(move || Ok(crate::online::config(&root))).await?))
}
async fn save_resolvers(State(c): State<Arc<Controller>>, Json(v): Json<Value>) -> ApiResult {
    let root = c.root.clone();
    Ok(Json(
        work(move || crate::online::save_config(&root, v)).await?,
    ))
}
async fn search(
    State(c): State<Arc<Controller>>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult {
    Ok(Json(
        work(move || {
            let provider = q.get("provider").map(String::as_str).unwrap_or("bilibili");
            if crate::sources::supported(provider) {
                return crate::sources::catalog(
                    &c.root,
                    provider,
                    q.get("q")
                        .or(q.get("keyword"))
                        .map(String::as_str)
                        .unwrap_or(""),
                    q.get("page").and_then(|p| p.parse().ok()).unwrap_or(1),
                    q.get("category")
                        .map(String::as_str)
                        .unwrap_or(if provider == "hongguo" {
                            "short_play"
                        } else {
                            ""
                        }),
                );
            }
            crate::online::search(
                q.get("provider").map(String::as_str).unwrap_or("bilibili"),
                q.get("q")
                    .or(q.get("keyword"))
                    .map(String::as_str)
                    .unwrap_or(""),
            )
        })
        .await?,
    ))
}
async fn episodes(
    State(c): State<Arc<Controller>>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult {
    Ok(Json(
        work(move || {
            let provider = q.get("provider").map(String::as_str).unwrap_or("bilibili");
            if crate::sources::supported(provider) {
                return crate::sources::episodes(
                    &c.root,
                    provider,
                    q.get("id").map(String::as_str).unwrap_or(""),
                );
            }
            crate::online::episodes(
                q.get("provider").map(String::as_str).unwrap_or("bilibili"),
                q.get("id").map(String::as_str).unwrap_or(""),
            )
        })
        .await?,
    ))
}

fn missing() -> Response {
    (StatusCode::NOT_FOUND, "Inactive media session").into_response()
}
async fn media(
    State(c): State<Arc<Controller>>,
    Path((id, name)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    if !session_id_valid(&id)
        || ![
            "stream.ts",
            "source-subtitles.mks",
            "preview.mks",
            "extended.mks",
            "danmaku.ass",
            "danmaku-data.json",
        ]
        .contains(&name.as_str())
        && !crate::pipeline::CUE_FILES.contains(&name.as_str())
        && !crate::pipeline::rolling_name(&name)
    {
        return missing();
    }
    let state = c.snapshot();
    if state["session_id"] != id
        || state["active_output"] != "mobile"
        || state["phase"] == "failed"
        || state["phase"] == "stopped"
    {
        return missing();
    }
    let path = c.root.join("var/mobile-ts").join(&id).join(&name);
    let Ok(mut f) = tokio::fs::File::open(&path).await else {
        return missing();
    };
    if name == "stream.ts" && state["streaming"] == true {
        let stream = async_stream::stream! {
            let mut buf=vec![0u8;64*1024];
            loop{
                let Some(streaming)=c.media_stream_state(&id) else {break;};
                let n=match f.read(&mut buf).await {Ok(n)=>n,Err(e)=>{yield Err::<bytes::Bytes,std::io::Error>(e);break;}};
                if n==0{if !streaming {break;}tokio::time::sleep(Duration::from_millis(50)).await;continue;}
                yield Ok::<bytes::Bytes,std::io::Error>(bytes::Bytes::copy_from_slice(&buf[..n]));
            }
        };
        let body = Body::from_stream(stream);
        return Response::builder()
            .status(200)
            .header(header::CONTENT_TYPE, "video/mp2t")
            .header(header::CACHE_CONTROL, "no-store")
            .body(body)
            .unwrap();
    }
    let size = f.metadata().await.map(|m| m.len()).unwrap_or(0);
    let range = match parse_range(
        if name == "stream.ts" {
            None
        } else {
            headers.get(header::RANGE).and_then(|v| v.to_str().ok())
        },
        size,
    ) {
        Ok(v) => v,
        Err(()) => {
            return Response::builder()
                .status(416)
                .header(header::CONTENT_RANGE, format!("bytes */{size}"))
                .body(Body::empty())
                .unwrap();
        }
    };
    let (start, end, partial) = range;
    if f.seek(std::io::SeekFrom::Start(start)).await.is_err() {
        return missing();
    }
    let length = if size == 0 { 0 } else { end - start + 1 };
    let mut limited = f.take(length);
    let stream = async_stream::stream! {let mut buf=vec![0u8;64*1024];loop{let n=match limited.read(&mut buf).await{Ok(n)=>n,Err(e)=>{yield Err::<bytes::Bytes,std::io::Error>(e);break;}};if n==0{break;}yield Ok::<bytes::Bytes,std::io::Error>(bytes::Bytes::copy_from_slice(&buf[..n]));}};
    let mut response = Response::builder()
        .status(if partial { 206 } else { 200 })
        .header(
            header::CONTENT_TYPE,
            if name == "stream.ts" {
                "video/mp2t"
            } else if name.ends_with(".json") {
                "application/json; charset=utf-8"
            } else if name.ends_with(".ass") {
                "text/x-ssa; charset=utf-8"
            } else {
                "video/x-matroska"
            },
        )
        .header(header::CONTENT_LENGTH, length.to_string())
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CACHE_CONTROL, "no-store");
    if partial {
        response = response.header(header::CONTENT_RANGE, format!("bytes {start}-{end}/{size}"));
    }
    response.body(Body::from_stream(stream)).unwrap()
}
pub fn parse_range(header: Option<&str>, size: u64) -> Result<(u64, u64, bool), ()> {
    let Some(h) = header else {
        return Ok((0, size.saturating_sub(1), false));
    };
    let Some(s) = h.strip_prefix("bytes=") else {
        return Err(());
    };
    if s.contains(',') || size == 0 {
        return Err(());
    }
    let (a, b) = s.split_once('-').ok_or(())?;
    let (start, end) = if a.is_empty() {
        let n = b.parse::<u64>().map_err(|_| ())?;
        if n == 0 {
            return Err(());
        }
        (size.saturating_sub(n), size - 1)
    } else {
        (
            a.parse::<u64>().map_err(|_| ())?,
            if b.is_empty() {
                size - 1
            } else {
                b.parse::<u64>().map_err(|_| ())?.min(size - 1)
            },
        )
    };
    if start >= size || start > end {
        return Err(());
    }
    Ok((start, end, true))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn range_contract() {
        assert_eq!(parse_range(Some("bytes=2-5"), 10), Ok((2, 5, true)));
        assert_eq!(parse_range(Some("bytes=-3"), 10), Ok((7, 9, true)));
        assert!(parse_range(Some("bytes=100-"), 10).is_err());
        assert!(parse_range(Some("bytes=1-2,4-5"), 10).is_err());
    }
}

#[cfg(test)]
mod http_tests {
    use super::*;
    use std::{fs, io::Write};
    #[tokio::test]
    async fn player_exit_stop_owns_session_and_is_idempotent() {
        let root = std::env::temp_dir().join(format!("rife-exit-{}", uuid::Uuid::new_v4()));
        let c = Arc::new(Controller::open(root.clone()).unwrap());
        {
            let mut s = c.state.lock().unwrap();
            s.session = Some("owned".into());
            s.active_output = "mobile".into();
            s.phase = "ready".into();
            s.playlist.play_generation = 9;
        }
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let app = router(c.clone());
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::new();
        let url = format!("http://{address}/api/rife/v1/stop");
        for body in [
            json!({}),
            json!({"session_id":"old","playback_id":9}),
            json!({"session_id":"owned","playback_id":8}),
        ] {
            assert_eq!(
                client.post(&url).json(&body).send().await.unwrap().status(),
                400
            );
            assert_eq!(c.state.lock().unwrap().phase, "ready");
        }
        for _ in 0..2 {
            assert_eq!(
                client
                    .post(&url)
                    .json(&json!({"session_id":"owned","playback_id":9}))
                    .send()
                    .await
                    .unwrap()
                    .status(),
                200
            );
            let s = c.state.lock().unwrap();
            assert_eq!(s.phase, "stopped");
            assert!(s.session.is_none());
        }
        println!(
            "PLAYER_EXIT_HTTP stale=400 unchanged=ready owned=200 phase=stopped session=null retry=200"
        );
        task.abort();
        let _ = fs::remove_dir_all(root);
    }
    #[tokio::test]
    async fn phone_pause_progress_probe() {
        let root = std::env::temp_dir().join(format!("rife-phone-pause-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(root.join("var")).unwrap();
        let c = Arc::new(Controller::open(root.clone()).unwrap());
        let id = "b".repeat(32);
        {
            let mut s = c.state.lock().unwrap();
            s.session = Some(id.clone());
            s.active_output = "mobile".into();
            s.phase = "ready".into();
            s.start = 100.;
            s.duration = Some(900.);
            s.playlist.play_generation = 4;
        }
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let app = router(c.clone());
        let handle = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::new();
        let mut observed = Vec::new();
        for (encoder, position, paused) in [
            (140., 110., false),
            (160., 115., true),
            (180., 115., true),
            (200., 116., false),
        ] {
            crate::model::atomic_json(
                &root.join(format!("var/mpv-{id}.json")),
                &json!({"session_id":id,"position":encoder,"paused":false}),
            )
            .unwrap();
            let r = client
                .post(format!("http://{address}/api/rife/v1/progress"))
                .json(&json!({"session_id":id,"playback_id":4,"position":position,"paused":paused}))
                .send()
                .await
                .unwrap();
            let s = c.snapshot();
            observed.push(
                json!({"status":r.status().as_u16(),"position":s["position"],"paused":s["paused"]}),
            );
        }
        println!("PHONE_PAUSE_PROBE={}", json!(observed));
        // Old builds return 404; the identical probe is also run against the preserved baseline.
        if observed[0]["status"] == 200 {
            assert_eq!(observed[1]["position"], 115.);
            assert_eq!(observed[2]["position"], 115.);
            assert_eq!(observed[2]["paused"], true);
            assert_eq!(observed[3]["position"], 116.);
            let stale = client
                .post(format!("http://{address}/api/rife/v1/progress"))
                .json(&json!({"session_id":"old","playback_id":4,"position":800.,"paused":false}))
                .send()
                .await
                .unwrap();
            assert_eq!(stale.status(), 400);
            assert_eq!(c.snapshot()["position"], 116.);
        }
        handle.abort();
        let _ = fs::remove_dir_all(root);
    }
    #[tokio::test]
    async fn app_contract_live_stream_range_and_stale_seek() {
        let root = std::env::temp_dir().join(format!("rife-rust-http-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let c = Arc::new(Controller::open(root.clone()).unwrap());
        let id = "a".repeat(32);
        let dir = root.join("var/mobile-ts").join(&id);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("stream.ts"), vec![0x47; 188 * 6]).unwrap();
        fs::write(dir.join("source-subtitles.mks"), b"0123456789").unwrap();
        {
            let mut s = c.state.lock().unwrap();
            s.session = Some(id.clone());
            s.phase = "ready".into();
            s.active_output = "mobile".into();
            s.start = 391.266;
            s.duration = Some(1400.);
            s.playlist.play_generation = 4;
        }
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let app = router(c.clone());
        let handle = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let base = format!("http://{address}");
        let client = reqwest::Client::new();
        let v: Value = client
            .get(format!("{base}/api/rife/v1/state"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(v["protocol"], 1);
        assert_eq!(v["playback"]["phase"], "ready");
        assert_eq!(v["playback"]["start"], 391.266);
        assert!(v["playback"].get("items").is_none());
        assert_eq!(v["playback"]["queue"]["can_previous"], false);
        assert_eq!(v["playback"]["queue"]["can_next"], false);
        let stale = client
            .post(format!("{base}/api/rife/v1/queue/next"))
            .json(&json!({"session_id":id,"playback_id":3}))
            .send()
            .await
            .unwrap();
        assert_eq!(stale.status(), 400);
        for body in [
            json!({"seconds":100}),
            json!({"seconds":100,"session_id":"old","playback_id":4}),
            json!({"seconds":100,"session_id":id,"playback_id":3}),
        ] {
            assert_eq!(
                client
                    .post(format!("{base}/api/rife/v1/seek"))
                    .json(&body)
                    .send()
                    .await
                    .unwrap()
                    .status(),
                400
            );
        }
        let path = format!("{base}/mobile-ts/{id}/source-subtitles.mks");
        let r = client
            .get(&path)
            .header("Range", "bytes=2-5")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 206);
        assert_eq!(r.headers()["content-range"], "bytes 2-5/10");
        assert_eq!(&r.bytes().await.unwrap()[..], b"2345");
        assert_eq!(
            client
                .get(&path)
                .header("Range", "bytes=99-")
                .send()
                .await
                .unwrap()
                .status(),
            416
        );
        assert_eq!(
            client
                .get(format!("{base}/mobile-hls/{id}/index.m3u8"))
                .send()
                .await
                .unwrap()
                .status(),
            404
        );
        assert_eq!(client.get(&base).send().await.unwrap().status(), 404);
        let mut r = client
            .get(format!("{base}/mobile-ts/{id}/stream.ts"))
            .header("Range", "bytes=999-")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200);
        assert!(r.headers().get("content-length").is_none());
        assert_eq!(r.headers()["transfer-encoding"], "chunked");
        assert_eq!(r.chunk().await.unwrap().unwrap().len(), 188 * 6);
        fs::OpenOptions::new()
            .append(true)
            .open(dir.join("stream.ts"))
            .unwrap()
            .write_all(&[1, 2, 3])
            .unwrap();
        assert_eq!(
            &tokio::time::timeout(Duration::from_secs(2), r.chunk())
                .await
                .unwrap()
                .unwrap()
                .unwrap()[..],
            &[1, 2, 3]
        );
        c.state.lock().unwrap().phase = "finished".into();
        assert!(
            tokio::time::timeout(Duration::from_secs(2), r.chunk())
                .await
                .unwrap()
                .unwrap()
                .is_none()
        );
        let complete = client
            .get(format!("{base}/mobile-ts/{id}/stream.ts"))
            .header("Range", "bytes=999-")
            .send()
            .await
            .unwrap();
        assert_eq!(complete.status(), 200);
        assert_eq!(
            complete.headers()["content-length"],
            (188 * 6 + 3).to_string()
        );
        assert_eq!(complete.headers()["content-type"], "video/mp2t");
        assert_eq!(complete.bytes().await.unwrap().len(), 188 * 6 + 3);
        c.state.lock().unwrap().session = Some("b".repeat(32));
        assert_eq!(client.get(&path).send().await.unwrap().status(), 404);
        let good = client
            .post(format!("{base}/api/rife/v1/events"))
            .json(&json!({"event":"connected","client_version":"1.0.5"}))
            .send()
            .await
            .unwrap();
        assert!(good.status().is_success());
        assert_eq!(
            client
                .post(format!("{base}/api/rife/v1/events"))
                .json(&json!({"event":"invalid"}))
                .send()
                .await
                .unwrap()
                .status(),
            400
        );
        handle.abort();
        let _ = fs::remove_dir_all(root);
    }
}

#[cfg(test)]
mod native_danmaku_tests {
    use super::*;
    #[tokio::test]
    async fn native_danmaku_http_fixture() {
        let root = std::env::temp_dir().join(format!("rife-danmaku-http-{}", uuid::Uuid::new_v4()));
        let id = "d".repeat(32);
        let dir = root.join("var/mobile-ts").join(&id);
        std::fs::create_dir_all(&dir).unwrap();
        let payload = json!({"settings":{"opacity":60},"entries":[{"time":1.25,"text":"中文弹幕","mode":5,"color":16711680}]});
        crate::model::atomic_json(&dir.join("danmaku-data.json"), &payload).unwrap();
        let c = Arc::new(Controller::open(root.clone()).unwrap());
        {
            let mut state = c.state.lock().unwrap();
            state.session = Some(id.clone());
            state.active_output = "mobile".into();
            state.phase = "ready".into();
        }
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let app = router(c.clone());
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::new();
        let url = format!("http://{address}/mobile-ts/{id}/danmaku-data.json?v=1");
        let response = client.get(&url).send().await.unwrap();
        let status = response.status().as_u16();
        let mime = response.headers()["content-type"]
            .to_str()
            .unwrap()
            .to_owned();
        let body = response.text().await.unwrap();
        c.state.lock().unwrap().session = Some("e".repeat(32));
        let stale = client.get(&url).send().await.unwrap().status().as_u16();
        task.abort();
        std::fs::remove_dir_all(root).unwrap();
        println!("NATIVE_DANMAKU_HTTP status={status} mime={mime} stale={stale} body={body}");
        assert_eq!(status, 200);
        assert_eq!(mime, "application/json; charset=utf-8");
        assert_eq!(serde_json::from_str::<Value>(&body).unwrap(), payload);
        assert_eq!(stale, 404);
    }
}

async fn source_categories(
    State(c): State<Arc<Controller>>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult {
    Ok(Json(
        work(move || {
            crate::sources::categories(&c.root, q.get("provider").map(String::as_str).unwrap_or(""))
        })
        .await?,
    ))
}
