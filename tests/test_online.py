import tempfile
from pathlib import Path
import unittest
from unittest.mock import patch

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
                                  ("iqiyi", "search_iqiyi")):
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
            config = {"endpoint": "https://custom.test/api/?4k&key=example&url=", "fallback_endpoint": "",
                      "require_4k": True}
            online.save_resolvers(config)
            self.assertEqual(online.public_resolvers(), config)

    def test_require_4k_rejects_fullhd_and_accepts_4k(self):
        from types import SimpleNamespace
        config = {"endpoint": "https://api.test/?url=", "fallback_endpoint": "", "require_4k": True}
        with patch.object(online, "resolver_config", return_value=config), \
                patch.object(online, "resolver_media", return_value="https://cdn.test/a.mpd"), \
                patch("rife.stream.probe_media", return_value=(fixture_media_info(1920, 1080), [])):
            with self.assertRaisesRegex(online.OnlineError, "1920×1080"):
                online.resolve_playback("https://www.bilibili.com/bangumi/play/ep1")
        with patch.object(online, "resolver_config", return_value=config), \
                patch.object(online, "resolver_media", return_value="https://cdn.test/a.mpd"), \
                patch("rife.stream.probe_media", return_value=(fixture_media_info(3840, 2160), [])):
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
