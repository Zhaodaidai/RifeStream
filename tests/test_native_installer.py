import contextlib
import importlib.util
import io
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch


ROOT = Path(__file__).resolve().parent.parent
SPEC = importlib.util.spec_from_file_location('install_native_mpv', ROOT / 'tools/install_native_mpv.py')
INSTALLER = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(INSTALLER)


class NativeInstallerTests(unittest.TestCase):
    def sdk(self, root):
        for name in ('include/NvInfer.h', 'include/NvInferVersion.h', 'include/NvInferPlugin.h',
                     'lib/nvinfer_10.lib', 'lib/nvinfer_plugin_10.lib'):
            path = root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text('#define NV_TENSORRT_MAJOR 10\n' if path.name == 'NvInferVersion.h' else '')
        return root

    def cuda(self, root):
        for name in ('include/cuda.h', 'include/cuda_runtime_api.h', 'include/nvrtc.h',
                     'lib/x64/cuda.lib', 'lib/x64/cudart.lib', 'lib/x64/nvrtc.lib'):
            path = root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text('#define CUDA_VERSION 12080\n' if path.name == 'cuda.h' else '')
        return root

    def test_runtime_dlls_do_not_count_as_an_sdk(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / 'nvinfer_10.dll').touch()
            (root / 'trtexec.exe').touch()
            self.assertFalse(INSTALLER.valid_tensorrt(root))
            self.sdk(root)
            self.assertTrue(INSTALLER.valid_tensorrt(root))
            (root / 'lib/nvinfer_10.lib').unlink()
            self.assertFalse(INSTALLER.valid_tensorrt(root))

    def test_cuda_requires_headers_and_link_libraries_but_not_nvcc(self):
        with tempfile.TemporaryDirectory() as directory:
            root = self.cuda(Path(directory))
            self.assertTrue(INSTALLER.valid_cuda(root))
            (root / 'include/cuda.h').write_text('#define CUDA_VERSION 13000\n')
            self.assertFalse(INSTALLER.valid_cuda(root))
            (root / 'include/cuda.h').write_text('#define CUDA_VERSION 12060\n')
            self.assertFalse(INSTALLER.valid_cuda(root))

    def test_sdk_environment_and_explicit_bad_path(self):
        with tempfile.TemporaryDirectory() as directory:
            root = self.sdk(Path(directory))
            with patch.dict(INSTALLER.os.environ, {'RIFE_TENSORRT_SDK': str(root)}):
                self.assertEqual(INSTALLER.find_tensorrt(None), root)
                self.assertIsNone(INSTALLER.find_tensorrt(str(root / 'absent')))

    def test_version_order_is_numeric(self):
        self.assertGreater(INSTALLER.version_key(Path('TensorRT-10.13.0')), INSTALLER.version_key(Path('TensorRT-10.9.0')))

    def test_check_mode_never_starts_build_or_download(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            sdk = self.sdk(root / 'TensorRT')
            cuda = self.cuda(root / 'CUDA')
            msys = root / 'msys'
            (msys / 'usr/bin').mkdir(parents=True)
            (msys / 'usr/bin/bash.exe').touch()
            with patch.object(INSTALLER, 'ROOT', root), \
                 patch.object(INSTALLER, 'os', SimpleNamespace(name='nt', environ={})), \
                 patch.object(INSTALLER, 'find_visual_studio', return_value='VS2022'), \
                 patch.object(INSTALLER.shutil, 'which', return_value='cmake'), \
                 patch.object(INSTALLER.subprocess, 'Popen') as build, \
                 contextlib.redirect_stdout(io.StringIO()) as output:
                result = INSTALLER.main(['--check', '--sdk', str(sdk), '--cuda', str(cuda), '--msys', str(msys)])
            self.assertEqual(result, 0)
            build.assert_not_called()
            self.assertIn('尚未构建', output.getvalue())
            self.assertIn('不代表原生播放已通过 GPU 验收', output.getvalue())

    def test_missing_dependencies_stop_before_build(self):
        with patch.object(INSTALLER, 'find_tensorrt', return_value=None), \
             patch.object(INSTALLER, 'find_cuda', return_value=None), \
             patch.object(INSTALLER, 'find_visual_studio', return_value=None), \
             patch.object(INSTALLER, 'os', SimpleNamespace(name='nt', environ={})), \
             patch.object(INSTALLER.subprocess, 'Popen') as build, \
             contextlib.redirect_stdout(io.StringIO()) as output:
            self.assertEqual(INSTALLER.main(['--check']), 2)
        build.assert_not_called()
        self.assertIn('运行库', output.getvalue())
        self.assertIn('不会生成 distildrba_cuda.dll', output.getvalue())

    def test_build_command_keeps_paths_as_separate_arguments(self):
        command = INSTALLER.build_command(Path('D:/SDK with spaces/TRT'), Path('C:/CUDA 12.8'), Path('C:/msys64'))
        self.assertEqual(command[command.index('-TensorRT') + 1], str(Path('D:/SDK with spaces/TRT')))
        self.assertEqual(command[command.index('-Cuda') + 1], str(Path('C:/CUDA 12.8')))
        self.assertIn('-InstallDependencies', command)


if __name__ == '__main__':
    unittest.main()
