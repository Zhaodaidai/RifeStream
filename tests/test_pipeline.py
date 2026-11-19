"""Native MPV supervision: success, failure, interrupted startup, and cleanup."""
import io
import subprocess
import sys
import unittest
from unittest.mock import Mock, patch
from rife import stream


class NativeLifecycleTests(unittest.TestCase):
    def source(self):
        return stream.StreamInput('fixture.mkv', None, [], None,
            stream.MediaInfo(stream.Fraction(24), 1920, 1080, 60), stream.Fraction(24))

    def execute(self, command, prepare=None):
        with patch('sys.argv', ['stream', 'fixture.mkv']), patch.object(stream, 'WORKER_SESSION_ID', None), \
             patch.object(stream, 'build_mpv_command', return_value=command), \
             patch.object(stream, 'prepare_native_playback', side_effect=prepare or (lambda *a: {})), \
             patch('sys.stderr', io.StringIO()):
            args = stream.parse_args()
            runner = stream.PipelineRunner()
            return runner, runner.run(self.source(), args, stream.build_timeline(self.source(), args))

    def test_real_player_success_and_failure(self):
        for code in (0, 3):
            runner, result = self.execute([sys.executable, '-c', f'raise SystemExit({code})'])
            self.assertEqual(result.returncode, code)
            self.assertEqual(set(runner.processes), {'player'})
            self.assertIsNotNone(runner.processes['player'].poll())

    def test_prepare_failure_does_not_start_player(self):
        runner, result = self.execute(['unused'], lambda *a: (_ for _ in ()).throw(RuntimeError('bad engine')))
        self.assertEqual(result.failed_stage, 'native-prepare')
        self.assertFalse(runner.processes)

    def test_startup_error_is_reported(self):
        _, result = self.execute(['E:/nonexistent-native-test/mpv.exe'])
        self.assertEqual(result.failed_stage, 'player')
        self.assertNotEqual(result.returncode, 0)

    def test_cleanup_terminates_player_and_continues_on_error(self):
        runner = stream.PipelineRunner()
        player = Mock(); player.poll.return_value = None
        runner.processes['player'] = player
        with patch.object(stream, 'stop_process', side_effect=OSError('cleanup failed')):
            runner.cleanup()
        self.assertEqual(runner.stopped, ['player'])
        self.assertTrue(runner.cleanup_errors)

    def test_superseded_session_exits_wait(self):
        runner = stream.PipelineRunner()
        with patch.object(stream, 'WORKER_SESSION_ID', 'old'), patch.object(stream, 'owns_stream_process', return_value=False):
            self.assertEqual(runner.wait(), ('stopped', 143, None))
