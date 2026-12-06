import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import patch

from rife import timing


class StartupTimingTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        patcher = patch.object(timing, "TRACE_DIR", self.root)
        patcher.start()
        self.addCleanup(patcher.stop)

    def test_nested_exclusive_time_and_retry_aggregation(self):
        trace = timing.StartupTrace()
        token = timing.CURRENT.set(trace)
        self.addCleanup(timing.CURRENT.reset, token)
        ticks = [trace.started_ns + ms * 1_000_000 for ms in (0, 1, 2, 3, 13, 14, 15)]
        with patch.object(timing.time, "monotonic_ns", side_effect=ticks):
            with timing.stage("input_prepare"):
                with self.assertRaises(ValueError):
                    with timing.stage("ffprobe"):
                        raise ValueError("secret URL must not be recorded")
                with timing.stage("ffprobe"):
                    pass
            with patch("sys.stderr", new=io.StringIO()):
                trace.finish("first_frame")
        report = timing.summarize(trace.path)
        rows = [json.loads(line) for line in trace.path.read_text().splitlines()]
        self.assertEqual(sum(row.get("outcome") == "error" for row in rows), 1)
        self.assertIn("largest_measured_stage=ffprobe", report)
        probe = next(line.split(" | ") for line in report.splitlines() if line.startswith("ffprobe |"))
        self.assertEqual(probe[3:5], ["2", "1"])
        self.assertNotIn("secret URL", trace.path.read_text())
        self.assertEqual(timing.STACK.get(), ())

    def test_summary_subtracts_children_without_double_counting(self):
        path = self.root / "fixture.jsonl"
        rows = [
            dict(event="begin", span_id="parent", parent=None, name="prepare", elapsed_ms=0),
            dict(event="begin", span_id="child", parent="parent", name="build", elapsed_ms=10),
            dict(event="end", span_id="child", outcome="ok", elapsed_ms=90),
            dict(event="end", span_id="parent", outcome="ok", elapsed_ms=100),
            dict(event="finish", outcome="first_frame", elapsed_ms=110),
        ]
        path.write_text("\n".join(json.dumps(row) for row in rows))
        report = timing.summarize(path)
        self.assertIn("build | 80.0 | 80.0", report)
        self.assertIn("prepare | 20.0 | 100.0", report)
        self.assertIn("uninstrumented_ms=10.0", report)

    def test_first_frame_finishes_once_and_keeps_failure_distinct(self):
        trace = timing.StartupTrace()
        token = timing.CURRENT.set(trace)
        self.addCleanup(timing.CURRENT.reset, token)
        environment = timing.player_environment({})
        timing.check_first_frame()
        self.assertFalse(trace.finished)
        Path(environment["RIFE_STARTUP_READY"]).write_text('{"event":"playback-restart"}')
        Path(environment["RIFE_STARTUP_NATIVE"]).write_text(json.dumps({
            "version": 1, "stages": [{"name": "engine_deserialize", "duration_ms": 125}],
        }))
        with patch("sys.stderr", new=io.StringIO()):
            timing.check_first_frame()
            timing.check_first_frame()
            trace.finish("no_first_frame")
        report = timing.summarize(trace.path)
        self.assertIn("outcome=first_frame", report)
        self.assertIn("mpv_open_to_first_frame", report)
        self.assertIn("[mpv-native] engine_deserialize: 125.0 ms", report)
        self.assertEqual(trace.path.read_text().count('"event": "finish"'), 1)

    def test_logging_failure_does_not_break_playback(self):
        trace = timing.StartupTrace()
        token = timing.CURRENT.set(trace)
        self.addCleanup(timing.CURRENT.reset, token)
        with patch.object(Path, "mkdir", side_effect=OSError("read only")):
            with timing.stage("ffprobe"):
                pass

    def test_parent_worker_trace_crosses_real_process_boundary(self):
        @timing.playback_trace
        def request():
            trace = timing.CURRENT.get()
            environment = timing.worker_environment()
            environment["TIMING_TEST_DIR"] = str(self.root)
            script = '''
import os
from pathlib import Path
from rife import timing
timing.TRACE_DIR = Path(os.environ['TIMING_TEST_DIR'])
@timing.worker_trace
def worker():
    with timing.stage('engine_prepare'):
        pass
    environment = timing.player_environment({})
    Path(environment['RIFE_STARTUP_READY']).write_text('{"event":"playback-restart"}')
    timing.check_first_frame()
worker()
'''
            result = subprocess.run([sys.executable, "-c", script], env=environment,
                                    capture_output=True, text=True, check=True)
            return trace, result

        with patch("sys.stderr", new=io.StringIO()):
            trace, result = request()
        report = timing.summarize(trace.path)
        self.assertIn("outcome=first_frame", result.stderr)
        self.assertIn("worker_boot", report)
        rows = [json.loads(line) for line in trace.path.read_text().splitlines()]
        self.assertEqual(len({row["trace_id"] for row in rows}), 1)
        self.assertEqual(len({row["pid"] for row in rows}), 2)
        self.assertIsNone(timing.CURRENT.get())

    def test_missing_first_frame_and_invalid_environment(self):
        @timing.worker_trace
        def worker():
            return 7

        with patch.dict(os.environ, {"RIFE_STARTUP_TRACE": "../../secret", "RIFE_STARTUP_STARTED_NS": "bad"}), \
                patch("sys.stderr", new=io.StringIO()) as output:
            self.assertEqual(worker(), 7)
        self.assertIn("outcome=no_first_frame", output.getvalue())
        self.assertEqual(len(list(self.root.glob("*.jsonl"))), 1)

    @unittest.skipUnless(shutil.which("lua"), "Lua interpreter unavailable")
    def test_real_status_script_only_signals_first_playback_restart(self):
        script = '''
local events = {}
local signals = 0
local clock = 0
package.preload['mp'] = function()
    return {
        enable_messages = function() end,
        register_event = function(name, callback) events[name] = callback end,
        add_periodic_timer = function() end,
        observe_property = function() end,
        get_property_number = function() return nil end,
        get_time = function() clock = clock + 0.1; return clock end,
    }
end
package.preload['mp.utils'] = function()
    return {
        parse_json = function() return {} end,
        format_json = function(value)
            assert(value.event == 'playback-restart')
            assert(#value.milestones == 5)
            assert(value.milestones[1].name == 'script_loaded')
            assert(value.milestones[2].name == 'start_file')
            assert(value.milestones[3].name == 'file_loaded')
            assert(value.milestones[4].name == 'video_reconfig')
            assert(value.milestones[5].name == 'playback_restart')
            for index = 2, #value.milestones do
                assert(value.milestones[index].elapsed_ms > value.milestones[index - 1].elapsed_ms)
            end
            signals = signals + 1
            return '{"event":"playback-restart"}'
        end,
    }
end
dofile(arg[1])
assert(io.open(os.getenv('RIFE_STARTUP_READY'), 'r') == nil)
events['start-file']()
events['file-loaded']()
assert(signals == 0)
events['video-reconfig']()
events['video-reconfig']()
events['playback-restart']()
events['playback-restart']()
assert(signals == 1)
'''
        environment = os.environ.copy()
        environment["RIFE_STARTUP_READY"] = str(self.root / "first-frame.json")
        environment.pop("DISTILDRBA_NATIVE_STATUS", None)
        harness = self.root / "status-test.lua"
        harness.write_text(script)
        subprocess.run([shutil.which("lua"), str(harness), "native/mpv/status.lua"],
                       env=environment, capture_output=True, text=True, check=True)
        self.assertEqual(json.loads((self.root / "first-frame.json").read_text()),
                         {"event": "playback-restart"})

    def test_mpv_event_intervals_preserve_order_and_do_not_double_count(self):
        rows = [dict(event="mpv_detail", milestones=[
            dict(name="script_loaded", elapsed_ms=0),
            dict(name="start_file", elapsed_ms=10),
            dict(name="file_loaded", elapsed_ms=2010),
            dict(name="video_reconfig", elapsed_ms=3010),
            dict(name="playback_restart", elapsed_ms=3510),
        ])]
        report = "\n".join(timing.mpv_details(rows, 4016))
        self.assertIn("start_file -> file_loaded: 2000.0 ms", report)
        self.assertIn("file_loaded -> video_reconfig: 1000.0 ms", report)
        self.assertIn("video_reconfig -> playback_restart: 500.0 ms", report)
        self.assertIn("before_script_and_observation_overhead: 506.0 ms", report)
        self.assertIn("rebuild native DLL", report)

    def test_mpv_missing_and_out_of_order_events_are_safe(self):
        self.assertEqual(timing.mpv_details([], 100), [])
        rows = [dict(event="mpv_detail", milestones=[
            dict(name="script_loaded", elapsed_ms=0),
            dict(name="file_loaded", elapsed_ms=50),
            dict(name="video_reconfig", elapsed_ms=20),
            dict(name="playback_restart", elapsed_ms=100),
        ])]
        report = "\n".join(timing.mpv_details(rows, 100))
        self.assertIn("file_loaded -> playback_restart: 50.0 ms", report)
        self.assertNotIn("-> video_reconfig", report)

    @unittest.skipUnless(shutil.which("g++"), "C++ compiler unavailable")
    def test_native_startup_recorder_compiles_and_emits_durations(self):
        source = self.root / "startup.cpp"
        source.write_text('''
#include "startup_trace.h"
int main() {
    StartupTrace trace;
    trace.mark("engine_file_read");
    trace.mark("engine_deserialize");
    trace.publish();
}
''')
        executable = self.root / "startup"
        subprocess.run([shutil.which("g++"), "-std=c++17", "-Wall", "-Wextra", "-Werror",
                        "-I", "native", str(source), "-o", str(executable)], check=True,
                       capture_output=True, text=True)
        destination = self.root / "原生计时.json"
        environment = dict(os.environ, RIFE_STARTUP_NATIVE=str(destination))
        subprocess.run([str(executable)], env=environment, check=True)
        payload = json.loads(destination.read_text())
        self.assertEqual(payload["version"], 1)
        self.assertEqual([entry["name"] for entry in payload["stages"]],
                         ["engine_file_read", "engine_deserialize"])
        self.assertTrue(all(entry["duration_ms"] >= 0 for entry in payload["stages"]))
        destination.unlink()
        environment.pop("RIFE_STARTUP_NATIVE")
        subprocess.run([str(executable)], env=environment, check=True)
        self.assertFalse(destination.exists())


if __name__ == "__main__":
    unittest.main()
