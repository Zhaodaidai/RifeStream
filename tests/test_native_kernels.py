import ctypes
import os
from pathlib import Path
import re
import unittest


ROOT = Path(__file__).resolve().parent.parent


class NativeKernelCompilationTests(unittest.TestCase):
    def test_nvrtc_compiles_the_embedded_source_without_cuda_toolkit_headers(self):
        library = os.environ.get('DISTILDRBA_TEST_NVRTC')
        if not library and os.name == 'nt':
            library = str(ROOT / 'runtime/mpv-native/nvrtc64_120_0.dll')
        if not library or not Path(library).is_file():
            self.skipTest('Set DISTILDRBA_TEST_NVRTC to test with an NVRTC runtime library; no GPU is required')
        search = os.add_dll_directory(str(Path(library).resolve().parent)) if os.name == 'nt' else None
        self.addCleanup(lambda: search.close() if search else None)
        compiler = ctypes.CDLL(library)
        compiler.nvrtcCreateProgram.argtypes = [ctypes.POINTER(ctypes.c_void_p), ctypes.c_char_p,
                                               ctypes.c_char_p, ctypes.c_int, ctypes.c_void_p, ctypes.c_void_p]
        compiler.nvrtcCompileProgram.argtypes = [ctypes.c_void_p, ctypes.c_int, ctypes.POINTER(ctypes.c_char_p)]
        compiler.nvrtcGetProgramLogSize.argtypes = [ctypes.c_void_p, ctypes.POINTER(ctypes.c_size_t)]
        compiler.nvrtcGetProgramLog.argtypes = [ctypes.c_void_p, ctypes.c_void_p]
        compiler.nvrtcGetPTXSize.argtypes = [ctypes.c_void_p, ctypes.POINTER(ctypes.c_size_t)]
        compiler.nvrtcDestroyProgram.argtypes = [ctypes.POINTER(ctypes.c_void_p)]
        header = (ROOT / 'native/distildrba_cuda.h').read_text()
        declaration = re.search(r'struct distildrba_cuda_frame \{[^}]*\};', header).group()
        source = declaration.replace('uint64_t', 'unsigned long long') + '\n' + (ROOT / 'native/cuda/kernels.cu').read_text()
        program = ctypes.c_void_p()
        self.assertEqual(compiler.nvrtcCreateProgram(ctypes.byref(program), source.encode(),
                                                   b'distildrba.cu', 0, None, None), 0)
        self.addCleanup(compiler.nvrtcDestroyProgram, ctypes.byref(program))
        options = (ctypes.c_char_p * 2)(b'--std=c++14', b'--gpu-architecture=compute_86')
        status = compiler.nvrtcCompileProgram(program, 2, options)
        size = ctypes.c_size_t()
        self.assertEqual(compiler.nvrtcGetProgramLogSize(program, ctypes.byref(size)), 0)
        log = ctypes.create_string_buffer(size.value + 1)
        self.assertEqual(compiler.nvrtcGetProgramLog(program, log), 0)
        self.assertEqual(status, 0, log.value.decode(errors='replace'))
        self.assertEqual(compiler.nvrtcGetPTXSize(program, ctypes.byref(size)), 0)
        self.assertGreater(size.value, 0)


if __name__ == '__main__':
    unittest.main()
