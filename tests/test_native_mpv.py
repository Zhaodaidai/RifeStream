import argparse
import importlib.util
import json
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest
from unittest.mock import Mock, patch

from rife import native_mpv, stream, webui
from rife.sessions import atomic_json


ROOT = Path(__file__).resolve().parent.parent


class NativeMpvTests(unittest.TestCase):
    def arguments(self, *extra):
        with patch('sys.argv', ['stream', 'fixture.mkv', '--output', 'mpv', *extra]):
            return stream.parse_args()

    def source(self):
        return stream.StreamInput('fixture.mkv', None, [], None,
            stream.MediaInfo(stream.Fraction(24), 1920, 1080, 60), stream.Fraction(24))

    def test_downscale_bounds_and_aspect(self):
        for source, expected in [((3840, 2160), (1920, 1080)),
                                 ((3840, 1632), (1920, 816)),
                                 ((2160, 3840), (606, 1080)),
                                 ((1920, 1080), (1920, 1080)),
                                 ((1280, 720), (1280, 720)),
                                 ((2048, 1080), (1920, 1012))]:
            self.assertEqual(native_mpv.playback_dimensions(*source, True), expected)
            self.assertEqual(native_mpv.playback_dimensions(*source, False), source)

    def test_dimensions_pad_without_rescaling(self):
        self.assertEqual(native_mpv.native_dimensions(1920, 1080), (1920, 1088))
        self.assertEqual(native_mpv.native_dimensions(3840, 2160), (3840, 2176))
        for dimensions in ((0, 1080), (1920, -2), (1919, 1080), (1920, 1079)):
            with self.subTest(dimensions=dimensions), self.assertRaises(ValueError):
                native_mpv.native_dimensions(*dimensions)

    def test_native_backend_is_distildrba_only_and_uses_nvrtc_and_stream_events(self):
        backend = (ROOT / 'native/backend.cpp').read_text()
        build = (ROOT / 'native/CMakeLists.txt').read_text()
        self.assertNotIn('combined', backend)
        self.assertNotIn('cudaDeviceSynchronize', backend)
        self.assertIn('cudaStreamWaitEvent', backend)
        self.assertIn('LANGUAGES CXX)', build)
        self.assertNotIn('LANGUAGES CXX CUDA', build)
        self.assertIn('nvrtcCompileProgram', (ROOT / 'native/cuda/kernels.cpp').read_text())
        with self.assertRaises(ValueError):
            native_mpv.prepare_engine('rife', 1920, 1080)

    def test_onnx_preparation_does_not_import_torch_in_the_playback_worker(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            weights = root / 'v2_lite.pkl'
            weights.write_bytes(b'weights')
            with patch('rife.interpolation.ensure_distildrba_model', return_value=weights), \
                 patch.object(native_mpv, 'export_distildrba') as export:
                onnx = native_mpv.prepare_distildrba_onnx(root, 1920, 1088, 0)
                export.assert_called_once_with(onnx, 1920, 1088, 0)

    def test_stock_mpv_cannot_silently_fall_back(self):
        with tempfile.TemporaryDirectory() as directory:
            library = Path(directory) / 'distildrba_cuda.dll'
            library.touch()
            with patch.dict(native_mpv.os.environ, {'DISTILDRBA_NATIVE_DLL': str(library)}), \
                 patch.object(native_mpv.subprocess, 'run', return_value=Mock(returncode=0, stdout=b'vapoursynth\nformat\n', stderr=b'')):
                with self.assertRaisesRegex(RuntimeError, 'lacks the distildrba-cuda'):
                    native_mpv.validate_player('mpv')

    def test_capability_probe_checks_exact_filter_name(self):
        with tempfile.TemporaryDirectory() as directory:
            library = Path(directory) / 'distildrba_cuda.dll'
            library.touch()
            with patch.dict(native_mpv.os.environ, {'DISTILDRBA_NATIVE_DLL': str(library)}), \
                 patch.object(native_mpv.subprocess, 'run', return_value=Mock(returncode=0, stdout=b'  distildrba-cuda GPU filter\n', stderr=b'')):
                self.assertEqual(native_mpv.validate_player('mpv'), library.resolve())

    def test_capability_cache_invalidates_on_binary_change(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            library, player = root / 'backend.dll', root / 'mpv.exe'
            library.write_bytes(b'dll')
            player.write_bytes(b'player')
            with patch.dict(native_mpv.os.environ, {'DISTILDRBA_NATIVE_DLL': str(library)}), \
                 patch.object(native_mpv, 'VAR', root), \
                 patch.object(native_mpv.subprocess, 'run', return_value=Mock(
                     returncode=0, stdout=b'distildrba-cuda', stderr=b'')) as probe:
                native_mpv.validate_player(str(player))
                native_mpv.validate_player(str(player))
                self.assertEqual(probe.call_count, 1)
                library.write_bytes(b'new backend')
                native_mpv.validate_player(str(player))
                self.assertEqual(probe.call_count, 2)
                player.write_bytes(b'new player binary')
                native_mpv.validate_player(str(player))
                self.assertEqual(probe.call_count, 3)
                with patch.dict(native_mpv.os.environ, {'RIFE_MPV_CAPABILITY_CACHE': '0'}):
                    native_mpv.validate_player(str(player))
                    native_mpv.validate_player(str(player))
                self.assertEqual(probe.call_count, 5)

    def test_probe_timeout_has_actionable_error(self):
        with tempfile.TemporaryDirectory() as directory:
            library = Path(directory) / 'distildrba_cuda.dll'
            library.touch()
            with patch.dict(native_mpv.os.environ, {'DISTILDRBA_NATIVE_DLL': str(library)}), \
                 patch.object(native_mpv.subprocess, 'run', side_effect=subprocess.TimeoutExpired('mpv', 20)):
                with self.assertRaisesRegex(RuntimeError, 'Cannot inspect native MPV'):
                    native_mpv.validate_player('mpv')

    def test_native_environment_preserves_distildrba_factors(self):
        for model, factors in [('distildrba-v2-lite', (2, 3, 4, 5))]:
            for factor in factors:
                with self.subTest(model=model, factor=factor), \
                     patch.object(native_mpv, 'validate_player', return_value=Path('/fixture/distildrba_cuda.dll')), \
                     patch.object(native_mpv, 'prepare_engine', return_value=Path('/fixture/model.engine')) as prepare:
                    args = self.arguments('--model', model, '--factor', str(factor))
                    environment = native_mpv.prepare_playback(self.source(), args, 'mpv')
                self.assertEqual(environment['RIFE_FACTOR'], str(factor))
                self.assertNotIn('RIFE_MODEL', environment)
                self.assertEqual(environment['DISTILDRBA_NATIVE_HEIGHT'], '1088')
                self.assertEqual(environment['DISTILDRBA_NATIVE_ENGINE'], str(Path('/fixture/model.engine')))
                self.assertNotIn('RIFE_PIPE_WIDTH', environment)
                prepare.assert_called_once_with(model, 1920, 1080, 0, 0)

    def test_scaling_selects_engine_before_interpolation(self):
        source = stream.StreamInput('fixture.mkv', None, [], None,
            stream.MediaInfo(stream.Fraction(24), 3840, 1632, 60), stream.Fraction(24))
        with patch.object(native_mpv, 'validate_player', return_value=Path('/fixture/distildrba_cuda.dll')), \
             patch.object(native_mpv, 'prepare_engine', return_value=Path('/fixture/model.engine')) as prepare:
            environment = native_mpv.prepare_playback(source, self.arguments('--scale-1080p'), 'mpv')
        prepare.assert_called_once_with('distildrba-v2-lite', 1920, 816, 0, 0)
        self.assertEqual(environment['DISTILDRBA_NATIVE_HEIGHT'], '832')
        self.assertEqual(environment['DISTILDRBA_OUTPUT_HEIGHT'], '816')
        settings = webui.parse_settings({'scale_1080p': True})
        self.assertTrue(settings.scale_1080p)
        self.assertIn('--scale-1080p', webui.stream_command('fixture.mkv', 'fixture', 0, 0, scale_1080p=True))

    def test_unsupported_filters_are_not_silently_changed(self):
        import io
        for options in [("--source-fps", "25"), ("--output", "hls")]:
            with self.subTest(options=options), patch('sys.stderr', io.StringIO()):
                with self.assertRaises(SystemExit):
                    self.arguments(*options)

    def test_builder_flags_match_native_tensor_contract(self):
        for model in ('distildrba-v2-lite',):
            command = native_mpv.trtexec_command(Path('trtexec'), model, Path('model.onnx'), Path('model.engine'), 1920, 1088, 0, 2048)
            self.assertIn('--fp16', command)
            self.assertIn('--skipInference', command)
            self.assertIn('--memPoolSize=workspace:2048', command)
            self.assertFalse(any(value.startswith('--minShapes') for value in command))
            self.assertFalse(any('inputIOFormats=fp16' in item for item in command))

    def test_export_process_releases_its_cuda_context_before_playback(self):
        with patch.object(native_mpv.subprocess, 'run') as run:
            native_mpv.export_distildrba(Path('/fixture/model.onnx'), 1920, 1088, 0)
        command = run.call_args.args[0]
        self.assertIn('--export-distildrba', command)
        self.assertIn(str(Path('/fixture/model.onnx')), command)
        self.assertTrue(run.call_args.kwargs['check'])

    def test_engine_cache_integrity_gpu_and_tool_fingerprint(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            onnx = root / 'distildrba.onnx'
            onnx.parent.mkdir(parents=True, exist_ok=True)
            onnx.write_bytes(b'onnx')
            trtexec = root / 'trtexec.exe'
            trtexec.write_bytes(b'tool')
            def build(command, **kwargs):
                path = next(value.split('=', 1)[1] for value in command if value.startswith('--saveEngine='))
                Path(path).write_bytes(b'engine')
            with patch.object(native_mpv, 'prepare_distildrba_onnx', return_value=onnx), \
                 patch.object(native_mpv, 'ROOT', root), patch.object(native_mpv, 'ENGINE_DIR', root / 'engines'), \
                 patch.dict(native_mpv.os.environ, {'RIFE_TRTEXEC': str(trtexec)}), \
                 patch.object(native_mpv, 'gpu_identity', return_value='gpu-a/driver-1') as gpu, \
                 patch.object(native_mpv.subprocess, 'run', side_effect=build) as run:
                engine = native_mpv.prepare_engine('distildrba-v2-lite', 1920, 1080)
                self.assertEqual(native_mpv.prepare_engine('distildrba-v2-lite', 1920, 1080), engine)
                self.assertEqual(run.call_count, 1)
                engine.write_bytes(b'corrupt')
                self.assertEqual(native_mpv.prepare_engine('distildrba-v2-lite', 1920, 1080), engine)
                self.assertEqual(engine.read_bytes(), b'engine')
                self.assertEqual(run.call_count, 2)
                gpu.return_value = 'gpu-b/driver-1'
                self.assertNotEqual(native_mpv.prepare_engine('distildrba-v2-lite', 1920, 1080), engine)
                self.assertEqual(run.call_count, 3)
                self.assertFalse(list((root / 'engines/native').glob('*.tmp')))

    def test_failed_build_cannot_leave_a_valid_engine(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            onnx = root / 'distildrba.onnx'
            onnx.parent.mkdir(parents=True, exist_ok=True)
            onnx.write_bytes(b'onnx')
            executable = root / 'trtexec.exe'
            executable.touch()
            with patch.object(native_mpv, 'prepare_distildrba_onnx', return_value=onnx), \
                 patch.object(native_mpv, 'ROOT', root), patch.object(native_mpv, 'ENGINE_DIR', root / 'engines'), \
                 patch.dict(native_mpv.os.environ, {'RIFE_TRTEXEC': str(executable)}), \
                 patch.object(native_mpv, 'gpu_identity', return_value='gpu'), \
                 patch.object(native_mpv.subprocess, 'run', side_effect=subprocess.CalledProcessError(1, 'trtexec')):
                with self.assertRaises(subprocess.CalledProcessError):
                    native_mpv.prepare_engine('distildrba-v2-lite', 1920, 1080)
            self.assertFalse(list((root / 'engines/native').glob('*.engine')))
            self.assertFalse(list((root / 'engines/native').glob('*.json')))

    def test_native_status_reports_real_position_and_pause(self):
        with tempfile.TemporaryDirectory() as directory:
            status = Path(directory) / 'stream.status.json'
            session = 'abc123'
            atomic_json(status.with_name(f'mpv-{session}.json'),
                        dict(session_id=session, position=8.5, paused=True, updated_at=100))
            with patch.object(webui, 'STREAM_STATUS_FILE', status), \
                 patch.object(webui, 'PLAYBACK', webui.Playback(output='mpv', session_id=session, spawned_at=0, duration=60)), \
                 patch.object(webui, 'session_store') as store:
                store.return_value.read.return_value = None
                actual = webui.playback_snapshot(True, now=101, status=None)
                self.assertEqual(actual['position'], 8.5)
                self.assertTrue(actual['paused'])
                stale = webui.playback_snapshot(True, now=200, status=None)
                self.assertEqual(stale['position'], 0)

    def test_patch_is_pinned_idempotent_and_registers_filter(self):
        spec = importlib.util.spec_from_file_location('patch_mpv_native', ROOT / 'tools/patch_mpv_native.py')
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory)
            (source / 'filters').mkdir()
            (source / 'video/filter').mkdir(parents=True)
            (source / 'MPV_VERSION').write_text('0.40.0\n')
            (source / 'meson.build').write_text("sources = [\n    'video/filter/vf_format.c',\n]\n")
            (source / 'filters/user_filters.h').write_text('extern const struct mp_user_filter_entry vf_format;\n')
            (source / 'filters/user_filters.c').write_text('    &vf_format,\n')
            (source / 'filters/f_output_chain.c').write_text('if (u == p->convert_wrapper) {\n}\n' * 2)
            module.patch_tree(source)
            module.patch_tree(source)
            self.assertEqual((source / 'filters/user_filters.c').read_text().count('&vf_distildrba_cuda,'), 1)
            self.assertEqual((source / 'filters/f_output_chain.c').read_text().count('strcmp(u->name, "distildrba-cuda")'), 2)
            self.assertEqual((source / 'video/filter/vf_distildrba_cuda.c').read_bytes(), (ROOT / 'native/mpv/vf_distildrba_cuda.c').read_bytes())
            self.assertEqual((source / 'video/filter/frame_dispatch.h').read_bytes(), (ROOT / 'native/frame_dispatch.h').read_bytes())
            (source / 'MPV_VERSION').write_text('0.41.0\n')
            with self.assertRaisesRegex(ValueError, 'requires MPV 0.40.0'):
                module.patch_tree(source)

    @unittest.skipUnless(shutil.which('c++'), 'C++ compiler required for cache checks')
    def test_frame_cache_reuse_and_reset(self):
        program = r'''
#include "frame_cache.h"
#include <cassert>
int main() {
    FrameCache cache;
    distildrba_cuda_request r{};
    for (int i = 0; i < 4; ++i) {
        r.frames[i].y = 100 + i;
        r.frames[i].uv = 200 + i;
        r.frames[i].width = r.frames[i].height = 64;
    }
    assert(cache.advance(r) == 0);
    auto old = cache.order;
    ++r.sequence;
    for (int i = 0; i < 3; ++i) r.frames[i] = r.frames[i + 1];
    r.frames[3].y = 104; r.frames[3].uv = 204;
    assert(cache.advance(r) == 3);
    for (int i = 0; i < 3; ++i) assert(cache.order[i] == old[i + 1]);
    assert(cache.order[3] == old[0]);
    // Seek/reset: even recycled addresses must trigger all four conversions.
    r.sequence += 2;
    assert(cache.advance(r) == 0);
    ++r.sequence;
    for (int i = 0; i < 3; ++i) r.frames[i] = r.frames[i + 1];
    r.frames[0].matrix = 601;
    assert(cache.advance(r) == 0);
    // Duplicate boundary frames are safe; no surface identity guessing.
    ++r.sequence;
    for (auto &f : r.frames) f = r.frames[3];
    cache.advance(r);
    ++r.sequence;
    assert(cache.advance(r) == 3);
}
'''
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / 'cache.cpp'
            executable = Path(directory) / 'cache.exe'
            source.write_text(program)
            subprocess.run(['c++', '-std=c++17', '-Wall', '-Wextra', '-Werror',
                            '-I', str(ROOT / 'native'), str(source), '-o', str(executable)],
                           check=True, capture_output=True)
            subprocess.run([str(executable)], check=True, capture_output=True)

    @unittest.skipUnless(shutil.which('cc'), 'C compiler required for native ABI/timing checks')
    def test_native_filter_scheduling_with_mocked_mpv_and_cuda(self):
        headers = ('windows.h', 'ffnvcodec/dynlink_cuda.h', 'libavutil/frame.h',
                   'libavutil/hwcontext.h', 'libavutil/hwcontext_cuda.h', 'common/common.h',
                   'common/msg.h', 'filters/filter.h', 'filters/filter_internal.h',
                   'filters/user_filters.h', 'video/img_format.h', 'video/mp_image.h', 'osdep/io.h',
                   'osdep/threads.h', 'osdep/timer.h')
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for header in headers:
                path = root / header
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text('')
            executable = root / 'filter-harness'
            command = ['cc', '-std=c11', '-I', str(root), '-I', str(ROOT / 'native'),
                       str(ROOT / 'tests/native_filter_harness.c'), '-o', str(executable), '-lm', '-pthread']
            subprocess.run(command, check=True, capture_output=True)
            subprocess.run([str(executable)], check=True, capture_output=True)

    @unittest.skipUnless(shutil.which('cc'), 'C compiler required for native ABI/timing checks')
    def test_c_abi_and_distildrba_temporal_mapping(self):
        program = r'''
#include "distildrba_cuda.h"
#include "timing.h"
#include <assert.h>
#include <math.h>
int main(void) {
    _Static_assert(sizeof(struct distildrba_cuda_config) == 48, "config ABI");
    _Static_assert(sizeof(struct distildrba_cuda_frame) == 48, "frame ABI");
    _Static_assert(sizeof(struct distildrba_cuda_request) == 256, "request ABI");
    assert(!distildrba_valid_factor(1));
    assert(distildrba_valid_factor(6));
    for (int factor = 2; factor <= 12; ++factor) {
        assert(distildrba_valid_factor(factor));
        for (int phase = 1; phase < factor; ++phase) {
            float fraction = (float)phase / factor;
            int offset = distildrba_window_offset(fraction);
            float time = distildrba_window_time(fraction);
            assert(time >= 0.5f && time <= 1.5f && time != 1.0f);
            float previous = 9 + offset;
            float center = 10 + offset;
            float next = 11 + offset;
            float actual = time < 1 ? previous + time * (center - previous) : center + (time - 1) * (next - center);
            assert(fabsf(actual - (10 + fraction)) < 0.00001f);
        }
    }
    return 0;
}
'''
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / 'contract.c'
            executable = Path(directory) / 'contract'
            source.write_text(program)
            subprocess.run(['cc', '-std=c11', '-Wall', '-Wextra', '-Werror', '-I', str(ROOT / 'native'), str(source), '-o', str(executable), '-lm'], check=True, capture_output=True)
            subprocess.run([str(executable)], check=True)


if __name__ == '__main__':
    unittest.main()
