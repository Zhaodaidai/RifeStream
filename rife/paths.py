import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import time
from urllib.parse import urlsplit


ROOT = Path(__file__).resolve().parent.parent
RUNTIME = ROOT / "runtime"
VAR = ROOT / "var"
FFPROBE = RUNTIME / "mpv-native" / "ffprobe.exe"
PYTHON = RUNTIME / "python.exe"
CLI = ROOT / "run.py"
STREAM_CLI = CLI
PROTOCOL_CLI = ROOT / "rife" / "protocol.py"
STREAM_PID_FILE = VAR / "stream.pid"
STREAM_STATUS_FILE = VAR / "stream.status.json"


def windows_rife_dir() -> Path:
    base = os.environ.get("LOCALAPPDATA") or tempfile.gettempdir()
    return Path(base) / "rife"






def default_engine_dir(_root: Path = ROOT) -> Path:
    # TensorRT cannot reliably read/write *.engine.cache on UNC/Z: shares
    # (mixed separators like //host/share/runtime/vs-plugins\models\...).
    if os.name == "nt":
        return windows_rife_dir() / "engines"
    return _root / ".engines"


ENGINE_DIR = default_engine_dir()
PROTOCOL_LOG_FILE = VAR / "protocol.log"
PLAYLIST_FILE = VAR / "playlist.json"
WEBUI_DIR = ROOT / "web"
WEBUI_LOG_FILE = VAR / "webui.log"


def ensure_var() -> Path:
    VAR.mkdir(parents=True, exist_ok=True)
    return VAR


def cli_command(command: str, *args: str, unbuffered: bool = False) -> list[str]:
    prefix = [sys.executable]
    if unbuffered:
        prefix.append("-u")
    return prefix + [str(CLI), command, *args]


if os.name == "nt":
    PROCESS_FLAGS = subprocess.CREATE_NO_WINDOW
    CONSOLE_FLAGS = subprocess.CREATE_NEW_CONSOLE
    DETACHED_FLAGS = (
        PROCESS_FLAGS
        | subprocess.CREATE_NEW_PROCESS_GROUP
        | subprocess.DETACHED_PROCESS
    )
else:
    PROCESS_FLAGS = 0
    CONSOLE_FLAGS = 0
    DETACHED_FLAGS = 0
HTTP_SCHEMES = {"http", "https"}
WEBUI_PORT = 10000


def is_http_source(source: str) -> bool:
    return urlsplit(source).scheme.lower() in HTTP_SCHEMES


def port_open(port: int, timeout: float = 0.5) -> bool:
    try:
        with socket.create_connection(("127.0.0.1", port), timeout=timeout):
            return True
    except OSError:
        return False


def capture(
    command: list[str], *, cwd: Path | None = ROOT, timeout: float | None = None
) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        command,
        cwd=cwd,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        check=False,
        timeout=timeout,
        creationflags=PROCESS_FLAGS,
    )


def read_pid(path: Path, *, unlink_invalid: bool = False) -> int | None:
    if not path.is_file():
        return None
    try:
        return int(path.read_text(encoding="ascii").strip())
    except ValueError:
        if unlink_invalid:
            path.unlink(missing_ok=True)
        return None


def pid_is_running(pid: int) -> bool:
    if os.name == "nt":
        result = capture(
            ["tasklist", "/FI", f"PID eq {pid}", "/FO", "CSV", "/NH"], cwd=None
        )
        return str(pid) in result.stdout
    try:
        os.kill(pid, 0)
    except OSError:
        return False
    return True


def stop_pid_tree(pid: int) -> tuple[bool, str]:
    if os.name == "nt":
        result = capture(["taskkill", "/PID", str(pid), "/T", "/F"], cwd=None)
        if result.returncode == 0:
            return True, ""
        return False, result.stderr.strip() or result.stdout.strip()
    try:
        os.kill(pid, 15)
        return True, ""
    except ProcessLookupError:
        return True, ""
    except OSError as exc:
        return False, str(exc)


def wait_for_stream_exit(pid: int, timeout: float = 5.0) -> None:
    """Wait until a retired playback worker exits."""
    deadline = time.monotonic() + timeout
    while pid_is_running(pid):
        if os.name != "nt":
            try:
                # A zombie has exited; its parent, not this observer, owns reaping.
                if Path(f"/proc/{pid}/stat").read_text().rsplit(") ", 1)[-1].startswith("Z "):
                    return
            except OSError:
                pass
        if time.monotonic() >= deadline:
            raise RuntimeError("Previous playback has not stopped")
        time.sleep(0.05)


def replace_existing_stream() -> None:
    from rife.sessions import SessionStore, atomic_json
    store = SessionStore(STREAM_PID_FILE, STREAM_STATUS_FILE)
    with store.locked():
        pid = read_pid(STREAM_PID_FILE)
        owner = store.read()
        if owner:
            pid = owner.get("pid") if owner.get("state") in {"probing", "running"} else None
            owner["state"] = "stopped"
            atomic_json(store.path, owner)
        STREAM_PID_FILE.unlink(missing_ok=True)
        STREAM_STATUS_FILE.unlink(missing_ok=True)
    # Signal outside the lock so the retiring worker can finalize safely.
    if pid is not None and pid != os.getpid():
        if os.name == "nt":
            stop_pid_tree(pid)
        else:
            try:
                os.kill(pid, 15)
            except ProcessLookupError:
                pass
    if pid is not None and pid != os.getpid():
        wait_for_stream_exit(pid)
