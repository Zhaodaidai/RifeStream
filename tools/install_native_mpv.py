import argparse
import locale
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys


ROOT = Path(__file__).resolve().parent.parent


def version_key(path: Path) -> tuple[int, ...]:
    return tuple(int(value) for value in re.findall(r"\d+", path.name))


def valid_tensorrt(path: Path) -> bool:
    header = path / "include" / "NvInferVersion.h"
    try:
        version = header.read_text(encoding="utf-8")
    except OSError:
        return False
    required = ('include/NvInfer.h', 'include/NvInferPlugin.h',
                'lib/nvinfer_10.lib', 'lib/nvinfer_plugin_10.lib')
    return bool(re.search(r"#define\s+NV_TENSORRT_MAJOR\s+10\b", version) and
                all((path / relative).is_file() for relative in required))


def valid_cuda(path: Path) -> bool:
    try:
        header = (path / "include" / "cuda.h").read_text(encoding="utf-8")
    except OSError:
        return False
    version = re.search(r"#define\s+CUDA_VERSION\s+(\d+)", header)
    required = ('include/cuda_runtime_api.h', 'include/nvrtc.h',
                'lib/x64/cuda.lib', 'lib/x64/cudart.lib', 'lib/x64/nvrtc.lib')
    return bool(version and 12080 <= int(version.group(1)) < 13000 and
                all((path / relative).is_file() for relative in required))


def find_tensorrt(explicit: str | None) -> Path | None:
    if explicit:
        candidate = Path(explicit).expanduser()
        return candidate if valid_tensorrt(candidate) else None
    for variable in ("RIFE_TENSORRT_SDK", "TENSORRT_ROOT"):
        configured = os.environ.get(variable)
        if configured and valid_tensorrt(Path(configured)):
            return Path(configured)
    bases = [ROOT / "runtime", ROOT / "runtime" / "sdk", Path("C:/SDK"), Path("C:/")]
    if os.environ.get("LOCALAPPDATA"):
        bases.append(Path(os.environ["LOCALAPPDATA"]) / "rife" / "sdk")
    for base in bases:
        for candidate in sorted(base.glob("TensorRT*"), key=version_key, reverse=True):
            if valid_tensorrt(candidate):
                return candidate
    return None


def find_cuda(explicit: str | None) -> Path | None:
    if explicit:
        candidate = Path(explicit).expanduser()
        return candidate if valid_cuda(candidate) else None
    configured = os.environ.get("CUDA_PATH")
    if configured and valid_cuda(Path(configured)):
        return Path(configured)
    for candidate in sorted((ROOT / "runtime" / "sdk").glob("cuda-*"), key=version_key, reverse=True):
        if valid_cuda(candidate):
            return candidate
    base = Path(os.environ.get("ProgramFiles", "C:/Program Files")) / "NVIDIA GPU Computing Toolkit" / "CUDA"
    for candidate in sorted(base.glob("v12.*"), key=version_key, reverse=True):
        if valid_cuda(candidate):
            return candidate
    return None


def find_visual_studio() -> str | None:
    installer = Path(os.environ.get("ProgramFiles(x86)", "C:/Program Files (x86)")) / "Microsoft Visual Studio" / "Installer" / "vswhere.exe"
    if not installer.is_file():
        return None
    try:
        result = subprocess.run([str(installer), "-latest", "-products", "*", "-version", "[17.0,18.0)",
                                 "-requires", "Microsoft.VisualStudio.Component.VC.Tools.x86.x64",
                                 "-property", "installationPath"], check=True, capture_output=True,
                                text=True, encoding="utf-8", errors="replace", timeout=20)
    except (OSError, subprocess.SubprocessError):
        return None
    return result.stdout.strip() or None


def build_command(sdk: Path, cuda: Path, msys: Path) -> list[str]:
    return ["powershell.exe", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File",
            str(ROOT / "tools" / "build_native_mpv.ps1"), "-TensorRT", str(sdk),
            "-Cuda", str(cuda), "-MsysRoot", str(msys),
            "-InstallDependencies"]


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description="检查依赖并构建本项目的 Windows 原生 MPV；不会退回媒体管线")
    parser.add_argument("--check", action="store_true", help="只检查，不下载、不构建")
    parser.add_argument("--sdk", help="TensorRT 10 Windows SDK 开发头文件及链接库目录，需匹配现有运行库")
    parser.add_argument("--cuda", help="CUDA 12.8/12.9 开发头文件及链接库目录，不要求 nvcc")
    parser.add_argument("--msys", type=Path, default=Path("C:/msys64"))
    args = parser.parse_args(argv)
    if os.name != "nt":
        print("此安装入口必须在播放视频的 Windows 电脑运行；当前环境不能生成 Windows 原生播放器。")
        return 2
    sdk = find_tensorrt(args.sdk)
    cuda = find_cuda(args.cuda)
    requirements = [
        ("TensorRT 10 开发头文件及链接库", str(sdk) if sdk else None),
        ("CUDA 12.8/12.9 开发头文件及链接库（不要求 nvcc）", str(cuda) if cuda else None),
        ("VS 2022 C++ x64 编译工具", find_visual_studio()),
        ("Windows CMake", shutil.which("cmake") or
         (str(ROOT / "runtime/Scripts/cmake.exe") if (ROOT / "runtime/Scripts/cmake.exe").is_file() else None)),
        ("MSYS2", str(args.msys) if (args.msys / "usr/bin/bash.exe").is_file() else None),
    ]
    artifacts = ROOT / "runtime" / "mpv-native"
    print(f"原生 DLL：{'存在' if (artifacts / 'distildrba_cuda.dll').is_file() else '尚未构建'}")
    print(f"原生 MPV：{'存在' if (artifacts / 'mpv.exe').is_file() else '尚未构建'}")
    missing = []
    for name, location in requirements:
        print(f"[{'OK' if location else '缺少'}] {name}" + (f"：{location}" if location else ""))
        if not location:
            missing.append(name)
    if not sdk:
        print("现有 runtime/mpv-native 是运行库，不能代替含 include/NvInfer.h、lib/nvinfer_10.lib 的完整 SDK。")
        print('解压 SDK 后指定：tools\\install_native_mpv.bat --sdk "D:\\SDK\\TensorRT-10.x.x.x"')
    print('CUDA/TensorRT/NVRTC 运行库优先复用 runtime/mpv-native；CUDA 核用 NVRTC 运行时编译，不要求 nvcc，也不走云端。')
    if missing:
        print("尚不能构建。请先补齐以上开发依赖；重新安装模型或 pip 包不会生成 distildrba_cuda.dll。")
        return 2
    if args.check:
        print("构建依赖齐全。去掉 --check 后执行构建；此检查不代表原生播放已通过 GPU 验收。")
        return 0
    print("开始构建，首次会下载 MSYS2 编译依赖。请关闭正在运行的原生 MPV。", flush=True)
    os.environ["PATH"] = str(ROOT / "runtime/Scripts") + os.pathsep + os.environ.get("PATH", "")
    log = ROOT / "var" / "native-build.log"
    log.parent.mkdir(parents=True, exist_ok=True)
    try:
        with log.open("w", encoding="utf-8") as output:
            process = subprocess.Popen(build_command(sdk, cuda, args.msys),
                                       stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                       text=True, encoding=locale.getpreferredencoding(False), errors="replace")
            for line in process.stdout:
                print(line, end="", flush=True)
                output.write(line)
                output.flush()
            result = process.wait()
    except OSError as exc:
        print(f"无法启动构建：{exc}")
        return 1
    if result:
        print(f"构建失败，日志：{log}；尚不能使用原生 MPV。")
        return 1
    if not (artifacts / "distildrba_cuda.dll").is_file() or not (artifacts / "mpv.exe").is_file():
        print(f"构建没有生成完整产物，请检查：{log}")
        return 1
    print("构建完成。使用本地 MPV；DistilDRBA 可选 2/3/4/5 倍。")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
