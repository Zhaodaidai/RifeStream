"""Control plane for MPV's native CUDA filter; never transports video frames."""
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import uuid
import importlib
import importlib.util
import types

from rife.paths import ENGINE_DIR, PROCESS_FLAGS, ROOT, VAR
from rife.sessions import atomic_json, read_json
from rife.timing import CURRENT, stage, timed


NATIVE_DIR = ROOT / "runtime" / "mpv-native"
TRT_DIR = NATIVE_DIR


@timed("file_hash")
def digest(path: Path) -> str:
    checksum = hashlib.sha256()
    with path.open("rb") as source:
        for block in iter(lambda: source.read(1024 * 1024), b""):
            checksum.update(block)
    return checksum.hexdigest()


def playback_dimensions(width, height, enabled=False):
    if not enabled or (width <= 1920 and height <= 1080):
        return width, height
    scale = min(1920 / width, 1080 / height)
    return max(2, int(width * scale / 2) * 2), max(2, int(height * scale / 2) * 2)


def native_dimensions(width: int, height: int) -> tuple[int, int]:
    if width <= 0 or height <= 0 or width % 2 or height % 2:
        raise ValueError("Native MPV requires positive, even source dimensions")
    return ((width + 63) // 64 * 64, (height + 63) // 64 * 64)


@timed("validate_mpv")
def validate_player(executable: str) -> Path:
    from rife.native_runtime import playback_runtime
    library = Path(os.environ.get("DISTILDRBA_NATIVE_DLL", str(playback_runtime() / "distildrba_cuda.dll")))
    if not library.is_file():
        raise RuntimeError("Native CUDA backend missing (distildrba_cuda.dll)：Windows 原生播放器尚未构建，不是模型安装失败。请运行 tools\\install_native_mpv.bat；只检查依赖：tools\\install_native_mpv.bat --check。")
    # Share successful probes across the controller and playback workers.
    signature = None
    cache = VAR / "mpv-capability.json"
    try:
        player = Path(shutil.which(executable) or executable).resolve(strict=True)
        signature = [[str(path.resolve()), path.stat().st_size, path.stat().st_mtime_ns,
                      path.stat().st_ctime_ns] for path in (player, library)]
        if os.environ.get("RIFE_MPV_CAPABILITY_CACHE") != "0" and (read_json(cache) or {}).get("signature") == signature:
            return library.resolve()
    except OSError:
        pass
    try:
        result = subprocess.run([executable, "--no-config", "--vf=help"], capture_output=True,
                                timeout=20, creationflags=PROCESS_FLAGS)
    except (OSError, subprocess.SubprocessError) as exc:
        raise RuntimeError(f"Cannot inspect native MPV: {exc}") from exc
    output = (result.stdout + result.stderr).decode("utf-8", errors="replace")
    if result.returncode or not re.search(r"\bdistildrba-cuda\b", output):
        raise RuntimeError("This MPV lacks the distildrba-cuda filter; build tools/build_native_mpv.ps1 or select the patched MPV with --mpv-path / RIFE_MPV. No pipe fallback.")
    if signature is not None:
        try:
            atomic_json(cache, {"signature": signature})
        except OSError:
            pass
    return library.resolve()


@timed("gpu_identity")
def gpu_identity(gpu: int) -> str:
    executable = shutil.which("nvidia-smi")
    if not executable:
        fallback = Path(os.environ.get("WINDIR", "C:/Windows")) / "System32" / "nvidia-smi.exe"
        if fallback.is_file():
            executable = str(fallback)
    if not executable:
        raise RuntimeError("nvidia-smi not found; cannot safely identify the TensorRT engine GPU")
    result = subprocess.run([executable, f"--id={gpu}", "--query-gpu=uuid,driver_version",
                             "--format=csv,noheader"], check=True, capture_output=True,
                            timeout=20, creationflags=PROCESS_FLAGS)
    identity = result.stdout.decode("utf-8").strip()
    if not identity:
        raise RuntimeError("NVIDIA GPU identity is empty")
    return identity


@timed("onnx_export")
def export_distildrba(path: Path, width: int, height: int, gpu: int) -> None:
    subprocess.run([sys.executable, str(ROOT / "tools" / "prepare_native_engine.py"),
                    "--export-distildrba", str(path), "--width", str(width),
                    "--height", str(height), "--gpu", str(gpu)],
                   check=True, creationflags=PROCESS_FLAGS)


def export_distildrba_in_worker(path: Path, width: int, height: int, gpu: int) -> None:
    try:
        import onnx
        import torch
        # Load only the upstream model modules, without importing the package's
        # VapourSynth playback wrapper (unused by the native player).
        specification = importlib.util.find_spec('vsdrba_distilled')
        if specification is None or specification.origin is None:
            raise ImportError('vsdrba_distilled model sources not installed')
        package = types.ModuleType('_distildrba_export_model')
        package.__path__ = [str(Path(specification.origin).parent)]
        sys.modules[package.__name__] = package
        IFNet = importlib.import_module(package.__name__ + '.distilDRBA_v2_lite').IFNet
    except ImportError as exc:
        raise RuntimeError("Native DistilDRBA export requires torch, vsdrba_distilled and onnx; run tools/install_distildrba.bat, then runtime/python.exe -m pip install onnx") from exc
    from rife.interpolation import ensure_distildrba_model
    # The model calls the explicit 2D ATen variant; PyTorch's legacy
    # exporter only registers the generic grid_sampler spelling.
    from torch.onnx._internal.torchscript_exporter.symbolic_opset16 import grid_sampler
    torch.onnx.register_custom_op_symbolic("aten::grid_sampler_2d", grid_sampler, 16)
    # PyTorch is an export tool only. CPU export avoids shipping a second full
    # CUDA/cuDNN runtime; actual inference remains native TensorRT on the GPU.
    device = torch.device('cpu')
    torch.set_num_threads(min(8, os.cpu_count() or 1))
    model = IFNet(1)
    model.load_state_dict(torch.load(ensure_distildrba_model(), map_location="cpu", weights_only=True), strict=True)
    model.eval().to(device=device, dtype=torch.float32)
    frames = tuple(torch.zeros((1, 3, height, width), device=device) for _ in range(3))
    timestep = torch.full((1, 1, 1, 1), 0.75, device=device)
    temporary = path.with_name(path.name + f".{uuid.uuid4().hex}.tmp")
    try:
        with torch.inference_mode():
            torch.onnx.export(model, (*frames, timestep), str(temporary),
                              input_names=["prev", "center", "next", "timestep"],
                              output_names=["output"], opset_version=17,
                              dynamo=False, external_data=False)
        exported = onnx.load(str(temporary))
        onnx.checker.check_model(exported)
        if [value.name for value in exported.graph.input] != ["prev", "center", "next", "timestep"]:
            raise RuntimeError("DistilDRBA ONNX export lost its dynamic timestep input")
        os.replace(temporary, path)
    finally:
        temporary.unlink(missing_ok=True)
        del model, frames, timestep
        torch.cuda.empty_cache()


def trtexec_command(executable: Path, model: str, onnx: Path, engine: Path,
                    width: int, height: int, gpu: int, workspace: int) -> list[str]:
    if model != 'distildrba-v2-lite':
        raise ValueError('Only DistilDRBA v2_lite is supported')
    command = [str(executable), f"--onnx={onnx}", f"--saveEngine={engine}",
               f"--device={gpu}", "--fp16", "--noTF32", "--skipInference"]
    if workspace > 0:
        command.append(f"--memPoolSize=workspace:{workspace}")
    return command


@timed("onnx_prepare")
def prepare_distildrba_onnx(cache: Path, width: int, height: int, gpu: int) -> Path:
    from rife.interpolation import ensure_distildrba_model
    weights = ensure_distildrba_model()
    export_key = hashlib.sha256(f"v1:{digest(weights)}:{width}:{height}".encode()).hexdigest()[:24]
    onnx = cache / f"distildrba-{export_key}.onnx"
    if not onnx.is_file():
        print("Exporting DistilDRBA ONNX (one-time preparation)...", flush=True)
        export_distildrba(onnx, width, height, gpu)
    return onnx


@timed("engine_prepare")
def prepare_engine(model: str, width: int, height: int, gpu: int = 0,
                   workspace: int = 0) -> Path:
    if model != "distildrba-v2-lite":
        raise ValueError("Only DistilDRBA v2_lite is supported")
    width, height = native_dimensions(width, height)
    executable = Path(os.environ.get("RIFE_TRTEXEC", str(TRT_DIR / "trtexec.exe")))
    if not executable.is_file():
        raise RuntimeError(f"TensorRT trtexec not found: {executable}")
    identity = gpu_identity(gpu)
    cache = ENGINE_DIR / "native"
    cache.mkdir(parents=True, exist_ok=True)
    onnx = prepare_distildrba_onnx(cache, width, height, gpu)
    configuration = dict(abi=2, model=model, width=width, height=height, gpu=identity,
                         onnx=digest(onnx), trtexec=digest(executable), precision="fp16-fp32-io", workspace=workspace)
    key = hashlib.sha256(json.dumps(configuration, sort_keys=True).encode()).hexdigest()[:32]
    engine = cache / f"{model}-{key}.engine"
    manifest = engine.with_suffix(".json")
    metadata = read_json(manifest)
    cached = bool(engine.is_file() and metadata and metadata.get("configuration") == configuration and metadata.get("sha256") == digest(engine))
    trace = CURRENT.get()
    if trace:
        trace.emit("engine_cache", hit=cached, width=width, height=height)
    if cached:
        return engine
    temporary = engine.with_name(engine.name + f".{uuid.uuid4().hex}.tmp")
    try:
        print(f"Building TensorRT {model} {width}x{height}; first run can take several minutes...", flush=True)
        with stage("tensorrt_build"):
            subprocess.run(trtexec_command(executable, model, onnx, temporary, width, height, gpu, workspace),
                           check=True, creationflags=PROCESS_FLAGS)
        if not temporary.is_file() or not temporary.stat().st_size:
            raise RuntimeError("TensorRT did not produce an engine")
        os.replace(temporary, engine)
        atomic_json(manifest, dict(configuration=configuration, sha256=digest(engine)))
    finally:
        temporary.unlink(missing_ok=True)
    return engine


def prepare_playback(source, args, executable: str) -> dict[str, str]:
    if getattr(args, "source_fps", 0):
        raise ValueError("Native MPV preserves original timestamps; --source-fps is unsupported")
    if getattr(args, "perf_report", None):
        raise ValueError("Use MPV logs / NVIDIA Nsight for native performance")
    if args.factor is None:
        from rife.stream import automatic_factor
        args.factor = automatic_factor(source.rate)
    if args.model != "distildrba-v2-lite" or (type(args.factor) is not int or args.factor < 2):
        raise ValueError("Only DistilDRBA v2_lite with an integer multiplier >= 2 is supported")
    library = validate_player(executable)
    output_width, output_height = playback_dimensions(source.info.width, source.info.height, getattr(args, "scale_1080p", False))
    engine = prepare_engine(args.model, output_width, output_height, args.gpu, args.workspace_mib)
    width, height = native_dimensions(output_width, output_height)
    environment = os.environ.copy()
    environment.pop('RIFE_MODEL', None)
    environment.update(DISTILDRBA_NATIVE_DLL=str(library), DISTILDRBA_NATIVE_ENGINE=str(engine),
                       DISTILDRBA_NATIVE_WIDTH=str(width), DISTILDRBA_NATIVE_HEIGHT=str(height),
                       DISTILDRBA_OUTPUT_WIDTH=str(output_width), DISTILDRBA_OUTPUT_HEIGHT=str(output_height),
                       RIFE_FACTOR=str(args.factor),
                       RIFE_SCENE_MODE=str(args.scene_mode), RIFE_GPU=str(args.gpu))
    if environment.get("DISTILDRBA_FRAME_SINK") == "nvenc_mkv":
        environment["DISTILDRBA_MOBILE_TARGET_FPS"] = str(getattr(args, "mobile_target_fps", 70))
    environment["PATH"] = os.pathsep.join([str(library.parent), str(TRT_DIR), environment.get("PATH", "")])
    return environment
