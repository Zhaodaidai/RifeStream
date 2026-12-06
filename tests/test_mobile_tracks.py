import json
from pathlib import Path
import tempfile
import threading
import time
from types import SimpleNamespace
import unittest
from unittest.mock import patch
from rife import mobile_tracks, mobile, mpv_danmaku

class MobileTrackTests(unittest.TestCase):
    def args(self):
        return SimpleNamespace(start=391.266,http_proxy=None,danmaku_item_id=None)
    def source(self):
        return SimpleNamespace(video='http://fixture/video.mkv',headers=['Referer: http://fixture/'],info=SimpleNamespace(duration=1440))
    def test_strict_session_read_and_mismatched_metadata(self):
        self.assertIsNone(mobile_tracks.state('../escape'))
        with tempfile.TemporaryDirectory() as tmp, patch.object(mobile,'MOBILE_ROOT',Path(tmp)):
            directory=Path(tmp)/('a'*32);directory.mkdir();(directory/'tracks.json').write_text('{"session_id":"wrong"}')
            self.assertIsNone(mobile_tracks.state('a'*32))
    def test_subtitle_demux_maps_only_subtitles_and_attachments(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(mobile,'MOBILE_ROOT',Path(tmp)), patch.object(mobile_tracks,'VAR',Path(tmp)):
            sid='a'*32;directory=Path(tmp)/sid;directory.mkdir();(directory/'stream.ts').write_text('#EXTM3U')
            worker=mobile_tracks.MobileTracks(self.source(),self.args(),sid);commands=[]
            def run(command,timeout):
                commands.append(command)
                if 'stream=start_time' in command:return 0,b'{"streams":[{"start_time":"1.421333"}]}',b''
                if '-show_streams' in command:return 0,b'{"streams":[{"codec_type":"subtitle"},{"codec_type":"attachment"}]}',b''
                Path(command[-1]).write_bytes(b'subtitle and font fixture');return 0,b'',b''
            with patch.object(worker,'run_process',side_effect=run):worker.subtitles()
            data=mobile_tracks.state(sid);self.assertEqual(data['subtitle_state'],'ready');self.assertEqual(data['timestamp_base'],1.421333)
            cmd=commands[-1];self.assertIn('0:s',cmd);self.assertIn('0:t?',cmd);self.assertIn('-copyts',cmd);self.assertEqual(cmd[cmd.index('-c')+1],'copy');self.assertNotIn('0:v',cmd)
            self.assertEqual((directory/'source-subtitles.mks').read_bytes(),b'subtitle and font fixture')
            self.assertNotIn('http://fixture',json.dumps(data));worker.close()
    def test_danmaku_uses_existing_ass_layout_and_preserves_animation(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(mobile,'MOBILE_ROOT',Path(tmp)):
            sid='b'*32;directory=Path(tmp)/sid;directory.mkdir();args=self.args();args.danmaku_item_id='item'
            worker=mobile_tracks.MobileTracks(self.source(),args,sid)
            item={'id':'item','title':'fixture'}
            comments=[{'time':391.3,'text':'test danmaku','mode':1,'color':16777215}]
            playlist=directory/'playlist.json';playlist.write_text(json.dumps({'items':[item]}))
            with patch.object(mpv_danmaku,'PLAYLIST_FILE',playlist), patch.object(mpv_danmaku,'load_item_danmaku',return_value={'comments':comments,'source':'fixture'}):
                thread=threading.Thread(target=worker.danmaku);thread.start()
                try:
                    deadline=time.monotonic()+3
                    while time.monotonic()<deadline and not (directory/'danmaku.ass').exists():time.sleep(.05)
                    self.assertIn('\\move(', (directory/'danmaku.ass').read_text(encoding='utf-8'))
                    state=mobile_tracks.state(sid);self.assertEqual(state['danmaku_state'],'ready');self.assertIn('/danmaku.ass?v=',state['danmaku_url'])
                finally:worker.close();thread.join(timeout=2)
                self.assertFalse(thread.is_alive())
    def test_close_cancels_pending_copy_and_prevents_late_publish(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(mobile,'MOBILE_ROOT',Path(tmp)):
            sid='c'*32;(Path(tmp)/sid).mkdir();worker=mobile_tracks.MobileTracks(self.source(),self.args(),sid)
            before=(worker.directory/'tracks.json').read_bytes();worker.close();worker.publish(subtitle_url='stale')
            self.assertEqual((worker.directory/'tracks.json').read_bytes(),before)

if __name__=='__main__':unittest.main()
