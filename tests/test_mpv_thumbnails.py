"""Real MPV thumbnail generation; skipped when the local runtime is unavailable."""
import functools
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import subprocess
import tempfile
import threading
import unittest

ROOT = Path(__file__).resolve().parents[1]
MPV = ROOT / 'runtime/mpv-native/mpv.exe'
FFMPEG = Path('C:/msys64/ucrt64/bin/ffmpeg.exe')
FLAGS = subprocess.CREATE_NO_WINDOW if os.name == 'nt' else 0

@unittest.skipUnless(os.name == 'nt' and MPV.is_file() and FFMPEG.is_file(), 'Local Windows MPV and ffmpeg required')
class ThumbnailTests(unittest.TestCase):
    def test_local_and_authenticated_http_preview(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            video = root / 'sample.mp4'
            subprocess.run([str(FFMPEG), '-v', 'error', '-f', 'lavfi', '-i',
                'testsrc2=size=640x360:rate=24', '-t', '4', '-c:v', 'mpeg4',
                '-q:v', '5', '-movflags', '+faststart', str(video)], check=True, creationflags=FLAGS)
            subprocess.run([str(FFMPEG), '-v', 'error', '-f', 'lavfi', '-i',
                'testsrc2=size=640x360:rate=24', '-t', '6', '-c:v', 'libx264',
                '-preset', 'ultrafast', '-g', '24', '-f', 'hls', '-hls_time', '1',
                '-hls_list_size', '0', str(root / 'sample.m3u8')], check=True, creationflags=FLAGS)
            requests = []
            class Handler(SimpleHTTPRequestHandler):
                def do_GET(self):
                    requests.append(self.headers.get('X-Preview-Test'))
                    if requests[-1] != 'required':
                        self.send_error(403)
                        return
                    path = Path(self.translate_path(self.path))
                    if not path.is_file():
                        self.send_error(404)
                        return
                    payload = path.read_bytes()
                    start, end = 0, len(payload) - 1
                    requested = self.headers.get('Range')
                    if requested:
                        first, last = requested.removeprefix('bytes=').split('-', 1)
                        start = int(first or 0)
                        end = min(end, int(last)) if last else end
                    self.send_response(206 if requested else 200)
                    self.send_header('Accept-Ranges', 'bytes')
                    content_type = ('application/vnd.apple.mpegurl' if path.suffix == '.m3u8'
                                    else 'video/mp2t' if path.suffix == '.ts' else 'video/mp4')
                    self.send_header('Content-Type', content_type)
                    self.send_header('Content-Length', str(end - start + 1))
                    if requested: self.send_header('Content-Range', f'bytes {start}-{end}/{len(payload)}')
                    self.end_headers()
                    try: self.wfile.write(payload[start:end + 1])
                    except (BrokenPipeError, ConnectionResetError, ConnectionAbortedError): pass
                def log_message(self, *args): pass
            server = ThreadingHTTPServer(('127.0.0.1', 0), functools.partial(Handler, directory=directory))
            thread = threading.Thread(target=server.serve_forever, daemon=True)
            thread.start()
            script = root / 'check.lua'
            script.write_text('''
local utils = require 'mp.utils'
local info
local first
local target = 1
mp.register_script_message('thumbfast-info', function(json) info = utils.parse_json(json) end)
mp.add_periodic_timer(0.2, function()
    if info and not info.disabled then
        mp.commandv('script-message-to', 'thumbfast', 'thumb', tostring(target), '10', '10')
        local f = io.open(info.thumbnail .. '.bgra', 'rb')
        if f then
            local data = f:read('*a'); f:close()
            if #data == info.width * info.height * 4 and target == 1 then
                first = data
                target = 3
            elseif #data == info.width * info.height * 4 and data ~= first then
                local output = io.open(os.getenv('THUMB_TEST_RESULT'), 'w')
                output:write(utils.format_json(info)); output:close()
                mp.commandv('quit')
            end
        end
    end
end)
mp.add_timeout(12, function() mp.msg.error(utils.format_json(info or {})); mp.commandv('quit', '2') end)
''', encoding='utf-8')
            try:
                for source in [str(video), f'http://127.0.0.1:{server.server_port}/sample.mp4',
                               f'http://127.0.0.1:{server.server_port}/sample.m3u8?token=required']:
                    result = root / 'result.json'
                    result.unlink(missing_ok=True)
                    env = dict(os.environ, DISTILDRBA_THUMBFAST_MPV=str(MPV), THUMB_TEST_RESULT=str(result))
                    command = [str(MPV), '--no-config', '--vo=null', '--ao=null', '--pause',
                        '--idle=yes', '--no-terminal', '--hwdec=no', f'--log-file={root / "mpv.log"}',
                        '--http-header-fields-append=X-Preview-Test: required',
                        f'--script={ROOT / "native/mpv/thumbfast/thumbfast.lua"}', f'--script={script}',
                        '--script-opts-append=thumbfast-network=yes',
                        '--script-opts-append=thumbfast-direct_io=yes',
                        '--script-opts-append=thumbfast-max_width=320',
                        '--script-opts-append=thumbfast-max_height=180', '--', source]
                    run = subprocess.run(command, env=env, capture_output=True, timeout=20, creationflags=FLAGS)
                    self.assertEqual(run.returncode, 0, (root / 'mpv.log').read_text(encoding='utf-8', errors='replace')[-18000:])
                    data = json.loads(result.read_text())
                    self.assertFalse(data['disabled'])
                    self.assertEqual((data['width'], data['height']), (320, 180))
                self.assertGreaterEqual(len(requests), 2)  # main player and thumbnail helper
                self.assertTrue(all(value == 'required' for value in requests))
            finally:
                server.shutdown(); server.server_close(); thread.join()

if __name__ == '__main__': unittest.main()
