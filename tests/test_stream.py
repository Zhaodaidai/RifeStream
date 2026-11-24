import argparse
import subprocess
from fractions import Fraction
from unittest import mock
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from rife.paths import ENGINE_DIR
from rife.stream import (
    HTTP_RECONNECT_OPTIONS,
    MediaInfo,
    StreamInput,
    SubtitleTrack,
    ffmpeg_input_options,
    inspect_input,
    normalize_headers,
    owns_stream_process,
    parse_subtitle_tracks,
    prepare_input,
    probe_media,
)


class StreamInputTests(unittest.TestCase):
    def test_bilibili_cdn_direct_input_adds_referer_and_preserves_signed_url(self):
        source = "https://upos-sz-estgoss.bilivideo.com/upgcxcode/video.m4s?deadline=123&upsig=keep"
        args = self.input_args(source)
        with mock.patch("rife.stream.probe_media", return_value=(MediaInfo(Fraction(30), 3840, 2160, 2482), [])) as probe:
            inspected = prepare_input(args)
        probe.assert_called_once()
        self.assertEqual(probe.call_args.args[0], source)
        self.assertIn("Referer: https://www.bilibili.com/", probe.call_args.args[1])
        self.assertIn("Referer: https://www.bilibili.com/", inspected.headers)
        self.assertEqual(inspected.video, source)

    def test_bilibili_cdn_preserves_explicit_referer(self):
        headers = ["User-Agent: custom", "referer: https://custom.test/"]
        with mock.patch("rife.stream.probe_media", return_value=(MediaInfo(Fraction(30), 1920, 1080, 60), [])) as probe:
            inspected = inspect_input("https://upos.test.bilivideo.com/video.m4s", headers)
        self.assertEqual(inspected.headers, headers)
        self.assertEqual(probe.call_args.args[1], headers)

    def test_cdn_default_referer_does_not_apply_to_other_hosts(self):
        for source in ("https://bilivideo.com.evil.test/video.m4s", "https://notbilivideo.com/video.m4s", "https://cdn.test/video.mp4"):
            with self.subTest(source=source), mock.patch("rife.stream.probe_media", return_value=(MediaInfo(Fraction(30), 1920, 1080, 60), [])) as probe:
                inspected = inspect_input(source, [])
            self.assertEqual(inspected.headers, [])
            self.assertEqual(probe.call_args.args[1], [])

    def input_args(self, source, **overrides):
        values = dict(input=source, http_header_field=[], audio_input=None,
                      title=None, ytdl_format=None, ytdl_proxy=None,
                      http_proxy=None, session_id=None)
        values.update(overrides)
        return argparse.Namespace(**values)

    def test_cli_official_video_resolves_before_probing(self):
        from rife import online
        source = "https://www.bilibili.com/video/BV1QnHr6xE4b?p=2&share=1"
        direct = "https://upos.test.bilivideo.com/video.mp4"
        with mock.patch.object(online, "resolver_config", return_value={"endpoint": "https://resolver.test/?url="}), \
                mock.patch.object(online, "resolver_media", return_value=direct) as resolve, \
                mock.patch("rife.stream.probe_media", return_value=(MediaInfo(Fraction(25), 1920, 1080, 60), [])) as probe:
            inspected = prepare_input(self.input_args(source))
        resolve.assert_called_once_with("https://www.bilibili.com/video/BV1QnHr6xE4b?p=2", "https://resolver.test/?url=")
        probe.assert_called_once()
        self.assertEqual(probe.call_args.args[0], direct)
        self.assertIn("Referer: https://www.bilibili.com/", probe.call_args.args[1])
        self.assertEqual(inspected.video, direct)

    def test_cli_resolution_failure_never_probes_the_webpage(self):
        from rife import online
        with mock.patch.object(online, "resolve_playback", side_effect=online.OnlineError("解析失败")), \
                mock.patch("rife.stream.probe_media") as probe:
            with self.assertRaisesRegex(online.OnlineError, "解析失败"):
                prepare_input(self.input_args("https://www.bilibili.com/video/BV1QnHr6xE4b"))
        probe.assert_not_called()

    def test_cli_resolver_preserves_explicit_headers_proxy_audio_and_title(self):
        from rife import online
        with mock.patch.object(online, "resolver_config", return_value={"endpoint": "https://resolver.test/?url="}), \
                mock.patch.object(online, "resolver_media", return_value="https://cdn.test/video.mp4"), \
                mock.patch("rife.stream.inspect_input", return_value=mock.sentinel.inspected) as inspect:
            result = prepare_input(self.input_args(
                "https://www.bilibili.com/video/BV1QnHr6xE4b",
                http_header_field=["Referer: https://custom.test/", "User-Agent: custom"],
                http_proxy="http://localhost:8888", audio_input="https://cdn.test/audio.m4a", title="标题",
            ))
        self.assertIs(result, mock.sentinel.inspected)
        self.assertEqual(inspect.call_args.args[1], ["User-Agent: custom", "Referer: https://custom.test/"])
        self.assertEqual(inspect.call_args.args[2], "http://localhost:8888")
        self.assertEqual(inspect.call_args.kwargs["audio"], "https://cdn.test/audio.m4a")
        self.assertEqual(inspect.call_args.kwargs["title"], "标题")

    def test_cli_explicit_ytdlp_still_takes_precedence(self):
        with mock.patch("rife.online.resolve_playback") as resolve, \
                mock.patch("rife.stream.resolve_ytdlp", return_value=("https://cdn.test/video.mp4", None, [], "视频")) as ytdlp, \
                mock.patch("rife.stream.inspect_input", return_value=mock.sentinel.inspected):
            result = prepare_input(self.input_args("https://www.bilibili.com/video/BV1QnHr6xE4b", ytdl_format="best"))
        self.assertIs(result, mock.sentinel.inspected)
        resolve.assert_not_called()
        ytdlp.assert_called_once()

    def test_dash_user_agent_is_a_protocol_option_not_a_raw_header(self):
        options = ffmpeg_input_options("https://example.test/a.mpd", [
            "User-Agent: libmpv", "Referer: https://example.test/",
        ], None)
        self.assertEqual(options[options.index("-user_agent") + 1], "libmpv")
        self.assertEqual(options[options.index("-headers") + 1], "Referer: https://example.test/\r\n")

    def test_probe_media_reads_video_and_subtitles_in_one_probe(self) -> None:
        result = mock.Mock(
            returncode=0,
            stdout=(
                '{"streams":['
                '{"codec_type":"video","width":1920,"height":1080,'
                '"avg_frame_rate":"25/1","duration":"60"},'
                '{"codec_type":"subtitle","codec_name":"ass",'
                '"disposition":{"default":1},"tags":{"language":"chi"}}'
                '],"format":{"duration":"60"}}'
            ),
            stderr="",
        )
        with mock.patch("rife.stream.capture", return_value=result) as capture:
            info, tracks = probe_media("/tmp/video.mkv", [], None)
        self.assertEqual(info, MediaInfo(Fraction(25), 1920, 1080, 60.0))
        self.assertEqual(tracks, [SubtitleTrack(0, "ass", "chi", None, True)])
        capture.assert_called_once()

    def test_probe_timeout_preserves_hls_segment_http_status_without_signed_urls(self):
        source = "https://cdn.test/video.m3u8?secret=keep"
        stderr = b"[https] HTTP error 403 Forbidden\nFailed to open segment 'https://cdn.test/a.ts?secret=keep'\n"
        for output in (stderr, stderr.decode()):
            with self.subTest(output_type=type(output)), mock.patch(
                "rife.stream.capture", side_effect=subprocess.TimeoutExpired(
                    ["ffprobe", source], 8, stderr=output)
            ):
                with self.assertRaisesRegex(RuntimeError, r"HTTP 403") as error:
                    probe_media(source, [], None, timeout=8)
                self.assertNotIn("secret", str(error.exception))
        with mock.patch("rife.stream.capture", side_effect=subprocess.TimeoutExpired(["ffprobe"], 8)):
            with self.assertRaises(subprocess.TimeoutExpired):
                probe_media(source, [], None, timeout=8)

    def test_probe_failure_preserves_http_status_before_final_generic_error(self):
        result = mock.Mock(returncode=1, stdout="",
                           stderr="HTTP error 402 Payment Required\nInvalid data found when processing input")
        with mock.patch("rife.stream.capture", return_value=result):
            with self.assertRaisesRegex(RuntimeError, "HTTP 402"):
                probe_media("https://cdn.test/video.m3u8", [], None)

    def test_old_stream_does_not_own_cleanup_after_replacement(self) -> None:
        with mock.patch("rife.stream.read_pid", return_value=999999), mock.patch(
            "rife.stream.os.getpid", return_value=1234
        ):
            self.assertFalse(owns_stream_process())

    def test_headers_are_deduplicated_case_insensitively(self) -> None:
        headers = normalize_headers(
            ["Referer: https://first.example", "referer: https://last.example"]
        )
        self.assertEqual(headers, ["referer: https://last.example"])
        self.assertEqual(
            ffmpeg_input_options("https://example.com/video.mp4", headers, None),
            [*HTTP_RECONNECT_OPTIONS, "-headers", "referer: https://last.example\r\n"],
        )
        self.assertNotIn("-reconnect_at_eof", HTTP_RECONNECT_OPTIONS)

    def test_mp4_http_input_does_not_pass_hls_only_options(self) -> None:
        options = ffmpeg_input_options("https://example.com/video.mp4", [], None)
        self.assertEqual(options, list(HTTP_RECONNECT_OPTIONS))
        self.assertNotIn("-http_persistent", options)

    def test_hls_input_disables_persistent_http_connections(self) -> None:
        options = ffmpeg_input_options(
            "https://example.com/video.m3u8?token=value", [], None
        )

        self.assertEqual(options, [*HTTP_RECONNECT_OPTIONS, "-http_persistent", "0",
                                   "-allowed_extensions", "ALL", "-extension_picky", "0"])

    def test_local_input_does_not_enable_http_reconnect(self) -> None:
        self.assertEqual(ffmpeg_input_options("/tmp/video.mp4", [], None), [])


if __name__ == "__main__":
    unittest.main()
