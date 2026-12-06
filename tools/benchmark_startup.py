"""Real playlist A/B startup benchmark; opens MPV and stops it after each run."""
import argparse
import json
import os
from pathlib import Path
import statistics
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from rife import timing, webui
from rife.paths import VAR
from rife.sessions import read_json


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--runs', type=int, default=5)
    parser.add_argument('--sample-seconds', type=float, default=10)
    parser.add_argument('--mode', choices=('both', 'cached', 'uncached'), default='both')
    parser.add_argument('--output', type=Path, default=VAR / 'startup-benchmark.json')
    parser.add_argument('--runtime-comparison', action='store_true', help='alternate original and prepared local runtime with capability cache enabled')
    args = parser.parse_args()
    if args.runs < 1 or args.sample_seconds < 1:
        parser.error('runs and sample-seconds must be positive')
    if args.runtime_comparison:
        if os.environ.get('RIFE_MPV') or os.environ.get('DISTILDRBA_NATIVE_DLL'):
            parser.error('remove explicit player/backend overrides for runtime comparison')
        from rife.native_runtime import playback_runtime, SOURCE
        os.environ['RIFE_NATIVE_RUNTIME_DISABLE'] = '0'
        if playback_runtime() == SOURCE:
            parser.error('prepare the local runtime with tools/stage_native_runtime.py first')
    item = webui.PLAYLIST.current()
    if item is None:
        parser.error('playlist is empty')
    os.environ['RIFE_PERFORMANCE_SAMPLE'] = '1'
    output = args.output
    results = []
    try:
        for iteration in range(args.runs):
            modes = ('shared', 'local') if args.runtime_comparison else (('uncached', 'cached') if args.mode == 'both' else (args.mode,))
            for mode in modes:
                if args.runtime_comparison:
                    os.environ['RIFE_NATIVE_RUNTIME_DISABLE'] = '1' if mode == 'shared' else '0'
                os.environ['RIFE_MPV_CAPABILITY_CACHE'] = '0' if mode == 'uncached' else '1'
                before = set(timing.TRACE_DIR.glob('*.jsonl'))
                row = dict(iteration=iteration + 1, mode=mode, item_id=item.id, start=0)
                try:
                    webui.start_item(item.id, start=0)
                    paths = set(timing.TRACE_DIR.glob('*.jsonl')) - before
                    if len(paths) != 1:
                        raise RuntimeError('cannot identify unique startup trace')
                    path = paths.pop()
                    row['trace'] = path.stem
                    deadline = time.monotonic() + 90
                    while time.monotonic() < deadline:
                        events = [json.loads(line) for line in path.read_text(encoding='utf-8').splitlines()]
                        finished = next((e for e in events if e['event'] == 'finish'), None)
                        if finished:
                            break
                        time.sleep(.1)
                    else:
                        raise TimeoutError('first frame not observed within 90 seconds')
                    row.update(outcome=finished['outcome'], total_ms=finished['elapsed_ms'])
                    if finished['outcome'] != 'first_frame':
                        raise RuntimeError('playback did not reach first frame')
                    status_path = VAR / f'mpv-{webui.PLAYBACK.session_id}.json'
                    time.sleep(2)
                    row['sample_begin'] = read_json(status_path)
                    time.sleep(args.sample_seconds)
                    row['sample_end'] = read_json(status_path)
                    row['summary'] = timing.summarize(path)
                except Exception as exc:
                    row['error'] = type(exc).__name__
                finally:
                    webui.stop_stream()
                results.append(row)
                output.write_text(json.dumps(results, ensure_ascii=False, indent=2), encoding='utf-8')
                print(json.dumps({k: v for k, v in row.items() if k not in ('summary', 'sample_begin', 'sample_end')}, ensure_ascii=True), flush=True)
        for mode in sorted({r['mode'] for r in results}):
            values = [r['total_ms'] for r in results if r['mode'] == mode and not r.get('error')]
            print(mode, 'successful', len(values), 'median_ms', statistics.median(values) if values else None)
    finally:
        webui.stop_stream()


if __name__ == '__main__':
    main()
