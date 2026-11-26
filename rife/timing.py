"""Cross-process startup spans, excluding nested work from bottleneck rankings."""

import argparse
from contextlib import contextmanager
from contextvars import ContextVar
from functools import wraps
import json
import math
import os
from pathlib import Path
import sys
import time
from uuid import uuid4

from rife.paths import VAR


TRACE_DIR = VAR / "startup-timing"
CURRENT = ContextVar("startup_trace", default=None)
STACK = ContextVar("startup_spans", default=())


class StartupTrace:
    def __init__(self, trace_id=None, started_ns=None):
        self.trace_id = trace_id or uuid4().hex
        self.started_ns = started_ns if started_ns is not None else time.monotonic_ns()
        self.path = TRACE_DIR / f"{self.trace_id}.jsonl"
        self.ready_path = TRACE_DIR / f"{self.trace_id}.ready.json"
        self.finished = False

    def emit(self, event, **fields):
        row = dict(event=event, trace_id=self.trace_id, pid=os.getpid(),
                   elapsed_ms=(time.monotonic_ns() - self.started_ns) / 1_000_000, **fields)
        try:
            self.path.parent.mkdir(parents=True, exist_ok=True)
            with self.path.open("a", encoding="utf-8") as output:
                output.write(json.dumps(row, ensure_ascii=False) + "\n")
        except OSError:
            pass

    def finish(self, outcome):
        if self.finished:
            return
        self.finished = True
        self.emit("finish", outcome=outcome)
        try:
            print(summarize(self.path), file=sys.stderr, flush=True)
        except (OSError, ValueError):
            pass


@contextmanager
def stage(name):
    trace = CURRENT.get()
    if trace is None:
        yield
        return
    span_id = uuid4().hex
    stack = STACK.get()
    trace.emit("begin", span_id=span_id, parent=stack[-1] if stack else None, name=name)
    token = STACK.set((*stack, span_id))
    outcome = "ok"
    try:
        yield
    except BaseException:
        outcome = "error"
        raise
    finally:
        STACK.reset(token)
        trace.emit("end", span_id=span_id, outcome=outcome)


def timed(name):
    def decorate(function):
        @wraps(function)
        def wrapped(*args, **kwargs):
            with stage(name):
                return function(*args, **kwargs)
        return wrapped
    return decorate


def playback_trace(function):
    @wraps(function)
    def wrapped(*args, **kwargs):
        trace = StartupTrace()
        token = CURRENT.set(trace)
        stack_token = STACK.set(())
        trace.emit("start")
        try:
            print(f"[startup] started trace={trace.trace_id} report={trace.path}", file=sys.stderr, flush=True)
        except OSError:
            pass
        try:
            return function(*args, **kwargs)
        except BaseException:
            trace.finish("request_failed")
            raise
        finally:
            STACK.reset(stack_token)
            CURRENT.reset(token)
    return wrapped


def worker_environment():
    environment = os.environ.copy()
    trace = CURRENT.get()
    if trace:
        trace.emit("begin", span_id="worker_boot", parent=None, name="worker_boot")
        environment.update(RIFE_STARTUP_TRACE=trace.trace_id,
                           RIFE_STARTUP_STARTED_NS=str(trace.started_ns))
    return environment


def worker_trace(function):
    @wraps(function)
    def wrapped(*args, **kwargs):
        trace_id = os.environ.get("RIFE_STARTUP_TRACE", "")
        started = os.environ.get("RIFE_STARTUP_STARTED_NS", "")
        inherited = len(trace_id) == 32 and all(char in "0123456789abcdef" for char in trace_id) and started.isdecimal()
        trace = StartupTrace(trace_id, int(started)) if inherited else StartupTrace()
        token = CURRENT.set(trace)
        stack_token = STACK.set(())
        if inherited:
            trace.emit("end", span_id="worker_boot", outcome="ok")
        else:
            trace.emit("start")
        try:
            return function(*args, **kwargs)
        finally:
            check_first_frame()
            trace.finish("no_first_frame")
            STACK.reset(stack_token)
            CURRENT.reset(token)
    return wrapped


def player_environment(environment):
    trace = CURRENT.get()
    if trace:
        environment["RIFE_STARTUP_READY"] = str(trace.ready_path)
        environment["RIFE_STARTUP_NATIVE"] = str(trace.ready_path.with_suffix(".native.json"))
        trace.emit("begin", span_id="mpv_first_frame", parent=None, name="mpv_open_to_first_frame")
    return environment


def check_first_frame():
    trace = CURRENT.get()
    if trace is None or trace.finished:
        return
    try:
        ready = json.loads(trace.ready_path.read_text(encoding="utf-8"))
        if ready.get("event") != "playback-restart":
            return
    except (OSError, ValueError, AttributeError):
        return
    trace.emit("mpv_detail", milestones=ready.get("milestones", []))
    try:
        native = json.loads(trace.ready_path.with_suffix(".native.json").read_text(encoding="utf-8"))
        if native.get("version") == 1:
            trace.emit("native_detail", stages=native.get("stages", []))
    except (OSError, ValueError, AttributeError):
        pass
    trace.emit("end", span_id="mpv_first_frame", outcome="ok")
    trace.finish("first_frame")


def summarize(path):
    rows = []
    for line in Path(path).read_text(encoding="utf-8").splitlines():
        try:
            rows.append(json.loads(line))
        except ValueError:
            continue
    begins = {row["span_id"]: row for row in rows if row.get("event") == "begin"}
    ends = {row["span_id"]: row for row in rows if row.get("event") == "end"}
    finish = next((row for row in rows if row.get("event") == "finish"), None)
    cutoff = finish["elapsed_ms"] if finish else max((row["elapsed_ms"] for row in rows), default=0)
    durations = {key: max(0, min(ends.get(key, {}).get("elapsed_ms", cutoff), cutoff) - begin["elapsed_ms"])
                 for key, begin in begins.items() if begin["elapsed_ms"] <= cutoff}
    totals = {}
    for key, duration in durations.items():
        begin = begins[key]
        children = sum(value for child, value in durations.items() if begins[child].get("parent") == key)
        exclusive = max(0, duration - children)
        result = totals.setdefault(begin["name"], dict(total=0, own=0, count=0, errors=0, pending=0))
        result["total"] += duration
        result["own"] += exclusive
        result["count"] += 1
        result["errors"] += ends.get(key, {}).get("outcome") == "error"
        result["pending"] += key not in ends
    ordered = sorted(totals.items(), key=lambda item: item[1]["own"], reverse=True)
    outcome = finish["outcome"] if finish else "incomplete"
    lines = [f"[startup] trace={Path(path).stem} outcome={outcome} total={cutoff:.1f} ms",
             "stage | exclusive_ms | inclusive_ms | attempts | errors | pending"]
    for name, result in ordered:
        lines.append(f"{name} | {result['own']:.1f} | {result['total']:.1f} | {result['count']} | {result['errors']} | {result['pending']}")
    if ordered:
        lines.append(f"[startup] largest_measured_stage={ordered[0][0]}")
    measured = sum(result["own"] for result in totals.values())
    lines.append(f"[startup] uninstrumented_ms={max(0, cutoff - measured):.1f} report={path}")
    lines.extend(mpv_details(rows, durations.get("mpv_first_frame")))
    return "\n".join(lines)


def mpv_details(rows, total):
    detail = next((row for row in rows if row.get("event") == "mpv_detail"), {})
    milestones = detail.get("milestones", [])
    lines = []
    previous = None
    first = None
    last = None
    if isinstance(milestones, list):
        for entry in milestones:
            if not isinstance(entry, dict):
                continue
            name, elapsed = entry.get("name"), entry.get("elapsed_ms")
            if name not in {"script_loaded", "start_file", "file_loaded", "video_reconfig", "playback_restart"}:
                continue
            if not isinstance(elapsed, (int, float)) or not math.isfinite(elapsed) or elapsed < 0:
                continue
            if previous and elapsed < previous[1]:
                continue
            if first is None:
                first = elapsed
                lines.append("[mpv] lifecycle intervals (observed events; NOT network-only or extra total)")
            if previous:
                lines.append(f"[mpv] {previous[0]} -> {name}: {elapsed - previous[1]:.1f} ms")
            previous = name, elapsed
            last = elapsed
    if first is not None and total is not None:
        lines.append(f"[mpv] before_script_and_observation_overhead: {max(0, total - (last - first)):.1f} ms")
    native = next((row for row in rows if row.get("event") == "native_detail"), {})
    stages = native.get("stages", [])
    if isinstance(stages, list):
        stages = [entry for entry in stages if isinstance(entry, dict)
                  and isinstance(entry.get("name"), str)
                  and isinstance(entry.get("duration_ms"), (int, float))
                  and math.isfinite(entry["duration_ms"]) and entry["duration_ms"] >= 0]
    else:
        stages = []
    if stages:
        lines.append("[mpv-native] backend initialization (overlaps lifecycle intervals; DO NOT add to total)")
        for entry in sorted(stages, key=lambda entry: entry["duration_ms"], reverse=True):
            lines.append(f"[mpv-native] {entry['name']}: {entry['duration_ms']:.1f} ms")
        lines.append(f"[mpv-native] total: {sum(entry['duration_ms'] for entry in stages):.1f} ms")
    elif milestones:
        lines.append("[mpv-native] unavailable: rebuild native DLL for CUDA/TensorRT detail")
    return lines


def main():
    parser = argparse.ArgumentParser(description="Rank playback startup stages by exclusive time")
    parser.add_argument("path", nargs="?", type=Path)
    args = parser.parse_args()
    path = args.path
    if path is None:
        reports = list(TRACE_DIR.glob("*.jsonl"))
        if not reports:
            parser.exit(1, "No startup timing reports; play a video first.\n")
        path = max(reports, key=lambda report: report.stat().st_mtime_ns)
    print(summarize(path))


if __name__ == "__main__":
    main()
