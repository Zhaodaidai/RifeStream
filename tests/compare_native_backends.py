"""Opt-in GPU equivalence check: python compare_native_backends.py OLD NEW ENGINE.

Uses the actual CUDA/TensorRT backend; requires a 1920x1088 engine and NVIDIA GPU.
"""
import ctypes as C
import os
from pathlib import Path
import sys
import time

class Frame(C.Structure):
    _fields_ = [("y", C.c_uint64), ("uv", C.c_uint64)] + [(n, C.c_int) for n in
        ("y_pitch", "uv_pitch", "width", "height", "full_range", "matrix", "bit_depth")]
class Config(C.Structure):
    _fields_ = [("abi", C.c_uint32)] + [(n, C.c_int) for n in
        ("width", "height", "scene", "gpu")] + [("engine", C.c_char_p),
        ("cuda_context", C.c_void_p), ("decode_stream", C.c_void_p)]
class Request(C.Structure):
    _fields_ = [("sequence", C.c_uint64), ("frames", Frame * 4),
                ("output", Frame), ("fraction", C.c_float)]

def run(old, new, engine):
    runtime_dir = Path(__file__).resolve().parents[1] / "runtime/mpv-native"
    search = os.add_dll_directory(str(runtime_dir))
    cuda = C.CDLL(str(runtime_dir / "cudart64_12.dll"))
    driver = C.CDLL("nvcuda.dll")
    def ok(status):
        if status: raise RuntimeError(f"CUDA status {status}")
    ok(cuda.cudaSetDevice(0))
    ok(cuda.cudaFree(C.c_void_p()))
    context = C.c_void_p()
    ok(driver.cuCtxGetCurrent(C.byref(context)))
    libraries = [C.CDLL(str(Path(p).resolve())) for p in (old, new)]
    for lib in libraries:
        lib.distildrba_cuda_create.restype = C.c_void_p
        lib.distildrba_cuda_create.argtypes = [C.POINTER(Config), C.c_char_p, C.c_int]
        lib.distildrba_cuda_render.argtypes = [C.c_void_p, C.POINTER(Request), C.c_char_p, C.c_int]
        lib.distildrba_cuda_destroy.argtypes = [C.c_void_p]
    for depth, scaled in [(8, False), (10, False), (8, True)]:
        width, height = (3840, 2160) if scaled else (1920, 1080)
        pitch = width * (2 if depth == 10 else 1)
        output_pitch = 1920 * (2 if depth == 10 else 1)
        size, output_size = pitch * height * 3 // 2, output_pitch * 1080 * 3 // 2
        allocations = []
        def allocate(size):
            address = C.c_void_p()
            ok(cuda.cudaMalloc(C.byref(address), C.c_size_t(size)))
            allocations.append(address)
            return address.value
        frames = []
        try:
            for index in range(5):
                address = allocate(size)
                # A large jump also exercises scene-cut fallback.
                value = (64 + index * 2) if index < 4 else 220
                pattern = [min(235, value + (i * 13 % 31)) for i in range(4096)]
                unit = b"".join((v << 8).to_bytes(2, "little") for v in pattern) if depth == 10 else bytes(pattern)
                luma_size = pitch * height
                data = (unit * ((luma_size + len(unit) - 1) // len(unit)))[:luma_size]
                data += ((512 << 6).to_bytes(2, "little") if depth == 10 else bytes([128])) * (width * height // 2)
                host = C.create_string_buffer(data)
                ok(cuda.cudaMemcpy(C.c_void_p(address), host, C.c_size_t(size), 1))
                frames.append(Frame(address, address + pitch * height, pitch, pitch, width, height, 0, 709, depth))
            address = allocate(output_size)
            output = Frame(address, address + output_pitch * 1080, output_pitch, output_pitch, 1920, 1080, 0, 709, depth)
            baseline = []
            for version, lib in enumerate(libraries):
                error = C.create_string_buffer(2048)
                config = Config(2, 1920, 1088, 1, 0, os.fsencode(engine), context, None)
                handle = lib.distildrba_cuda_create(C.byref(config), error, len(error))
                if not handle: raise RuntimeError(error.value.decode())
                started = time.perf_counter()
                try:
                    number = 0
                    for sequence, indices in [(0, [0,0,1,2]), (1, [0,1,2,3]), (2, [1,2,3,4]), (3, [2,3,4,4]), (4, [3,4,4,4]), (6, [0,0,1,2])]:
                        for fraction in [0, .25, .5, .75]:
                            request = Request(sequence, (Frame * 4)(*(frames[i] for i in indices)), output, fraction)
                            if lib.distildrba_cuda_render(handle, C.byref(request), error, len(error)):
                                raise RuntimeError(error.value.decode())
                            host = C.create_string_buffer(output_size)
                            ok(cuda.cudaMemcpy(host, C.c_void_p(address), C.c_size_t(output_size), 2))
                            if version == 0: baseline.append(host.raw)
                            elif baseline[number] != host.raw:
                                raise AssertionError(f"Output mismatch depth={depth} scaled={scaled} sequence={sequence} fraction={fraction}")
                            number += 1
                finally:
                    lib.distildrba_cuda_destroy(handle)
                print(f"depth={depth} scaled={scaled} version={version} seconds={time.perf_counter()-started:.3f}", flush=True)
            print("PASS: 24 outputs byte-identical, including adjacent windows and reset", flush=True)
        finally:
            for address in allocations: ok(cuda.cudaFree(address))
    search.close()

if __name__ == "__main__":
    run(*sys.argv[1:])
