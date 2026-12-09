# AkDanmaku source
https://github.com/KwaiAppTeam/AkDanmaku
Commit: 48c0af485b093593e944581ef57da730ff2d7258
License: MIT (LICENSE retained in this module).
Rife changes: AGP 9 library build; stop VSync callbacks while paused; wake blocked worker on pause/release; cancel callbacks on their owning Looper; keep frozen frame visible; honor configured rolling duration.
Only pure Java libGDX math/collection and Ashley APIs are used; no libGDX Android backend or native .so is included.
Disable per-frame debug tracing by default; enable explicitly through inDebugMode when profiling.
