import tempfile
from pathlib import Path
import unittest
from unittest.mock import patch

from rife import native_runtime
from rife.sessions import atomic_json


class NativeRuntimeTests(unittest.TestCase):
    def test_missing_manifest_uses_original(self):
        with patch.object(native_runtime, 'read_json', return_value=None):
            self.assertEqual(native_runtime.playback_runtime(), native_runtime.SOURCE)

    def test_local_mirror_and_version_invalidation(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source, local = root / 'source', root / 'local'
            source.mkdir()
            local.mkdir()
            import shutil
            files = {}
            for name in ('mpv.exe', 'distildrba_cuda.dll'):
                original = source / name
                original.write_bytes(b'original')
                shutil.copy2(original, local / name)
                files[name] = [original.stat().st_size, original.stat().st_mtime_ns]
            manifest = root / 'manifest.json'
            atomic_json(manifest, dict(source=str(source.resolve()), destination=str(local), files=files))
            with patch.object(native_runtime, 'SOURCE', source), patch.object(native_runtime, 'MANIFEST', manifest):
                self.assertEqual(native_runtime.playback_runtime(), local)
                (local / 'mpv.exe').write_bytes(b'changed local')
                self.assertEqual(native_runtime.playback_runtime(), source)
                shutil.copy2(source / 'mpv.exe', local / 'mpv.exe')
                (source / 'distildrba_cuda.dll').write_bytes(b'updated backend')
                self.assertEqual(native_runtime.playback_runtime(), source)
