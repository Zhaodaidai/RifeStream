# PC danmaku layout contract

## Responsibilities

- `apps/desktop/src/danmaku/layout.rs` owns the 1280×720 reference frame,
  area presets, font normalization, line spacing, complete lane count and lane positions.
  Scheduling and native placement consume this same model. Area is top-anchored.
- `apps/desktop/src/danmaku.rs` filters comments and assigns time/collision-free lanes.
  Native JSON and ASS are outputs of that single scheduling pass, not separate layouts.
- `apps/desktop/src/pc_danmaku/geometry.rs` maps reference coordinates to the actual
  video rectangle (including letterbox/DPI conversion). Only full video height defines
  font scale. It accepts a row only when its logical cell and measured outlined ink
  both fit. It never moves or shrinks a row to make it fit.
- `apps/desktop/src/pc_danmaku/gpu.rs` shapes/caches vector glyph commands, measures
  their bounds and prepares accepted labels. Frame drawing only samples motion and
  submits prepared commands. The clip is a safety boundary, not the lane allocator.

## Cache lifetime

- Scene replacement invalidates scene-indexed glyph commands and prepared labels.
- Physical font-size changes invalidate glyph commands and prepared labels.
- Area, video origin or video-size changes rebuild screen geometry and prepared labels;
  glyph commands are reusable if the physical font size did not change.
- Active-set changes rebuild prepared labels; time-only changes reuse them.
- Geometry owns its input key, so correctness does not rely solely on a caller's dirty flag.

## Invariants and verification

1. 10%, 25%, 50%, 75%, 100% extend from video top downward.
2. Area never participates in the font scaling calculation.
3. No partially visible vertical row; outlines/antialias coverage count as ink.
4. Horizontal entrance/exit clipping remains intentional for rolling comments.
5. No fallback rendering path, bitmap scaling or per-frame text shaping.

Run targeted Rust danmaku tests plus `tools/test_native_danmaku_area.ps1` (five-preset
GPU captures including deliberately invalid rows), `tools/test_native_danmaku_startup.ps1`
(slow startup/cancellation) and `tools/test_native_danmaku.ps1 -Rife` (playback/pacing).
