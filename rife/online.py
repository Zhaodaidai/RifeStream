"""Search platform catalogs and resolve official playback pages."""

from concurrent.futures import ThreadPoolExecutor
import hashlib
from html import unescape
from html.parser import HTMLParser
import json
import os
import re
from subprocess import TimeoutExpired
import time
from urllib.parse import parse_qs, quote, urlencode, urlsplit
from xml.etree import ElementTree
from urllib.request import Request, urlopen
from urllib.error import HTTPError
from uuid import uuid4

from rife.paths import VAR
from rife.timing import stage, timed


PROVIDERS = {"bilibili": "哔哩哔哩", "tencent": "腾讯视频", "iqiyi": "爱奇艺",
             "youku": "优酷", "mgtv": "芒果 TV"}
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
        return {"endpoint": config["endpoint"], "fallback_endpoint": config.get("fallback_endpoint", "")}
    route = config.get("active", "coffee")
    key = route_key(config, route)
    coffee_key = route_key(config, "coffee")
    return {
        "endpoint": ROUTES[route][1] + "?4k&" + urlencode({"key": key}) + "&url=" if key else "",
        "fallback_endpoint": ROUTES["coffee"][1] + "?" + urlencode({"key": coffee_key}) + "&url="
            if coffee_key and config.get("fallback", True) else "",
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
    }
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
        ({"bilibili.com", "www.bilibili.com", "m.bilibili.com"}, "www.bilibili.com",
         r"/video/(?:BV[a-zA-Z0-9]{10}|av[0-9]+)/?"),
        ({"v.qq.com"}, "v.qq.com", r"/x/cover/[a-zA-Z0-9]+(?:/[a-zA-Z0-9]+)?\.html"),
        ({"www.iqiyi.com", "iqiyi.com", "m.iqiyi.com"}, "www.iqiyi.com", r"/v_[a-zA-Z0-9]+\.html"),
        ({"v.youku.com", "play.youku.com"}, "v.youku.com", r"/v_show/id_[a-zA-Z0-9_-]+={0,2}\.html"),
        ({"www.mgtv.com", "mgtv.com", "m.mgtv.com"}, "www.mgtv.com", r"/(?:b|h)/[0-9]+/[0-9]+\.html"),
    )
    if parsed.netloc.lower() == "m.youku.com" and re.fullmatch(r"/video/id_[a-zA-Z0-9_-]+={0,2}\.html", parsed.path):
        return f"https://v.youku.com{parsed.path.replace('/video/', '/v_show/', 1)}"
    for hosts, host, pattern in rules:
        if parsed.netloc.lower() in hosts and re.fullmatch(pattern, parsed.path):
            canonical = f"https://{host}{parsed.path.rstrip('/')}"
            if host == "www.bilibili.com" and parsed.path.startswith("/video/"):
                page = parse_qs(parsed.query).get("p", [""])[0]
                if re.fullmatch(r"[0-9]+", page) and int(page) > 0:
                    canonical += "?p=" + str(int(page))
            return canonical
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
             "detail": title(row.get("index_show")), "cover": cover_url(row.get("cover"))}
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
            results.append({"id": cid, "title": name, "detail": str(info.get("typeName") or ""),
                            "cover": cover_url(info.get("imgUrl"))})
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
                        "cover": cover_url(album.get("img") or album.get("imgH")),
                        "episodes": unique(videos, "url") or [{"label": "正片", "url": url}]})
    return unique(results, "id")


def cover_url(value):
    if not isinstance(value, str):
        return ""
    try:
        url = urlsplit("https:" + value if value.startswith("//") else value)
        if url.scheme in {"http", "https"} and url.hostname and not url.username and not url.password:
            return url._replace(scheme="https", fragment="").geturl()
    except ValueError:
        pass
    return ""


def read_catalog_page(url, query=None):
    if query:
        url += "?" + urlencode(query, quote_via=quote)
    try:
        with urlopen(Request(url, headers={"User-Agent": USER_AGENT}), timeout=7) as response:
            return response.read(8 * 1024 * 1024).decode("utf-8", errors="replace")
    except OSError:
        raise OnlineError("暂时无法访问平台目录") from None


class BilibiliPageTitle(HTMLParser):
    def __init__(self):
        super().__init__()
        self.in_title = False
        self.parts = []
        self.episode_title = ""

    def handle_starttag(self, tag, attrs):
        attrs = dict(attrs)
        if tag == "title":
            self.in_title = True
        elif tag == "meta" and attrs.get("itemprop", "").lower() == "name":
            self.episode_title = attrs.get("content", "")

    def handle_endtag(self, tag):
        if tag == "title":
            self.in_title = False

    def handle_data(self, data):
        if self.in_title:
            self.parts.append(data)


def official_page_title(url):
    official = official_playback_url(url)
    if not official or urlsplit(official).hostname != "www.bilibili.com":
        return ""
    parser = BilibiliPageTitle()
    parser.feed(read_catalog_page(official))
    name = title(parser.episode_title or "".join(parser.parts))
    name = re.split(r"[-_]?(?:国创|番剧|电影|电视剧|纪录片|高清独家在线观看|bilibili|哔哩哔哩)(?:[-_]|$)",
                    name, maxsplit=1, flags=re.IGNORECASE)[0].strip(" -_")
    if urlsplit(official).path.startswith("/video/"):
        return name[:200]
    if not name or not re.search(r"第\s*[0-9零一二三四五六七八九十百千]+\s*[集话]", name):
        raise OnlineError("B 站网页未返回当前分集的名称和集数，请稍后重试")
    return name[:200]


def youku_page(url, query=None):
    html = read_catalog_page(url, query)
    match = re.search(r"window\.__INITIAL_DATA__\s*=\s*", html)
    if match:
        try:
            data, _ = json.JSONDecoder().raw_decode(html, match.end())
            if isinstance(data, dict):
                return data
        except ValueError:
            pass
    raise OnlineError("优酷暂时无法读取目录数据")


def search_youku(keyword):
    data = youku_page("https://search.youku.com/search_video", {"keyword": keyword})
    rows = []
    for card in data.get("pageComponentList") or []:
        info = card.get("commonData") or {}
        name = title((info.get("titleDTO") or {}).get("displayName"))
        action = (info.get("leftButtonDTO") or {}).get("action") or {}
        url = official_playback_url(action.get("value"))
        if str(info.get("isYouku")) != "1" or not name or not url or not url.startswith("https://v.youku.com/"):
            continue
        rows.append({"id": url, "title": name, "detail": title(info.get("feature")),
                     "cover": cover_url((info.get("posterDTO") or {}).get("vThumbUrl"))})
    return unique(rows, "id")


def youku_episodes(page):
    data = youku_page(page)
    rows = []
    extra = (data.get("pageMap") or {}).get("extra") or {}
    found_episode_list = False
    for module in data.get("moduleList") or []:
        for component in module.get("components") or []:
            if not component.get("stageTabType"):
                continue
            found_episode_list = True
            for item in component.get("itemList") or []:
                info = item.get("episodeInfo") or {}
                action = item.get("action") or {}
                vid = str(action.get("value") or "")
                name = title(item.get("title"))
                if (action.get("type") != "JUMP_TO_VIDEO" or info.get("isZp") is not True
                        or is_preview(name) or not re.fullmatch(r"[a-zA-Z0-9_-]+={0,2}", vid)):
                    continue
                number = item.get("stage") or item.get("stageIndex")
                rows.append({"label": episode_label(number, name),
                             "url": f"https://v.youku.com/v_show/id_{vid}.html"})
    if not rows and not found_episode_list and extra.get("videoType") == "正片":
        if not is_preview(extra.get("videoTitle")):
            rows.append({"label": "正片", "url": page})
    return unique(rows, "url")


class MangoCollection(HTMLParser):
    def __init__(self, collection_id):
        super().__init__()
        self.collection_id = collection_id
        self.page = None
        self.cover = ""
        self.name = ""
        self.in_poster = False

    def handle_starttag(self, tag, attrs):
        attrs = dict(attrs)
        if tag == "meta" and attrs.get("property") == "og:title":
            self.name = title(attrs.get("content")).split(" - ")[0]
        elif tag == "a":
            if self.page is not None:
                return
            match = re.match(rf"/b/{self.collection_id}/[0-9]+\.html", attrs.get("href", ""))
            if match:
                self.page = "https://www.mgtv.com" + match[0]
                self.in_poster = True
        elif self.in_poster and tag == "img" and not self.cover:
            self.cover = cover_url(attrs.get("src"))

    def handle_endtag(self, tag):
        if tag == "a":
            self.in_poster = False


def search_mgtv(keyword):
    primary_error = None
    try:
        rows = search_mgtv_index(keyword, primary=True)
        if rows:
            return rows
    except OnlineError as exc:
        primary_error = exc

    # dr_py: sourceList/yearList -> source=imgo -> vid -> episode/list.
    # Keep third-party search results out of the platform catalog.
    try:
        payload = read_json("https://mobileso.bz.mgtv.com/pc/search/v1",
                            query={"q": keyword, "pn": 1, "pc": 20},
                            headers={"Referer": "https://www.mgtv.com"})
        data = payload.get("data") or {}
        if payload.get("code") != 200 or data.get("forbidden"):
            raise OnlineError("芒果 TV 搜索接口暂不可用")
        rows = []
        for card in data.get("contents") or []:
            info = card.get("data") or {}
            variants = [info] if info.get("sourceList") else (info.get("yearList") or [])
            for variant in variants:
                name = title(variant.get("title") or info.get("title"))
                if not name or is_preview(name):
                    continue
                for source in variant.get("sourceList") or []:
                    vid = str(source.get("vid") or "")
                    if source.get("source") != "imgo" or not vid.isdecimal():
                        continue
                    rows.append({"id": vid, "title": name,
                                 "detail": title(variant.get("playTime") or info.get("playTime")),
                                 "cover": cover_url(variant.get("pic") or info.get("pic"))})
                    break
        rows = unique([row for row in rows if not is_preview(row["detail"])], "id")
        if rows:
            return rows
    except OnlineError:
        if primary_error:
            primary_error = OnlineError("360 移动搜索和芒果官方搜索暂不可用，备用索引没有找到可核验的作品")
    try:
        rows = search_mgtv_index(keyword)
        if rows:
            return rows
    except OnlineError as exc:
        primary_error = exc

    # Keep verified collection IDs for titles that the indexes repeatedly miss.
    # Titles, covers and episode URLs still come from MGTV at request time.
    if mgtv_title_key(keyword).startswith("妖神记"):
        rows = mgtv_collection_rows(keyword, ("315592", "321671", "642955", "642956", "642957", "771823"))
        if rows:
            return rows
    if primary_error:
        raise primary_error
    return []


def mgtv_index_candidates(keyword, *, primary=False):
    candidates = {}

    def add_url(raw):
        try:
            url = urlsplit(unescape(raw))
        except ValueError:
            return
        match = re.fullmatch(r"/(?:b|h)/([0-9]+)(?:/[0-9]+)?\.html", url.path)
        if (url.scheme in {"http", "https"}
                and url.netloc.lower() in {"www.mgtv.com", "m.mgtv.com", "w.mgtv.com"}
                and match):
            candidates.setdefault(match[1], None)

    # Some search indexes drop the site restriction and return unrelated sites.
    # Discover only official collection IDs; never follow search redirect URLs.
    def index_urls(engine):
        host, query = engine
        try:
            page = read_catalog_page(host, query)
            if query.get("format") == "rss":
                feed = ElementTree.fromstring(page)
                if feed.find("channel") is None:
                    return None
                return [item.findtext("link", "") for item in feed.findall("./channel/item")]
        except (OnlineError, ElementTree.ParseError):
            return None
        # A challenge page is not an authoritative empty catalog.
        if re.search(r"<title[^>]*>[^<]*(?:验证码|安全验证|访问验证|访问异常)", page):
            return None
        return re.findall(
                r"https?://(?:www|m|w)\.mgtv\.com/(?:b|h)/[0-9]+(?:/[0-9]+)?\.html",
                unescape(page), re.IGNORECASE)

    site_query = keyword + " site:mgtv.com"
    if primary:
        results = [index_urls(("https://m.so.com/s", {"q": site_query}))]
    else:
        engines = [
            ("https://cn.bing.com/search", {"q": site_query, "format": "rss"}),
            ("https://www.sogou.com/web", {"query": keyword + " 芒果TV"}),
        ]
        with ThreadPoolExecutor(max_workers=len(engines)) as pool:
            results = list(pool.map(index_urls, engines))
    if all(urls is None for urls in results):
        if primary:
            raise OnlineError("360 移动搜索暂时无法访问")
        raise OnlineError("芒果 TV 官方搜索和备用索引暂时均无法访问，请稍后重试")
    for urls in results:
        for url in urls or ():
            add_url(url)
    return list(candidates)


def search_mgtv_index(keyword, *, primary=False):
    return mgtv_collection_rows(keyword, mgtv_index_candidates(keyword, primary=primary))


def mgtv_title_key(value):
    return re.sub(r"[\W_]+", "", value).casefold()


def mgtv_collection_rows(keyword, candidates):
    normalized_keyword = mgtv_title_key(keyword)

    def collection(collection_id):
        parser = MangoCollection(collection_id)
        try:
            parser.feed(read_catalog_page(f"https://www.mgtv.com/h/{collection_id}.html"))
        except OnlineError:
            return None
        normalized_name = mgtv_title_key(parser.name)
        if (parser.page and normalized_keyword in normalized_name
                and not is_preview(parser.name)):
            return {"id": parser.page, "title": parser.name,
                    "detail": "", "cover": parser.cover}
        return None

    with ThreadPoolExecutor(max_workers=6) as pool:
        rows = [row for row in pool.map(collection, candidates[:12]) if row]
    rows.sort(key=lambda row: (row["title"] != keyword, "全集" not in row["title"]))
    return rows


def mgtv_episodes(page):
    if page.isdecimal():
        video_id = page
    else:
        video_id = re.search(r"/(?:b|h)/\d+/(\d+)\.html", page)[1]

    def fetch(page_number):
        payload = read_json("https://pcweb.api.mgtv.com/episode/list",
                            query={"video_id": video_id, "page": page_number, "size": 50},
                            origin="https://www.mgtv.com")
        if payload.get("code") != 200:
            raise OnlineError("芒果 TV 暂时无法读取分集")
        return payload.get("data") or {}

    first = fetch(1)
    page_count = min(20, int(first.get("total_page") or 1))
    with ThreadPoolExecutor(max_workers=6) as pool:
        pages = [first, *pool.map(fetch, range(2, page_count + 1))]
    rows = []
    for data in pages:
        for item in data.get("list") or []:
            if str(item.get("isIntact")) != "1" or is_preview(item.get("t2"), item.get("t3"), item.get("t4")):
                continue
            vid = str(item.get("video_id") or "")
            clip_id = str(item.get("clip_id") or item.get("src_clip_id") or "")
            url = official_playback_url("https://www.mgtv.com" + str(item.get("url") or ""))
            if not url and clip_id.isdecimal() and vid.isdecimal():
                url = f"https://www.mgtv.com/b/{clip_id}/{vid}.html"
            if url:
                rows.append({"label": episode_label(item.get("t1"), item.get("t2")), "url": url})
    return unique(rows, "url")


def search(provider, keyword):
    adapters = {"bilibili": search_bilibili, "tencent": search_tencent, "iqiyi": search_iqiyi,
                "youku": search_youku, "mgtv": search_mgtv}
    if provider not in adapters or not 1 <= len(keyword.strip()) <= 100:
        raise ValueError("请选择平台并填写 1 至 100 字的片名")
    results = adapters[provider](keyword.strip())
    return [row for row in results if not is_preview(row.get("title"), row.get("detail"))]


def episodes(provider, media_id):
    if provider == "bilibili" and re.fullmatch(r"[0-9]+", media_id):
        return bilibili_episodes(media_id)
    if provider == "tencent" and re.fullmatch(r"[a-zA-Z0-9]{15}", media_id):
        return tencent_episodes(media_id)
    if provider == "mgtv" and re.fullmatch(r"[0-9]{1,15}", media_id):
        return mgtv_episodes(media_id)
    page = official_playback_url(media_id)
    if page and provider == "youku" and page.startswith("https://v.youku.com/"):
        return youku_episodes(page)
    if page and provider == "mgtv" and page.startswith("https://www.mgtv.com/"):
        return mgtv_episodes(page)
    raise ValueError("无效的作品编号")


def resolve_playback(url, *, prepared=False, request_headers=None, proxy=None, audio=None, title=None):
    config = resolver_config()
    links = resolver_links(config)
    endpoint = links["endpoint"]
    if not endpoint:
        raise OnlineError("请在顶栏解析接口管理中填写完整接口链接")
    official = official_playback_url(url)
    if not official:
        raise ValueError("请输入支持平台的官方播放链接")
    from rife.stream import DASH_USER_AGENT, DEFAULT_USER_AGENT, inspect_input, merge_headers
    endpoints = list(dict.fromkeys(filter(None, (endpoint, links["fallback_endpoint"]))))
    is_mgtv = urlsplit(official).hostname == "www.mgtv.com"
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
        if is_mgtv:
            agent = "mgtv"
        elif urlsplit(direct).path.lower().endswith(".mpd"):
            agent = DASH_USER_AGENT
        else:
            agent = DEFAULT_USER_AGENT
        headers = [f"User-Agent: {agent}"]
        if urlsplit(candidate).hostname == "vip-api.1ljx.com":
            headers.append("Origin: finder.qq.com")
        headers = merge_headers(headers, request_headers or [])
        for timeout in (8, 12):
            try:
                with stage(f"media_probe_{timeout}s"):
                    inspected = inspect_input(direct, headers, proxy, audio=audio, title=title, timeout=timeout)
                return (direct, inspected) if prepared else direct
            except TimeoutExpired:
                reason = "媒体探测超时"
            except (RuntimeError, OSError, ValueError) as exc:
                match = re.search(r"(?:HTTP error|HTTP Error|HTTP)\s*(\d{3})", str(exc), re.IGNORECASE)
                reason = ("解析已成功，但媒体请求返回 HTTP " + match.group(1)
                          if match else "解析已成功，但未能读取有效音视频")
        else:
            failures.append(f"{name}：{reason}（同一直链已重试）")
    label = "主接口和备用接口均失败。" if len(endpoints) > 1 else "解析或媒体读取失败。"
    raise OnlineError(label + "；".join(failures)) from None


@timed("resolver_request")
def resolver_media(url, endpoint):
    endpoint = validate_resolver_link(endpoint)
    try:
        payload = read_json(endpoint + quote(url, safe=""))
    except OnlineError as exc:
        raise OnlineError(f"解析请求失败：{exc}") from None
    direct = payload.get("url")
    if str(payload.get("code")) != "200" or not isinstance(direct, str):
        raise OnlineError("解析接口未返回播放直链，请检查接口配置、额度或片源")
    if direct == quote(url, safe=""):
        raise OnlineError("解析接口原样返回了编码后的网页地址，未解析出媒体直链")
    try:
        parsed = urlsplit(direct)
        if parsed.scheme in {"http", "https"} and parsed.hostname and not parsed.username:
            if official_playback_url(direct):
                raise OnlineError("解析接口返回了官方网页而非媒体直链，请检查接口是否支持该视频")
            return direct
    except ValueError:
        pass
    raise OnlineError("解析接口返回的播放直链无效")
