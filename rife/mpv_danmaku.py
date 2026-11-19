"""Existing danmaku sources -> bounded, session-local MPV ASS overlay data.

Lua only loads local ASS tracks and reads the MPV clock. Network loading stays in this
daemon so a failed/slow danmaku provider cannot delay starting the player.
"""
import html
import math
from pathlib import Path
import re
import threading
import time
import unicodedata
import uuid

from rife.danmaku import MAX_COMMENTS
from rife.danmaku_match import load_item_danmaku
from rife.paths import PLAYLIST_FILE, VAR
from rife.sessions import atomic_json, atomic_write, read_json

SETTINGS_FILE = VAR / "danmaku-settings.json"
DEFAULTS = dict(enabled=True, opacity=100, fontSize=24, area=50, speed=1.0, delay=0.0)


def normalize_settings(value, *, strict=False, base=None):
    result = {**DEFAULTS, **(base or {})}
    if not isinstance(value, dict):
        if strict:
            raise ValueError("弹幕设置必须为对象")
        return result
    for key, lower, upper in (("opacity", 10, 100), ("fontSize", 12, 36),
                              ("area", 25, 100), ("speed", .1, 2), ("delay", -120, 120)):
        if key not in value:
            continue
        try:
            number = float(value[key])
            if isinstance(value[key], bool) or not math.isfinite(number) or not lower <= number <= upper:
                raise ValueError()
            if key == "area" and number not in (25, 50, 75, 100):
                raise ValueError()
            result[key] = round(number, 1) if key in ("speed", "delay") else int(number)
        except (TypeError, ValueError, OverflowError):
            if strict:
                raise ValueError(f"无效的弹幕设置：{key}") from None
    if "enabled" in value:
        if strict and not isinstance(value["enabled"], bool):
            raise ValueError("弹幕开关必须为布尔值")
        if isinstance(value["enabled"], bool):
            result["enabled"] = value["enabled"]
    return result


def read_settings():
    return normalize_settings(read_json(SETTINGS_FILE))


def plain_text(text):
    # ASS cannot display web image nodes; keep their alt text, never remote markup.
    def image(match):
        alt = re.search(r'''\balt\s*=\s*(?:"([^"]*)"|'([^']*)')''', match[0], re.I)
        return (alt[1] or alt[2] or "□") if alt else "□"
    text = re.sub(r'''<img\b(?:[^'">]|"[^"]*"|'[^']*')*>''', image, str(text), flags=re.I)
    text = html.unescape(text)
    return " ".join("".join(c for c in text if c >= " " or c in "\n\t").split())[:300]


def layout_comments(comments, settings):
    """Schedule non-overlapping rows in a 1280x720 virtual viewport.

    Each lane checks both entry clearance and faster bullets catching the prior
    bullet before it exits. Fixed and scrolling comments share occupancy.
    """
    font = settings["fontSize"]
    line = font * 1.5 + 6
    rows = max(1, int((min(640, 720 * settings["area"] / 100) - 20) // line))
    lanes = [None] * rows
    entries = []
    speed = settings["speed"]
    for comment in sorted(comments[:MAX_COMMENTS], key=lambda c: c["time"]):
        start = comment["time"]
        text = plain_text(comment["text"])
        if not text:
            continue
        mode = comment.get("mode", 1)
        width = min(3600, sum(1 if unicodedata.east_asian_width(c) in "WF" else .65 for c in text) * font + 12)
        duration = (8 if mode == 1 else 4) / speed
        velocity = (1280 + width) / duration
        choices = range(rows - 1, -1, -1) if mode == 4 else range(rows)
        for row in choices:
            previous = lanes[row]
            if previous and previous["end"] > start:
                if mode != 1 or previous["mode"] != 1:
                    continue
                gap = 16
                old_right = 1280 - previous["velocity"] * (start - previous["time"]) + previous["width"]
                if old_right + gap > 1280:
                    continue
                if velocity > previous["velocity"] and 1280 - velocity * (previous["end"] - start) < gap:
                    continue
            entry = dict(time=start, end=start + duration, text=text, mode=mode,
                         color=comment.get("color", 16777215), width=width,
                         velocity=velocity, y=16 + row * line)
            lanes[row] = entry
            entries.append(entry)
            break
    return entries


def ass_timestamp(seconds):
    ticks = max(0, math.floor(seconds * 100 + 1e-6))
    return f"{ticks // 360000}:{ticks // 6000 % 60:02}:{ticks // 100 % 60:02}.{ticks % 100:02}"


def ass_escape(text):
    return text.replace('\\', '＼').replace('{', '\\{').replace('}', '\\}')


def make_ass(entries, settings):
    """Native libass animates movement on every video frame, without Lua repaint."""
    alpha = round(255 * (1 - settings['opacity'] / 100))
    header = f"""[Script Info]
ScriptType: v4.00+
PlayResX: 1280
PlayResY: 720
WrapStyle: 2
ScaledBorderAndShadow: yes
YCbCr Matrix: None

[V4+ Styles]
Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding
Style: Danmaku,Microsoft YaHei,{settings['fontSize']},&H{alpha:02X}FFFFFF,&H{alpha:02X}FFFFFF,&H{alpha:02X}000000,&HFF000000,0,0,0,0,100,100,0,0,1,1.2,0,7,0,0,0,1

[Events]
Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text
"""
    events = []
    for entry in entries:
        color = entry['color']
        color = f"{color & 255:02X}{color >> 8 & 255:02X}{color >> 16 & 255:02X}"
        y = entry['y']
        if entry['mode'] == 1:
            event_start = math.floor(entry['time'] * 100 + 1e-6) / 100
            offset = round((entry['time'] - event_start) * 1000)
            end = round((entry['end'] - event_start) * 1000)
            position = f"\\move(1280,{y:.2f},{-entry['width']:.2f},{y:.2f},{offset},{end})"
        else:
            position = f"\\pos({(1280 - entry['width']) / 2:.2f},{y:.2f})"
        tags = '{\\an7\\q2\\c&H' + color + '&' + position + '}'
        events.append(f"Dialogue: 0,{ass_timestamp(entry['time'])},{ass_timestamp(entry['end'])},Danmaku,,0,0,0,,{tags}{ass_escape(entry['text'])}\n")
    return (header + ''.join(events)).encode('utf-8-sig')


class DanmakuBridge:
    def __init__(self, item, *, item_id=None, playlist_file=None, directory=None, loader=None):
        self.item = dict(item)
        self.item_id = item_id
        self.playlist_file = Path(playlist_file or PLAYLIST_FILE)
        self.directory = Path(directory or VAR)
        self.directory.mkdir(parents=True, exist_ok=True)
        self.path = self.directory / f"danmaku-{uuid.uuid4().hex}.json"
        self.data_path = self.path.with_suffix(".data.json")
        self.ass_path = self.path.with_suffix(".ass")
        self.request_path = self.path.with_suffix(".request.json")
        self.loader = loader or load_item_danmaku
        self.stop_event = threading.Event()
        self.lock = threading.RLock()
        self.closed = False
        self.revision = 0
        self.data_revision = 0
        self.loaded_key = None
        self.result = None
        self.layout_key = None
        self.settings = None
        self.retry_at = 0
        self.reload_token = None
        self.status = dict(state="loading", message="正在匹配弹幕", count=0)
        self.thread = None

    def current_item(self):
        if self.item_id:
            payload = read_json(self.playlist_file) or {}
            return next((item for item in payload.get("items", []) if item.get("id") == self.item_id), None)
        return self.item

    @staticmethod
    def source_key(item):
        return tuple(item.get(k) for k in ("id", "source", "title", "olink", "danmaku_url")) if item else None

    def publish(self, settings, entries=None):
        with self.lock:
            if self.closed:
                return
            if entries is not None:
                self.data_revision += 1
                atomic_json(self.data_path, dict(entries=entries))
                atomic_write(self.ass_path, make_ass(entries, settings))
            self.revision += 1
            atomic_json(self.path, dict(revision=self.revision, data_revision=self.data_revision,
                data_path=str(self.data_path), ass_path=str(self.ass_path), settings=settings, **self.status))
            return True

    def tick(self):
        settings = read_settings()
        persisted = read_json(SETTINGS_FILE) or {}
        reload_token = persisted.get("reload_token")
        item = self.current_item()
        key = self.source_key(item)
        if key != self.loaded_key or reload_token != self.reload_token:
            self.loaded_key, self.reload_token = key, reload_token
            self.result, self.layout_key, self.retry_at = None, None, 0
            self.status = dict(state="loading" if item else "empty", message="正在匹配弹幕" if item else "播放条目已移除", count=0)
            self.publish(settings, [])
        if settings != self.settings:
            self.settings = settings
            self.publish(settings)
        local_request = read_json(self.request_path) or {}
        if item and (settings["enabled"] or local_request.get("enabled") is True) and self.result is None and time.monotonic() >= self.retry_at:
            try:
                result = self.loader(item)
            except Exception as exc:
                # Providers and parsing are deliberately isolated from playback.
                if self.source_key(self.current_item()) != key or self.closed:
                    return
                self.status = dict(state="error", message=f"弹幕加载失败：{exc}", count=0)
                self.retry_at = time.monotonic() + 30
                self.publish(read_settings(), [])
                return
            if self.source_key(self.current_item()) != key or self.closed:
                return
            self.result = result
            settings = read_settings()
            self.settings = settings
        layout_key = tuple(settings[k] for k in ("fontSize", "area", "speed", "opacity"))
        if self.result is not None and self.layout_key != layout_key:
            entries = layout_comments(self.result.get("comments", []), settings)
            count = len(self.result.get("comments", []))
            self.status = dict(state="ready" if count else "empty", count=count,
                scheduled=len(entries), source=self.result.get("source", ""),
                message=self.result.get("message") or f"已加载 {count} 条弹幕")
            if self.publish(settings, entries):
                self.layout_key = layout_key

    def run(self):
        while not self.stop_event.is_set():
            try:
                self.tick()
            except Exception as exc:
                # Disk/provider failure must never terminate video playback.
                print(f"Danmaku warning: {exc}", flush=True)
            self.stop_event.wait(.5)

    def start(self):
        self.publish(read_settings(), [])
        self.thread = threading.Thread(target=self.run, name="mpv-danmaku", daemon=True)
        self.thread.start()
        return self

    def close(self):
        self.stop_event.set()
        with self.lock:
            self.closed = True
            self.path.unlink(missing_ok=True)
            self.data_path.unlink(missing_ok=True)
            self.ass_path.unlink(missing_ok=True)
            self.request_path.unlink(missing_ok=True)
        if self.thread:
            self.thread.join(timeout=.1)
