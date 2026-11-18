from rife.paths import FFPROBE, PROTOCOL_CLI, PYTHON, RUNTIME, capture
from rife.native_mpv import validate_player
from rife.stream import resolve_mpv


def main():
    results = []
    for name, path in {"FFprobe": FFPROBE, "MPV protocol receiver": PROTOCOL_CLI,
        "DistilDRBA weights": RUNTIME / "Lib/site-packages/vsdrba_distilled/models/v2_lite.pkl"}.items():
        ok = path.is_file()
        results.append(ok)
        print(f"[{'OK' if ok else 'FAIL'}] {name}: {path}")
    try:
        player = resolve_mpv()
        library = validate_player(player)
        print(f"[OK] Native MPV: {player} ({library})")
        results.append(True)
    except RuntimeError as exc:
        print(f"[FAIL] Native MPV: {exc}")
        results.append(False)
    dependencies = capture([str(PYTHON), "-c", "import torch, onnx; from rife.native_mpv import gpu_identity; print('CPU model exporter:', torch.__version__); print('Native TensorRT GPU:', gpu_identity(0))"])
    results.append(dependencies.returncode == 0)
    print(dependencies.stdout.strip() or dependencies.stderr.strip())
    return 0 if all(results) else 1


if __name__ == "__main__":
    raise SystemExit(main())
