"""Search platform catalogs and resolve official playback pages."""

from concurrent.futures import ThreadPoolExecutor
import hashlib
from html import unescape
import json
import os
import re
from subprocess import TimeoutExpired
import time
from urllib.parse import quote, urlencode, urlsplit
from urllib.request import Request, urlopen
from urllib.error import HTTPError
from uuid import uuid4

from rife.paths import VAR


PROVIDERS = {"bilibili": "哔哩哔哩", "tencent": "腾讯视频", "iqiyi": "爱奇艺"}
RESOLVER_KEY = VAR / "coffee.key"
CONFIG_FILE = VAR / "resolvers.json"
ROUTES = {
    "coffee": ("Coffee", "https://coffee.1ljx.com:32000/api/"),
    "vip": ("VIP", "https://vip-api.1ljx.com/api/"),
}


def resolver_config():
    if CONFIG_FILE.is_file():
        return json.loads(CONFIG_FILE.read_text(encoding="utf-8"))
    return {"active": "coffee", "fallback": True, "keys": {}}


def route_key(config, route):
    key = os.environ.get("RIFE_COFFEE_KEY" if route == "coffee" else "RIFE_VIP_KEY", "").strip()
    if key:
        return key
    key = config.get("keys", {}).get(route, "")
    path = RESOLVER_KEY if route == "coffee" else VAR / "vip-api.key"
    return key or (path.read_text(encoding="utf-8-sig").strip() if path.is_file() else "")


def resolver_links(config=None):
    config = resolver_config() if config is None else config
    if "endpoint" in config:
        return {"endpoint": config["endpoint"], "fallback_endpoint": config.get("fallback_endpoint", ""),
                "require_4k": config.get("require_4k", False)}
    route = config.get("active", "coffee")
    key = route_key(config, route)
    coffee_key = route_key(config, "coffee")
    return {
        "endpoint": ROUTES[route][1] + "?4k&" + urlencode({"key": key}) + "&url=" if key else "",
        "fallback_endpoint": ROUTES["coffee"][1] + "?" + urlencode({"key": coffee_key}) + "&url="
            if coffee_key and config.get("fallback", True) else "",
        "require_4k": config.get("require_4k", False),
    }


def validate_resolver_link(value, *, optional=False):
    if not isinstance(value, str):
        raise ValueError("请输入完整解析接口链接")
    value = value.strip()
    if not value and optional:
        return ""
    try:
        parsed = urlsplit(value)
        valid = (parsed.scheme in {"http", "https"} and parsed.hostname and not parsed.username
                 and not parsed.fragment and not any(c.isspace() for c in value)
                 and len(value) <= 8192 and value.endswith(("?url=", "&url=")))
        parsed.port
    except ValueError:
        valid = False
    if not valid:
        raise ValueError("解析接口须为 HTTP/HTTPS 完整链接，并以 ?url= 或 &url= 结尾")
    return value


def public_resolvers():
    return resolver_links()


def save_resolvers(body):
    from rife.sessions import atomic_json
    config = {
        "endpoint": validate_resolver_link(body.get("endpoint")),
        "fallback_endpoint": validate_resolver_link(body.get("fallback_endpoint", ""), optional=True),
        "require_4k": body.get("require_4k", resolver_config().get("require_4k", False)),
    }
    if not isinstance(config["require_4k"], bool):
        raise ValueError("仅播放 4K 设置无效")
    atomic_json(CONFIG_FILE, config)
    return config


USER_AGENT = (
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 "
    "(KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36"
)
BILI_API = "https://api.bilibili.com"
QQ_RPC = "https://pbaccess.video.qq.com/trpc."
WBI_ORDER = (
    46, 47, 18, 2, 53, 8, 23, 32, 15, 50, 10, 31, 58, 3, 45, 35,
    27, 43, 5, 49, 33, 9, 42, 19, 29, 28, 14, 39, 12, 38, 41, 13,
)


class OnlineError(RuntimeError):
    pass


def read_json(url, *, query=None, body=None, origin=None, headers=None):
    if query:
        url += "?" + urlencode(query, quote_via=quote)
    request_headers = {"User-Agent": USER_AGENT, "Accept": "application/json"}
    if origin:
        request_headers.update({"Origin": origin, "Referer": origin + "/"})
    if body is not None:
        request_headers["Content-Type"] = "application/json"
    request_headers.update(headers or {})
    data = json.dumps(body, ensure_ascii=False).encode() if body is not None else None
    try:
        with urlopen(Request(url, data=data, headers=request_headers), timeout=7) as response:
            payload = json.loads(response.read(8 * 1024 * 1024))
    except HTTPError as exc:
        raise OnlineError(f"上游接口返回 HTTP {exc.code}") from None
    except TimeoutError:
        raise OnlineError("上游接口请求超时") from None
    except (ValueError, OSError):
        raise OnlineError("上游接口暂时无法访问或返回了无效数据") from None
    if not isinstance(payload, dict):
        raise OnlineError("上游接口返回了无效数据")
    return payload


def title(value):
    return unescape(re.sub(r"<[^>]*>", "", str(value or ""))).strip()


def is_preview(*values):
    return any(re.search(r"预告|先导片|抢先看|\b(?:trailer|teaser)\b", title(value), re.IGNORECASE)
               for value in values)


def unique(rows, key):
    found = {}
    for row in rows:
        found.setdefault(row[key], row)
    return list(found.values())


def official_playback_url(url):
    if not isinstance(url, str) or len(url) > 2048:
        return None
    try:
        parsed = urlsplit(url.strip())
    except ValueError:
        return None
    if parsed.scheme not in {"https", "http"}:
        return None
    rules = (
        ({"bilibili.com", "www.bilibili.com", "m.bilibili.com"}, "www.bilibili.com",
         r"/bangumi/play/ep[0-9]+/?"),
        ({"v.qq.com"}, "v.qq.com", r"/x/cover/[a-zA-Z0-9]+(?:/[a-zA-Z0-9]+)?\.html"),
        ({"www.iqiyi.com", "iqiyi.com", "m.iqiyi.com"}, "www.iqiyi.com", r"/v_[a-zA-Z0-9]+\.html"),
    )
    for hosts, host, pattern in rules:
        if parsed.netloc.lower() in hosts and re.fullmatch(pattern, parsed.path):
            return f"https://{host}{parsed.path.rstrip('/')}"
    return None


def search_bilibili(keyword):
    origin = "https://www.bilibili.com"
    base = BILI_API + "/x/web-interface"
    nav = read_json(base + "/nav", origin=origin)
    images = nav.get("data", {}).get("wbi_img", {})
    keys = "".join(str(images.get(key, "")).rsplit("/", 1)[-1].split(".")[0]
                   for key in ("img_url", "sub_url"))
    mixin = "".join(keys[i] for i in WBI_ORDER) if len(keys) > max(WBI_ORDER) else ""

    def search_type(kind):
        query = {"keyword": re.sub(r"[!'()*]", "", keyword), "search_type": kind}
        if mixin:
            query["wts"] = int(time.time())
            signed = urlencode(sorted(query.items()), quote_via=quote)
            query["w_rid"] = hashlib.md5((signed + mixin).encode()).hexdigest()
        payload = read_json(base + "/wbi/search/type", query=query, origin=origin)
        if payload.get("code") != 0:
            raise OnlineError(f"B 站搜索接口暂不可用（{payload.get('code')}）")
        return [
            {"id": str(row["season_id"]), "title": title(row.get("title")),
             "detail": title(row.get("index_show"))}
            for row in (payload.get("data") or {}).get("result") or []
            if row.get("season_id") and row.get("title")
        ]

    with ThreadPoolExecutor(max_workers=2) as pool:
        tasks = [pool.submit(search_type, kind) for kind in ("media_bangumi", "media_ft")]
        return unique((row for task in tasks for row in task.result()), "id")


def bilibili_episodes(season_id):
    payload = read_json(BILI_API + "/pgc/view/web/season", query={"season_id": season_id},
                        origin="https://www.bilibili.com")
    if payload.get("code") != 0:
        raise OnlineError("B 站暂时无法读取这部作品的分集")
    season = payload.get("result") or {}
    return [
        {"label": episode_label(row.get("title"), row.get("long_title")),
         "url": f"https://www.bilibili.com/bangumi/play/ep{row['id']}"}
        for row in season.get("episodes") or []
        if str(row.get("id")).isdigit()
        and row.get("section_type", 0) == 0
        and not is_preview(row.get("badge"), row.get("long_title"), row.get("show_title"))
    ]


def episode_label(number, name):
    number, name = title(number), title(name)
    if number.isdecimal():
        number = f"第 {number} 集"
    return " · ".join(dict.fromkeys(filter(None, (number, name)))) or "正片"


def search_tencent(keyword):
    payload = read_json(
        QQ_RPC + "videosearch.mobile_search.MultiTerminalSearch/MbSearch?vplatform=2",
        body={"version": "25071701", "clientType": 1, "uuid": str(uuid4()), "query": keyword,
              "pagenum": 0, "pagesize": 30, "isPrefetch": True, "isneedQc": True,
              "extraInfo": {"multi_terminal_pc": "1", "themeType": "1", "sugRelatedIds": "{}"}},
        origin="https://v.qq.com",
    )
    if payload.get("ret") != 0:
        raise OnlineError("腾讯视频搜索接口暂不可用")
    data = payload.get("data") or {}
    areas = data.get("areaBoxList") or []
    primary = [box for box in areas if box.get("boxId") == "MainNeed"]
    boxes = primary + [data.get("normalList") or {}] + [box for box in areas if box not in primary]
    results = []
    for box in boxes:
        for item in box.get("itemList") or []:
            info = item.get("videoInfo") or {}
            cid = str((item.get("doc") or {}).get("id", ""))
            name = title(info.get("title"))
            sites = (info.get("playSites") or []) + (info.get("episodeSites") or [])
            if not re.fullmatch(r"[a-zA-Z0-9]{15}", cid) or not name or info.get("playFlag") == 2:
                continue
            if sites and not any(site.get("enName") == "qq" for site in sites):
                continue
            results.append({"id": cid, "title": name, "detail": str(info.get("typeName") or "")})
    results = unique(results, "id")
    results.sort(key=lambda row: (row["title"] != keyword, keyword not in row["title"]))
    return results[:30]


def tencent_episodes(cid):
    def modules(context):
        payload = read_json(
            QQ_RPC + "universal_backend_service.page_server_rpc.PageServer/GetPageData"
            "?video_appid=3000010&vversion_name=8.2.96&vversion_platform=2",
            body={"has_cache": 1, "page_params": {
                "req_from": "web_vsite", "page_id": "vsite_episode_list", "page_type": "detail_operation",
                "id_type": "1", "page_size": "", "cid": cid, "vid": "", "lid": "", "page_num": "",
                "page_context": context, "detail_page_type": "1",
            }},
            origin="https://v.qq.com",
        )
        if payload.get("ret") != 0:
            raise OnlineError("腾讯视频暂时无法读取这部作品的分集")
        return [module for group in (payload.get("data") or {}).get("module_list_datas") or []
                for module in group.get("module_datas") or []]

    initial = modules(f"cid={cid}&detail_page_type=1&req_from=web_vsite&req_from_second_type=&req_type=0")
    contexts = []
    for module in initial:
        tabs = (module.get("module_params") or {}).get("tabs")
        if tabs:
            contexts.extend(tab["page_context"] for tab in json.loads(tabs) if tab.get("page_context"))

    def episodes(page):
        for module in page:
            for item in (module.get("item_data_lists") or {}).get("item_datas") or []:
                params = item.get("item_params") or {}
                vid = str(params.get("vid", ""))
                if (re.fullmatch(r"[a-zA-Z0-9]+", vid)
                        and str(params.get("is_trailer")).lower() not in {"1", "true"}
                        and not is_preview(params.get("title"), params.get("union_title"),
                                           params.get("video_subtitle"), params.get("play_title"))):
                    number = params.get("title") or params.get("union_title")
                    yield {"label": episode_label(number, params.get("video_subtitle")),
                           "url": f"https://v.qq.com/x/cover/{cid}/{vid}.html"}

    rows = []
    if contexts:
        with ThreadPoolExecutor(max_workers=8) as pool:
            for page in pool.map(modules, dict.fromkeys(contexts)):
                rows.extend(episodes(page))
    rows.extend(episodes(initial))
    def episode_order(row):
        match = re.match(r"第 0*(\d+) 集", row["label"])
        return int(match.group(1)) if match else float("inf")

    return sorted(unique(rows, "url"), key=episode_order)


def search_iqiyi(keyword):
    payload = read_json("https://mesh.if.iqiyi.com/portal/lw/search/homePageV3",
                        query={"key": keyword, "pageNum": 1, "pageSize": 25},
                        origin="https://www.iqiyi.com")
    if not isinstance(payload.get("data"), dict):
        raise OnlineError("爱奇艺搜索接口暂不可用")
    results = []
    for card in payload["data"].get("templates") or []:
        album = card.get("albumInfo") or {}
        url = official_playback_url(album.get("pageUrl"))
        name = title(album.get("title"))
        if album.get("siteId") != "iqiyi" or not url or not name:
            continue
        videos = []
        for video in album.get("videos") or []:
            page = official_playback_url(video.get("pageUrl"))
            if (page and str(video.get("number", "")).isdecimal() and int(video["number"]) > 0
                    and not is_preview(video.get("title"), video.get("subtitle"))):
                videos.append({"label": episode_label(video["number"], video.get("subtitle")), "url": page})
        results.append({"id": url, "title": name, "detail": title(album.get("subscriptContent")),
                        "episodes": unique(videos, "url") or [{"label": "正片", "url": url}]})
    return unique(results, "id")


def search(provider, keyword):
    adapters = {"bilibili": search_bilibili, "tencent": search_tencent, "iqiyi": search_iqiyi}
    if provider not in adapters or not 1 <= len(keyword.strip()) <= 100:
        raise ValueError("请选择平台并填写 1 至 100 字的片名")
    results = adapters[provider](keyword.strip())
    return [row for row in results if not is_preview(row.get("title"), row.get("detail"))]


def episodes(provider, media_id):
    if provider == "bilibili" and re.fullmatch(r"[0-9]+", media_id):
        return bilibili_episodes(media_id)
    if provider == "tencent" and re.fullmatch(r"[a-zA-Z0-9]{15}", media_id):
        return tencent_episodes(media_id)
    raise ValueError("无效的作品编号")


def resolve_playback(url, *, prepared=False):
    config = resolver_config()
    links = resolver_links(config)
    endpoint = links["endpoint"]
    if not endpoint:
        raise OnlineError("请在顶栏解析接口管理中填写完整接口链接")
    official = official_playback_url(url)
    if not official:
        raise ValueError("需要哔哩哔哩、腾讯视频或爱奇艺的官方播放链接")
    from rife.stream import DASH_USER_AGENT, DEFAULT_USER_AGENT, inspect_input
    endpoints = list(dict.fromkeys(filter(None, (endpoint, links["fallback_endpoint"]))))
    resolutions = []
    failures = []
    for candidate in endpoints:
        name = urlsplit(candidate).hostname or "解析接口"
        try:
            direct = resolver_media(official, candidate)
        except OnlineError as exc:
            failures.append(f"{name}：{exc}")
            continue
        # Retry the same media URL before abandoning a transient CDN/probe failure.
        # No new resolver request or quality change is needed for this retry.
        agent = DASH_USER_AGENT if urlsplit(direct).path.lower().endswith(".mpd") else DEFAULT_USER_AGENT
        for timeout in (8, 12):
            try:
                headers = [f"User-Agent: {agent}"]
                inspected = inspect_input(direct, headers, timeout=timeout)
                info = inspected.info
                if links.get("require_4k") and max(info.width, info.height) < 3840:
                    resolutions.append(f"{info.width}×{info.height}")
                    break
                return (direct, inspected) if prepared else direct
            except TimeoutExpired:
                reason = "媒体探测超时"
            except (RuntimeError, OSError, ValueError) as exc:
                match = re.search(r"(?:HTTP error|HTTP Error|HTTP)\s*(\d{3})", str(exc), re.IGNORECASE)
                reason = "媒体分片返回 HTTP " + match.group(1) if match else "媒体探测失败"
        else:
            failures.append(f"{name}：{reason}（同一直链已重试）")
    if resolutions:
        raise OnlineError("要求 4K，但解析接口实际返回 " + "、".join(dict.fromkeys(resolutions))
                          + "，已取消播放；请提供此集的 4K 官方链接或返回 4K 的解析接口。")
    label = "主接口和备用接口均失败。" if len(endpoints) > 1 else "解析或媒体读取失败。"
    raise OnlineError(label + "；".join(failures)) from None


def resolver_media(url, endpoint):
    endpoint = validate_resolver_link(endpoint)
    try:
        payload = read_json(endpoint + quote(url, safe=""))
    except OnlineError as exc:
        raise OnlineError(f"解析请求失败：{exc}") from None
    direct = payload.get("url")
    if str(payload.get("code")) != "200" or not isinstance(direct, str):
        raise OnlineError("解析接口未返回播放直链，请检查接口配置、额度或片源")
    try:
        parsed = urlsplit(direct)
        if parsed.scheme in {"http", "https"} and parsed.hostname and not parsed.username:
            return direct
    except ValueError:
        pass
    raise OnlineError("解析接口返回的播放直链无效")
