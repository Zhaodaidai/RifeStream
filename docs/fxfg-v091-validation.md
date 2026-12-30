# FXFG v0.9.1 source build validation (2026-12-29)

Source: https://github.com/shiquc/Frayxel-Frame-Generation
Commit: `95fecdcc826d6d46037a4f56fc64ea6f2c8f5886` (project version 0.9.1).
This is a pinned source build, not an upstream Windows release package.

## Build and integration

- Unmodified upstream source, LLVM-MinGW clang 23.1.8, CMake Release,
  default automatic pan search, embedded shaders and static C++ runtime.
- Build only D3D11; rename MinGW output `libfrayxel_gpu.dll` to the SDK filename
  `frayxel_gpu.dll`. No external HLSL or additional model files are required.
- `tools/build_frayxel.ps1` reproduces the pinned source build without installing
  it. MinGW requires the Unicode entry switch for the shader packer. The upstream
  realtime test uses a narrow entry point and was compiled separately without it.
- Vendored DLL, required headers, MIT license and local SHA256 manifest updated.
- Retain ABI V2 batch submission, standard mode, 2x/3x/4x and NV12/P010 SDR.
  No cached-flow scheduling, HDR, new quality settings or higher multipliers.

## Passed checks

Windows 10, NVIDIA RTX 3080 Ti:

- Upstream realtime D3D11 tests and version resource/export check (0.9.1).
- Native adapter recompiled against the pinned headers.
- `tools/test_fx_bridge.ps1`: six real CUDA/D3D11 cases, 8/10-bit at 2x/3x/4x,
  fresh/continuous/reset history and output luma readback.
- Isolated MPV runtime: 1080p synthetic NV12 24 fps and P010 24000/1001 fps,
  RIFE 3x with each FXFG multiplier. Six runs produced 145/217/289 frames;
  every audited PTS, duration and phase matched the source rate.
- Both formats passed exact seek, history reconstruction and natural EOF,
  with audit epoch changes and 548 output frames each.

## Deployment state

Installed the v0.9.1 SDK DLL, rebuilt native adapter, license and source record into
`dist/rife-desktop/runtime/mpv-native` after the user closed playback. All four
installed files match their source hashes. The installed DLL passed the upstream
0.9.1 version resource/export check and all six CUDA/D3D11 bridge smoke cases.
No old runtime backup was created.

Local build, isolated runtime and logs:
`%LOCALAPPDATA%/Temp/opencode/frayxel-0.9.1/`.

These checks do not establish improved image quality or real-time performance.
No subjective comparisons, long-session tests, hard-cut visual checks or episode
switch tests were performed.
