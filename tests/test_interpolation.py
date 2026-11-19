import argparse
import hashlib
import io
import json
import ssl
from fractions import Fraction
from pathlib import Path
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

from rife import stream, webui
from rife.interpolation import ensure_distildrba_model, model_download_ssl_context




class DistilDRBATests(unittest.TestCase):
    def setUp(self):
        model_download = patch('rife.interpolation.ensure_distildrba_model')
        model_download.start()
        self.addCleanup(model_download.stop)



    def test_cli_distildrba_all_factors_and_reject_removed_rife(self):
        for factor in (2, 3, 4, 5):
            with self.subTest(factor=factor), patch.object(sys, 'argv', [
                'stream', 'fixture.mkv', '--model', 'distildrba-v2-lite', '--factor', str(factor)
            ]):
                self.assertEqual(stream.parse_args().factor, factor)
        for factor in (2, 3, 4, 5):
            with patch.object(sys, 'argv', ['stream', 'fixture.mkv', '--factor', str(factor)]):
                self.assertEqual(stream.parse_args().factor, factor)
        with patch.object(sys, 'argv', ['stream', 'fixture.mkv', '--model', 'rife']), \
             patch('sys.stderr', io.StringIO()), self.assertRaises(SystemExit):
            stream.parse_args()

    def test_automatic_factor_and_legacy_settings(self):
        for rate, factor in [('24000/1001', 5), ('24', 5), ('25', 5),
                             ('26', 5), ('26001/1000', 4), ('30', 4),
                             ('50', 2), ('60000/1001', 2), ('60', 2),
                             ('120', 2), ('20', 6), ('16', 8), ('12', 10)]:
            with self.subTest(rate=rate):
                self.assertEqual(stream.automatic_factor(Fraction(rate)), factor)
                source = stream.StreamInput('fixture.mkv', None, [], None,
                    stream.MediaInfo(Fraction(rate), 1920, 1080, 60), Fraction(rate))
                args = SimpleNamespace(factor=None, start=0, duration=0)
                timeline = stream.build_timeline(source, args)
                self.assertEqual(timeline.output_rate, Fraction(rate) * factor)
                self.assertEqual(args.factor, factor)
        with self.assertRaises(ValueError):
            stream.automatic_factor(Fraction(0))
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'playlist.json'
            playlist = webui.Playlist(path)
            playlist.update_settings({'distildrba_factor': 5})
            playlist.save()
            self.assertNotIn('distildrba_factor', json.loads(path.read_text())['settings'])
        self.assertNotIn('--factor', webui.stream_command('fixture.mkv', None))

    def test_settings_persist_and_validate(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'playlist.json'
            playlist = webui.Playlist(path)
            self.assertEqual(playlist.settings().model, 'distildrba-v2-lite')
            playlist.update_settings({'model': 'distildrba-v2-lite'})
            self.assertEqual(webui.Playlist(path).settings().model, 'distildrba-v2-lite')
        for value in ('bad', [], None):
            with self.subTest(value=value):
                with self.assertRaises(ValueError):
                    webui.parse_settings({'model': value}, strict=True)
                self.assertEqual(webui.parse_settings({'model': value}).model, 'distildrba-v2-lite')
        command = webui.stream_command('fixture.mkv', None, model='distildrba-v2-lite')
        self.assertNotIn('--model', command)

    def test_old_rife_playlist_migrates_to_automatic_factor(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'playlist.json'
            path.write_text(json.dumps({'settings': {'model': 'rife', 'distildrba_factor': 5}}))
            playlist = webui.Playlist(path)
            self.assertEqual(playlist.settings().model, 'distildrba-v2-lite')
            self.assertFalse(hasattr(playlist.settings(), "distildrba_factor"))
            playlist.save()
            self.assertEqual(json.loads(path.read_text())['settings']['model'], 'distildrba-v2-lite')

    def test_start_switch_and_seek_keep_selected_model(self):
        with tempfile.TemporaryDirectory() as directory:
            playlist = webui.Playlist(Path(directory) / 'playlist.json')
            items = playlist.add_sources(['https://example.com/one', 'https://example.com/two'])
            playlist.update_settings({'model': 'distildrba-v2-lite', 'output': 'mpv', 'distildrba_factor': 5})
            with patch.object(webui, 'PLAYLIST', playlist), \
                 patch.object(webui, 'PLAYBACK', webui.Playback()), \
                 patch.object(webui, 'spawn_stream') as spawn, \
                 patch.object(webui, 'stream_running', return_value=True), \
                 patch.object(webui, 'playback_snapshot', return_value={'duration': 600}):
                webui.start_item(items[0].id)
                webui.start_item(None, offset=1)
                webui.seek_to(120)
                with self.assertRaises(ValueError):
                    playlist.update_settings({'model': 'rife'})
            self.assertEqual(spawn.call_count, 3)
            for call in spawn.call_args_list[:3]:
                self.assertEqual(call.kwargs['model'], 'distildrba-v2-lite')
                self.assertEqual(call.kwargs['output'], 'mpv')
                self.assertNotIn('factor', call.kwargs)
            self.assertEqual(spawn.call_args_list[2].args[2], 120)







class DistilDRBAModelTests(unittest.TestCase):
    def test_download_context_adds_certifi_to_system_trust(self):
        context = Mock()
        certifi = SimpleNamespace(where=lambda: '/fixture/cacert.pem')
        with patch.dict(sys.modules, {'certifi': certifi}), \
             patch('rife.interpolation.ssl.create_default_context', return_value=context) as default:
            self.assertIs(model_download_ssl_context(), context)
        default.assert_called_once_with()
        context.load_verify_locations.assert_called_once_with(cafile='/fixture/cacert.pem')

    def test_download_context_without_certifi_keeps_certificate_verification(self):
        with patch.dict(sys.modules, {'certifi': None}):
            context = model_download_ssl_context()
        self.assertEqual(context.verify_mode, ssl.CERT_REQUIRED)
        self.assertTrue(context.check_hostname)

    def test_windows_installer_supports_network_share_and_cleans_mapping(self):
        root = Path(__file__).resolve().parent.parent
        script = (root / 'tools/install_distildrba.bat').read_text()
        self.assertIn('setlocal EnableExtensions', script)
        self.assertIn('pushd "%~dp0.."\nif errorlevel 1 exit /b 1', script)
        self.assertNotIn('cd /d', script)
        self.assertIn('runtime\\python.exe -m pip install "torch==2.11.0+cpu"', script)
        self.assertIn('popd\nexit /b 0', script)
        self.assertIn(':failed', script)
        self.assertIn('popd\nexit /b 1', script)

    def test_download_verifies_checksum_and_reuses_valid_file(self):
        contents = b'test model weights'
        checksum = hashlib.sha256(contents).hexdigest()
        with tempfile.TemporaryDirectory() as directory, \
             patch('rife.interpolation.DISTILDRBA_MODEL_SHA256', checksum), \
             patch('rife.interpolation.urlopen', return_value=io.BytesIO(contents)) as download:
            destination = ensure_distildrba_model(directory)
            self.assertEqual(destination.read_bytes(), contents)
            self.assertEqual(ensure_distildrba_model(directory), destination)
            download.assert_called_once()
            context = download.call_args.kwargs['context']
            self.assertEqual(context.verify_mode, ssl.CERT_REQUIRED)
            self.assertTrue(context.check_hostname)
            self.assertEqual(list(Path(directory).iterdir()), [destination])

    def test_bad_download_preserves_existing_model_and_cleans_temporary_file(self):
        with tempfile.TemporaryDirectory() as directory, \
             patch('rife.interpolation.urlopen', return_value=io.BytesIO(b'404 Not Found')):
            destination = Path(directory) / 'v2_lite.pkl'
            destination.write_bytes(b'previous model')
            with self.assertRaisesRegex(RuntimeError, 'SHA-256'):
                ensure_distildrba_model(directory)
            self.assertEqual(destination.read_bytes(), b'previous model')
            self.assertEqual(list(Path(directory).iterdir()), [destination])


if __name__ == '__main__':
    unittest.main()
