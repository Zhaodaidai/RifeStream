"""Opt-in external CPU call timing for the current playlist's real MPV startup.

Requires frida and psutil. Instrumented runs are diagnostic, not startup benchmarks.
"""
import json
import os
from pathlib import Path
import shutil
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import frida
import psutil
from rife import webui
from rife.paths import VAR


SCRIPT = r"""
const clock = new NativeFunction(Module.getGlobalExportByName('QueryPerformanceCounter'), 'bool', ['pointer']);
const frequency = new NativeFunction(Module.getGlobalExportByName('QueryPerformanceFrequency'), 'bool', ['pointer']);
const rate = Memory.alloc(8); frequency(rate);
function now() { const p = Memory.alloc(8); clock(p); return Number(p.readS64()) * 1000 / Number(rate.readS64()); }
const watched = new Set();
const loader = Process.getModuleByName('ntdll.dll').getExportByName('LdrLoadDll');
Interceptor.attach(loader, {
    onEnter(args) {
        const value = args[2];
        const length = value.readU16();
        const name = value.add(8).readPointer().readUtf16String(length / 2);
        this.tracked = /distildrba_cuda|nvinfer|nvrtc|cublas/i.test(name);
        if (this.tracked) { this.name = name.split(/[\\/]/).pop(); this.started = now(); }
    },
    onLeave() { if(this.tracked) send({call: 'LdrLoadDll', module: this.name, duration_ms: now() - this.started}); }
});
Process.attachModuleObserver({onAdded(m) {
    const name = m.name.toLowerCase();
    if (!/distildrba|nvrtc|nvcuda|cudart|nvinfer/.test(name)) return;
    for (const symbol of m.enumerateExports()) {
        if (symbol.type !== 'function' || !/^(distildrba_cuda_create|nvrtcCompileProgram|cuModuleLoadData|cuModuleLoadDataEx|cudaStreamCreateWithFlags|cudaEventCreateWithFlags|cudaMalloc|createInferRuntime_INTERNAL|initLibNvInferPlugins|cuCtxCreate_v2|cuDevicePrimaryCtxRetain)$/.test(symbol.name)) continue;
        const key = symbol.address.toString();
        if (watched.has(key)) continue;
        watched.add(key);
        Interceptor.attach(symbol.address, {
            onEnter() { this.started = now(); },
            onLeave() { send({module: m.name, call: symbol.name, duration_ms: now() - this.started}); }
        });
    }
}});
send({ready: true});
"""


def main():
    native = Path(__file__).resolve().parents[1] / 'runtime/mpv-native'
    local = Path(os.environ['LOCALAPPDATA']) / 'rife/profile-player'
    local.mkdir(parents=True, exist_ok=True)
    shutil.copy2(native / 'mpv.exe', local / 'mpv.exe')
    os.environ['RIFE_MPV'] = str(local / 'mpv.exe')
    os.environ['PATH'] = str(native) + os.pathsep + os.environ.get('PATH', '')
    device = frida.get_local_device()
    records = []
    session = None
    try:
        webui.start_item(webui.PLAYLIST.current().id, start=0)
        deadline = time.monotonic() + 60
        while time.monotonic() < deadline:
            players = psutil.Process(webui.STREAM_PROCESS.pid).children()
            if players:
                try:
                    session = device.attach(players[0].pid)
                    break
                except frida.ProcessNotFoundError:
                    pass
            time.sleep(.02)
        if session is None:
            raise RuntimeError('MPV process not found')
        script = session.create_script(SCRIPT)
        def on_message(message, _data):
            if message['type'] == 'send':
                records.append(message['payload'])
            else:
                records.append({'instrumentation_error': message.get('description', message['type'])})
        script.on('message', on_message)
        script.load()
        time.sleep(15)
    finally:
        if session:
            session.detach()
        webui.stop_stream()
        destination = VAR / 'native-call-profile.json'
        destination.write_text(json.dumps(records, indent=2), encoding='utf-8')
        print(json.dumps(records, indent=2))


if __name__ == '__main__':
    main()
