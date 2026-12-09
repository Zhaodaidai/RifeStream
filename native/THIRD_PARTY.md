# Algorithm references

CUDA Lanczos-2 window equation: FFmpeg `libavfilter/vf_scale_cuda.cu`, 447b72d90f2c0738c973e33532cfd325e2f3c9a5.
https://github.com/FFmpeg/FFmpeg/blob/447b72d90f2c0738c973e33532cfd325e2f3c9a5/libavfilter/vf_scale_cuda.cu

Upstream copyright (c) 2017 NVIDIA CORPORATION; LGPL version 2.1 or later.
The reduction support is widened according to the source/output ratio, and samples are normalized.
This project integrates the window into its existing GPU color conversion rather than shipping a second scaler runtime.
See [LGPL-2.1](COPYING.LGPLv2.1) for the upstream license.


# Progress bar thumbnails

`mpv/thumbfast/thumbfast.lua`: https://github.com/po5/thumbfast
Pinned commit: `0f711de3138c9bd6718209d819ac54022c23ded2`.
Mozilla Public License 2.0; license included in `mpv/thumbfast/LICENSE`.
Local changes: select the pipeline MPV through `RIFE_THUMBFAST_MPV`,
and forward HTTP headers, user agent, referrer, proxy and cookie options to the helper.
The helper runs without project scripts or the RIFE filter.
For HLS, the helper disables persistent segment connections and allows a 4 MiB
demuxer buffer for UHD keyframes; other sources keep upstream buffer defaults.
HLS previews seek without extra demuxer preroll to avoid decoding earlier
segments. The preview scheduler coalesces hover requests and reuses the current
frame.

# Online catalog references

The MGTV adapter follows the catalog flow documented in
[dr_py / 百忙无果.js](https://github.com/hjdhnx/dr_py/blob/ca23ffdbf5e429c5893ac60158668fc5af7af192/js/%E7%99%BE%E5%BF%99%E6%97%A0%E6%9E%9C.js)
and [芒果搜索.js](https://github.com/hjdhnx/dr_py/blob/ca23ffdbf5e429c5893ac60158668fc5af7af192/py/%E8%8A%92%E6%9E%9C%E6%90%9C%E7%B4%A2.js):
the official PC search endpoint returns sourceList/yearList, source=imgo
identifies MGTV entries, and vid selects the official episode/list endpoint.
The Python implementation is independently written. No playback extraction,
decryption, or authentication code from that project is included.
360 mobile search is the primary source of MGTV collection IDs. The official
PC search endpoint, Bing, and Sogou are fallbacks when 360 yields no verified
matches. Indexed results use the title and cover from the MGTV collection page
and load episodes from MGTV's episode list endpoint.
Only isIntact=1 entries are included, with preview titles filtered out.

Youku catalogs are read from the official search and playback pages'
__INITIAL_DATA__ JSON. Episode rows must carry episodeInfo.isZp=true.

# Native CUDA RIFE

Uses the same animejanai-inference C ABI and CUDA-native model path as Frelio. Header pinned to v0.33.0 / 5d2aa649052439d988306e0d94e768cfe5fbc116. Runtime and FP16 ONNX models imported from the user-provided Frelio distribution. Its aji_trt.dll imports nvinfer_11.dll and cudart64_13.dll even in native mode; these load dependencies are retained. Cached-only policy 2 forbids engine builds/fallback; startup requires the selected model’s Native kernels log entry.

# MPV danmaku renderer references (2026-12-08)

Inspected uosc_danmaku modules/render.lua at 74ade6cbed91bd58aee219010ded9d96598262cf (source-time positioning, active-window binary search, pause stops updates), and mpv-dandanplay-danmaku at 061eab3f8ea8df5b5bcf3198b45b6cda24a253cd (separate secondary ASS overlay). The local DirectWrite/Direct2D phase cache is an independent implementation; no upstream source was copied. The standalone DWM pacing and source clock remain separate from CUDA RIFE inference.
