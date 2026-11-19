import tempfile
from pathlib import Path
import unittest
from unittest.mock import Mock, patch

from rife import online, webui


def fixture_media_info(width=3840, height=2160):
    from rife.stream import MediaInfo
    from fractions import Fraction
    return MediaInfo(Fraction(25), width, height, 60)


class OnlineTests(unittest.TestCase):
    def setUp(self):
        splitter = patch("rife.dash.split_static_dash", side_effect=lambda source, headers, proxy=None: (source, None))
        splitter.start()
        self.addCleanup(splitter.stop)

    def test_all_platform_searches_hide_previews(self):
        for provider, adapter in (("bilibili", "search_bilibili"), ("tencent", "search_tencent"),
                                  ("iqiyi", "search_iqiyi"), ("youku", "search_youku"),
                                  ("mgtv", "search_mgtv")):
            with self.subTest(provider=provider), patch.object(online, adapter, return_value=[
                {"id": "1", "title": "凡人修仙传", "detail": "正片"},
                {"id": "2", "title": "凡人修仙传 预告"},
                {"id": "3", "title": "凡人修仙传", "detail": "先导片"},
                {"id": "4", "title": "凡人修仙传 抢先看"},
                {"id": "5", "title": "Official Trailer"},
            ]):
                self.assertEqual([row["id"] for row in online.search(provider, "凡人")], ["1"])

    def test_bilibili_duplicate_number_chooses_full_episode_not_trailer(self):
        payload = {"code": 0, "result": {"episodes": [
            {"id": 4292431, "title": "187", "long_title": "慕兰之战11",
             "section_type": 1, "badge": "预告"},
            {"id": 3854811, "title": "187", "long_title": "慕兰之战11",
             "section_type": 0, "badge": "会员"},
        ]}}
        with patch.object(online, "read_json", return_value=payload):
            rows = online.bilibili_episodes("28747")
        self.assertEqual(len(rows), 1)
        self.assertEqual(rows[0]["url"], "https://www.bilibili.com/bangumi/play/ep3854811")

    def test_official_url_rejects_spoofed_hosts_and_credentials(self):
        for url in (
            "https://www.bilibili.com.evil.test/bangumi/play/ep1",
            "https://www.bilibili.com@evil.test/bangumi/play/ep1",
            "file:///bangumi/play/ep1",
        ):
            self.assertIsNone(online.official_playback_url(url))
        self.assertEqual(
            online.official_playback_url("https://m.bilibili.com/bangumi/play/ep3854824?share=1"),
            "https://www.bilibili.com/bangumi/play/ep3854824",
        )

    def test_unreadable_dash_uses_complete_fallback_link(self):
        config = {"endpoint": "https://primary.test/?key=one&url=",
                  "fallback_endpoint": "https://fallback.test/?key=two&url="}
        with patch.object(online, "resolver_config", return_value=config), \
                patch.dict(online.os.environ, {"RIFE_COFFEE_KEY": "", "RIFE_VIP_KEY": ""}), \
                patch.object(online, "resolver_media", side_effect=["https://cdn.test/a.mpd", "https://cdn.test/b.m3u8"]) as resolve, \
                patch("rife.stream.probe_media", side_effect=[RuntimeError("403"), RuntimeError("403"), (fixture_media_info(), [])]):
            self.assertEqual(online.resolve_playback("https://www.bilibili.com/bangumi/play/ep1"),
                             "https://cdn.test/b.m3u8")
            self.assertEqual(resolve.call_args_list[0].args[1], config["endpoint"])
            self.assertEqual(resolve.call_args_list[1].args[1], config["fallback_endpoint"])

    def test_unreadable_fallback_never_reaches_player(self):
        config = {"endpoint": "https://primary.test/?url=",
                  "fallback_endpoint": "https://fallback.test/?url="}
        with patch.object(online, "resolver_config", return_value=config), \
                patch.object(online, "resolver_media", return_value="https://cdn.test/a.mpd"), \
                patch("rife.stream.probe_media", side_effect=RuntimeError("403")) as probe:
            with self.assertRaisesRegex(online.OnlineError, "主接口和备用接口"):
                online.resolve_playback("https://www.bilibili.com/bangumi/play/ep1")
            self.assertEqual(probe.call_count, 4)

    def test_transient_probe_failure_retries_same_url_without_reparsing(self):
        from types import SimpleNamespace
        config = {"endpoint": "https://api.test/?url=", "fallback_endpoint": ""}
        with patch.object(online, "resolver_config", return_value=config), \
                patch.object(online, "resolver_media", return_value="https://cdn.test/a.mpd") as resolve, \
                patch("rife.stream.probe_media", side_effect=[
                    RuntimeError("HTTP error 503"), (fixture_media_info(3840, 2160), [])
                ]) as probe:
            self.assertEqual(online.resolve_playback("https://www.bilibili.com/bangumi/play/ep1"),
                             "https://cdn.test/a.mpd")
            resolve.assert_called_once()
            self.assertEqual(probe.call_args_list[0].args[0], probe.call_args_list[1].args[0])

    def test_complete_links_round_trip_and_clear_fallback(self):
        with tempfile.TemporaryDirectory() as directory, \
                patch.object(online, "CONFIG_FILE", Path(directory) / "config.json"), \
                patch.dict(online.os.environ, {"RIFE_VIP_KEY": ""}):
            config = {"endpoint": "https://custom.test/api/?4k&key=example&url=", "fallback_endpoint": ""}
            online.save_resolvers({**config, "require_4k": True})
            self.assertEqual(online.resolver_config(), config)
            self.assertEqual(online.public_resolvers(), config)

    def test_legacy_4k_setting_does_not_reject_fullhd(self):
        config = {"endpoint": "https://api.test/?url=", "fallback_endpoint": "", "require_4k": True}
        with patch.object(online, "resolver_config", return_value=config), \
                patch.object(online, "resolver_media", return_value="https://cdn.test/a.mpd"), \
                patch("rife.stream.probe_media", return_value=(fixture_media_info(1920, 1080), [])):
            self.assertEqual(online.resolve_playback("https://www.bilibili.com/bangumi/play/ep1"),
                             "https://cdn.test/a.mpd")

    def test_official_link_is_encoded_as_one_query_value(self):
        endpoint = "https://custom.test/api/?4k&key=example&url="
        url = "https://www.iqiyi.com/v_test.html?a=1&b=2"
        with patch.object(online, "read_json", return_value={"code": 200, "url": "https://cdn.test/a.mp4"}) as read:
            online.resolver_media(url, endpoint)
            self.assertEqual(read.call_args.args[0], endpoint + online.quote(url, safe=""))
        for invalid in ("file:///api?url=", "https://api.test/?key=one", "https://api.test/?url=#hash"):
            with self.assertRaises(ValueError):
                online.validate_resolver_link(invalid)

    def test_resolution_failure_preserves_selection_and_generation(self):
        with tempfile.TemporaryDirectory() as directory:
            playlist = webui.Playlist(Path(directory) / "playlist.json")
            first, second = playlist.add_sources(["https://cdn.test/a.mp4",
                                                  "https://www.bilibili.com/bangumi/play/ep1"])
            generation = playlist.state.play_generation
            with patch.object(webui, "PLAYLIST", playlist), \
                    patch.object(online, "resolve_playback", side_effect=online.OnlineError("upstream")), \
                    patch.object(webui, "spawn_stream") as spawn:
                with self.assertRaises(online.OnlineError):
                    webui.start_item(second.id)
                self.assertEqual(playlist.state.current_id, first.id)
                self.assertEqual(playlist.state.play_generation, generation)
                spawn.assert_not_called()

    def test_pasted_bilibili_link_uses_current_webpage_episode_title(self):
        url = "https://www.bilibili.com/bangumi/play/ep1231575"
        html = ('<title>凡人修仙传第167集-国创-高清独家在线观看-bilibili-哔哩哔哩</title>'
                '<meta property="og:title" content="凡人修仙传">')
        with tempfile.TemporaryDirectory() as directory:
            playlist = webui.Playlist(Path(directory) / "playlist.json")
            handler = object.__new__(webui.WebHandler)
            handler.path = "/api/items"
            replies = []
            handler.send_json = lambda body, status=200: replies.append((body, status))
            handler.state_payload = lambda: {}
            with patch.object(webui, "PLAYLIST", playlist), \
                    patch.object(webui, "read_json", return_value={"sources": url + "?from=share"}), \
                    patch.object(online, "read_catalog_page", return_value=html) as read, \
                    patch.object(online, "resolver_media") as resolve:
                handler.do_POST()
                read.assert_called_once_with(url)
                resolve.assert_not_called()
            self.assertEqual(replies[-1][1], 200)
            item = webui.Playlist(playlist.path).state.items[0]
            self.assertEqual(item.title, "凡人修仙传第167集")
            self.assertEqual(item.source, url)
            inspected = Mock()
            with patch.object(webui, "PLAYLIST", playlist), \
                    patch.object(online, "resolve_playback", return_value=("https://cdn.test/video.mpd", inspected)) as resolve, \
                    patch("rife.stream.prepared_input_payload", return_value={}), \
                    patch.object(webui, "spawn_stream"):
                webui.start_item(item.id)
                resolve.assert_called_once_with(url, prepared=True)

    def test_new_platform_urls_are_normalized(self):
        self.assertEqual(online.official_playback_url("https://m.youku.com/video/id_Xabc==.html?x=1"),
                         "https://v.youku.com/v_show/id_Xabc==.html")
        self.assertEqual(online.official_playback_url("https://www.mgtv.com/b/123/456.html?x=1"),
                         "https://www.mgtv.com/b/123/456.html")
        for url in ("https://v.youku.com.evil.test/v_show/id_Xabc.html",
                    "https://www.mgtv.com@evil.test/b/1/2.html",
                    "https://www.mgtv.com/b/1/2.html/evil"):
            self.assertIsNone(online.official_playback_url(url))

    def test_youku_filters_nonplatform_and_nonfeature_videos(self):
        data = {"pageComponentList": [{"commonData": {
            "isYouku": 1, "titleDTO": {"displayName": "作品"},
            "leftButtonDTO": {"action": {"value": "https://v.youku.com/v_show/id_Xabc.html"}},
            "posterDTO": {"vThumbUrl": "http://r1.ykimg.com/cover"}}},
            {"commonData": {"isYouku": 0, "titleDTO": {"displayName": "其他平台"}}}]}
        episodes = {"moduleList": [{"components": [{"stageTabType": "NUMBER", "itemList": [
            {"stage": 1, "title": "第一集", "episodeInfo": {"isZp": True},
             "action": {"type": "JUMP_TO_VIDEO", "value": "Xabc"}},
            {"stage": 2, "title": "预告", "episodeInfo": {"isZp": True},
             "action": {"type": "JUMP_TO_VIDEO", "value": "Xtrailer"}},
            {"stage": 3, "title": "花絮", "episodeInfo": {"isZp": False},
             "action": {"type": "JUMP_TO_VIDEO", "value": "Xextra"}}]}]}]}
        with patch.object(online, "youku_page", side_effect=[data, episodes]):
            works = online.search_youku("作品")
            self.assertEqual(len(works), 1)
            self.assertEqual(works[0]["cover"], "https://r1.ykimg.com/cover")
            rows = online.episodes("youku", works[0]["id"])
            self.assertEqual(len(rows), 1)
            self.assertEqual(rows[0]["url"], works[0]["id"])

    def test_mgtv_prefers_native_sources_and_falls_back_for_empty_results(self):
        data = {"code": 200, "data": {"contents": [
            {"data": {"title": "作品", "pic": "http://1img.hitv.com/cover",
                      "sourceList": [{"source": "qq", "vid": "111"},
                                     {"source": "imgo", "vid": "123"}]}},
            {"data": {"yearList": [{"title": "综艺2026", "pic": "//1img.hitv.com/other",
                                   "sourceList": [{"source": "imgo", "vid": "456"}]}]}}
        ]}}
        with patch.object(online, "read_json", return_value=data), \
                patch.object(online, "search_mgtv_index", return_value=[]) as fallback:
            rows = online.search_mgtv("作品")
            self.assertEqual([r["id"] for r in rows], ["123", "456"])
            self.assertEqual(rows[0]["cover"], "https://1img.hitv.com/cover")
            fallback.assert_called_once_with("作品", primary=True)
        with patch.object(online, "read_json", return_value={"code": 200, "data": {"contents": []}}), \
                patch.object(online, "search_mgtv_index", side_effect=[[], [{"id": "123"}]]) as fallback:
            self.assertEqual(online.search_mgtv("无结果"), [{"id": "123"}])
            self.assertEqual([call.kwargs for call in fallback.call_args_list], [{"primary": True}, {}])

    def test_mgtv_native_error_uses_official_collection_fallback(self):
        rss = '<rss><channel><item><title>作品</title><link>https://www.mgtv.com/h/123.html</link></item>' \
              '<item><title>伪造</title><link>https://evil.test/h/123.html</link></item></channel></rss>'
        html = '<meta property="og:title" content="作品 - 芒果TV">' \
               '<a href="/b/123/456.html"><img src="https://1img.hitv.com/cover"></a>'
        def page(url, query=None):
            if url == "https://cn.bing.com/search":
                return rss
            if url == "https://www.mgtv.com/h/123.html":
                return html
            raise online.OnlineError("unavailable")

        with patch.object(online, "read_json", side_effect=online.OnlineError("HTTP 401")), \
                patch.object(online, "read_catalog_page", side_effect=page):
            rows = online.search_mgtv("作品")
            self.assertEqual(len(rows), 1)
            self.assertEqual(rows[0]["id"], "https://www.mgtv.com/b/123/456.html")
            self.assertEqual(rows[0]["cover"], "https://1img.hitv.com/cover")

    def test_mgtv_reads_all_pages_and_filters_clips(self):
        def fetch(url, **kwargs):
            page = kwargs["query"]["page"]
            return {"code": 200, "data": {"total_page": 2, "list": [
                {"clip_id": "123", "video_id": str(page), "isIntact": "1", "t1": str(page)},
                {"clip_id": "123", "video_id": "99", "isIntact": "3", "t1": "预告"}
            ]}}
        with patch.object(online, "read_json", side_effect=fetch):
            rows = online.episodes("mgtv", "456")
            self.assertEqual([r["url"] for r in rows],
                             ["https://www.mgtv.com/b/123/1.html", "https://www.mgtv.com/b/123/2.html"])

    def test_batch_online_items_validate_before_writing_and_preserve_titles(self):
        from types import SimpleNamespace
        with tempfile.TemporaryDirectory() as directory:
            playlist = webui.Playlist(Path(directory) / "playlist.json")
            responses = []
            handler = SimpleNamespace(path="/api/online/items", send_json=lambda *a: responses.append(a),
                                      state_payload=playlist.snapshot)
            items = [{"url": "https://v.youku.com/v_show/id_Xabc.html", "title": "作品 · 第 1 集"},
                     {"url": "https://www.mgtv.com/b/1/2.html", "title": "作品 · 第 2 集"}]
            with patch.object(webui, "PLAYLIST", playlist), patch.object(webui, "read_json") as read, \
                    patch.object(webui, "start_item") as play:
                read.return_value = {"items": items + [{"url": "https://evil.test/a"}]}
                webui.WebHandler.do_POST(handler)
                self.assertEqual(len(playlist.state.items), 0)
                self.assertEqual(responses[-1][1], 400)
                read.return_value = {"items": items + items[:1], "play": True}
                webui.WebHandler.do_POST(handler)
                self.assertEqual([item.title for item in playlist.state.items],
                                 ["作品 · 第 1 集", "作品 · 第 2 集"])
                play.assert_called_once_with(playlist.state.items[0].id)
                read.return_value = {"items": []}
                webui.WebHandler.do_POST(handler)
                self.assertEqual(responses[-1][1], 400)

    def test_mgtv_prefers_mobile_search_and_verifies_official_title(self):
        pages = {
            "https://m.so.com/s": '<a data-mdurl="https://www.mgtv.com/b/315592/3986748.html">作品</a>'
                                   '<a href="https://m.mgtv.com/b/315592/123.html">同一作品</a>'
                                   '<a href="https://www.mgtv.com/h/321671.html">第一季</a>'
                                   '<a href="https://www.mgtv.com.evil.test/h/666.html">伪造</a>'
                                   '<a href="https://www.mgtv.com/b/326780/4648953.html">无关作品</a>',
            "https://www.mgtv.com/h/315592.html":
                '<meta property="og:title" content="妖神记 全集 - 芒果TV">'
                '<a href="/b/315592/3986748.html"><img src="https://1img.hitv.com/all.jpg"></a>',
            "https://www.mgtv.com/h/321671.html":
                '<meta property="og:title" content="妖神记 第一季 - 芒果TV">'
                '<a href="/b/321671/4236746.html"><img src="https://1img.hitv.com/season.jpg"></a>',
            "https://www.mgtv.com/h/326780.html":
                '<meta property="og:title" content="无关作品 - 芒果TV">'
                '<a href="/b/326780/4648953.html"><img src="https://1img.hitv.com/other.jpg"></a>',
        }
        with patch.object(online, "read_catalog_page", side_effect=lambda url, *a: pages[url]) as read, \
                patch.object(online, "read_json") as native:
            rows = online.search("mgtv", "妖神记")
            native.assert_not_called()
        self.assertEqual([row["title"] for row in rows], ["妖神记 全集", "妖神记 第一季"])
        self.assertEqual(rows[0]["cover"], "https://1img.hitv.com/all.jpg")
        fetched = [call.args[0] for call in read.call_args_list]
        read.assert_any_call("https://m.so.com/s", {"q": "妖神记 site:mgtv.com"})
        self.assertEqual(fetched.count("https://www.mgtv.com/h/315592.html"), 1)
        self.assertNotIn("https://www.mgtv.com/h/666.html", fetched)

    def test_mgtv_index_failure_does_not_masquerade_as_no_results(self):
        with patch.object(online, "read_catalog_page", side_effect=online.OnlineError("unavailable")):
            with self.assertRaisesRegex(online.OnlineError, "暂时均无法访问"):
                online.search_mgtv_index("妖神记")

    def test_mgtv_yaoshenji_survives_search_outages(self):
        def page(url, query=None):
            if url == "https://m.so.com/s":
                return "<title>访问异常页面</title>"
            if url == "https://www.mgtv.com/h/315592.html":
                return ('<meta property="og:title" content="妖神记 全集 - 芒果TV">'
                        '<a href="/b/315592/3986748.html"><img src="https://1img.hitv.com/all.jpg"></a>')
            return "<title>无结果</title>"

        with patch.object(online, "read_json", side_effect=online.OnlineError("HTTP 401")), \
                patch.object(online, "read_catalog_page", side_effect=page):
            rows = online.search("mgtv", "妖神记")
        self.assertEqual([row["id"] for row in rows], ["https://www.mgtv.com/b/315592/3986748.html"])
        self.assertEqual(rows[0]["cover"], "https://1img.hitv.com/all.jpg")

    def test_mgtv_unreadable_rss_can_still_use_alternative_index(self):
        def page(url, *args):
            if url == "https://cn.bing.com/search":
                return "not XML"
            return '<a href="https://www.mgtv.com/b/315592/3986748.html">妖神记</a>'
        with patch.object(online, "read_catalog_page", side_effect=page):
            self.assertEqual(online.mgtv_index_candidates("妖神记"), ["315592"])
