"""Mobile-only output: continuous HTTP MPEG-TS video/audio output."""
from pathlib import Path
import re
import shutil
import socket
from rife.paths import ROOT, VAR

MOBILE_ROOT = VAR / 'mobile-ts'


def session_directory(session_id):
    if not re.fullmatch(r'[a-fA-F0-9]{32}', session_id or ''):
        raise ValueError('Invalid mobile session')
    return MOBILE_ROOT / session_id


def ffmpeg_path():
    candidates = [ROOT/'runtime/mpv-native/ffmpeg.exe', Path('C:/msys64/ucrt64/bin/ffmpeg.exe')]
    for path in candidates:
        if path.is_file(): return str(path)
    resolved = shutil.which('ffmpeg')
    if resolved: return resolved
    raise RuntimeError('FFmpeg with MPEG-TS/AAC support is required for mobile output')


def audio_options(source, args):
    options = []
    if args.start > 0: options += ['-ss', str(args.start)]
    headers = getattr(source, 'headers', [])
    if headers: options += ['-headers', '\r\n'.join(headers) + '\r\n']
    if getattr(args, 'http_proxy', None): options += ['-http_proxy', args.http_proxy]
    return options


def transport_command(source, args, url, directory):
    command = [ffmpeg_path(), '-hide_banner', '-loglevel', 'warning', '-nostdin',
               '-analyzeduration', '1000000', '-probesize', '1000000', '-rw_timeout', '15000000', '-i', url]
    use_audio = not args.no_audio and (getattr(source, 'audio', None) or getattr(source.info, 'has_audio', True))
    if use_audio:
        command += audio_options(source, args) + ['-i', source.audio or source.video]
    command += ['-map', '0:v:0', '-c:v', 'copy']
    if use_audio:
        # Explicit maps ensure input 1 video is never decoded or interpolated.
        command += ['-map', '1:a:0?', '-c:a', 'aac', '-b:a', '160k', '-ac', '2',
                    '-af', 'asetpts=PTS-STARTPTS,aresample=async=1:first_pts=0']
    else: command += ['-an']
    if args.duration > 0: command += ['-t', str(args.duration)]
    command += ['-shortest', '-max_muxing_queue_size', '1024', '-f', 'mpegts',
                '-mpegts_flags', '+resend_headers', '-muxdelay', '0', '-muxpreload', '0',
                '-flush_packets', '1', '-y', str(directory/'stream.ts')]
    return command


def prepare(source, args, session_id):
    directory = session_directory(session_id)
    directory.mkdir(parents=True, exist_ok=False)
    # Old sessions cannot be served after replacement; retain only three session directories.
    resolved_root = MOBILE_ROOT.resolve()
    previous = sorted((p for p in MOBILE_ROOT.iterdir() if p.is_dir() and not p.is_symlink()
                       and re.fullmatch(r'[a-fA-F0-9]{32}', p.name)
                       and p.resolve().parent == resolved_root), key=lambda p:p.stat().st_mtime, reverse=True)
    for stale in previous[3:]:
        shutil.rmtree(stale)
    with socket.socket() as probe:
        probe.bind(('127.0.0.1', 0)); port = probe.getsockname()[1]
    # FFmpeg owns the listener; no uncompressed pixel transport.
    listener = f'tcp://127.0.0.1:{port}?listen=1&listen_timeout=15000'
    destination = f'tcp://127.0.0.1:{port}?timeout=2000000'
    return directory, transport_command(source, args, listener, directory), destination


def readiness(session_id):
    try:
        directory = session_directory(session_id)
        transport = directory/'stream.ts'
        return transport.is_file() and transport.stat().st_size >= 188 * 5
    except (OSError, ValueError): return False
