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
Local changes: select the pipeline MPV through `DISTILDRBA_THUMBFAST_MPV`,
and forward HTTP headers, user agent, referrer, proxy and cookie options to the helper.
The helper runs without project scripts or the DistilDRBA filter.
For HLS, the helper disables persistent segment connections and allows a 4 MiB
demuxer buffer for UHD keyframes; other sources keep upstream buffer defaults.
HLS previews seek without extra demuxer preroll to avoid decoding earlier
segments. The preview scheduler coalesces hover requests and reuses the current
frame.
