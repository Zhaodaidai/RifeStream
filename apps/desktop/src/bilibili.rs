//! Bilibili catalog requests use the site's WBI signed search endpoint.
use anyhow::{Context, Result, bail};
use reqwest::blocking::Client;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    time::{SystemTime, UNIX_EPOCH},
};
const ORIGIN: &str = "https://www.bilibili.com/";
const API: &str = "https://api.bilibili.com";
fn get(c: &Client, endpoint: &str, cookie: &str) -> Result<Value> {
    Ok(c.get(format!("{API}{endpoint}"))
        .header("Referer", ORIGIN)
        .header("Cookie", cookie)
        .send()?
        .error_for_status()?
        .json()?)
}
fn encode(text: &str) -> String {
    url::form_urlencoded::byte_serialize(text.as_bytes())
        .collect::<String>()
        .replace('+', "%20")
        .replace('*', "%2A")
}
fn sign(mut params: BTreeMap<String, String>, key: &str, timestamp: u64) -> String {
    params.insert("wts".into(), timestamp.to_string());
    let query = params
        .into_iter()
        .map(|(k, v)| {
            format!(
                "{}={}",
                encode(&k),
                encode(
                    &v.chars()
                        .filter(|c| !"!'()*".contains(*c))
                        .collect::<String>()
                )
            )
        })
        .collect::<Vec<_>>()
        .join("&");
    format!("{query}&w_rid={:x}", md5::compute(format!("{query}{key}")))
}
fn key(v: &Value) -> Result<String> {
    let mut keys = String::new();
    for field in ["img_url", "sub_url"] {
        let value = v["data"]["wbi_img"][field]
            .as_str()
            .context("B 站未返回 WBI 签名信息")?;
        keys.push_str(
            value
                .rsplit('/')
                .next()
                .unwrap_or("")
                .split('.')
                .next()
                .unwrap_or(""),
        );
    }
    let chars: Vec<_> = keys.chars().collect();
    let order = [
        46, 47, 18, 2, 53, 8, 23, 32, 15, 50, 10, 31, 58, 3, 45, 35, 27, 43, 5, 49, 33, 9, 42, 19,
        29, 28, 14, 39, 12, 38, 41, 13,
    ];
    order
        .into_iter()
        .map(|i| chars.get(i).copied().context("B 站 WBI 签名长度异常"))
        .collect()
}
fn search_all(c: &Client, keyword: &str, cookie: &str) -> Result<Value> {
    let v = get(c, &format!("/x/web-interface/search/all/v2?keyword={}", encode(keyword)), cookie)?;
    if v["code"] != 0 {
        bail!("B站备用搜索接口错误 {}：{}", v["code"], v["message"]);
    }
    let mut rows = Vec::new();
    let mut seen = HashSet::new();
    if let Some(groups) = v["data"]["result"].as_array() {
        for group in groups {
            if !matches!(group["result_type"].as_str().unwrap_or_default(), "media_bangumi" | "media_ft") { continue; }
            if let Some(items) = group["data"].as_array() {
                for item in items {
                    let id = item["season_id"].as_u64().or_else(|| item["pgc_season_id"].as_u64())
                        .map(|id| id.to_string())
                        .or_else(|| item["season_id"].as_str().map(String::from)).unwrap_or_default();
                    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) || !seen.insert(id.clone()) { continue; }
                    let cover = item["cover"].as_str().or_else(|| item["cover_url"].as_str()).unwrap_or("");
                    rows.push(json!({"id":id,"title":crate::online::strip_tags(item["title"].as_str().unwrap_or("")),"cover":crate::artwork::normalize(cover),"detail":item["index_show"],"provider":"bilibili"}));
                }
            }
        }
    }
    Ok(json!({"items": rows}))
}
pub fn search(keyword: &str) -> Result<Value> {
    anyhow::ensure!(
        !keyword.trim().is_empty() && keyword.chars().count() <= 100,
        "Search requires 1..100 characters"
    );
    let c = crate::online::client()?;
    let spi = get(&c, "/x/frontend/finger/spi", "")?;
    let cookie = spi["data"]["b_3"]
        .as_str()
        .map(|b| format!("buvid3={b}"))
        .unwrap_or_default();
    let mixin = key(&get(&c, "/x/web-interface/nav", &cookie)?)?;
    let mut rows = Vec::new();
    let mut seen = HashSet::new();
    for kind in ["media_bangumi", "media_ft"] {
        let params = BTreeMap::from([
            ("keyword".into(), keyword.into()),
            ("search_type".into(), kind.into()),
        ]);
        let query = sign(
            params,
            &mixin,
            SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(),
        );
        let v = get(
            &c,
            &format!("/x/web-interface/wbi/search/type?{query}"),
            &cookie,
        )?;
        if v["code"] != 0 {
            bail!("B 站搜索接口错误 {}：{}", v["code"], v["message"]);
        }
        if v["data"]["v_voucher"].is_string() {
            // WBI search may challenge unauthenticated clients. Fall back to
            // Bilibili's public all-search response and keep only catalog cards.
            return search_all(&c, keyword, &cookie);
        }
        if let Some(items) = v["data"]["result"].as_array() {
            for item in items {
                let id = item["season_id"]
                    .as_str()
                    .map(String::from)
                    .unwrap_or_else(|| item["season_id"].to_string());
                if !id.bytes().all(|b| b.is_ascii_digit()) || !seen.insert(id.clone()) {
                    continue;
                }
                rows.push(json!({"id":id,"title":crate::online::strip_tags(item["title"].as_str().unwrap_or("")),"cover":crate::artwork::normalize(item["cover"].as_str().unwrap_or("")),"detail":item["index_show"],"provider":"bilibili"}));
            }
        }
    }
    Ok(json!({"items":rows}))
}
pub fn season(id: &str, episode: bool) -> Result<Value> {
    anyhow::ensure!(
        !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()),
        "Invalid Bilibili media ID"
    );
    let v = get(
        &crate::online::client()?,
        &format!(
            "/pgc/view/web/season?{}={id}",
            if episode { "ep_id" } else { "season_id" }
        ),
        "",
    )?;
    if v["code"] != 0 {
        bail!("B 站分集接口错误 {}：{}", v["code"], v["message"]);
    }
    Ok(v["result"].clone())
}
pub fn episodes(id: &str) -> Result<Value> {
    let v = season(id, false)?;
    episode_rows(&v, id)
}
fn episode_rows(v: &Value, id: &str) -> Result<Value> {
    let rows=v["episodes"].as_array().context("No episodes returned")?.iter().filter(|i| i["id"].is_u64() && !i["badge"].as_str().unwrap_or("").contains("预告")).map(|i|json!({"url":format!("https://www.bilibili.com/bangumi/play/ep{}",i["id"]),"title":format!("{} {}",i["title"].as_str().unwrap_or(""),i["long_title"].as_str().unwrap_or("")).trim(),"id":i["id"],"cover":crate::artwork::normalize(v["cover"].as_str().unwrap_or("")),"online_work":{"title":v["title"],"cover":v["cover"],"provider":"bilibili","id":id}})).collect::<Vec<_>>();
    Ok(json!({"items":rows}))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn numbered_trailer_does_not_shadow_full_episode() {
        let season = json!({"title":"凡人修仙传","episodes":[
            {"id":788468,"title":"124","long_title":"星海飞驰48","badge":"预告","duration":28000},
            {"id":785563,"title":"124","long_title":"星海飞驰48","badge":"会员","duration":1294080},
            {"id":733316,"title":"1","badge":"","duration":1200000}
        ]});
        let rows = episode_rows(&season, "28747").unwrap();
        let items = rows["items"].as_array().unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(
            items[0]["url"],
            "https://www.bilibili.com/bangumi/play/ep785563"
        );
        assert_eq!(items[1]["id"], 733316);
    }
    #[test]
    fn wbi_reference_vector() {
        let nav = json!({"data":{"wbi_img":{"img_url":"https://i0.hdslb.com/bfs/wbi/7cd084941338484aae1ad9425b84077c.png","sub_url":"https://i0.hdslb.com/bfs/wbi/4932caff0ff746eab6f01bf08b70ac45.png"}}});
        let k = key(&nav).unwrap();
        assert_eq!(k.len(), 32);
        let q = sign(
            BTreeMap::from([("keyword".into(), "凡人 修仙传!*".into())]),
            &k,
            1700000000,
        );
        assert!(q.contains("%20"));
        assert!(!q.contains('+'));
        assert!(!q.contains("%21"));
        assert!(q.ends_with(&format!(
            "{:x}",
            md5::compute(format!(
                "keyword={}&wts=1700000000{k}",
                encode("凡人 修仙传")
            ))
        )));
    }
}
