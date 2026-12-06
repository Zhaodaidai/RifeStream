import unittest
import tempfile
from pathlib import Path
from fractions import Fraction
from argparse import Namespace
from types import SimpleNamespace
from rife import stream, webui

class TargetFpsTests(unittest.TestCase):
    def test_defaults_and_independent_persistence(self):
        with tempfile.TemporaryDirectory() as d:
            p=webui.Playlist(Path(d)/'state.json')
            self.assertEqual((p.settings().local_target_fps,p.settings().mobile_target_fps),(130,70))
            p.update_settings({'local_target_fps':100})
            p.update_settings({'mobile_target_fps':60})
            q=webui.Playlist(p.path)
            self.assertEqual((q.settings().local_target_fps,q.settings().mobile_target_fps),(100,60))
            q.update_settings({'skip_intro':True})
            self.assertEqual(q.settings().mobile_target_fps,60)

    def test_invalid_values(self):
        for key in ['local_target_fps','mobile_target_fps']:
            for value in [True,0,23,241,70.5,'70',None,float('inf')]:
                with self.subTest(key=key,value=value):
                    with self.assertRaises(ValueError): webui.parse_settings({key:value},strict=True)
                    self.assertEqual(getattr(webui.parse_settings({key:value}),key),130 if key.startswith('local') else 70)

    def test_worker_command(self):
        c=webui.stream_command('test.mp4',None,target_fps=100)
        self.assertEqual(c[c.index('--target-fps')+1],'100')
        self.assertNotIn('--factor',c)

    def test_source_rates_and_native_bounds(self):
        for rate,target,factor in [(24,130,5),(24,100,4),(24,70,2),(25,130,5),(30,130,4),(60,130,2),(120,70,2),(1,240,12)]:
            with self.subTest(rate=rate,target=target): self.assertEqual(stream.automatic_factor(Fraction(rate),target),factor)
        self.assertEqual(stream.automatic_factor(Fraction(24000,1001),130),5)

    def test_manual_factor_keeps_priority(self):
        source=SimpleNamespace(rate=Fraction(24),info=SimpleNamespace(duration=4))
        args=Namespace(factor=3,target_fps=100,start=0,duration=0)
        self.assertEqual(stream.build_timeline(source,args).factor,3)

    def test_play_and_seek_forward_local_setting(self):
        from unittest.mock import patch
        from types import SimpleNamespace
        with tempfile.TemporaryDirectory() as d:
            playlist=webui.Playlist(Path(d)/'state.json')
            playlist.state.items=[webui.PlaylistItem('fixture','test.mp4','fixture','file')]
            playlist.state.current_id='fixture'
            playlist.update_settings({'local_target_fps':100,'mobile_target_fps':60})
            with patch.object(webui,'PLAYLIST',playlist), patch.object(webui,'spawn_stream') as spawn, patch.object(webui,'remember_playback'), patch.object(webui,'saved_position',return_value=0), patch.object(webui,'stream_running',return_value=False), patch.object(webui,'playback_snapshot',return_value={'duration':4}):
                webui.start_item(playlist.state.items[0].id)
                self.assertEqual(spawn.call_args.kwargs['target_fps'],100)
                self.assertEqual(spawn.call_args.kwargs['mobile_target_fps'],60)
                webui.seek_to(1)
                self.assertEqual(spawn.call_args.kwargs['target_fps'],100)
                self.assertEqual(spawn.call_args.kwargs['mobile_target_fps'],60)
