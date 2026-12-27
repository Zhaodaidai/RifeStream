# Android native danmaku smoothness

## Scope

The APP keeps the existing AkDanmaku + Android Canvas rendering path. No desktop DLLs, ASS fallback, video readback, or new music/media sources are involved. MPV/libmpv video, audio and RIFE transport remain unchanged.

The verified APP optimization is integrated into `main` in `C:/RifeStream`. It preserves the existing APP adapter fixes: constant textSize instead of a lane offset, and matching test assertions. Normal APK output is `C:/RifeStream/dist/android`.

## Changes

- Presentation samples a synchronized monotonic nanosecond clock once per Canvas draw, keeping fractional milliseconds. Rolling positions follow that clock even when background layout misses a display tick.
- Small MPV/source clock errors are consumed at a bounded 2% rate. Large discontinuities (>250 ms), initial sync and pause transitions still seek; ordinary sync does not invalidate layout, retainers or glyph caches.
- Speed changes settle elapsed source time at the previous speed first. Pause/resume preserves fractional source time and excludes time spent paused.
- Rendering continues with display-vsync invalidation, not video frame rate. Pause/release stops the self-scheduled redraw. Snapshot reuse/recycling is protected through Canvas consumption.
- Layout and render selection use one traversal rather than intermediate filter lists. Rolling velocity is cached until viewport, measured width or duration changes. The draw loop only samples time and evaluates the trajectory.
- Existing ARGB glyph caches remain in use: this is not the desktop DirectWrite vector renderer. Subpixel text rendering is enabled with normal (non-bold) font weight, paint access is serialized between cache/UI threads, and text-height metrics include the typeface.
- Text stays fully opaque; the render loop no longer multiplies global/per-object alpha. Transparent background and antialiased edge coverage are still required.
- Current `scrollTime` and published server timing match the desktop protocol; legacy speed fallback remains supported.

## Verification

Host JVM tests cover 60/90/120/144/165/240 Hz trajectories with a worker updating only once per four display ticks, bursty source timestamps, bounded correction, convergence, pause/resume, speed changes, manual step and velocity-cache invalidation. APP tests cover protocol data, fixed textSize, settings, opacity, timing and seek decisions.

Build with `tools/build_android.ps1`; the script runs both engine and APP unit tests, assembles standardDebug APKs, copies ARM64/universal APKs into the normal `dist/android` output directory, and writes SHA256SUMS.txt. Debug APK identity remains `app.rife.player.debug`.

No ADB device was attached during this task. These checks prove deterministic timer/motion behavior and build/signature validity, not measured phone CPU savings, display delivery cadence, sharpness or absence of optical judder. Test the installed APK at native refresh rate with interpolated playback, dense comments, pause/resume, seek, speed change, rotation and background/foreground transitions. Do not claim absolute smoothness or quantified CPU savings without device measurements.