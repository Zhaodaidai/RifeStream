import json
import threading
import unittest
import urllib.request
import urllib.error
from unittest.mock import patch
from rife import webui

class RifeProtocolTests(unittest.TestCase):
    def test_phase_and_dedicated_payload_excludes_web_fields(self):
        handler=object.__new__(webui.WebHandler)
        base=dict(active_output='mobile',session_id='a',playback_id=1,start=100,duration=1440,streaming=True,current={'title':'episode'},mobile_tracks={'revision':1},mobile_url=None,items=['private playlist'],mobile_page_url='unneeded',mobile_playback_url='unneeded')
        for fields,phase in [({},'preparing'),({'mobile_url':'/mobile-ts/a/stream.ts'},'ready'),({'streaming':False},'stopped'),({'streaming':False,'last_error':'error'},'failed')]:
            with patch.object(handler,'state_payload',return_value={**base,**fields}):payload=handler.rife_payload()
            self.assertEqual(payload['protocol'],1);self.assertEqual(payload['playback']['phase'],phase)
            self.assertNotIn('items',payload['playback']);self.assertNotIn('mobile_playback_url',payload['playback']);self.assertNotIn('mobile_page_url',payload['playback'])
    def test_real_http_seek_guard_and_replacement_session(self):
        state=dict(active_output='mobile',session_id='old',playback_id=1,start=10,duration=1440,streaming=True,current={'title':'episode'},mobile_url='/mobile-ts/old/stream.ts')
        with patch.object(webui.WebHandler,'state_payload',side_effect=lambda:dict(state)), patch.object(webui,'playback_snapshot',side_effect=lambda *args:dict(state)), patch.object(webui,'stream_running',return_value=True), patch.object(webui,'seek_to') as seek:
            def change(seconds):
                state.update(session_id='new',playback_id=2,start=seconds,mobile_url=None)
            seek.side_effect=change
            server=webui.WebServer(('127.0.0.1',0),webui.WebHandler);thread=threading.Thread(target=server.serve_forever,daemon=True);thread.start()
            def post(body):
                return urllib.request.urlopen(urllib.request.Request(base+'/api/rife/v1/seek',data=json.dumps(body).encode(),headers={'Content-Type':'application/json'}))
            try:
                base=f'http://127.0.0.1:{server.server_port}'
                with urllib.request.urlopen(base+'/api/rife/v1/state') as response:self.assertEqual(json.load(response)['playback']['phase'],'ready')
                with self.assertRaises(urllib.error.HTTPError):post({'seconds':100})
                seek.assert_not_called()
                with post({'seconds':100,'session_id':'old','playback_id':1}) as response:
                    data=json.load(response);self.assertEqual(data['playback']['phase'],'preparing');self.assertEqual(data['playback']['start'],100)
                with self.assertRaises(urllib.error.HTTPError):post({'seconds':200,'session_id':'old','playback_id':1})
                self.assertEqual(seek.call_count,1)
                state['mobile_url']='/mobile-ts/new/stream.ts'
                with urllib.request.urlopen(base+'/api/rife/v1/state') as response:self.assertEqual(json.load(response)['playback']['phase'],'ready')
            finally:server.shutdown();server.server_close();thread.join()

if __name__=='__main__':unittest.main()
