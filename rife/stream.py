import argparse
from dataclasses import dataclass
from contextlib import nullcontext
from fractions import Fraction
import json
import math
import os
from pathlib import Path
import re
import shutil
import signal
import threading
import subprocess
import tempfile
import time
import sys
from urllib.parse import urlsplit, urlunsplit

from rife.sessions import SessionStore, atomic_json, playback_progress_path, read_json
from rife.native_mpv import prepare_playback as prepare_native_playback
from rife.timing import check_first_frame, player_environment, timed, worker_trace

WORKER_SESSION_ID: str | None = None

from rife.paths import (
    FFPROBE,
    HTTP_SCHEMES,
    PLAYLIST_FILE,
    PROCESS_FLAGS,
    ROOT,
    STREAM_PID_FILE,
    STREAM_STATUS_FILE,
    capture,
    ensure_var,
    is_http_source,
    read_pid,
    replace_existing_stream,
    windows_rife_dir,
)


DEFAULT_USER_AGENT = (
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) "
    "AppleWebKit/537.36 (KHTML, like Gecko) Chrome/138.0.0.0 Safari/537.36"
)
DASH_USER_AGENT = "libmpv"
BITMAP_SUBTITLE_CODECS = {
    "dvd_subtitle",
    "dvb_subtitle",
    "dvb_teletext",
    "hdmv_pgs_subtitle",
    "xsub",
}
TEXT_SUBTITLE_CODECS = {
    "arib_caption",
    "ass",
    "eia_608",
    "jacosub",
    "microdvd",
    "mpl2",
    "mov_text",
    "sami",
    "srt",
    "ssa",
    "stl",
    "subrip",
    "subviewer",
    "text",
    "ttml",
    "webvtt",
}


@dataclass
class MediaInfo:
    frame_rate: Fraction
    width: int
    height: int
    duration: float | None


@dataclass(frozen=True)
class Timeline:
    """Source timing and requested playback interval."""

    source_rate: Fraction
    factor: int
    start: float
    requested_duration: float
    duration: float | None

    @classmethod
    def resolve(cls, source_rate: Fraction, factor: int, start: float,
                duration: float, media_duration: float | None) -> "Timeline":
        rate = Fraction(source_rate)
        start_value = float(start)
        requested = float(duration)
        values = [start_value, requested]
        if media_duration is not None:
            values.append(media_duration)
        if not all(math.isfinite(value) and value >= 0 for value in values):
            raise ValueError("Timeline times must be finite and non-negative")
        if rate <= 0 or factor <= 0 or start_value < 0 or requested < 0:
            raise ValueError("Timeline requires positive FPS/factor and non-negative start/duration")
        effective = requested if requested > 0 else (
            max(0.0, media_duration - start_value)
            if media_duration is not None else None
        )
        return cls(rate, factor, start_value, requested, effective)

    @property
    def output_rate(self) -> Fraction:
        return self.source_rate * self.factor

    @property
    def pipe_frames(self) -> int:
        if self.duration is None:
            return 2_000_000_000
        return max(1, math.floor(self.duration * float(self.source_rate)) - 1)

    @property
    def start_text(self) -> str:
        return format(float(self.start), ".12g")

    @property
    def duration_text(self) -> str:
        return format(float(self.requested_duration), ".12g")


@dataclass(frozen=True)
class SubtitleTrack:
    index: int
    codec: str
    language: str | None = None
    title: str | None = None
    default: bool = False

    @property
    def label(self) -> str:
        parts = [f"s:{self.index}", self.codec]
        if self.language:
            parts.append(self.language)
        if self.title:
            parts.append(self.title)
        return " ".join(parts)


@dataclass
class StreamInput:
    video: str
    audio: str | None
    headers: list[str]
    title: str | None
    info: MediaInfo
    rate: Fraction

    @property
    def is_network(self) -> bool:
        return is_http_source(self.video)


def automatic_factor(source_rate: Fraction, target_fps: int = 130) -> int:
    """Choose an integer multiplier toward the configured FPS ceiling."""
    rate = Fraction(source_rate)
    if rate <= 0:
        raise ValueError("Source FPS must be positive")
    if type(target_fps) is not int or not 24 <= target_fps <= 240:
        raise ValueError("Target FPS must be an integer from 24 to 240")
    # The native filter supports 2..12; low targets cannot bypass interpolation.
    return max(2, min(12, int(Fraction(target_fps) // rate)))


def build_timeline(source: StreamInput, args: argparse.Namespace) -> Timeline:
    args.factor = getattr(args, "factor", None) or automatic_factor(source.rate, getattr(args, "target_fps", 130))
    return Timeline.resolve(
        source.rate, args.factor, args.start, args.duration,
        source.info.duration,
    )


def normalize_source(source: str, name: str) -> str:
    parsed = urlsplit(source)
    if parsed.scheme.lower() in HTTP_SCHEMES:
        if not parsed.netloc:
            raise ValueError(f"{name} is not a valid HTTP URL")
        return source
    path = Path(source).expanduser().resolve()
    if not path.is_file():
        raise ValueError(f"{name} file not found: {path}")
    return str(path)


def normalize_headers(values: list[str]) -> list[str]:
    headers: dict[str, tuple[str, str]] = {}
    for value in values:
        name, separator, header_value = value.partition(":")
        name = name.strip()
        header_value = header_value.strip()
        if not separator or not name or not header_value:
            raise ValueError(f"Invalid HTTP header: {value}")
        headers[name.lower()] = (name, header_value)
    return [f"{name}: {value}" for name, value in headers.values()]


def merge_headers(*groups: list[str]) -> list[str]:
    return normalize_headers([header for group in groups for header in group])


HTTP_RECONNECT_OPTIONS = [
    # EOF 对点播和已结束的 HLS 媒体是正常状态，不把它当成网络故障重连。
    "-reconnect",
    "1",
    "-reconnect_streamed",
    "1",
    "-reconnect_on_network_error",
    "1",
    "-reconnect_delay_max",
    "2",
    "-icy",
    "0",
]


def ffmpeg_input_options(
    source: str, headers: list[str], proxy: str | None
) -> list[str]:
    options: list[str] = []
    parsed = urlsplit(source)
    if parsed.scheme.lower() in HTTP_SCHEMES:
        options.extend(HTTP_RECONNECT_OPTIONS)
        # HLS demuxer only. The HTTP protocol used for .mp4 rejects this option.
        if parsed.path.lower().endswith(".m3u8"):
            options.extend(["-http_persistent", "0", "-allowed_extensions", "ALL", "-extension_picky", "0"])
    raw_headers = []
    for header in headers:
        name, _, value = header.partition(":")
        if name.strip().lower() == "user-agent":
            # DASH demuxers propagate the protocol option to audio/video requests.
            # A raw header can conflict with the nested request's default User-Agent.
            options.extend(["-user_agent", value.strip()])
        else:
            raw_headers.append(header)
    if raw_headers:
        options.extend(["-headers", "\r\n".join(raw_headers) + "\r\n"])
    if proxy:
        options.extend(["-http_proxy", proxy])
    return options


def safe_float(value: object) -> float | None:
    try:
        result = float(value)
    except (TypeError, ValueError):
        return None
    return result if math.isfinite(result) and result >= 0 else None


@timed("ffprobe")
def probe_media(
    input_source: str, headers: list[str], proxy: str | None, *, timeout: float | None = None
) -> tuple[MediaInfo, list[SubtitleTrack]]:
    command = [
        str(FFPROBE),
        "-v",
        "warning",
        *ffmpeg_input_options(input_source, headers, proxy),
        "-show_entries",
        "stream=codec_type,width,height,avg_frame_rate,r_frame_rate,duration,"
        "codec_name,disposition:stream_tags=language,title:format=duration",
        "-of",
        "json",
        input_source,
    ]
    # Rapid session replacement can briefly make an upstream file service return 5xx.
    # Retry only transient HTTP failures, never authorization/not-found or invalid metadata.
    deadline = time.monotonic() + timeout if timeout is not None else None
    for attempt in range(3):
        remaining = max(0.001, deadline - time.monotonic()) if deadline is not None else None
        try:
            result = capture(command, timeout=remaining) if remaining is not None else capture(command)
            status = probe_http_status(result.stderr) if result.returncode else None
        except subprocess.TimeoutExpired as exc:
            status = probe_http_status(exc.stderr)
            if status:
                raise RuntimeError(f"ffprobe media request failed: HTTP {status}") from None
            raise
        wait = 0.5 * (attempt + 1)
        transient = urlsplit(input_source).scheme.lower() in HTTP_SCHEMES and status in {"429", "500", "502", "503", "504"}
        if not transient or attempt == 2 or (deadline is not None and time.monotonic() + wait >= deadline):
            break
        print(f"ffprobe temporary HTTP {status}; retry {attempt + 1}/2 in {wait:g}s", file=sys.stderr, flush=True)
        time.sleep(wait)
    if result.returncode != 0:
        status = probe_http_status(result.stderr)
        if status:
            raise RuntimeError(f"ffprobe media request failed: HTTP {status}")
        detail = result.stderr.strip()
        if detail:
            detail = detail.replace(input_source, display_source(input_source))
            detail = detail.splitlines()[-1]
            raise RuntimeError(f"ffprobe could not inspect the input video: {detail}")
        raise RuntimeError("ffprobe could not inspect the input video")
    try:
        document = json.loads(result.stdout)
        streams = document["streams"]
        stream = next(item for item in streams if item.get("codec_type") == "video")
        width = int(stream["width"])
        height = int(stream["height"])
        for key in ("avg_frame_rate", "r_frame_rate"):
            rate = Fraction(stream.get(key, "0/1"))
            if rate > 0:
                duration = safe_float(stream.get("duration"))
                if duration is None:
                    duration = safe_float(document.get("format", {}).get("duration"))
                subtitle_document = {
                    "streams": [
                        item for item in streams if item.get("codec_type") == "subtitle"
                    ]
                }
                return MediaInfo(rate, width, height, duration), parse_subtitle_tracks(
                    subtitle_document
                )
    except (
        KeyError,
        IndexError,
        StopIteration,
        TypeError,
        ValueError,
        ZeroDivisionError,
    ) as exc:
        raise RuntimeError("ffprobe returned invalid video metadata") from exc
    raise RuntimeError("Input frame rate is unavailable")


def probe_http_status(stderr):
    if isinstance(stderr, bytes):
        stderr = stderr.decode("utf-8", errors="replace")
    match = re.search(r"\b(?:HTTP error|HTTP Error|HTTP)\s*([45]\d{2})\b",
                      stderr or "", re.IGNORECASE)
    return match.group(1) if match else None


def is_text_subtitle(codec: str) -> bool:
    name = codec.lower()
    if name in BITMAP_SUBTITLE_CODECS:
        return False
    return name in TEXT_SUBTITLE_CODECS


def parse_subtitle_tracks(document: object) -> list[SubtitleTrack]:
    if not isinstance(document, dict):
        return []
    tracks: list[SubtitleTrack] = []
    streams = document.get("streams")
    if not isinstance(streams, list):
        return []
    for position, stream in enumerate(streams):
        if not isinstance(stream, dict):
            continue
        codec = stream.get("codec_name")
        if not isinstance(codec, str) or not codec:
            continue
        disposition = stream.get("disposition")
        tags = stream.get("tags")
        language = None
        title = None
        if isinstance(tags, dict):
            raw_language = tags.get("language")
            raw_title = tags.get("title")
            language = raw_language if isinstance(raw_language, str) else None
            title = raw_title if isinstance(raw_title, str) else None
        tracks.append(
            SubtitleTrack(
                position,
                codec,
                language,
                title,
                bool(isinstance(disposition, dict) and disposition.get("default")),
            )
        )
    return tracks


def headers_from_ytdlp(value: object) -> list[str]:
    if not isinstance(value, dict):
        return []
    return normalize_headers(
        [
            f"{name}: {header}"
            for name, header in value.items()
            if isinstance(name, str) and isinstance(header, str)
        ]
    )


def resolve_ytdlp(
    source: str,
    format_selector: str,
    proxy: str | None,
    headers: list[str],
) -> tuple[str, str | None, list[str], str | None]:
    command = [
        sys.executable,
        "-m",
        "yt_dlp",
        "--dump-single-json",
        "--no-playlist",
        "--no-warnings",
        "--format",
        format_selector,
    ]
    if proxy:
        command.extend(["--proxy", proxy])
    for header in headers:
        command.extend(["--add-headers", header])
    command.append(source)
    result = capture(command)
    if result.returncode != 0:
        detail = result.stderr.strip().splitlines()
        raise RuntimeError(f"yt-dlp failed: {detail[-1] if detail else 'unknown error'}")
    try:
        info = json.loads(result.stdout)
    except json.JSONDecodeError as exc:
        raise RuntimeError("yt-dlp returned invalid JSON") from exc

    formats = info.get("requested_formats") or info.get("requested_downloads") or []
    video_format = next(
        (item for item in formats if item.get("vcodec") not in (None, "none")), None
    )
    audio_format = next(
        (
            item
            for item in formats
            if item.get("acodec") not in (None, "none")
            and item.get("vcodec") in (None, "none")
        ),
        None,
    )
    video_source = (video_format or info).get("url")
    audio_source = audio_format.get("url") if audio_format else None
    if not isinstance(video_source, str):
        raise RuntimeError("yt-dlp did not return a playable video URL")
    resolved_headers = merge_headers(
        headers_from_ytdlp(info.get("http_headers")),
        headers_from_ytdlp((video_format or {}).get("http_headers")),
        headers_from_ytdlp((audio_format or {}).get("http_headers")),
        headers,
    )
    title = info.get("title") if isinstance(info.get("title"), str) else None
    return video_source, audio_source, resolved_headers, title


def display_source(source: str) -> str:
    if not is_http_source(source):
        return source
    parsed = urlsplit(source)
    return urlunsplit((parsed.scheme, parsed.netloc, parsed.path, "", ""))


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="DistilDRBA v2_lite native MPV playback")
    parser.add_argument("input", help="local file or HTTP video URL")
    parser.add_argument("--output", choices=("mpv", "mobile"), default="mpv", help=argparse.SUPPRESS)
    parser.add_argument("--mpv-path")
    parser.add_argument("--session-id", help=argparse.SUPPRESS)
    parser.add_argument("--danmaku-item-id", help=argparse.SUPPRESS)
    parser.add_argument("--danmaku-source", help="HTTP XML/JSON or Bilibili danmaku source; otherwise match the media title")
    parser.add_argument("--audio-input")
    parser.add_argument("--http-header-field", action="append", default=[])
    parser.add_argument("--http-proxy")
    parser.add_argument("--ytdl-proxy")
    parser.add_argument("--ytdl-format")
    parser.add_argument("--title")
    parser.add_argument("--scale-1080p", action="store_true", help="GPU Lanczos downscale to fit 1920x1080 before interpolation")
    parser.add_argument("--mobile-target-fps", type=int, choices=range(24, 241), default=70, metavar="24..240", help="Mobile branch FPS ceiling (experimental NVENC sink only)")
    parser.add_argument("--target-fps", type=int, choices=range(24, 241), default=130, metavar="24..240", help="Target FPS ceiling for automatic integer interpolation")
    parser.add_argument("--factor", type=int, choices=(2, 3, 4, 5), default=None, help="Override automatic FPS multiplier")
    parser.add_argument("--model", choices=("distildrba-v2-lite",), default="distildrba-v2-lite", help=argparse.SUPPRESS)
    parser.add_argument("--gpu", type=int, default=0)
    parser.add_argument("--scene-mode", type=int, choices=(0, 1, 2), default=1)
    parser.add_argument("--workspace-mib", type=int, default=0)
    parser.add_argument("--no-audio", action="store_true")
    parser.add_argument("--subtitles", help="local subtitle file rendered by MPV")
    parser.add_argument("--subtitle-stream", type=int)
    parser.add_argument("--no-subtitles", action="store_true")
    parser.add_argument("--start", type=float, default=0.0)
    parser.add_argument("--duration", type=float, default=0.0)
    args = parser.parse_args()
    if args.no_subtitles and (args.subtitles or args.subtitle_stream is not None):
        parser.error("Cannot combine --no-subtitles with subtitle options")
    if not all(math.isfinite(v) and v >= 0 for v in (args.start, args.duration)):
        parser.error("start and duration must be finite and non-negative")
    if args.gpu < 0 or args.workspace_mib < 0:
        parser.error("gpu and workspace-mib must be non-negative")
    return args


@timed("input_prepare")
def prepare_input(args: argparse.Namespace) -> StreamInput:
    cached = restore_prepared_input(args)
    if cached is not None:
        return cached
    headers = normalize_headers(args.http_header_field)
    video = normalize_source(args.input, "Input")
    audio = normalize_source(args.audio_input, "Audio input") if args.audio_input else None
    title = args.title
    if not args.ytdl_format:
        from rife.online import official_playback_url, resolve_playback
        official = official_playback_url(video)
        if official:
            _, inspected = resolve_playback(
                official, prepared=True, request_headers=headers,
                proxy=args.http_proxy, audio=audio, title=title,
            )
            return inspected
    if args.ytdl_format:
        video, resolved_audio, headers, resolved_title = resolve_ytdlp(
            video, args.ytdl_format, args.ytdl_proxy, headers
        )
        video = normalize_source(video, "yt-dlp video")
        audio = audio or (
            normalize_source(resolved_audio, "yt-dlp audio") if resolved_audio else None
        )
        title = title or resolved_title
    if is_http_source(video) and not any(
        header.lower().startswith("user-agent:") for header in headers
    ):
        agent = DASH_USER_AGENT if urlsplit(video).path.lower().endswith(".mpd") else DEFAULT_USER_AGENT
        headers = [f"User-Agent: {agent}", *headers]
    return inspect_input(video, headers, args.http_proxy, audio=audio, title=title)


def inspect_input(video, headers, proxy=None, *, audio=None, title=None, timeout=None):
    from rife.dash import split_static_dash
    host = (urlsplit(video).hostname or "").lower()
    if (host == "bilivideo.com" or host.endswith(".bilivideo.com")) and not any(
        header.partition(":")[0].strip().lower() == "referer" for header in headers
    ):
        headers = merge_headers(headers, ["Referer: https://www.bilibili.com/"])
    video, dash_audio = split_static_dash(video, headers, proxy)
    info, _ = probe_media(video, headers, proxy, timeout=timeout) if timeout else probe_media(video, headers, proxy)
    return StreamInput(video, audio or dash_audio, headers, title, info, info.frame_rate)


def prepared_input_payload(source, original):
    return {"original": original, "video": source.video, "audio": source.audio,
            "headers": source.headers, "width": source.info.width, "height": source.info.height,
            "duration": source.info.duration, "rate": str(source.rate)}


def restore_prepared_input(args):
    # Only the matching worker session can reuse metadata from its parent.
    # Nothing is cached across independent playback requests or refreshed URLs.
    session = getattr(args, "session_id", None)
    if (not session or args.http_proxy or args.ytdl_format or args.http_header_field
            or args.audio_input):
        return None
    owner = session_store().read()
    if not owner or owner.get("session_id") != session:
        return None
    cached = owner.get("prepared_input") or {}
    if cached.get("original") != args.input:
        return None
    try:
        rate = Fraction(cached["rate"])
        width, height = int(cached["width"]), int(cached["height"])
        if rate <= 0 or width <= 0 or height <= 0:
            return None
        video = normalize_source(cached["video"], "Video")
        audio = normalize_source(cached["audio"], "Audio") if cached.get("audio") else None
        headers = normalize_headers(cached["headers"])
        info = MediaInfo(rate, width, height, safe_float(cached.get("duration")))
        return StreamInput(video, audio, headers, args.title, info, rate)
    except (KeyError, TypeError, ValueError, ZeroDivisionError):
        return None


def session_store() -> SessionStore:
    return SessionStore(STREAM_PID_FILE, STREAM_STATUS_FILE)


def owns_stream_process() -> bool:
    store = session_store()
    owner = store.read()
    if WORKER_SESSION_ID is not None:
        return store.matches(owner, WORKER_SESSION_ID, os.getpid())
    return owner is None and read_pid(STREAM_PID_FILE) == os.getpid()


def release_stream_files(*, failed: bool) -> None:
    store = session_store()
    with store.locked():
        if not owns_stream_process():
            return
        if WORKER_SESSION_ID is not None:
            owner = store.read()
            owner.update(state="failed" if failed else "finished")
            atomic_json(store.path, owner)
        STREAM_PID_FILE.unlink(missing_ok=True)
        STREAM_STATUS_FILE.unlink(missing_ok=True)
        if WORKER_SESSION_ID:
            native_status = STREAM_STATUS_FILE.with_name(f"mpv-{WORKER_SESSION_ID}.json")
            native_status.unlink(missing_ok=True)
            native_status.with_name(native_status.name + ".tmp").unlink(missing_ok=True)


def stop_process(process: subprocess.Popen[bytes] | None) -> None:
    if process is None:
        return
    if process.poll() is None:
        try:
            process.terminate()
        except ProcessLookupError:
            pass  # The child can exit between poll() and terminate().
    try:
        process.wait(timeout=5)
    except subprocess.TimeoutExpired:
        try:
            process.kill()
        except ProcessLookupError:
            pass
        process.wait(timeout=5)


def write_stream_status(source: StreamInput, start: float, output: str = "mpv") -> bool:
    ensure_var()
    payload = {"duration": source.info.duration, "start": start, "started_at": time.time(), "output": output}
    if WORKER_SESSION_ID is not None:
        return session_store().publish(WORKER_SESSION_ID, os.getpid(), payload)
    with session_store().locked() as store:
        if store.read() is not None:
            return False
        atomic_json(STREAM_STATUS_FILE, payload)
    return True


@dataclass(frozen=True)
class PipelineResult:
    reason: str
    returncode: int
    failed_stage: str | None
    exit_codes: dict[str, int | None]
    stopped: tuple[str, ...]
    cleanup_errors: tuple[str, ...]
    decoder_pipe_end: bool


def resolve_mpv(executable: str | None = None) -> str:
    from rife.native_runtime import playback_runtime
    configured = executable or os.environ.get("RIFE_MPV")
    candidates = [configured] if configured else [
        str(playback_runtime() / "mpv.exe"),
        "mpv",
    ]
    for candidate in candidates:
        resolved = shutil.which(candidate)
        if resolved:
            return resolved
    raise RuntimeError("MPV not found; install mpv on PATH, place it in runtime/mpv-native/mpv.exe, or set RIFE_MPV / --mpv-path")


def build_mpv_command(args: argparse.Namespace, source: StreamInput) -> list[str]:
    command = [resolve_mpv(getattr(args, "mpv_path", None)),
            f"--config-dir={ROOT / 'runtime' / 'mpv-native' / 'portable_config'}",
            "--border=no", "--osc=no", "--osd-bar=no",
            "--volume-max=100",
            "--input-terminal=no", "--keep-open=no", "--ytdl=no",
            "--vo=gpu-next", "--gpu-api=vulkan", "--hwdec=nvdec",
            "--deinterlace=no",
            "--hwdec-software-fallback=no", "--hwdec-extra-frames=16",
            "--vf=distildrba-cuda", f"--cuda-decode-device={args.gpu}",
            f"--start={args.start}"]
    if args.duration > 0:
        command.append(f"--length={args.duration}")
    if source.title:
        command.append(f"--force-media-title={source.title}")
    if urlsplit(source.video).path.lower().endswith(".m3u8"):
        # Match FFprobe's HLS transport: resolver/CDN segment connections can
        # close between requests, so do not reuse them for subsequent segments.
        command.append("--demuxer-lavf-o-append=http_persistent=0")
        # Some resolver CDNs serve MPEG-TS segments under image extensions.
        command += ["--demuxer-lavf-o-append=allowed_extensions=ALL",
                    "--demuxer-lavf-o-append=extension_picky=0"]
    if args.no_audio:
        command.append("--audio=no")
    elif source.audio:
        command += [f"--audio-file={source.audio}", "--aid=auto"]
    for header in source.headers:
        name, _, value = header.partition(":")
        if name.strip().lower() == "user-agent":
            command.append("--user-agent=" + value.strip())
        else:
            command.append("--http-header-fields-append=" + header)
    if args.http_proxy:
        command.append(f"--http-proxy={args.http_proxy}")
    if args.no_subtitles:
        command.append("--sid=no")
    elif args.subtitles:
        command += [f"--sub-file={args.subtitles}", "--sid=auto"]
    elif args.subtitle_stream is not None:
        command.append(f"--sid={args.subtitle_stream + 1}")
    command += [f"--script={ROOT / 'native' / 'mpv' / 'status.lua'}",
                f"--script={ROOT / 'native' / 'mpv' / 'danmaku.lua'}",
                f"--script={ROOT / 'native' / 'mpv' / 'thumbfast' / 'thumbfast.lua'}",
                "--script-opts-append=thumbfast-network=yes",
                "--script-opts-append=thumbfast-max_width=320",
                "--script-opts-append=thumbfast-max_height=180",
                "--script-opts-append=thumbfast-quit_after_inactivity=15",
                "--script-opts-append=thumbfast-direct_io=yes"]
    if getattr(args, "output", "mpv") == "mobile":
        command = [arg for arg in command if not arg.startswith(("--vo=", "--audio-file=", "--aid=", "--config-dir=", "--script=", "--script-opts-append=", "--sid=", "--sub-file="))]
        command += ["--no-config", "--load-scripts=no", "--vo=null", "--audio=no", "--sid=no", "--force-window=no", "--idle=no",
                    f"--script={ROOT / 'native' / 'mpv' / 'status.lua'}"]
    return command + ["--", source.video]


class PipelineRunner:
    """Supervise the native player and preserve session ownership during cleanup."""
    def __init__(self):
        self.processes = {}
        self.stopped = []
        self.cleanup_errors = []
        self.active_stage = "native-prepare"
        self.cancel_signal = None
        self.danmaku = None
        self.mobile_log = None
        self.mobile_tracks = None
        self.mobile = False
        self.mobile_exit_seen = None

    def request_stop(self, signum, _frame):
        self.cancel_signal = signum

    def start(self, name, command, **kwargs):
        with session_store().locked() if WORKER_SESSION_ID else nullcontext():
            if WORKER_SESSION_ID and not owns_stream_process():
                raise RuntimeError("Playback session superseded")
            self.active_stage = name
            process = subprocess.Popen(command, cwd=ROOT, creationflags=PROCESS_FLAGS, **kwargs)
            self.processes[name] = process
            return process

    def wait(self):
        while True:
            check_first_frame()
            if WORKER_SESSION_ID and not owns_stream_process():
                return "stopped", 143, None
            if self.cancel_signal:
                return "stopped", 128 + self.cancel_signal, None
            if self.mobile and self.processes["mobile"].poll() is not None:
                if self.processes["mobile"].returncode != 0:
                    return "failed", 1, "mobile"
                self.mobile_exit_seen = self.mobile_exit_seen or time.monotonic()
                if time.monotonic() - self.mobile_exit_seen > 1:
                    return "failed", 1, "mobile"
            code = self.processes["player"].poll()
            if code is not None:
                if self.mobile and code == 0:
                    try:
                        result = self.processes["mobile"].wait(timeout=10)
                        from rife.mobile import readiness
                        if not readiness(WORKER_SESSION_ID):
                            return "failed", 1, "mobile"
                        return ("finished", 0, None) if result == 0 else ("failed", 1, "mobile")
                    except subprocess.TimeoutExpired:
                        return "failed", 1, "mobile"
                return ("finished", 0, None) if code == 0 else ("failed", max(1, code), "player")
            time.sleep(0.05)

    def cleanup(self):
        for name, process in reversed(list(self.processes.items())):
            try:
                if process.poll() is None:
                    self.stopped.append(name)
                stop_process(process)
            except (OSError, subprocess.TimeoutExpired) as exc:
                self.cleanup_errors.append(f"{name}: {exc}")
        if self.mobile_tracks is not None:
            self.mobile_tracks.close()
        if self.mobile_log is not None:
            self.mobile_log.close()
        if self.danmaku is not None:
            try:
                self.danmaku.close()
            except OSError as exc:
                self.cleanup_errors.append(f"danmaku: {exc}")

    def run(self, source, args, timeline):
        reason, code, failed = "failed", 1, None
        handle_signal = os.name != "nt" and threading.current_thread() is threading.main_thread()
        previous = signal.signal(signal.SIGTERM, self.request_stop) if handle_signal else None
        try:
            command = build_mpv_command(args, source)
            environment = prepare_native_playback(source, args, command[0])
            environment["DISTILDRBA_THUMBFAST_MPV"] = command[0]
            # Start the player without waiting for matching/downloading comments.
            if getattr(args, "output", "mpv") == "mpv":
                from rife.mpv_danmaku import DanmakuBridge
                try:
                    self.danmaku = DanmakuBridge(dict(source=source.video, title=source.title or args.input,
                        olink=getattr(args, "danmaku_source", None)),
                        item_id=getattr(args, "danmaku_item_id", None)).start()
                    environment["DISTILDRBA_DANMAKU"] = str(self.danmaku.path)
                except OSError as exc:
                    print(f"Danmaku warning: {exc}", file=sys.stderr, flush=True)
            if WORKER_SESSION_ID:
                environment["DISTILDRBA_NATIVE_SESSION"] = WORKER_SESSION_ID
                environment["DISTILDRBA_NATIVE_STATUS"] = str(STREAM_STATUS_FILE.with_name(f"mpv-{WORKER_SESSION_ID}.json"))
            item_id = getattr(args, "danmaku_item_id", None)
            if WORKER_SESSION_ID and item_id:
                progress = playback_progress_path(STREAM_STATUS_FILE, item_id)
                try:
                    progress.parent.mkdir(parents=True, exist_ok=True)
                    environment["DISTILDRBA_PROGRESS"] = str(progress)
                    playlist = read_json(PLAYLIST_FILE) or {}
                    item = next((row for row in (playlist.get("items") or [])
                                 if isinstance(row, dict) and row.get("id") == item_id), {})
                    from rife.online import official_playback_url
                    environment["DISTILDRBA_PROGRESS_METADATA"] = json.dumps({
                        "title": item.get("title") or source.title,
                        "official_url": official_playback_url(item.get("source")),
                        "online_work": item.get("online_work"),
                    })
                except OSError as exc:
                    print(f"Playback progress warning: {exc}", file=sys.stderr, flush=True)
            if getattr(args, "output", "mpv") == "mobile":
                from rife.mobile import prepare
                self.mobile = True
                directory, mux_command, destination = prepare(source, args, WORKER_SESSION_ID)
                from rife.mobile_tracks import MobileTracks
                self.mobile_tracks = MobileTracks(source, args, WORKER_SESSION_ID).start()
                command.insert(command.index("--"), "--log-file=" + str(directory / "mpv.log"))
                self.mobile_log = (directory / "ffmpeg.log").open("wb")
                mux = self.start("mobile", mux_command, stdout=self.mobile_log, stderr=self.mobile_log)
                # Do not probe-connect to the single-connection compressed video socket.
                time.sleep(0.4)
                if mux.poll() is not None:
                    raise RuntimeError("Mobile MPEG-TS muxer failed; see mobile session ffmpeg.log")
                environment.update(DISTILDRBA_FRAME_SINK="nvenc_ts", DISTILDRBA_MOBILE_OUTPUT=destination,
                                   DISTILDRBA_MOBILE_TARGET_FPS=str(args.mobile_target_fps),
                                   DISTILDRBA_MOBILE_START=str(args.start),
                                   DISTILDRBA_MOBILE_END=str(args.start + args.duration if args.duration > 0 else 0))
            self.start("player", command, env=player_environment(environment))
            reason, code, failed = self.wait()
        except KeyboardInterrupt:
            reason, code = "interrupted", 130
        except (OSError, RuntimeError, ValueError, subprocess.SubprocessError) as exc:
            failed = self.active_stage
            print(f"Error: pipeline {failed}: {exc}", file=sys.stderr, flush=True)
        finally:
            try:
                self.cleanup()
            finally:
                if handle_signal:
                    signal.signal(signal.SIGTERM, previous)
        if self.cleanup_errors and code == 0:
            reason, code, failed = "cleanup_failed", 1, "cleanup"
        result = PipelineResult(reason, code, failed,
            {name: process.returncode for name, process in self.processes.items()},
            tuple(self.stopped), tuple(self.cleanup_errors), False)
        if failed:
            print(f"Error: pipeline failed at {failed}", file=sys.stderr, flush=True)
        print("Pipeline result: " + json.dumps({"session_id": WORKER_SESSION_ID,
            "reason": reason, "returncode": code, "failed_stage": failed,
            "exit_codes": result.exit_codes, "stopped": result.stopped,
            "cleanup_errors": result.cleanup_errors}), file=sys.stderr, flush=True)
        return result


def run_pipeline(
    source: StreamInput, args: argparse.Namespace, *, timeline: Timeline | None = None
) -> int:
    timeline = timeline or build_timeline(source, args)
    return PipelineRunner().run(source, args, timeline).returncode


@worker_trace
def main() -> int:
    global WORKER_SESSION_ID
    args = parse_args()
    ensure_var()
    WORKER_SESSION_ID = args.session_id
    try:
        if WORKER_SESSION_ID is None:
            replace_existing_stream()
            WORKER_SESSION_ID = session_store().reserve(None, args.start, args.duration)["session_id"]
        if not session_store().attach(WORKER_SESSION_ID, os.getpid()):
            raise RuntimeError("Playback session superseded before startup")
    except (OSError, RuntimeError) as exc:
        print(f"Error: {exc}", file=sys.stderr, flush=True)
        return 1
    code = 1
    source = None
    try:
        if not FFPROBE.is_file():
            raise RuntimeError(f"Required file not found: {FFPROBE}")
        args.mpv_path = resolve_mpv(args.mpv_path)
        source = prepare_input(args)
        timeline = build_timeline(source, args)
        with session_store().locked() as store:
            if not owns_stream_process():
                raise RuntimeError("Playback session superseded during probe")
            owner = store.read()
            owner["output"] = args.output
            atomic_json(store.path, owner)
        if not write_stream_status(source, args.start, args.output):
            raise RuntimeError("Playback session superseded before launch")
        print("Pipeline   : " + ("MPV headless NVDEC -> TensorRT -> NVENC -> HTTP MPEG-TS/AAC" if args.output == "mobile" else "MPV NVDEC -> CUDA -> DistilDRBA v2_lite TensorRT -> CUDA/Vulkan"), flush=True)
        print(f"Input      : {display_source(source.video)}", flush=True)
        print(f"Resolution : {source.info.width}x{source.info.height}", flush=True)
        print(f"Frame rate : {float(source.rate):.6g} x {args.factor} = {float(timeline.output_rate):.3f} fps", flush=True)
        code = run_pipeline(source, args, timeline=timeline)
        return code
    except (OSError, RuntimeError, ValueError) as exc:
        print(f"Error: {exc}", file=sys.stderr, flush=True)
        return 1
    finally:
        release_stream_files(failed=code != 0)


if __name__ == "__main__":
    raise SystemExit(main())
