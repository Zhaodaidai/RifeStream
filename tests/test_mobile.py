import json
from pathlib import Path
import tempfile
import threading
import urllib.request
import urllib.error
import unittest
from unittest.mock import patch
from types import SimpleNamespace
from rife import mobile,stream,webui

class MobileTests(unittest.TestCase):
    def source(self):
        return stream.StreamInput('fixture.mp4',None,[],None,stream.MediaInfo(stream.Fraction(24),1440,1080,4),stream.Fraction(24))
    def args(self,*extra):
        with patch('sys.argv',['stream','fixture.mp4',*extra]):return stream.parse_args()
    def test_exclusive_output_and_settings(self):
        for output in ['mpv','mobile']:
            self.assertEqual(webui.parse_settings({'output':output},strict=True).output,output)
            c=webui.stream_command('fixture.mp4',None,output=output,mobile_target_fps=70)
            self.assertEqual(c[c.index('--output')+1],output)
        with self.assertRaises(ValueError):webui.parse_settings({'output':'both'},strict=True)
    def test_mobile_command_has_no_local_window_or_audio(self):
        with patch.object(stream,'resolve_mpv',return_value='mpv'):
            c=stream.build_mpv_command(self.args('--output','mobile'),self.source())
            self.assertIn('--vo=null',c);self.assertNotIn('--vo=gpu-next',c);self.assertIn('--audio=no',c)
            self.assertIn('--load-scripts=no',c)
            self.assertFalse(any('thumbfast.lua' in arg or 'danmaku.lua' in arg for arg in c))
            local=stream.build_mpv_command(self.args(),self.source())
            self.assertIn('--vo=gpu-next',local);self.assertNotIn('--vo=null',local)
    def test_audio_only_mapping_and_hls_retention(self):
        with patch.object(mobile,'ffmpeg_path',return_value='ffmpeg'):
            c=mobile.transport_command(self.source(),self.args('--start','10'),'tcp://127.0.0.1:1',Path('output'))
        self.assertEqual(c[c.index('-c:v')+1],'copy');self.assertIn('1:a:0?',c);self.assertNotIn('1:v:0',c)
        self.assertEqual(c[c.index('-ss')+1],'10.0');self.assertIn('aac',c);self.assertIn('mpegts',c);self.assertNotIn('-hls_flags',c)
    def test_no_audio_mode(self):
        with patch.object(mobile,'ffmpeg_path',return_value='ffmpeg'):
            c=mobile.transport_command(self.source(),self.args('--no-audio'),'tcp://127.0.0.1:1',Path('output'))
        self.assertEqual(c.count('-i'),1);self.assertIn('-an',c)
    def test_mobile_media_path_tracks_readiness_and_owner(self):
        from unittest.mock import Mock
        owner={'session_id':'a'*32,'output':'mobile','state':'running'}
        playlist=Mock();playlist.current.return_value=None;playlist.snapshot.return_value={}
        handler=object.__new__(webui.WebHandler)
        with patch.object(webui,'PLAYLIST',playlist), patch.object(webui,'stream_running',return_value=False), patch.object(webui,'playback_snapshot',return_value={}), patch.object(webui,'session_store',return_value=SimpleNamespace(read=lambda:owner)), patch.object(mobile,'readiness',return_value=True):
            state=handler.state_payload()
            self.assertEqual(state['mobile_url'],'/mobile-ts/'+('a'*32)+'/stream.ts')
            self.assertNotIn('mobile_playback_url',state)
            self.assertNotIn('mobile_page_url',state)
            owner['state']='stopped'
            self.assertIsNone(handler.state_payload()['mobile_url'])
            owner.update(state='running',output='mpv')
            self.assertIsNone(handler.state_payload()['mobile_url'])

    def test_session_validation(self):
        for value in ['../outside','x'*32,'a'*33,'','C:/file']:
            with self.assertRaises(ValueError):mobile.session_directory(value)
    def test_http_active_session_only(self):
        sid='a'*32
        with tempfile.TemporaryDirectory() as tmp:
            directory=Path(tmp)/sid;directory.mkdir();(directory/'segment-000000.ts').write_bytes(b'media')
            (directory/'stream.ts').write_bytes(b'G'*188*5)
            (directory/'source-subtitles.mks').write_bytes(b'subtitle-font-fixture')
            (directory/'danmaku.ass').write_bytes(b'ass-fixture')
            owner={'session_id':sid,'output':'mobile','state':'finished'}
            store=SimpleNamespace(read=lambda:owner)
            with patch.object(mobile,'MOBILE_ROOT',Path(tmp)),patch.object(webui,'session_store',return_value=store):
                server=webui.WebServer(('127.0.0.1',0),webui.WebHandler)
                thread=threading.Thread(target=server.serve_forever,daemon=True);thread.start()
                try:
                    base='http://127.0.0.1:'+str(server.server_port)
                    with urllib.request.urlopen(base+'/mobile-ts/'+sid+'/stream.ts') as r:self.assertIn('video/mp2t',r.headers['Content-Type']);self.assertEqual(len(r.read()),188*5)
                    for suffix,mime in [('source-subtitles.mks','matroska'),('danmaku.ass','ssa')]:
                        with urllib.request.urlopen(base+'/mobile-ts/'+sid+'/'+suffix) as r:self.assertIn(mime,r.headers['Content-Type'])
                    request=urllib.request.Request(base+'/mobile-ts/'+sid+'/source-subtitles.mks',headers={'Range':'bytes=2-6'})
                    with urllib.request.urlopen(request) as r:
                        self.assertEqual(r.status,206);self.assertEqual(r.read(),b'btitl');self.assertEqual(r.headers['Content-Range'],'bytes 2-6/21')
                    request=urllib.request.Request(base+'/mobile-ts/'+sid+'/source-subtitles.mks',headers={'Range':'bytes=-7'})
                    with urllib.request.urlopen(request) as r:self.assertEqual(r.read(),b'fixture')
                    for value in ['bytes=999-', 'bytes=0-1,4-5', 'bytes=-0']:
                        request=urllib.request.Request(base+'/mobile-ts/'+sid+'/source-subtitles.mks',headers={'Range':value})
                        with self.assertRaises(urllib.error.HTTPError) as error:urllib.request.urlopen(request)
                        self.assertEqual(error.exception.code,416)
                    for path in ['/mobile-ts/'+('b'*32)+'/stream.ts','/mobile-ts/'+sid+'/../playlist.json','/mobile-ts/'+sid+'/ffmpeg.log']:
                        with self.assertRaises(urllib.error.HTTPError):urllib.request.urlopen(base+path)
                    owner['output']='mpv'
                    with self.assertRaises(urllib.error.HTTPError):urllib.request.urlopen(base+'/mobile-ts/'+sid+'/segment-000000.ts')
                finally:server.shutdown();server.server_close();thread.join()
