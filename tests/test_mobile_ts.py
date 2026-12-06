import tempfile
import threading
import time
import unittest
import urllib.request
import urllib.error
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch
from rife import mobile,webui

class MobileTransportTests(unittest.TestCase):
    def test_growing_stream_follows_bytes_then_closes_on_session_replacement(self):
        with tempfile.TemporaryDirectory() as tmp:
            sid='a'*32;directory=Path(tmp)/sid;directory.mkdir();path=directory/'stream.ts';path.write_bytes(b'G'*188*5)
            owner=dict(session_id=sid,output='mobile',state='running')
            with patch.object(mobile,'MOBILE_ROOT',Path(tmp)),patch.object(webui,'session_store',return_value=SimpleNamespace(read=lambda:owner)):
                server=webui.WebServer(('127.0.0.1',0),webui.WebHandler);thread=threading.Thread(target=server.serve_forever,daemon=True);thread.start()
                try:
                    url=f'http://127.0.0.1:{server.server_port}/mobile-ts/{sid}/stream.ts'
                    response=urllib.request.urlopen(urllib.request.Request(url,headers={'Range':'bytes=0-'}),timeout=3)
                    self.assertEqual(response.status,200);self.assertEqual(response.headers['Accept-Ranges'],'none');self.assertIsNone(response.headers.get('Content-Length'))
                    self.assertEqual(response.read(188*5),b'G'*188*5)
                    with path.open('ab') as f:f.write(b'H'*188);f.flush()
                    self.assertEqual(response.read(188),b'H'*188)
                    owner['session_id']='b'*32
                    self.assertEqual(response.read(),b'');response.close()
                    with self.assertRaises(urllib.error.HTTPError):urllib.request.urlopen(url)
                    with self.assertRaises(urllib.error.HTTPError):urllib.request.urlopen(url.replace('/mobile-ts/','/mobile-hls/'))
                finally:server.shutdown();server.server_close();thread.join()
