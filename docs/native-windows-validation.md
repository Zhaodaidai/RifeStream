# Windows 原生播放验证（2026-11-18）

本机 Windows 10、RTX 3080 Ti 12 GB、驱动 595.79。
产物：`runtime/mpv-native/mpv.exe` 和 `distildrba_cuda.dll`。
开发依赖：VS 2022 17.14、CUDA 12.8 开发文件、TensorRT 10.9.0.34、MSYS2 UCRT64、CMake 4.4.5。

测试输入为用户提供的局域网 HTTP 视频《超魔人 - S01E05 - 阿尔法斯.mkv》。
源视频 3840×2160、HEVC 10-bit、BT.709、23.976 fps。
使用 DistilDRBA v2_lite ×4、TensorRT FP16、2048 MiB 构建 workspace。
引擎内部填充到 3840×2176，输出仍为 3840×2160。

MPV 日志确认 `GPU-resident DistilDRBA v2_lite x4`、NVDEC 解码及 gpu-next Vulkan 输出；
IPC 确认输出像素格式 CUDA / P010、滤镜帧率 95.903283 fps。
连续 20.0075 秒采样中，视频时间推进 20.0095 秒，解码丢帧与渲染丢帧计数均为 0，音画时间差约 0.000003 秒。
早期启动阶段曾出现渲染丢帧，因此此结果只说明采样阶段实时运行，不承诺整集无丢帧。
窗口截图接口两次超时，未完成画面外观检查。

原始日志和采样保存在本机忽略目录：

- `var/mpv-build.log`
- `var/native-engine-build.log`
- `var/native-mpv-test.log`
- `var/native-mpv-validation.json`

安装器测试 7 项通过；原生播放器测试 14 项通过、2 项跳过；NVRTC 编译测试 1 项通过（PATH 包含现有 CUDA 运行库目录）。

本次修复了 MSYS2 ffnvcodec 包名、Vulkan 开发头文件依赖、MPV 0.40 与新版 FFmpeg profile 常量兼容、PyTorch 显式 grid_sampler_2d 的 ONNX 导出映射，以及 Windows 路径测试断言。
安装器可自动识别 `runtime/sdk` 下的 CUDA 开发文件及 runtime 内的 CMake。

## 1080P GPU 缩放验证（2026-11-18）

用户提供的 3840×2160 / 23.976 FPS HEVC P010 片源：NVDEC → CUDA Lanczos-2 1920×1080 → DistilDRBA v2_lite ×4 → gpu-next。
MPV IPC 实测输出约 95.9 FPS，原始/输出硬件像素格式均为 CUDA/P010，稳态 4 秒窗口视频与解码丢帧均为 0；不代表长时间压力测试。
合成测试弹幕随视频输出帧率更新，原有主 ASS 字幕独立保留。
尺寸测试覆盖宽银幕 3840×1632 → 1920×816、竖屏、不放大和偶数对齐；C 滤镜测试覆盖缩放时原始帧、插值帧和 EOF 尾帧。

补充实播：3840×1632 / 24 FPS 合成 H.264 NV12 片源输出 1920×816 / 96 FPS，4 倍补帧及测试弹幕正常，稳态 4 秒窗口两项丢帧均为 0。


## 窗口复用与颜色转换优化（2026-11-18）

- `native/frame_cache.h` 只轮换四个固定分配的索引，不复制 RGB 张量；连续窗口由四次 pack 降为一次，跳转和元数据变化触发重建。
- 输出 kernel 每线程处理 2×2 像素，RGB 同时用于亮度和色度；关闭场景检测时不再清零统计，重复时间窗口不再重新绑定 TensorRT 输入。
- `tests/compare_native_backends.py OLD NEW ENGINE` 在本机 GPU 上对比旧/新 DLL，使用已有 1920×1088 引擎，NV12、P010、3840×2160→1920×1080 三种输入各 24 张输出，包含窗口前进、片尾和重置，72 张均逐字节一致。该脚本会把输出读回 CPU，仅用于验证，不属于播放路径。
- 164 项测试通过，包含窗口索引轮换、元数据变化、重置、CUDA 内核编译和原生 MPV 调度。
- 短时合成输入的端到端耗时有波动，不能据此承诺实际影片提速比例；75% 指稳定连续窗口的 pack 次数下降，不是总推理耗时下降。
- 新 DLL 和 MPV 已构建安装；按用户要求不保留旧版运行文件。
