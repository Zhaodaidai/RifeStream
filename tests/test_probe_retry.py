import json
import subprocess
import unittest
from unittest.mock import patch
from rife import stream

class ProbeRetryTests(unittest.TestCase):
    def success(self):
        return subprocess.CompletedProcess([],0,json.dumps({'streams':[{'codec_type':'video','width':16,'height':16,'avg_frame_rate':'24/1'}],'format':{'duration':'4'}}),'')
    def failure(self,status):return subprocess.CompletedProcess([],1,'',f'HTTP error {status} Server Error')
    def test_transient_500_recovers_with_same_command(self):
        with patch.object(stream,'capture',side_effect=[self.failure(500),self.failure(503),self.success()]) as capture,patch.object(stream.time,'sleep') as sleep:
            info,_=stream.probe_media('http://fixture/video.mkv', ['Referer: http://fixture/'],None)
            self.assertEqual(info.width,16);self.assertEqual(capture.call_count,3)
            self.assertEqual(capture.call_args_list[0],capture.call_args_list[-1]);self.assertEqual([c.args[0] for c in sleep.call_args_list],[.5,1.0])
    def test_permanent_500_is_bounded_and_reported(self):
        with patch.object(stream,'capture',return_value=self.failure(500)) as capture,patch.object(stream.time,'sleep'):
            with self.assertRaisesRegex(RuntimeError,'HTTP 500'):stream.probe_media('http://fixture/video.mkv',[],None)
            self.assertEqual(capture.call_count,3)
    def test_403_and_local_errors_do_not_retry(self):
        for source,status in [('http://fixture/video.mkv',403),('file.mkv',500)]:
            with patch.object(stream,'capture',return_value=self.failure(status)) as capture,patch.object(stream.time,'sleep') as sleep:
                with self.assertRaises(RuntimeError):stream.probe_media(source,[],None)
                capture.assert_called_once();sleep.assert_not_called()
    def test_total_timeout_budget_is_not_reset_by_retries(self):
        with patch.object(stream,'capture',side_effect=[self.failure(500),self.success()]) as capture,patch.object(stream.time,'sleep'),patch.object(stream.time,'monotonic',side_effect=[0,0,0,1]):
            stream.probe_media('http://fixture/video.mkv',[],None,timeout=5)
            self.assertEqual([c.kwargs['timeout'] for c in capture.call_args_list],[5,4])
