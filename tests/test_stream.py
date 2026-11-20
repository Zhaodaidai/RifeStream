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
    normalize_headers,
    owns_stream_process,
    parse_subtitle_tracks,
    probe_media,
)


class StreamInputTests(unittest.TestCase):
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
