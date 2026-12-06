//! Official catalog adapters, independent of the playback resolver.
use crate::online::{client, official, strip_tags};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::collections::HashSet;

const QQ: &str = "https://pbaccess.video.qq.com/trpc.";
fn rows(v: &Value) -> Vec<Value> {
    v.as_array().cloned().unwrap_or_default()
}
fn string(v: &Value) -> String {
    v.as_str().map(String::from).unwrap_or_else(|| {
        if v.is_number() {
            v.to_string()
        } else {
            String::new()
        }
    })
}
fn title(v: &Value) -> String {
    strip_tags(&string(v)).trim().into()
}
fn preview(t: &str) -> bool {
    ["预告", "花絮", "片段", "解说", "混剪"]
        .iter()
        .any(|s| t.contains(s))
}
fn unique(mut values: Vec<Value>, key: &str) -> Vec<Value> {
    let mut ids = HashSet::new();
    values
        .retain(|v| !preview(v["title"].as_str().unwrap_or("")) && ids.insert(v[key].to_string()));
    values
}
fn ep(number: &Value, name: &Value, url: String) -> Value {
    let n = title(number);
    let t = title(name);
    json!({"title":format!("{n} {t}").trim(),"label":format!("{n} {t}").trim(),"url":url})
}
fn post(url: String, body: Value, origin: &str) -> Result<Value> {
    Ok(client()?
        .post(url)
        .header("Origin", origin)
        .header("Referer", origin)
        .json(&body)
        .send()?
        .error_for_status()?
        .json()?)
}
fn get(url: &str, params: &[(&str, String)], origin: &str) -> Result<Value> {
    Ok(client()?
        .get(url)
        .query(params)
        .header("Referer", origin)
        .send()?
        .error_for_status()?
        .json()?)
}
fn initial(url: &str, params: &[(&str, String)]) -> Result<Value> {
    let text = client()?
        .get(url)
        .query(params)
        .send()?
        .error_for_status()?
        .text()?;
    let tail = text
        .split_once("window.__INITIAL_DATA__")
        .context("Page did not include catalog data")?
        .1;
    let tail = tail
        .trim_start()
        .strip_prefix('=')
        .context("Invalid catalog data")?
        .trim_start();
    serde_json::Deserializer::from_str(tail)
        .into_iter::<Value>()
        .next()
        .context("No JSON data")?
        .map_err(Into::into)
}
pub fn search(provider: &str, keyword: &str) -> Result<Value> {
    if keyword.trim().is_empty() || keyword.chars().count() > 100 {
        bail!("Search requires 1..100 characters");
    }
    let mut result = Vec::new();
    match provider {
        "tencent" => {
            let p = post(
                format!("{QQ}videosearch.mobile_search.MultiTerminalSearch/MbSearch?vplatform=2"),
                json!({"version":"25071701","clientType":1,"uuid":uuid::Uuid::new_v4(),"query":keyword,"pagenum":0,"pagesize":30,"isPrefetch":true,"isneedQc":true,"extraInfo":{"multi_terminal_pc":"1","themeType":"1","sugRelatedIds":"{}"}}),
                "https://v.qq.com",
            )?;
            if p["ret"] != 0 {
                bail!("Tencent search failed");
            }
            let mut boxes = rows(&p["data"]["areaBoxList"]);
            boxes.push(p["data"]["normalList"].clone());
            for b in boxes {
                for item in rows(&b["itemList"]) {
                    let id = string(&item["doc"]["id"]);
                    let info = &item["videoInfo"];
                    let name = title(&info["title"]);
                    let sites = rows(&info["playSites"]);
                    if id.len() != 15
                        || !id.bytes().all(|c| c.is_ascii_alphanumeric())
                        || name.is_empty()
                        || info["playFlag"] == 2
                        || !sites.is_empty() && !sites.iter().any(|s| s["enName"] == "qq")
                    {
                        continue;
                    }
                    result.push(json!({"id":id,"title":name,"detail":info["typeName"],"cover":info["imgUrl"]}));
                }
            }
        }
        "iqiyi" => {
            let p = get(
                "https://mesh.if.iqiyi.com/portal/lw/search/homePageV3",
                &[
                    ("key", keyword.into()),
                    ("pageNum", "1".into()),
                    ("pageSize", "25".into()),
                ],
                "https://www.iqiyi.com",
            )?;
            for card in rows(&p["data"]["templates"]) {
                let a = &card["albumInfo"];
                let page = string(&a["pageUrl"]);
                if a["siteId"] != "iqiyi" || !official(&page) {
                    continue;
                }
                let mut episodes = Vec::new();
                for v in rows(&a["videos"]) {
                    let url = string(&v["pageUrl"]);
                    if official(&url)
                        && string(&v["number"]).parse::<u32>().is_ok_and(|n| n > 0)
                        && !preview(&title(&v["title"]))
                    {
                        episodes.push(ep(&v["number"], &v["subtitle"], url));
                    }
                }
                if episodes.is_empty() {
                    episodes.push(ep(&json!("正片"), &Value::Null, page.clone()));
                }
                result.push(json!({"id":page,"title":title(&a["title"]),"cover":a["img"],"episodes":episodes}));
            }
        }
        "youku" => {
            let p = initial(
                "https://search.youku.com/search_video",
                &[("keyword", keyword.into())],
            )?;
            for card in rows(&p["pageComponentList"]) {
                let a = &card["commonData"];
                let page = string(&a["leftButtonDTO"]["action"]["value"]);
                if string(&a["isYouku"]) != "1" || !official(&page) {
                    continue;
                }
                result.push(json!({"id":page,"title":title(&a["titleDTO"]["displayName"]),"detail":title(&a["feature"]),"cover":a["posterDTO"]["vThumbUrl"]}));
            }
        }
        "mgtv" => {
            let p = get(
                "https://mobileso.bz.mgtv.com/pc/search/v1",
                &[
                    ("q", keyword.into()),
                    ("pn", "1".into()),
                    ("pc", "20".into()),
                ],
                "https://www.mgtv.com",
            )?;
            if p["code"] != 200 || p["data"]["forbidden"] == true {
                bail!("MGTV search unavailable");
            }
            for card in rows(&p["data"]["contents"]) {
                let a = &card["data"];
                let variants = if a["sourceList"].is_array() {
                    vec![a.clone()]
                } else {
                    rows(&a["yearList"])
                };
                for v in variants {
                    for source in rows(&v["sourceList"]) {
                        if source["source"] != "imgo" {
                            continue;
                        }
                        let id = string(&source["vid"]);
                        if id.is_empty() || !id.bytes().all(|c| c.is_ascii_digit()) {
                            continue;
                        }
                        result.push(json!({"id":id,"title":title(if v["title"].is_null(){&a["title"]}else{&v["title"]}),"detail":v["playTime"],"cover":v["pic"]}));
                        break;
                    }
                }
            }
        }
        _ => bail!("Unknown catalog provider"),
    }
    Ok(json!({"items":unique(result,"id")}))
}
pub fn episodes(provider: &str, id: &str) -> Result<Value> {
    let mut result = Vec::new();
    match provider {
        "tencent" => {
            if id.len() != 15 || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
                bail!("Invalid Tencent ID");
            }
            let fetch = |context: String| -> Result<Vec<Value>> {
                let p = post(
                    format!(
                        "{QQ}universal_backend_service.page_server_rpc.PageServer/GetPageData?video_appid=3000010&vversion_name=8.2.96&vversion_platform=2"
                    ),
                    json!({"has_cache":1,"page_params":{"req_from":"web_vsite","page_id":"vsite_episode_list","page_type":"detail_operation","id_type":"1","page_size":"","cid":id,"vid":"","lid":"","page_num":"","page_context":context,"detail_page_type":"1"}}),
                    "https://v.qq.com",
                )?;
                if p["ret"] != 0 {
                    bail!("Tencent episode request failed");
                }
                Ok(rows(&p["data"]["module_list_datas"])
                    .iter()
                    .flat_map(|g| rows(&g["module_datas"]))
                    .collect())
            };
            let initial = fetch(format!(
                "cid={id}&detail_page_type=1&req_from=web_vsite&req_from_second_type=&req_type=0"
            ))?;
            let mut all = initial.clone();
            let mut contexts = HashSet::new();
            for m in initial {
                if let Some(tabs) = m["module_params"]["tabs"].as_str()
                    && let Ok(tabs) = serde_json::from_str::<Value>(tabs)
                {
                    for t in rows(&tabs) {
                        if let Some(context) = t["page_context"].as_str()
                            && contexts.insert(context.to_string())
                        {
                            all.extend(fetch(context.into())?);
                        }
                    }
                }
            }
            for m in all {
                for i in rows(&m["item_data_lists"]["item_datas"]) {
                    let p = &i["item_params"];
                    let vid = string(&p["vid"]);
                    if vid.is_empty()
                        || !vid.bytes().all(|c| c.is_ascii_alphanumeric())
                        || ["1", "true"].contains(&string(&p["is_trailer"]).as_str())
                        || preview(&format!(
                            "{} {}",
                            title(&p["title"]),
                            title(&p["video_subtitle"])
                        ))
                    {
                        continue;
                    }
                    result.push(ep(
                        &p["title"],
                        &p["video_subtitle"],
                        format!("https://v.qq.com/x/cover/{id}/{vid}.html"),
                    ));
                }
            }
            result.sort_by_key(|v| {
                v["title"]
                    .as_str()
                    .unwrap_or("")
                    .split_whitespace()
                    .next()
                    .and_then(|s| s.parse::<u32>().ok())
                    .unwrap_or(u32::MAX)
            });
        }
        "youku" => {
            if !id.starts_with("https://v.youku.com/") {
                bail!("Invalid Youku page");
            }
            let p = initial(id, &[])?;
            for m in rows(&p["moduleList"]) {
                for c in rows(&m["components"]) {
                    if c["stageTabType"].is_null() {
                        continue;
                    }
                    for i in rows(&c["itemList"]) {
                        let action = &i["action"];
                        let vid = string(&action["value"]);
                        if action["type"] != "JUMP_TO_VIDEO"
                            || i["episodeInfo"]["isZp"] != true
                            || preview(&title(&i["title"]))
                            || !vid
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b"_-=".contains(&b))
                        {
                            continue;
                        }
                        result.push(ep(
                            &i["stage"],
                            &i["title"],
                            format!("https://v.youku.com/v_show/id_{vid}.html"),
                        ));
                    }
                }
            }
            if result.is_empty() && p["pageMap"]["extra"]["videoType"] == "正片" {
                result.push(ep(&json!("正片"), &Value::Null, id.into()));
            }
        }
        "mgtv" => {
            let vid = if id.bytes().all(|c| c.is_ascii_digit()) {
                id.to_string()
            } else {
                url::Url::parse(id)?
                    .path()
                    .rsplit('/')
                    .next()
                    .unwrap_or("")
                    .trim_end_matches(".html")
                    .to_string()
            };
            if vid.is_empty() || !vid.bytes().all(|c| c.is_ascii_digit()) {
                bail!("Invalid MGTV video ID");
            }
            let mut pages = 1;
            let mut page = 1;
            while page <= pages {
                let p = get(
                    "https://pcweb.api.mgtv.com/episode/list",
                    &[
                        ("video_id", vid.clone()),
                        ("page", page.to_string()),
                        ("size", "50".into()),
                    ],
                    "https://www.mgtv.com",
                )?;
                if p["code"] != 200 {
                    bail!("MGTV episode request failed");
                }
                if page == 1 {
                    pages = p["data"]["total_page"]
                        .as_u64()
                        .or_else(|| {
                            p["data"]["total_page"]
                                .as_str()
                                .and_then(|s| s.parse().ok())
                        })
                        .unwrap_or(1)
                        .min(20);
                }
                for i in rows(&p["data"]["list"]) {
                    if string(&i["isIntact"]) != "1"
                        || preview(&format!("{} {}", title(&i["t2"]), title(&i["t3"])))
                    {
                        continue;
                    }
                    let raw = string(&i["url"]);
                    let url = if raw.starts_with('/') {
                        format!("https://www.mgtv.com{raw}")
                    } else {
                        format!(
                            "https://www.mgtv.com/b/{}/{}.html",
                            string(&i["clip_id"]),
                            string(&i["video_id"])
                        )
                    };
                    result.push(ep(&i["t1"], &i["t2"], url));
                }
                page += 1;
            }
        }
        "iqiyi" => {
            if !official(id) {
                bail!("Invalid iQiyi URL");
            }
            result.push(ep(&json!("正片"), &Value::Null, id.into()));
        }
        _ => bail!("Unknown catalog provider"),
    }
    Ok(json!({"items":unique(result,"url")}))
}
