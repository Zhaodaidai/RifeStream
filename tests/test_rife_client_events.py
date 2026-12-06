import json
from pathlib import Path
import tempfile
import threading
import urllib.request
import urllib.error
import unittest
from unittest.mock import patch
from rife import webui

class RifeClientEventsTests(unittest.TestCase):
    def test_real_http_event_records_version_seek_and_playback_without_control_changes(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(webui,'WEBUI_LOG_FILE',Path(tmp)/'webui.log'), patch.object(webui,'seek_to') as seek, patch.object(webui.PLAYLIST,'set_error') as error:
            server=webui.WebServer(('127.0.0.1',0),webui.WebHandler);thread=threading.Thread(target=server.serve_forever,daemon=True);thread.start()
            try:
                base=f'http://127.0.0.1:{server.server_port}'
                for name in ['seek_requested','seek_sent','seek_accepted','load_dispatched','file_loaded','playback_restart']:
                    body=dict(event=name,client_version='1.0.2-rife',session_id='test',seconds=391.266)
                    request=urllib.request.Request(base+'/api/rife/v1/events',data=json.dumps(body).encode(),headers={'Content-Type':'application/json','X-Rife-Client-Version':'1.0.2-rife'})
                    with urllib.request.urlopen(request) as response:self.assertTrue(json.load(response)['ok'])
                entries=[json.loads(line) for line in (Path(tmp)/'rife-client-events.jsonl').read_text().splitlines()]
                self.assertEqual(len(entries),6);self.assertEqual(entries[-1]['event'],'playback_restart');self.assertEqual(entries[0]['seconds'],391.266)
                self.assertIn('[rife=1.0.2-rife]',(Path(tmp)/'webui.log').read_text())
                request=urllib.request.Request(base+'/api/rife/v1/events',data=b'{"event":"invalid"}',headers={'Content-Type':'application/json'})
                with self.assertRaises(urllib.error.HTTPError):urllib.request.urlopen(request)
                seek.assert_not_called();error.assert_not_called()
            finally:server.shutdown();server.server_close();thread.join()

if __name__=='__main__':unittest.main()
