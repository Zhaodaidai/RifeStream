# 静态 DASH 跳转与预览验证

当前解析接口返回的静态 SegmentBase DASH 清单，直接交给 FFmpeg DASH 解复用器时，
跳到未缓存的 600 秒后会持续处于 seeking，缓存耗尽且不继续读取。
同一清单拆出的原始视频与音频地址可以正常执行 HTTP Range 跳转。

采用 [yt-dlp Bilibili 提取器](https://github.com/yt-dlp/yt-dlp/blob/master/yt_dlp/extractor/bilibili.py)
的独立视频、音频 URL 思路，通过 [MPV 独立音轨加载](https://github.com/mpv-player/mpv/blob/master/player/loadfile.c)
播放，缩略图继续使用固定版本的 [thumbfast](https://github.com/po5/thumbfast)。
不复制上游实现代码，不改变媒体内容。

## 数据流与复用

- 后端读取小体积 MPD，选出最高分辨率视频及音频 URL，保留原始签名参数。
- 地址与探测结果绑定播放会话，启动子进程和网页 seek 复用元数据，不重复请求解析接口、清单和 FFprobe。
- MPV 直接读取原始媒体轨；视频解码、补帧、显示保持 NVDEC → CUDA/TensorRT → Vulkan，
  不进行重封装、转码或 Python 像素搬运。
- thumbfast 独立按需读取视频轨生成 320×180 软件缩图；它不继承补帧滤镜，不属于主播放的 GPU 路径。
- 多 Period、动态、加密、SegmentTemplate/List 或独立初始化文件等清单保留原生 DASH 路径。

## 2026-11-18 本机实测

片源：Bilibili ep3854811，Coffee 4K 返回的原始 3840×2160 DASH，25 FPS。

限制缓存后进行以下操作：

| 操作 | 结果 |
| --- | --- |
| 跳到未缓存的 600 秒 | 600.16 秒恢复播放，seeking=false |
| 在 1000 秒生成缩略图 | 320×180 BGRA，230400 字节 |
| 返回 90 秒 | 精确定位 90 秒，seeking=false |
| 主视频像素格式 | cuda，NV12，3840×2160 |
| 硬解与补帧 | nvdec，DistilDRBA ×4，输出时间轴 100 FPS |
| 音轨 | 独立 AAC 轨选中 |

上述信息证明主播放使用原生 CUDA 硬件帧和现有补帧滤镜；本次未进行 Nsight 显存复制审计。

自动回归测试 tests/test_mpv_dash.py 使用带必需请求头和 Range 的本地静态 DASH：
跳到 12 秒、返回 2 秒，验证独立音轨存在、两个位置的缩略图内容不同。
tests/test_dash.py 覆盖签名参数、相对 URL、最高质量选轨及不支持清单的原路保留。
