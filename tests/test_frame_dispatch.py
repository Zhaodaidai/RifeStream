import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parent.parent
HEADERS = ('windows.h', 'ffnvcodec/dynlink_cuda.h', 'libavutil/frame.h',
           'libavutil/hwcontext.h', 'libavutil/hwcontext_cuda.h', 'common/common.h',
           'common/msg.h', 'filters/filter.h', 'filters/filter_internal.h',
           'filters/user_filters.h', 'video/img_format.h', 'video/mp_image.h',
           'osdep/io.h', 'osdep/threads.h', 'osdep/timer.h')


def build_harness(source_root, destination, sanitize=False):
    includes = destination / 'includes'
    for header in HEADERS:
        path = includes / header
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text('')
    executable = destination / 'dispatch-harness'
    command = ['cc', '-std=c11', '-pthread', '-I', str(includes),
               '-I', str(source_root / 'native'),
               str(source_root / 'tests/native_dispatch_harness.c'),
               '-o', str(executable), '-lm']
    if sanitize:
        command += ['-fsanitize=address,undefined', '-fno-omit-frame-pointer', '-g']
    subprocess.run(command, check=True, capture_output=True, timeout=60)
    return executable


@unittest.skipUnless(shutil.which('cc'), 'C compiler required for native dispatch checks')
class FrameDispatchTests(unittest.TestCase):
    def test_fanout_ownership_budgets_reset_and_worker_shutdown(self):
        with tempfile.TemporaryDirectory() as directory:
            executable = build_harness(ROOT, Path(directory))
            result = subprocess.run([str(executable)], capture_output=True, text=True,
                                    timeout=30)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertIn('local_frames=6 checksum=61210 sink_frames=6', result.stdout)
            self.assertEqual(result.stderr, '')

    @unittest.skipUnless(os.environ.get('RIFE_TEST_SANITIZERS') == '1',
                         'set RIFE_TEST_SANITIZERS=1 to enable ASan/UBSan')
    def test_sanitizers(self):
        with tempfile.TemporaryDirectory() as directory:
            executable = build_harness(ROOT, Path(directory), sanitize=True)
            result = subprocess.run([str(executable)], capture_output=True, text=True,
                                    timeout=30)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)


if __name__ == '__main__':
    unittest.main()
