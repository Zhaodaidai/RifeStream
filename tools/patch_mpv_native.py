import argparse
from pathlib import Path
import shutil


ROOT = Path(__file__).resolve().parent.parent


def patch_tree(source: Path) -> None:
    version = (source / "MPV_VERSION").read_text().strip()
    if version != "0.40.0":
        raise ValueError(f"Native patch requires MPV 0.40.0, not {version!r}")
    changes = [
        ("meson.build", "    'video/filter/vf_format.c',", "    'video/filter/vf_distildrba_cuda.c',"),
        ("filters/user_filters.h", "extern const struct mp_user_filter_entry vf_format;", "extern const struct mp_user_filter_entry vf_distildrba_cuda;"),
        ("filters/user_filters.c", "    &vf_format,", "    &vf_distildrba_cuda,"),
    ]
    pending = []
    # FFmpeg 8+ removed the old FF_PROFILE aliases used by MPV 0.40.
    target = source / "demux" / "demux_mkv.c"
    if target.is_file():
        text = target.read_text()
        updated = text
        for profile in ("ARIB_PROFILE_A", "ARIB_PROFILE_C", "UNKNOWN"):
            updated = updated.replace("FF_PROFILE_" + profile, "AV_PROFILE_" + profile)
        if updated != text:
            pending.append((target, updated))
    for relative, anchor, addition in changes:
        target = source / relative
        text = target.read_text()
        if addition in text:
            continue
        if text.count(anchor) != 1:
            raise ValueError(f"Cannot safely patch {relative}: expected one anchor")
        pending.append((target, text.replace(anchor, anchor + "\n" + addition)))
    target = source / "filters" / "f_output_chain.c"
    text = target.read_text()
    anchor = "if (u == p->convert_wrapper) {"
    strict = 'if (u == p->convert_wrapper || strcmp(u->name, "distildrba-cuda") == 0) {'
    if strict not in text:
        if text.count(anchor) != 2:
            raise ValueError("Cannot safely patch native filter fail-closed policy")
        pending.append((target, text.replace(anchor, strict)))
    elif text.count(strict) != 2 or anchor in text:
        raise ValueError("Incomplete native filter fail-closed policy")
    target = source / "video" / "decode" / "vd_lavc.c"
    if target.is_file():
        text = target.read_text()
        anchor = "    if (hwdec->copying) {"
        marker = "// Mobile-only headless CUDA device; preserve hardware frames."
        addition = """    // Mobile-only headless CUDA device; preserve hardware frames.
    const char *mobile = getenv("DISTILDRBA_FRAME_SINK");
    if (mobile && strcmp(mobile, "nvenc_ts") == 0 &&
        hwdec->lavc_device == AV_HWDEVICE_TYPE_CUDA && !hwdec->copying) {
        AVBufferRef *device = NULL;
        av_hwdevice_ctx_create(&device, AV_HWDEVICE_TYPE_CUDA, getenv("RIFE_GPU"), NULL, 0);
        return device;
    }

"""
        if marker not in text:
            if text.count(anchor) != 1:
                raise ValueError("Cannot safely patch headless CUDA device")
            pending.append((target, text.replace(anchor, addition + anchor)))
    for target, text in pending:
        target.write_text(text)
    shutil.copyfile(ROOT / "native" / "mpv" / "vf_distildrba_cuda.c", source / "video" / "filter" / "vf_distildrba_cuda.c")
    shutil.copyfile(ROOT / "native" / "distildrba_cuda.h", source / "video" / "filter" / "distildrba_cuda.h")
    shutil.copyfile(ROOT / "native" / "timing.h", source / "video" / "filter" / "timing.h")
    shutil.copyfile(ROOT / "native" / "frame_dispatch.h", source / "video" / "filter" / "frame_dispatch.h")
    shutil.copyfile(ROOT / "native" / "output_audit.h", source / "video" / "filter" / "output_audit.h")
    shutil.copyfile(ROOT / "native" / "mobile_encode.h", source / "video" / "filter" / "mobile_encode.h")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("source", type=Path)
    patch_tree(parser.parse_args().source)
