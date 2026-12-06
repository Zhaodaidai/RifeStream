"""Optional, version-checked local mirror of native playback binaries."""
from pathlib import Path
import os

from rife.paths import ROOT, VAR
from rife.sessions import read_json


SOURCE = ROOT / 'runtime/mpv-native'
MANIFEST = VAR / 'native-runtime.json'


def playback_runtime():
    if os.environ.get('RIFE_NATIVE_RUNTIME_DISABLE') == '1':
        return SOURCE
    manifest = read_json(MANIFEST) or {}
    try:
        if manifest.get('source') != str(SOURCE.resolve()):
            return SOURCE
        destination = Path(manifest['destination'])
        files = manifest['files']
        if not {'mpv.exe', 'distildrba_cuda.dll'}.issubset(files):
            return SOURCE
        for name, signature in files.items():
            if Path(name).name != name:
                return SOURCE
            original, local = (SOURCE / name).stat(), (destination / name).stat()
            if [original.st_size, original.st_mtime_ns] != signature:
                return SOURCE
            if (local.st_size, local.st_mtime_ns) != (original.st_size, original.st_mtime_ns):
                return SOURCE
        return destination
    except (OSError, KeyError, TypeError, ValueError):
        return SOURCE
