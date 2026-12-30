# FXFG v0.8.1 / ABI V2 migration (2026-12-29)

## Scope

- Vendor the unmodified D3D11 DLL, three required headers, MIT license and full
  upstream manifest from `packages/windows/Frayxel-SDK-0.8.1-win64.zip`.
- All files in the downloaded SDK were checked against its SHA256 manifest.
  Package and DLL hashes are recorded in `native/vendor/frayxel/SOURCE.txt`
  and `tools/build_native_mpv.ps1`, respectively.
- Request ABI V2, validate the function table and query device flow/multiplier
  capabilities before creating the stream. V2 inputs contain five SDK slots;
  zero initialization leaves unused slots null. Host allocation remains three
  outputs, because this application still supports only 2x/3x/4x.
- Preserve standard mode, NV12/P010 SDR conversion and existing history handling.
  No HDR, new quality modes, 5x/6x, custom phases or cached-flow scheduling added.

## Verification

Windows 10, NVIDIA GeForce RTX 3080 Ti. Native adapter compiled with the local
LLVM-MinGW toolchain and CUDA driver development library. The adapter and SDK
were installed together in `dist/rife-desktop/runtime/mpv-native`; the existing
MPV executable was not rebuilt because its host interface did not change.

- `tools/test_fx_bridge.ps1`: six real CUDA/D3D11 cases passed: 8-bit and 10-bit,
  each at 2x/3x/4x. Exercises fresh history, consecutive submission and explicit
  discontinuity, with a GPU output luma readback check. Requires an NVIDIA GPU,
  CUDA development headers/library and LLVM-MinGW (paths are configurable).
- MPV: 1080p synthetic NV12 at 24 fps and P010 at 24000/1001 fps, RIFE 3x,
  FXFG 2x/3x/4x. All six initialized, generated and reused history successfully.
- Per-frame output audit: 145/217/289 frames per short run. Every PTS, duration
  and output phase matched the actual source rate and selected multipliers.
- Both source formats passed an exact seek to one second, audit epoch change,
  history reconstruction and natural EOF (548 audited frames per run).
- SDK headers provide the V2 five-slot layout; the bridge continues to clear all
  inputs before populating only the selected 1-3 outputs.

Logs and CSVs are local at
`%LOCALAPPDATA%/Temp/opencode/frayxel-0.8.1/`. The prior runtime backup was
deleted at the user's request after verification.

## Limits

These are functional smoke tests, not subjective image-quality comparisons or
real-time presentation/performance benchmarks. Audit and test readbacks are
validation-only. Hard-cut visual quality and episode switching were not tested
in this migration. The pre-existing C filter harness could not be compiled
standalone: it needs generated stub include headers absent from this checkout;
no passing result is claimed for that harness.
