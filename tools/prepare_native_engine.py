import argparse
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from rife.native_mpv import prepare_engine, export_distildrba_in_worker


def main():
    parser = argparse.ArgumentParser(description="Prepare a native MPV TensorRT engine on the playback GPU")
    parser.add_argument("--model", choices=("distildrba-v2-lite",), default="distildrba-v2-lite")
    parser.add_argument("--export-distildrba", type=Path, help=argparse.SUPPRESS)
    parser.add_argument("--width", type=int, required=True)
    parser.add_argument("--height", type=int, required=True)
    parser.add_argument("--gpu", type=int, default=0)
    parser.add_argument("--workspace-mib", type=int, default=0)
    args = parser.parse_args()
    if args.export_distildrba:
        export_distildrba_in_worker(args.export_distildrba, args.width, args.height, args.gpu)
        return
    engine = prepare_engine(args.model, args.width, args.height, args.gpu, args.workspace_mib)
    print(f"Engine: {engine}")


if __name__ == "__main__":
    main()
