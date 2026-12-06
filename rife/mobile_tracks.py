"""Session-scoped source subtitle attachments and existing libass danmaku.

Only demux/copy source subtitle and font streams. Never decode video here.
"""
from pathlib import Path
import hashlib
import json
import shutil
import subprocess
import threading
import time
from rife.paths import VAR, FFPROBE, PROCESS_FLAGS
from rife.mobile import session_directory, ffmpeg_path
from rife.sessions import atomic_json, atomic_write, read_json
from rife import mpv_danmaku


def state(session_id):
    try:
        data = read_json(session_directory(session_id) / 'tracks.json') or {}
        return data if data.get('session_id') == session_id else None
    except (ValueError, OSError):
        return None


class MobileTracks:
    def __init__(self, source, args, session_id):
        self.source, self.args, self.session_id = source, args, session_id
        self.directory = session_directory(session_id)
        self.stop_event = threading.Event()
        self.lock = threading.RLock()
        self.process = None
        self.bridge = None
        self.data = dict(session_id=session_id, revision=0, state='loading', source_start=args.start,
                         duration=source.info.duration, timestamp_base=1.4,
                         subtitle_url=None, danmaku_url=None, danmaku_delay=0.0)
        self.publish()

    def publish(self, **fields):
        with self.lock:
            if self.stop_event.is_set(): return
            self.data.update(fields)
            self.data['revision'] += 1
            atomic_json(self.directory / 'tracks.json', self.data)

    def run_process(self, command, timeout):
        with self.lock:
            if self.stop_event.is_set(): return None
            self.process = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE, creationflags=PROCESS_FLAGS)
            child = self.process
        try:
            stdout, stderr = child.communicate(timeout=timeout)
        except subprocess.TimeoutExpired:
            child.kill(); stdout, stderr = child.communicate()
        finally:
            with self.lock:
                if self.process is child: self.process = None
        if self.stop_event.is_set(): return None
        return child.returncode, stdout, stderr

    def input_options(self):
        options = ['-rw_timeout', '15000000'] if str(self.source.video).startswith(('http://','https://')) else []
        if self.source.headers: options += ['-headers', '\r\n'.join(self.source.headers) + '\r\n']
        if getattr(self.args, 'http_proxy', None): options += ['-http_proxy', self.args.http_proxy]
        return options

    def subtitles(self):
        try:
            # Probe the beginning of the TS output to establish the media clock.
            for _ in range(300):
                if self.stop_event.wait(.1): return
                if (self.directory/'stream.ts').is_file(): break
            if (self.directory/'stream.ts').is_file():
                result = self.run_process([str(FFPROBE),'-v','error','-select_streams','v:0','-show_entries','stream=start_time','-of','json',str(self.directory/'stream.ts')],10)
                if result and result[0] == 0:
                    streams = json.loads(result[1]).get('streams',[])
                    if streams: self.publish(timestamp_base=float(streams[0]['start_time']))
            options = self.input_options()
            result = self.run_process([str(FFPROBE),'-v','error',*options,'-show_streams','-of','json',self.source.video],30)
            if not result or result[0] != 0: raise ValueError('无法读取源字幕轨道')
            streams = json.loads(result[1]).get('streams',[])
            if not any(s.get('codec_type') == 'subtitle' for s in streams):
                self.publish(subtitle_state='empty', subtitle_message='片源没有内嵌字幕'); return
            # Cache by source identity/headers so server seeks do not reread the entire source.
            key = hashlib.sha256(json.dumps([self.source.video,self.source.headers],ensure_ascii=False).encode()).hexdigest()
            cache = VAR/'mobile-subtitles'; cache.mkdir(exist_ok=True)
            cached = cache/(key+'.mks')
            target = self.directory/'source-subtitles.mks'
            if cached.is_file() and cached.stat().st_size <= 128*1024*1024:
                shutil.copyfile(cached,target)
            else:
                temporary = target.with_suffix('.tmp.mks')
                command = [ffmpeg_path(),'-v','error','-nostdin','-y','-copyts',*options,'-i',self.source.video,
                           '-map','0:s','-map','0:t?','-c','copy','-vn','-an','-fs',str(128*1024*1024),'-f','matroska',str(temporary)]
                result = self.run_process(command,180)
                if not result or result[0] != 0:
                    raise ValueError('字幕提取失败：'+(result[2].decode(errors='replace')[-600:] if result else '已停止'))
                temporary.replace(target)
                atomic_write(cached,target.read_bytes())
                for stale in sorted(cache.glob('*.mks'),key=lambda p:p.stat().st_mtime,reverse=True)[3:]:
                    try: stale.unlink(missing_ok=True)
                    except OSError: pass
            self.publish(subtitle_state='ready', subtitle_url=f'/mobile-ts/{self.session_id}/source-subtitles.mks',
                         subtitle_message='源字幕与字体已就绪（MPV字幕菜单选择轨道）')
        except Exception as exc:
            self.publish(subtitle_state='error', subtitle_message=str(exc))

    def danmaku(self):
        item_id = getattr(self.args,'danmaku_item_id',None)
        if not item_id:
            self.publish(danmaku_state='empty',danmaku_message='当前播放未关联弹幕条目'); return
        self.bridge = mpv_danmaku.DanmakuBridge(dict(source=self.source.video, title=getattr(self.source, 'title', None) or self.source.video,
            olink=getattr(self.args, 'danmaku_source', None)), item_id=item_id, directory=self.directory)
        self.bridge.start()
        revision = None
        while not self.stop_event.wait(.5):
            control = read_json(self.bridge.path) or {}
            token = control.get('revision')
            if token is None or token == revision: continue
            revision = token
            settings = control.get('settings') or {}
            enabled = settings.get('enabled',True)
            path = self.bridge.ass_path
            url = None
            if enabled and path.is_file() and control.get('count',0):
                atomic_write(self.directory/'danmaku.ass',path.read_bytes())
                url = f'/mobile-ts/{self.session_id}/danmaku.ass?v={control.get("data_revision",0)}'
            self.publish(danmaku_url=url,danmaku_delay=settings.get('delay',0.0),
                         danmaku_state=control.get('state','loading'),danmaku_message=control.get('message',''))

    def start(self):
        self.publish(subtitle_state='loading',danmaku_state='loading')
        threading.Thread(target=self.subtitles,daemon=True,name='mobile-subtitles').start()
        threading.Thread(target=self.danmaku,daemon=True,name='mobile-danmaku').start()
        return self

    def close(self):
        self.stop_event.set()
        with self.lock:
            if self.process and self.process.poll() is None:
                try: self.process.terminate()
                except OSError: pass
        if self.bridge: self.bridge.close()
