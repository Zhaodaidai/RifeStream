import json
from pathlib import Path
import shutil
import subprocess
import tempfile
import threading
import unittest
from unittest.mock import patch

from rife import mpv_danmaku as dm, webui
from rife.sessions import atomic_json, read_json


class MpvDanmakuTests(unittest.TestCase):
    def test_preferences_validate_without_accepting_nan_or_truthy_strings(self):
        for value in ({'speed': float('nan')}, {'enabled': 'false'}, {'area': 60}, {'delay': 121}, {'opacity': True}):
            with self.subTest(value=value), self.assertRaises(ValueError):
                dm.normalize_settings(value, strict=True)
        self.assertEqual(dm.normalize_settings({'enabled': False, 'speed': 1.5})['enabled'], False)
        self.assertEqual(dm.normalize_settings({'speed': -2})['speed'], 1)

    def test_speed_accepts_point_one_and_rejects_values_below_it(self):
        self.assertEqual(dm.normalize_settings({'speed': 0.1}, strict=True)['speed'], 0.1)
        with self.assertRaises(ValueError):
            dm.normalize_settings({'speed': 0.09}, strict=True)
        entries = dm.layout_comments([dict(time=0, text='slow', mode=1)],
                                    {**dm.DEFAULTS, 'speed': 0.1})
        self.assertAlmostEqual(entries[0]['end'] - entries[0]['time'], 80)

    def test_safe_plain_text_preserves_emoji_alt_without_remote_image_markup(self):
        text = dm.plain_text('中文 <img src="https://x/a" alt="[开心]" onerror="x"> &amp; <img src="a">\nnext')
        self.assertEqual(text, '中文 [开心] & □ next')
        self.assertEqual(dm.plain_text('<img alt="">'), '□')

    def test_collision_rules_include_faster_bullets_and_fixed_comments(self):
        comments = [dict(time=i / 10, text=('长' * (30 if i % 2 else 2)), mode=1) for i in range(200)]
        comments += [dict(time=2.2, text='top', mode=5), dict(time=4.2, text='bottom', mode=4)]
        entries = dm.layout_comments(comments, dm.DEFAULTS)
        self.assertTrue(entries)
        self.assertLess(len(entries), len(comments))
        for i, entry in enumerate(entries):
            for previous in entries[:i]:
                if entry['y'] != previous['y'] or entry['time'] >= previous['end']:
                    continue
                self.assertEqual((entry['mode'], previous['mode']), (1, 1))
                for moment in (entry['time'], min(previous['end'], entry['end']) - .00001):
                    new_left = 1280 - entry['velocity'] * (moment - entry['time'])
                    old_right = 1280 - previous['velocity'] * (moment - previous['time']) + previous['width']
                    self.assertGreaterEqual(new_left, old_right + 15.9)
        faster = dm.layout_comments(comments[:1], {**dm.DEFAULTS, 'speed': 2})[0]
        self.assertEqual(faster['end'] - faster['time'], 4)

    def test_ass_uses_native_timed_motion_and_never_accepts_remote_override_tags(self):
        comments = [dict(time=1.234, text='中文 {\\pos(1,1)}', mode=1, color=0xFF0000),
                    dict(time=4, text='固定', mode=5, color=0x00FF00)]
        entries = dm.layout_comments(comments, dm.DEFAULTS)
        ass = dm.make_ass(entries, {**dm.DEFAULTS, 'opacity': 50}).decode('utf-8-sig')
        self.assertIn('PlayResX: 1280', ass)
        self.assertIn('\\move(1280,', ass)
        self.assertIn(',4,8004)', ass, 'compensate for centisecond start rounding with millisecond movement')
        self.assertIn('\\c&H0000FF&', ass)
        self.assertIn('\\pos(', ass)
        self.assertNotIn('{\\pos(1,1)}', ass)
        self.assertIn('&H80FFFFFF', ass)
        self.assertEqual(dm.ass_timestamp(3661.239), '1:01:01.23')

    def test_loader_failure_and_settings_do_not_block_or_poison_playback(self):
        with tempfile.TemporaryDirectory() as folder, patch.object(dm, 'read_settings', return_value=dict(dm.DEFAULTS)):
            bridge = dm.DanmakuBridge({'title': 'test'}, directory=folder,
                loader=lambda item: (_ for _ in ()).throw(ValueError('provider unavailable')))
            bridge.tick()
            self.assertEqual(read_json(bridge.path)['state'], 'error')
            bridge.close()
            self.assertFalse(bridge.path.exists())

    def test_episode_switch_during_fetch_drops_old_data_and_source_changes_clear_immediately(self):
        with tempfile.TemporaryDirectory() as folder, patch.object(dm, 'read_settings', return_value=dict(dm.DEFAULTS)):
            playlist = Path(folder) / 'playlist.json'
            atomic_json(playlist, {'items': [{'id': 'one', 'title': 'old'}]})
            def load(item):
                if item['title'] == 'old':
                    atomic_json(playlist, {'items': [{'id': 'one', 'title': 'new'}]})
                return {'comments': [{'time': 0, 'text': item['title']}], 'source': item['title']}
            bridge = dm.DanmakuBridge({}, item_id='one', playlist_file=playlist, directory=folder, loader=load)
            bridge.tick()
            self.assertEqual(read_json(bridge.data_path)['entries'], [])
            bridge.tick()
            self.assertEqual(read_json(bridge.data_path)['entries'][0]['text'], 'new')
            revision = read_json(bridge.path)['data_revision']
            bridge.tick()
            self.assertEqual(read_json(bridge.path)['data_revision'], revision, 'unchanged polling never re-layouts')
            bridge.close()

    def test_close_during_slow_fetch_never_recreates_session_files(self):
        with tempfile.TemporaryDirectory() as folder, patch.object(dm, 'read_settings', return_value=dict(dm.DEFAULTS)):
            started, release = threading.Event(), threading.Event()
            def load(item):
                started.set()
                release.wait(3)
                return {'comments': [{'time': 0, 'text': 'late'}]}
            bridge = dm.DanmakuBridge({'title': 'test'}, directory=folder, loader=load).start()
            self.assertTrue(started.wait(2))
            bridge.close()
            release.set()
            bridge.thread.join(2)
            self.assertFalse(bridge.path.exists())
            self.assertFalse(bridge.data_path.exists())

    def test_settings_route_persists_and_migrates_only_once(self):
        with tempfile.TemporaryDirectory() as folder, patch.object(dm, 'SETTINGS_FILE', Path(folder) / 'settings.json'):
            h = object.__new__(webui.WebHandler)
            h.path = '/api/danmaku/settings'
            h.send_json = lambda *a: None
            h.state_payload = lambda: {}
            with patch.object(webui, 'read_json', return_value={'opacity': 80, 'enabled': True}), patch.object(webui, 'spawn_stream') as spawn:
                h.do_POST()
                spawn.assert_not_called()
            self.assertEqual(dm.read_settings()['opacity'], 80)
            with patch.object(webui, 'read_json', return_value={'opacity': 25, 'only_if_unconfigured': True}):
                h.do_POST()
            self.assertEqual(dm.read_settings()['opacity'], 80)

    def test_lua_real_runtime_native_track_toggle_seek_and_source_isolation(self):
        lua = shutil.which('luajit') or 'C:/msys64/ucrt64/bin/luajit.exe'
        if not Path(lua).is_file():
            self.skipTest('LuaJIT not installed')
        result = subprocess.run([lua, 'tests/mpv_danmaku_harness.lua'], capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
