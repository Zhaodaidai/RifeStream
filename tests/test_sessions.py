"""Session ownership, atomic publication and delayed worker boundaries; no GPU needed."""
import argparse
from contextlib import ExitStack
from fractions import Fraction
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import unittest
from unittest.mock import Mock, patch

from rife import paths, stream, webui
from rife.sessions import SessionStore, atomic_json


class SessionTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.root = Path(self.temp.name)
        self.pid = self.root/'stream.pid'
        self.status = self.root/'status.json'
        self.manifest = self.root/'index.m3u8'
        self.store = SessionStore(self.pid, self.status)
        self.patches = ExitStack()
        for module in (stream, webui, paths):
            self.patches.enter_context(patch.object(module, 'STREAM_PID_FILE', self.pid))
            self.patches.enter_context(patch.object(module, 'STREAM_STATUS_FILE', self.status))
        self.patches.enter_context(patch.object(stream, 'WORKER_SESSION_ID', None))
        self.patches.enter_context(patch.object(webui, 'PLAYBACK', webui.Playback()))
        self.patches.enter_context(patch.object(webui, 'STREAM_PROCESS', None))
        self.patches.enter_context(patch.object(webui, 'WEBUI_LOG_FILE', self.root/'web.log'))
        self.playlist = webui.Playlist(self.root/'playlist.json')
        self.items = self.playlist.add_sources(['https://example.com/one', 'https://example.com/two'])
        self.patches.enter_context(patch.object(webui, 'PLAYLIST', self.playlist))

    def tearDown(self):
        self.patches.close()
        self.temp.cleanup()

    def reserve(self, item='item', start=0, pid=12345):
        owner = self.store.reserve(item, start, 0)
        self.assertTrue(self.store.attach(owner['session_id'], pid))
        return owner['session_id']

    def test_every_reservation_has_unique_id_even_with_same_clock_and_item(self):
        with patch('rife.sessions.time.time', return_value=100):
            sessions = [self.store.reserve('same', 0, 0)['session_id'] for _ in range(30)]
        self.assertEqual(len(set(sessions)), 30)

    def test_reserve_if_idle_rejects_starting_probing_and_running_owners(self):
        for state in ('starting','probing','running'):
            with self.subTest(state=state):
                owner=self.store.reserve('item',0,1)
                with self.store.locked():
                    current=self.store.read();current['state']=state
                    atomic_json(self.store.path,current)
                with self.assertRaisesRegex(RuntimeError,'active playback'):
                    self.store.reserve_if_idle(None,0,1)
                self.store.invalidate(owner['session_id'])
        owner=self.store.reserve_if_idle(None,0,1)
        self.assertEqual(self.store.read()['session_id'],owner['session_id'])

    def test_replaced_pending_worker_cannot_attach_or_publish(self):
        old = self.store.reserve('old', 0, 0)['session_id']
        new = self.store.reserve('new', 0, 0)['session_id']
        self.assertFalse(self.store.attach(old, 111))
        self.assertTrue(self.store.attach(new, 222))
        self.assertFalse(self.store.publish(old, 111, {'duration': 1}))
        self.assertEqual(self.pid.read_text(), '222')
        self.assertEqual(self.store.read()['session_id'], new)

    def test_old_worker_cannot_clean_successor_even_when_pid_is_reused(self):
        old = self.reserve(pid=os.getpid())
        self.store.invalidate(old)
        new = self.reserve('new', pid=os.getpid())
        self.assertTrue(self.store.publish(new, os.getpid(), {'duration': 200}))
        self.manifest.write_text('new manifest')
        segment = self.root/'seg0.ts';segment.write_bytes(b'new')
        before = {p:p.read_bytes() for p in (self.pid,self.status,self.store.path,self.manifest,segment)}
        with patch.object(stream,'WORKER_SESSION_ID',old):
            self.assertFalse(stream.write_stream_status(self.source(), 88))
            stream.release_stream_files(failed=True)
        self.assertEqual(before, {p:p.read_bytes() for p in before})

    def source(self):
        return stream.StreamInput('/fixture/v',None,[],None,stream.MediaInfo(Fraction(25),2,2,100),Fraction(25))

    def test_current_completion_preserves_hls_and_marks_finished(self):
        session = self.reserve(pid=os.getpid())
        self.manifest.write_text('complete')
        with patch.object(stream,'WORKER_SESSION_ID',session):
            self.assertTrue(stream.write_stream_status(self.source(),12))
            stream.release_stream_files(failed=False)
        self.assertEqual(self.store.read()['state'],'finished')
        self.assertFalse(self.pid.exists());self.assertFalse(self.status.exists())
        self.assertEqual(self.manifest.read_text(),'complete')

    def test_current_failure_cleans_only_while_still_owner(self):
        session = self.reserve(pid=os.getpid())
        self.manifest.write_text('partial');(self.root/'seg0.ts').write_bytes(b'x')
        with patch.object(stream,'WORKER_SESSION_ID',session):
            stream.release_stream_files(failed=True)
        self.assertEqual(self.store.read()['state'],'failed')
        self.assertEqual(self.manifest.read_text(), 'partial')

    def test_old_status_ignored_even_with_identical_timestamp(self):
        new = self.reserve()
        webui.PLAYBACK.session_id = new
        webui.PLAYBACK.spawned_at = 100
        atomic_json(self.status,dict(session_id='old',duration=1,start=90,started_at=100,pid=12345))
        self.assertIsNone(webui.read_stream_status())
        snapshot = webui.playback_snapshot(True,now=110)
        self.assertIsNone(snapshot['duration'])
        self.assertEqual(snapshot['session_id'],new)

    def test_status_accepts_only_current_session_and_pid(self):
        session = self.reserve()
        webui.PLAYBACK.session_id=session
        self.store.publish(session,12345,dict(duration=200,start=12,started_at=100))
        payload=webui.playback_snapshot(True,now=110)
        self.assertEqual(payload['duration'],200)
        self.assertEqual(payload['position'],12)
        self.assertEqual(payload['playback_id'],100)
        status=json.loads(self.status.read_text());status['pid']=99;atomic_json(self.status,status)
        self.assertIsNone(webui.read_stream_status())

    def test_unowned_tagged_status_is_not_adopted(self):
        atomic_json(self.status,dict(session_id='orphan',duration=1))
        self.assertIsNone(webui.read_stream_status())

    def test_restart_recovers_current_session_but_not_another_item(self):
        item=self.playlist.current()
        session=self.reserve(item.id)
        self.store.publish(session,12345,dict(duration=200,start=12,started_at=100))
        payload=webui.playback_snapshot(True,now=110)
        self.assertEqual(payload['session_id'],session)
        self.assertEqual(webui.PLAYBACK.session_id,session)
        webui.reset_playback()
        self.playlist.select(self.items[1].id)
        self.assertIsNone(webui.read_stream_status())

    def test_old_session_log_cannot_set_error_even_with_same_process_object(self):
        session=self.reserve()
        webui.PLAYBACK.session_id=session
        process=object()
        with patch.object(webui,'STREAM_PROCESS',process),patch('sys.stderr',io.StringIO()):
            webui.relay_stream_output(io.StringIO('Error: old\n'),'header\n',process,'old')
            self.assertIsNone(self.playlist.state.last_error)
            webui.relay_stream_output(io.StringIO('Error: current\n'),'header\n',process,session)
        self.assertEqual(self.playlist.state.last_error,'Error: current')
        log=(self.root/'web.log').read_text()
        self.assertIn('[session=old] Error: old',log)
        self.assertIn(f'[session={session}] Error: current',log)


    def test_external_successor_blocks_old_error_and_old_stop(self):
        old=self.reserve()
        self.store.invalidate(old)
        new=self.reserve('new',pid=222)
        webui.PLAYBACK.session_id=old
        self.store.publish(new,222,dict(duration=200))
        self.manifest.write_text('successor')
        process=Mock();process.poll.return_value=0
        with patch.object(webui,'STREAM_PROCESS',process),patch('sys.stderr',io.StringIO()),patch.object(webui,'stop_pid_tree') as stop:
            webui.relay_stream_output(io.StringIO('Error: delayed\n'),'header\n',process,old)
            self.assertIsNone(self.playlist.state.last_error)
            webui.stop_stream()
            stop.assert_not_called()
        self.assertEqual(self.store.read()['session_id'],new)
        self.assertEqual(self.store.read()['state'],'running')
        self.assertEqual(self.manifest.read_text(),'successor')
        self.assertEqual(self.pid.read_text(),'222')

    def test_request_with_stale_session_rejected_before_seek(self):
        handler=object.__new__(webui.WebHandler);handler.path='/api/seek';handler.headers={}
        responses=[];handler.send_json=lambda payload,status=200:responses.append((payload,status))
        with patch.object(webui,'read_json',return_value={'seconds':42,'session_id':'old'}),patch.object(webui,'playback_snapshot',return_value={'session_id':'new'}),patch.object(webui,'stream_running',return_value=True),patch.object(webui,'seek_to') as seek:
            handler.do_POST();seek.assert_not_called()
        self.assertEqual(responses[0][1],400)

    def test_pipeline_refuses_launch_after_session_revocation(self):
        old=self.reserve(pid=os.getpid())
        self.store.invalidate(old)
        with patch.object(stream,'WORKER_SESSION_ID',old),patch.object(stream.subprocess,'Popen') as spawn:
            with self.assertRaisesRegex(RuntimeError,'superseded'):
                stream.PipelineRunner().start('decoder',['fixture'])
            spawn.assert_not_called()
            self.assertEqual(stream.PipelineRunner().wait(),('stopped',143,None))

    def test_atomic_write_failure_preserves_previous_complete_json_and_cleans_temp(self):
        session=self.reserve()
        self.store.publish(session,12345,dict(duration=200))
        before=self.status.read_bytes()
        with patch('rife.sessions.os.replace',side_effect=OSError('fixture replace failure')):
            with self.assertRaises(OSError):
                self.store.publish(session,12345,dict(duration=999))
        self.assertEqual(self.status.read_bytes(),before)
        self.assertFalse(list(self.root.glob('*.tmp')))

    def test_concurrent_reader_never_observes_partial_json(self):
        session=self.reserve()
        self.store.publish(session,12345,dict(duration=0))
        failures=[]
        def reader():
            for _ in range(100):
                try:
                    value = webui.read_file_json(self.status)
                    if value is not None: self.assertIsInstance(value, dict)
                except Exception as exc:failures.append(str(exc))
        thread=threading.Thread(target=reader);thread.start()
        for i in range(50):self.store.publish(session,12345,dict(duration=i,padding='x'*4096))
        thread.join();self.assertEqual(failures,[])

    def test_process_lock_blocks_stale_publication_until_new_owner_is_visible(self):
        old=self.reserve()
        code=r'''
import sys
from pathlib import Path
from rife.sessions import SessionStore
store=SessionStore(Path(sys.argv[1]),Path(sys.argv[2]))
print('ready',flush=True)
print('published='+str(store.publish(sys.argv[3],12345,{'duration':1})),flush=True)
'''
        child=None
        try:
            with self.store.locked():
                child=subprocess.Popen([sys.executable,'-B','-c',code,str(self.pid),str(self.status),old],stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True)
                self.assertEqual(child.stdout.readline().strip(),'ready')
                self.assertIsNone(child.poll())
                owner=self.store.read();owner['session_id']='successor'
                atomic_json(self.store.path,owner)
            stdout,stderr=child.communicate(timeout=10)
            self.assertEqual(child.returncode,0,stderr)
            self.assertIn('published=False',stdout)
            self.assertFalse(self.status.exists())
        finally:
            if child is not None:
                if child.poll() is None:child.kill()
                child.communicate(timeout=5)

    def test_spawn_assigns_session_item_and_marks_launch_failure(self):
        with patch.object(webui,'stream_command',return_value=['fixture']),patch.object(webui.subprocess,'Popen',side_effect=OSError('fixture launch')),patch('rife.native_mpv.validate_player'):
            with self.assertRaises(OSError):webui.spawn_stream('fixture','title',12,0,item_id=self.items[0].id)
        owner=self.store.read()
        self.assertEqual(owner['state'],'failed')
        self.assertEqual(owner['item_id'],self.items[0].id)
        self.assertEqual(owner['start'],12)
        self.assertEqual(owner['session_id'],webui.PLAYBACK.session_id)

    def test_abnormal_exit_notification_marks_only_current_session_failed(self):
        session=self.reserve(pid=222)
        self.store.publish(session,222,dict(duration=200))
        webui.PLAYBACK.session_id=session
        process=Mock(pid=222);process.wait.return_value=9
        with patch.object(webui,'STREAM_PROCESS',process):
            webui.finalize_stream_output(process,'retired')
            self.assertEqual(self.store.read()['state'],'running')
            webui.finalize_stream_output(process,session)
        self.assertEqual(self.store.read()['state'],'failed')
        self.assertFalse(self.pid.exists());self.assertFalse(self.status.exists())
        self.assertIn('code 9',self.playlist.state.last_error)

    def test_late_exit_notification_does_not_touch_successor(self):
        session=self.reserve(pid=222)
        webui.PLAYBACK.session_id=session
        process=Mock(pid=111);process.wait.return_value=9
        before=self.store.path.read_bytes()
        with patch.object(webui,'STREAM_PROCESS',process):
            webui.finalize_stream_output(process,'retired')
        self.assertEqual(self.store.path.read_bytes(),before)
        self.assertIsNone(self.playlist.state.last_error)

    def test_replacing_finished_owner_does_not_signal_its_old_pid(self):
        session=self.reserve(pid=222)
        with self.store.locked():
            owner=self.store.read();owner['state']='finished';atomic_json(self.store.path,owner)
            self.pid.unlink()
        with patch('rife.paths.os.kill') as kill,patch.object(paths,'stop_pid_tree') as kill_tree:
            paths.replace_existing_stream()
            kill.assert_not_called();kill_tree.assert_not_called()

    def test_retiring_worker_must_exit_before_shared_hls_reuse(self):
        with patch.object(paths,'pid_is_running',side_effect=[True,False]),patch.object(paths.time,'sleep') as sleep:
            paths.wait_for_stream_exit(999999999)
            sleep.assert_called_once_with(0.05)

    def test_retirement_timeout_refuses_hls_reuse(self):
        with patch.object(paths,'pid_is_running',return_value=True),patch.object(paths.time,'monotonic',side_effect=[0,6]):
            with self.assertRaisesRegex(RuntimeError,'Previous playback has not stopped'):
                paths.wait_for_stream_exit(999999999)

    def test_paths_replacement_revokes_before_signalling(self):
        session=self.reserve(pid=222)
        def killed(pid,signal):
            self.assertEqual(pid,222)
            self.assertEqual(self.store.read()['state'],'stopped')
            self.assertFalse(self.pid.exists())
        with patch('rife.paths.os.kill',side_effect=killed),patch.object(paths,'stop_pid_tree',side_effect=lambda pid: killed(pid,15)),patch.object(paths,'pid_is_running',return_value=False):
            paths.replace_existing_stream()
        self.assertEqual(self.store.read()['session_id'],session)
        self.assertFalse(self.store.publish(session,222,dict(duration=1)))


