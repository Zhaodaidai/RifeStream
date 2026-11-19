# DistilDRBA 原生 MPV GPU 补帧

状态：**2026-11-18 已在本机 Windows / RTX 3080 Ti 完成原生编译及 GPU 播放日志验证**。
本机产物位于 `runtime/mpv-native`，验证范围和限制见 [Windows 验证记录](native-windows-validation.md)；其他机器仍需构建及验证。

## 模型与路径

本项目只保留 **DistilDRBA v2_lite**，默认自动选择整数倍率。低于 60 FPS 时取不超过 130 FPS 的最大整数倍率，60 FPS 及以上统一 ×2。
已删除 RIFE 的 VS 推理分支、ONNX 选择、TensorRT 双模型分支、固定 2 倍规则和 UI 模型切换。
旧播放列表中的 RIFE 设置读取时迁移为 DistilDRBA，旧倍率忽略，自动选择；CLI/API 显式选择 RIFE 会报错。
为避免破坏共享目录、协议和现有配置，Python 包名 `rife` 和通用 `RIFE_*` 环境变量仍保留。
这些兼容名称不代表仍有 RIFE 推理后端。

原生 MPV 路径：

```text
MPV 解封装 / NVDEC
  → NV12/P010 CUDA 帧（共享 MPV CUDA 上下文）
  → NVRTC CUDA 核：可选 Lanczos-2 等比例缩小、颜色转换、填边、RGB 张量
  → TensorRT DistilDRBA v2_lite
  → CUDA NV12/P010 输出
  → MPV CUDA/Vulkan 互操作 / gpu-next
```

不启动独立 FFmpeg/VSPipe/NVENC，不传输进程间媒体流，不执行逐帧像素 D2H/H2D。
“零拷贝”在这里指画面不经过 CPU 内存往返，而不是没有显存读写或格式转换。
Web UI/Python 只准备引擎、启动播放器和读取小型 JSON 状态文件。

项目已移除 HLS 输出与服务，仅使用原生 MPV；原生失败会停止，不静默切回管线或不补帧播放。

## 与参考项目对齐

参考 `zhangmq/vsr-player` 的固定版本 `c6b1588fe299045d2f28b2aa404f1a4439707300`：

- [原生 MPV RIFE 滤镜](https://github.com/zhangmq/vsr-player/blob/c6b1588fe299045d2f28b2aa404f1a4439707300/src/mpv/video/filter/vf_rife.c)：帧引用、CUDA 上下文、PTS 和输出硬件帧。
- [推理与 NVRTC 内核](https://github.com/zhangmq/vsr-player/blob/c6b1588fe299045d2f28b2aa404f1a4439707300/src/mpv/video/filter/rife_proc.c)：GPU 输入整理、推理、输出转换。
- [TensorRT 桥接](https://github.com/zhangmq/vsr-player/blob/c6b1588fe299045d2f28b2aa404f1a4439707300/src/mpv/video/filter/rife_trt.cpp)。

本项目参考其结构自行实现 Windows DistilDRBA 适配，不是直接复制一个 RIFE 插件再改模型名称：

- CUDA 核由现有 NVRTC 运行库在播放时编译，CMake 只编译 C++，不再要求 `nvcc` 或预先列出显卡架构。
- 输入处理等待 MPV 解码 stream 上的 CUDA event，不使用 `cudaDeviceSynchronize()`。
- 四帧上下文采用固定显存分配和索引轮换：正常连续播放时复用三张重叠帧的 RGB 张量，只转换一张新帧；跳转/重置跳过序号并强制重建，元数据不匹配也重建。倍率内复用张量，三帧窗口仅在跨越中点时重新绑定。
- 输出颜色转换由每个线程处理 2×2 像素，同一份 RGB 同时计算亮度和色度；关闭场景检测时省去统计清零。
- TensorRT 直接绑定显存张量，场景差统计和切换也留在 GPU，不将完整画面或统计量读回 CPU。
- 输出完成后仍同步推理 stream，确保 MPV 安全消费；这是正确性优先的实现，不承诺任意分辨率/倍率实时。

参考项目主要面向 Linux，RIFE 为冻结的源码构建选项，不能直接使用其 Linux 发布包代替 Windows 原生产物。
`infinition/neo` 的显存互操作也可参考，但它的 `neo rife` 是 NVENC/TCP 输出，不是本项目采用的 MPV 播放路径。

## 本地构建，不走云端

现有 `runtime/mpv-native` 中的 CUDA/TensorRT/NVRTC DLL 和 `trtexec.exe` 优先复用。
模型安装不会产生 `distildrba_cuda.dll`，普通 MPV 也没有 `distildrba-cuda` 内部滤镜。

仍需要一次性的 C++ 构建材料：

- Windows x64、VS 2022 C++ x64 编译工具、Windows CMake。
- TensorRT 10 头文件与链接库，版本应匹配现有 TensorRT 运行库。
- CUDA 12.8/12.9 开发头文件及 `cuda.lib`、`cudart.lib`、`nvrtc.lib`；**不要求 nvcc**。
- MSYS2 UCRT64，用于编译固定版本 MPV `v0.40.0`。

播放电脑已有的 DLL 继续使用，不需要因为此修改重新安装模型或整套 CUDA 运行库。
当前 Linux 编辑环境不能替 Windows 生成、验证这些原生二进制。

在 Windows 项目根目录执行：

```bat
tools\install_native_mpv.bat --check
tools\install_native_mpv.bat --sdk "D:\SDK\TensorRT-10.x.x.x" --cuda "D:\SDK\CUDA-12.8"
```

`--cuda` 目录需包含 `include`、`lib/x64`；SDK 不在默认路径时需显式指定。
检查失败时不会下载模型掩盖编译依赖问题，也不会自动转到云端。
首次 MSYS2 构建可能下载数 GB 编译依赖，日志写入 `var/native-build.log`。
项目可以在共享盘，构建缓存默认放本机 `%LOCALAPPDATA%\rife\native-build`。
若复用过旧 CUDA CMake 缓存，请换一个 `-BuildRoot` 或清除旧构建缓存后再构建。

直接 PowerShell 构建：

```powershell
powershell -ExecutionPolicy Bypass -File .\tools\build_native_mpv.ps1 -TensorRT 'D:\SDK\TensorRT-10.x.x.x' -Cuda 'D:\SDK\CUDA-12.8' -InstallDependencies
```

产物是 `runtime/mpv-native/mpv.exe` 与 `runtime/mpv-native/distildrba_cuda.dll`，ABI 为 2。
旧的 `rife_cuda.dll`、`rife-cuda` 滤镜不能混用，必须重建。
构建脚本优先复制现有运行库，不替换 `runtime/mpv-native/portable_config` 的 uosc 配置。

## 播放与缓存

```bat
runtime\mpv-native\mpv.exe --no-config --vf=help
runtime\python.exe run.py stream "D:\video\input.mkv" --output mpv --factor 3
```

第一条输出必须含 `distildrba-cuda`。使用本地原生 MPV 播放。
如果旧 `RIFE_MPV` 指向普通 MPV，请清除或指向新构建的播放器。

首次播放会在独立 Python 子进程导出 DistilDRBA ONNX，再在播放 GPU 上用 `trtexec` 生成 TensorRT 引擎。
模型导出需要已安装的 CUDA PyTorch、`vsdrba_distilled` 和 `onnx`；导出结束后释放子进程，播放时不使用 PyTorch 搬帧。
2/3/4/5 倍共享同尺寸引擎，缓存按模型摘要、原始尺寸、GPU UUID、驱动和构建工具摘要隔离并校验。
ONNX 模型和 TensorRT 引擎都缓存在项目根目录下的 `.engines/native/`。

## 支持边界与验收

- Windows NVIDIA，逐行 SDR BT.601/709，NV12 8-bit / P010 10-bit；拒绝 HDR/PQ/HLG/Dolby Vision、隔行和动态分辨率。
- 原始分辨率保留，GPU 右/下填边到 64 倍数供模型使用，输出裁剪。
- 不再提供 `--source-fps`、`--perf-report` 旧管线参数。
- 原生场景模式 1/2 均为 GPU RGB 平均差阈值检测。
- 音频、字幕、暂停和 MPV 内 seek 由 MPV 处理；UI seek 仍重启播放器，不是同进程 IPC。
- 真进度由 Lua 的 `time-pos`/`pause` 反馈，不用墙钟估算。

目标 Windows 电脑仍需验证：2/3/4/5 倍帧数、VFR 时间戳、首尾帧、场景切换、音画同步、seek/退出资源释放；
并用 Nsight 检查没有逐帧 D2H/H2D，没有 FFmpeg/VSPipe/NVENC 媒体子进程。
没有 NVENC 占用本身不足以证明零 CPU 像素拷贝。

当前自动检查覆盖 Python/JS 控制逻辑、模拟 MPV/CUDA 下的原生 C 帧调度与 ABI。
另外已使用 NVRTC 12.8 实际编译内核为 PTX，并用 CUDA 12.8 / TensorRT 10.9 头文件通过 Linux C++ 语法检查。
后两项仍不是 Windows DLL 链接、MPV 构建或 GPU 推理验收。


## 进度条缩略图

项目通过 `native/mpv/thumbfast/thumbfast.lua` 接入现有 uosc 的悬停预览协议，脚本随播放参数显式加载。
预览默认支持网络片源、最大 320×180、按需启动，闲置 15 秒后退出。
预览进程使用当前选中的 MPV，继承请求头、User-Agent、Referer、HTTP 代理和 Cookie 选项；
使用 `--no-config --load-scripts=no`，仅做缩图转换，不继承主播放的 CUDA 补帧滤镜。
缩略图采用独立软件解码和 BGRA 文件供 OSD 显示，因此预览路径不属于主视频的 GPU 零拷贝链路。

`tests/test_mpv_thumbnails.py` 使用真实 MPV 分别验证本地文件和带必需请求头、支持 Range 的 HTTP 服务，
确认预览 BGRA 字节数与 320×180 一致。未运行图形界面的鼠标悬停外观验收。
上游固定版本及本地改动见 `native/THIRD_PARTY.md`。
