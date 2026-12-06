"""Prepare a local native player mirror and activate it after verification."""
import hashlib
import os
from pathlib import Path
import shutil
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from rife.native_runtime import SOURCE, MANIFEST
from rife.sessions import atomic_json


def checksum(path):
    with path.open('rb') as source:
        return hashlib.file_digest(source, 'sha256').hexdigest()


def main():
    destination = Path(os.environ['LOCALAPPDATA']) / 'rife/local-player'
    destination.mkdir(parents=True, exist_ok=True)
    files = {}
    for source in SOURCE.iterdir():
        if not source.is_file() or (source.suffix != '.dll' and source.name != 'mpv.exe'):
            continue
        if source.name == 'nvinfer_builder_resource_10.dll':
            continue  # Engine building continues to use the original runtime.
        signature = [source.stat().st_size, source.stat().st_mtime_ns]
        local = destination / source.name
        if not local.exists() or checksum(local) != checksum(source):
            shutil.copy2(source, local)
        else:
            shutil.copystat(source, local)
        if checksum(local) != checksum(source) or signature != [source.stat().st_size, source.stat().st_mtime_ns]:
            raise RuntimeError(f'Runtime changed during copy: {source.name}')
        files[source.name] = signature
    atomic_json(MANIFEST, dict(source=str(SOURCE.resolve()), destination=str(destination), files=files))
    print(f'Local native runtime ready: {destination} ({len(files)} files)')


if __name__ == '__main__':
    main()
