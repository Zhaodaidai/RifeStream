import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from rife import stream, webui


class LocalPlaybackTests(unittest.TestCase):
    def test_hls_player_disables_segment_connection_reuse_only_for_hls(self):
        for extension in ("m3u8", "mp4"):
            source = self.source()
            source.video = "https://example.test/video." + extension + "?signed=1"
            with patch.object(stream, "resolve_mpv", return_value="/fixture/mpv"):
                command = stream.build_mpv_command(self.arguments(), source)
            self.assertEqual("--demuxer-lavf-o-append=http_persistent=0" in command,
                             extension == "m3u8")
    def test_prepared_session_reuses_tracks_without_probe_or_manifest_request(self):
        args = self.arguments('--session-id', 'session-one')
        args.input = "https://cdn.test/a.mpd"
        prepared = self.source()
        prepared.video = "https://cdn.test/video.m4s?signature=keep"
        prepared.audio = "https://cdn.test/audio.m4s?signature=keep"
        prepared.headers = ["User-Agent: libmpv"]
        record = {"session_id": "session-one",
                  "prepared_input": stream.prepared_input_payload(prepared, args.input)}
        with patch.object(stream, "session_store") as store, \
                patch.object(stream, "probe_media") as probe, \
                patch("rife.dash.split_static_dash") as split:
            store.return_value.read.return_value = record
            restored = stream.prepare_input(args)
            self.assertEqual(restored.video, prepared.video)
            self.assertEqual(restored.audio, prepared.audio)
            self.assertEqual(restored.info, prepared.info)
            probe.assert_not_called()
            split.assert_not_called()
            args.input = "https://cdn.test/other.mpd"
            self.assertIsNone(stream.restore_prepared_input(args))
            args.input = "https://cdn.test/a.mpd"
            args.session_id = "session-two"
            self.assertIsNone(stream.restore_prepared_input(args))

    def test_dash_player_uses_same_user_agent_as_probe(self):
        source = self.source()
        source.video = "https://example.test/a.mpd"
        source.headers = ["User-Agent: libmpv"]
        with patch.object(stream, "resolve_mpv", return_value="/fixture/mpv"):
            command = stream.build_mpv_command(self.arguments(), source)
        self.assertIn("--user-agent=libmpv", command)
        self.assertNotIn("--http-header-fields-append=User-Agent: libmpv", command)

    def arguments(self, *extra):
        with patch('sys.argv', ['stream', '/fixture/video.mkv', *extra]):
            return stream.parse_args()

    def source(self, **kwargs):
        return stream.StreamInput('/fixture/video.mkv', None, [], None,
            stream.MediaInfo(stream.Fraction(25), 1920, 1080, 60), stream.Fraction(25))

    def test_mpv_direct_source_command_and_explicit_executable(self):
        with patch.object(stream.shutil, 'which', return_value='/fixture/mpv') as which:
            command = stream.build_mpv_command(self.arguments('--output', 'mpv', '--mpv-path', '/fixture/mpv'), self.source())
        which.assert_called_once_with('/fixture/mpv')
        self.assertEqual(command[0], '/fixture/mpv')
        self.assertEqual(command[-2:], ['--', '/fixture/video.mkv'])
        self.assertIn('--vf=distildrba-cuda', command)
        self.assertIn('--hwdec=nvdec', command)
        self.assertIn('--hwdec-software-fallback=no', command)
        self.assertIn('--gpu-api=vulkan', command)
        self.assertNotIn('pipe:1', command)
        self.assertIn(f"--config-dir={stream.ROOT / 'runtime' / 'mpv-native' / 'portable_config'}", command)
        self.assertNotIn('--no-config', command)
        self.assertIn('--border=no', command)
        self.assertIn('--osc=no', command)
        self.assertIn('--osd-bar=no', command)
        self.assertIn('--input-terminal=no', command)
        self.assertIn('--keep-open=no', command)
        self.assertIn(f"--script={stream.ROOT / 'native/mpv/thumbfast/thumbfast.lua'}", command)
        self.assertIn('--script-opts-append=thumbfast-network=yes', command)
        self.assertIn('--script-opts-append=thumbfast-quit_after_inactivity=15', command)


    def test_direct_source_keeps_network_audio_subtitles_and_start(self):
        source = self.source()
        source.video = 'https://example.test/video'
        source.audio = 'https://example.test/audio'
        source.headers = ['Cookie: a=1,b=2', 'Referer: https://example.test/']
        source.title = 'example'
        args = self.arguments('--output', 'mpv', '--start', '12', '--duration', '30',
                              '--subtitles', 'D:/subtitle.ass', '--http-proxy', 'http://localhost:8080')
        with patch.object(stream, 'resolve_mpv', return_value='/fixture/mpv'):
            command = stream.build_mpv_command(args, source)
        for option in ('--audio-file=https://example.test/audio', '--http-header-fields-append=Cookie: a=1,b=2',
                       '--start=12.0', '--length=30.0', '--sub-file=D:/subtitle.ass',
                       '--force-media-title=example', '--http-proxy=http://localhost:8080'):
            self.assertIn(option, command)
        self.assertEqual(command[-1], source.video)

    def test_native_player_is_resolved_before_old_stock_mpv(self):
        with patch.dict(stream.os.environ, {'RIFE_NATIVE_RUNTIME_DISABLE': '1'}, clear=True), patch.object(stream.shutil, 'which', side_effect=lambda path: path) as which:
            self.assertIn('mpv-native', stream.resolve_mpv())
        self.assertEqual(which.call_count, 1)

    def test_native_playback_never_builds_media_pipeline(self):
        args = self.arguments('--output', 'mpv')
        source = self.source()
        with patch.object(stream, 'prepare_native_playback', return_value={}), \
             patch.object(stream, 'build_mpv_command', return_value=['/fixture/mpv']), \
             patch.object(stream, 'build_decoder_command', create=True) as decoder, \
             patch.object(stream, 'build_encoder_command', create=True) as encoder, \
             patch.object(stream, 'build_vspipe_command', create=True) as vspipe, \
             patch.object(stream.PipelineRunner, 'start') as start, \
             patch.object(stream.PipelineRunner, 'wait', return_value=('finished', 0, None)), \
             patch('sys.stderr'):
            self.assertEqual(stream.run_pipeline(source, args), 0)
        decoder.assert_not_called()
        encoder.assert_not_called()
        vspipe.assert_not_called()
        start.assert_called_once()
        self.assertEqual(start.call_args.args, ('player', ['/fixture/mpv']))
        self.assertIn('DISTILDRBA_DANMAKU', start.call_args.kwargs['env'])

    def test_missing_mpv_reports_actionable_error(self):
        with patch.object(stream.shutil, 'which', return_value=None):
            with self.assertRaisesRegex(RuntimeError, 'MPV not found'):
                stream.resolve_mpv('/missing/mpv')

    def test_output_setting_persists_and_builds_worker_command(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'playlist.json'
            playlist = webui.Playlist(path)
            self.assertEqual(playlist.settings().output, 'mpv')
            playlist.update_settings({'output': 'mpv'})
            self.assertEqual(webui.Playlist(path).settings().output, 'mpv')
        command = webui.stream_command('/fixture/video.mkv', None, output='mpv')
        self.assertEqual(command[-2:], ['--output', 'mpv'])
        with self.assertRaises(ValueError):
            webui.parse_settings({'output': 'invalid'}, strict=True)
        self.assertEqual(webui.parse_settings({'output': []}).output, 'mpv')

    def test_local_playback_does_not_probe_hls_files(self):
        with patch.object(webui, 'PLAYBACK', webui.Playback(output='mpv')), \
             patch.object(webui, 'session_store') as store:
            store.return_value.read.return_value = None
            snapshot = webui.playback_snapshot(True, status=None)
        self.assertEqual(snapshot['output'], 'mpv')
        self.assertNotIn('hls_ready', snapshot)

    def test_missing_mpv_does_not_stop_existing_playback(self):
        with patch.object(stream, 'resolve_mpv', side_effect=RuntimeError('MPV not found')), \
             patch.object(webui, 'stop_stream') as stop:
            with self.assertRaisesRegex(RuntimeError, 'MPV not found'):
                webui.spawn_stream('/fixture/video.mkv', None, output='mpv')
        stop.assert_not_called()


if __name__ == '__main__':
    unittest.main()
