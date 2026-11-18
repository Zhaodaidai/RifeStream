"""Regression: static DASH seeks outside cache and creates matching thumbnails."""
import functools
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import subprocess
import tempfile
import threading
import unittest
from xml.etree import ElementTree as ET
from unittest.mock import patch

from rife import stream
from test_mpv_thumbnails import MPV, FFMPEG, FLAGS, ROOT


@unittest.skipUnless(os.name == "nt" and MPV.is_file() and FFMPEG.is_file(), "Local Windows runtime required")
class DashPlaybackTests(unittest.TestCase):
    def test_uncached_forward_backward_seek_audio_and_thumbnail(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            subprocess.run([str(FFMPEG), "-v", "error", "-f", "lavfi", "-i",
                "testsrc2=size=640x360:rate=24", "-f", "lavfi", "-i", "sine=frequency=440",
                "-t", "16", "-c:v", "libx264", "-preset", "ultrafast", "-g", "24",
                "-c:a", "aac", "-f", "dash", "-single_file", "1", "-use_template", "0",
                str(root / "test.mpd")], check=True, creationflags=FLAGS)
            # Model the resolver's single-file SegmentBase MPD using the generated
            # MP4 tracks; no concatenation/remuxing is part of the playback path.
            manifest = ET.parse(root / "test.mpd")
            namespace = "{urn:mpeg:dash:schema:mpd:2011}"
            for representation in manifest.iter(namespace + "Representation"):
                track = representation.find(namespace + "BaseURL")
                track.text = Path(track.text).name
                segments = representation.find(namespace + "SegmentList")
                first = segments.find(namespace + "SegmentURL")
                base = ET.Element(namespace + "SegmentBase", {"indexRange": first.get("indexRange")})
                base.append(segments.find(namespace + "Initialization"))
                representation.remove(segments)
                representation.append(base)
            ET.register_namespace("", namespace[1:-1])
            manifest.write(root / "test.mpd", encoding="utf-8")
            ranges = []
            class Handler(SimpleHTTPRequestHandler):
                def do_GET(self):
                    if self.headers.get("X-Dash-Test") != "required":
                        self.send_error(403)
                        return
                    path = Path(self.translate_path(self.path))
                    if not path.is_file():
                        self.send_error(404)
                        return
                    payload = path.read_bytes()
                    start, end = 0, len(payload) - 1
                    requested = self.headers.get("Range")
                    if requested:
                        first, last = requested.removeprefix("bytes=").split("-", 1)
                        start, end = int(first or 0), min(end, int(last)) if last else end
                    ranges.append((path.name, start))
                    self.send_response(206 if requested else 200)
                    self.send_header("Content-Type", "application/dash+xml" if path.suffix == ".mpd" else "video/mp4")
                    self.send_header("Accept-Ranges", "bytes")
                    self.send_header("Content-Length", str(end - start + 1))
                    if requested:
                        self.send_header("Content-Range", f"bytes {start}-{end}/{len(payload)}")
                    self.end_headers()
                    try:
                        self.wfile.write(payload[start:end + 1])
                    except (BrokenPipeError, ConnectionResetError, ConnectionAbortedError):
                        pass
                def log_message(self, *args):
                    pass
            server = ThreadingHTTPServer(("127.0.0.1", 0), functools.partial(Handler, directory=directory))
            thread = threading.Thread(target=server.serve_forever, daemon=True)
            thread.start()
            try:
                url = f"http://127.0.0.1:{server.server_port}/test.mpd"
                with patch("sys.argv", ["stream", url, "--http-header-field", "X-Dash-Test: required"]):
                    args = stream.parse_args()
                source = stream.prepare_input(args)
                self.assertNotEqual(source.video, url)
                self.assertIsNotNone(source.audio)
                script = root / "verify.lua"
                script.write_text("""
local mp = require 'mp'
local utils = require 'mp.utils'
local thumbnail
local stage = 0
local thumb1, thumb2
mp.register_script_message('thumbfast-info', function(s) thumbnail = utils.parse_json(s) end)
mp.register_event('file-loaded', function()
    if stage == 0 then stage = 1; mp.commandv('seek', 12, 'absolute+exact') end
end)
mp.add_periodic_timer(0.2, function()
    local pos = mp.get_property_number('time-pos', 0)
    if mp.get_property_bool('seeking', false) then return end
    if stage == 1 and pos >= 12 then
        if thumbnail and not thumbnail.disabled then
            mp.commandv('script-message-to', 'thumbfast', 'thumb', '12', '10', '10')
            local f = io.open(thumbnail.thumbnail .. '.bgra', 'rb')
            if f then thumb1 = f:read('*a'); f:close() end
            if thumb1 and #thumb1 == thumbnail.width * thumbnail.height * 4 then
                mp.commandv('script-message-to', 'thumbfast', 'clear')
                stage = 2; mp.commandv('seek', 2, 'absolute+exact')
            end
        end
    elseif stage == 2 and pos >= 2 and pos < 4 then
        mp.commandv('script-message-to', 'thumbfast', 'thumb', '2', '10', '10')
        local f = io.open(thumbnail.thumbnail .. '.bgra', 'rb')
        if f then thumb2 = f:read('*a'); f:close() end
        if thumb2 and #thumb2 == #thumb1 and thumb2 ~= thumb1 then
            local f = io.open(os.getenv('DASH_RESULT'), 'w')
            f:write(utils.format_json({pos=pos, audio=mp.get_property_native('current-tracks/audio'),
                width=thumbnail.width, height=thumbnail.height})); f:close()
            mp.commandv('quit')
        end
    end
end)
mp.add_timeout(22, function() mp.commandv('quit', 2) end)
""", encoding="utf-8")
                result = root / "result.json"
                command = [str(MPV), "--no-config", "--vo=null", "--ao=null", "--pause",
                    "--hwdec=no", "--demuxer-max-bytes=128KiB", "--demuxer-readahead-secs=0",
                    "--cache=no", "--ytdl=no", "--user-agent=libmpv",
                    "--http-header-fields-append=X-Dash-Test: required",
                    f"--audio-file={source.audio}", f"--script={script}",
                    f"--script={ROOT / 'native/mpv/thumbfast/thumbfast.lua'}",
                    "--script-opts-append=thumbfast-network=yes",
                    "--script-opts-append=thumbfast-direct_io=yes",
                    "--script-opts-append=thumbfast-max_width=320",
                    "--script-opts-append=thumbfast-max_height=180",
                    f"--log-file={root / 'mpv.log'}", "--", source.video]
                run = subprocess.run(command, env={**os.environ,
                    "DISTILDRBA_THUMBFAST_MPV": str(MPV), "DASH_RESULT": str(result)},
                    capture_output=True, timeout=30, creationflags=FLAGS)
                self.assertEqual(run.returncode, 0, (root / "mpv.log").read_text(errors="replace")[-12000:])
                data = json.loads(result.read_text())
                self.assertTrue(2 <= data["pos"] < 4)
                self.assertEqual(data["audio"]["type"], "audio")
                self.assertEqual((data["width"], data["height"]), (320, 180))
                self.assertTrue(any(start > 0 for _, start in ranges))
            finally:
                server.shutdown()
                server.server_close()
                thread.join()
