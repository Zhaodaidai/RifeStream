# Playlist startup measurement, 2026-11-27

## Native loading investigation and local runtime optimization

External CPU call instrumentation captured the existing backend without
rebuilding it. Shared-path process attachment failed; using an identical local
MPV executable with the original shared backend succeeded. Two diagnostic runs
measured backend create at 658/628 ms, NVRTC compile at 326/313 ms. The second
also measured native DLL dependency loading at 727 ms. These instrumented
measurements include observer overhead, are not GPU kernel timings, and must
not be added to the uninstrumented benchmark totals. Raw diagnostic data:
`var/native-call-profile-shared.json`. Optional tool:
`tools/profile_native_startup.py` (requires frida and psutil).

Prepared a local mirror of 134 playback binaries (approximately 1.5 GB),
excluding the approximately 2 GB TensorRT builder resource. Every copied file
was compared by SHA256 before activation. Playback checks original and local
size/mtime signatures; original updates or missing/changed local metadata cause
fallback to the original runtime. This is a version check, not a security
boundary or per-launch content integrity check. Models, engines, configuration
and build tools stay in the original project. Explicit player/DLL overrides
continue to take precedence. `RIFE_NATIVE_RUNTIME_DISABLE=1` disables selection.

Alternating uninstrumented runtime comparison: episode 195, start=0, five runs
per location, capability cache enabled, engine warm, two seconds settling plus
three seconds between status samples. All ten runs reached first_frame.
Each location switch replaces the single capability-cache entry, so the pair
comparison includes a cold capability probe for each location.

| Pair | Shared runtime ms | Local runtime ms |
| --- | ---: | ---: |
| 1 | 5922 | 4015 |
| 2 | 5485 | 4172 |
| 3 | 5657 | 3906 |
| 4 | 5562 | 3875 |
| 5 | 5344 | 3890 |
| Median | 5562 | 3906 |

Median reduction: 1656 ms (29.8%). Small, non-randomized sample; no universal
speed guarantee. Raw records: `var/startup-benchmark-runtime-comparison.json`.
File-loaded to video-reconfig median decreased from 2356.725 ms (shared) to
913.993 ms (local), a reduction of approximately 61.2% in that interval.
Last local trace `d496ead815a14f1982871c84e7ef2d11`: MPV interval 1782 ms,
including file-loaded to reconfig 1061 ms, compared with approximately two
seconds in earlier shared-runtime runs. No inference algorithm change was made.

Every final status sample reported NVDEC, estimated filter FPS 125 and zero
decoder drops. Local endpoint output drop counters were 7,3,3,1,1; shared were
0,1,1,1,3. These counters include earlier startup; short samples do not prove
sustained smoothness or a drop-rate regression. No sample ended paused. Sample
endpoint absolute A/V differences were at most 0.000102 seconds.

Regression: 72 tests, 67 passed, 5 skipped, including local-mirror fallback,
source-version invalidation, local-file change and original player preference.
The local cache has been activated. Existing WebUI controller imports must be
restarted to use the updated selector; newly launched workers use current code.
All diagnostic/benchmark players were stopped. Native NVRTC compilation remains
a measured approximately 0.3-second candidate for future compiled-kernel caching,
but that change requires a backend rebuild and was not deployed here.

## Follow-up: controlled starting position

Executed `runtime/python.exe tools/benchmark_startup.py`: current episode 195,
explicit start=0, same settings, alternating capability-cache disabled/enabled,
five runs per mode. Every run reached first_frame; engine cache remained warm.
Raw records: `var/startup-benchmark.json`. Individual trace IDs are in that file.

| Pair | Cache disabled ms | Cache enabled ms |
| --- | ---: | ---: |
| 1 | 7078 | 6125 |
| 2 | 6281 | 6454 |
| 3 | 6484 | 5515 |
| 4 | 6343 | 5265 |
| 5 | 6407 | 5328 |
| Median | 6407 | 5515 |

Observed median reduction: 892 ms (13.9%). One pair regressed; this small,
alternating, non-randomized sample does not establish a guaranteed saving.
Media URLs were freshly resolved on every run. The disabled mode skips cache
reads in both controller and worker and therefore reproduces both probes.

Each run sampled status approximately 2 seconds after first frame and again
10 seconds later. All reported NVDEC and zero decoder drops. Playing samples
reported estimated filter output 125 FPS (not physical display refresh rate).
Output drop increases by pair, disabled/enabled: 28/0, 1/1, 2/0, 0/0, 0/4.
Pair 1 enabled ended paused and is excluded from steady-play conclusions.
Other sample endpoint absolute A/V differences were at most 0.000120 seconds;
these are endpoint readings, not maximum errors over the full intervals.
The first disabled run's 28 output drops and last enabled run's 4 output drops
remain observations requiring longer continuous sampling before diagnosis.

Last enabled trace: `95164cf8e3804b85a2097db9fa0f0c4e`.
Its 5328 ms total included MPV 3406 ms: media loading 746 ms,
file-loaded to video-reconfig 2221 ms, reconfig to restart 74 ms,
script to start-file 35 ms, other launch/observation 330 ms.
This shows the earlier approximately one-second final interval is variable,
while the roughly two-second pre-reconfig interval remains prominent.

Native DLL rebuilding is currently blocked by missing TensorRT/CUDA development
headers/import libraries, VS C++ build tools, CMake and MSYS2, as confirmed by
`tools/install_native_mpv.py --check`. Runtime DLLs do not supply these build
dependencies. The installed DLL was not replaced and native phase timings
remain unavailable. No speculative GPU/backend changes were deployed.

Added opt-in Lua performance status fields, a repeatable A/B tool and a cache
bypass switch. Regression suites: 59 tests, 54 passed, 5 skipped. All test
players were stopped at benchmark completion. The existing WebUI on port 10001
was left running; its controller must restart to load Python source changes.

## Conditions

Windows, RTX 3080 Ti, playlist episode 195 (Bilibili), existing settings:
DistilDRBA v2_lite, scale to 1080p enabled, intro skipping disabled.
All runs used the real WebUI play endpoint, resolver, probe, native MPV,
NVDEC and existing TensorRT engine cache. MPV video and danmaku were visually
confirmed. No media download or engine build was substituted for playback.

The endpoint is observed playback-restart (first frame ready), not physical
display presentation. The Python observer adds up to approximately 50 ms.
The play endpoint resumes saved position; runs did not fix the seek position.
This and network variation limit comparison. This is a small exploratory sample,
not a statistically controlled benchmark.

| Run | Trace in var/startup-timing | Total ms | Capability check ms | MPV to frame ms |
| --- | --- | ---: | ---: | ---: |
| Original | a7574545b39c4618b52c61e2ed152de0 | 6812 | 735 | 4046 |
| New cache creation | 54b368984a8240b1ad59e878575c5b77 | 6735 | 405 | 4047 |
| Cache hit 1 | 575518e34ea347df876744e86a7e78d5 | 6141 | 32 | 4391 |
| Cache hit 2 | a977b9033c56491d859ab70b2073bf23 | 6438 | 31 | 4469 |

## Implemented optimization

Controller and worker both launched MPV to inspect its filters. Successful
capability results now share an atomic local cache keyed by resolved executable
and backend DLL paths, sizes, modification times and creation times. Binary
changes invalidate the cache. Failures are never cached; unavailable cache
storage falls back to the normal probe. Engine content hashes remain checked.

Capability overhead fell by approximately 703 ms. Observed end-to-end savings
were 374-671 ms (5.5-9.9%); resolver/network, process and MPV variation prevent
attributing the entire difference to this change.

## Remaining bottlenecks

The last run spent 4469 ms inside MPV (69% of startup): script to start-file
35 ms, media open/track loading 752 ms, file-loaded to video-reconfig 1994 ms,
video-reconfig to playback-restart 1297 ms, other launch/observation 391 ms.
These intervals overlap decode/filter/render preparation and are not isolated
GPU timings. The installed DLL lacks native detailed timing; claiming a precise
NVRTC vs TensorRT vs first-inference split would be unsupported.

Resolver took 391 ms, DASH manifest preparation 187 ms, ffprobe 235 ms,
worker boot 359 ms, and four integrity hashes 219 ms on the last run.
The project is hosted on an SMB share, which may contribute to launch and
file access latency, but no local-copy comparison was performed.

Next investigation: deploy the existing native timing-enabled DLL build and
measure CUDA setup, NVRTC compilation, engine deserialization and execution
context creation independently before changing buffering or inference behavior.
No claim is made about sustained FPS, dropped frames or GPU kernel efficiency.

## Verification

Native MPV and startup timing suites: 30 tests, 5 skipped, all executed tests
passed. Added cache-hit and binary-change invalidation coverage. Replaced a
2 ms sleep in a timing aggregation test with deterministic monotonic ticks;
the original assertion was unstable under Windows clock granularity.
