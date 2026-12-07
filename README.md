# rife — Rust / CPUI

Windows 原生桌面控制程序。前端采用 [CPUI](https://github.com/DEEIX-AI/cpui)，服务端和播放控制采用 Rust。网页 UI、旧 Python 控制代码与 BAT 启动入口已经移除。

## 启动

直接运行 `dist/rife-desktop/rife.exe`。默认监听 `0.0.0.0:10000`，同一程序同时运行桌面界面与手机 API。设置页的“安装播放协议”按钮为当前 Windows 用户关联 `mpv://` 和 `ush://`，不需要独立安装脚本。

手机继续使用 `apps/android` 的 rife APP：填写电脑 IP，即可跟随播放、换集和跳转。Android 播放器、libmpv 和现有 v1 协议保持兼容，本次没有把已经验证的 Android 播放器重写为桌面框架。

## 功能与链路

- 播放列表：本地文件、媒体直链、官方分集链接；播放、停止、上下集、进度跳转、断点续播、播放记录。
- 输出互斥：本地 MPV 或手机 APP。默认本地目标 130 FPS、手机目标 70 FPS，可独立设置。整数插帧倍数仍限定 2..12，目标值不表示强制恒定帧率。
- 片头/片尾跳过、可选 1080p 缩放、主/备用解析接口管理。
- 哔哩哔哩、腾讯、爱奇艺、优酷、芒果目录适配代码采用 Rust；网络接口可用性随平台变化，未把代码迁移等同于五平台实网验收。
- 源字幕与字体采用无损侧文件；PC 使用 Rust 独立 GPU 弹幕层，APP 使用 AkDanmaku，两端由 Rust 服务端统一管理数据和设置。ASS 保留为 PC 故障回退。

数据平面继续使用已验证的原生 MPV + NVDEC → CUDA/TensorRT → 本地显示，或 NVENC → 连续 HTTP MPEG-TS + AAC。HEVC Main10/P010 保持 10-bit，服务端不使用 HLS 输出。MPV/CUDA 后端保留 C/C++ 接口与 CUDA 内核，缓存策略、推理调度和启动诊断逐步迁入 Rust 静态库；Android APP 为 Kotlin/libmpv。

## 模型与运行时

运行不需要 Python、Torch、ONNX Python 包或浏览器。原生二进制随桌面程序保存在 `dist/rife-desktop/runtime/mpv-native`；Python 运行时和依赖 Python 的离线工具已从仓库移除。

Rust 校验 GPU/驱动、TensorRT 和引擎 SHA256，使用程序目录下 `.engines/native` 的引擎元数据。缺少对应尺寸的 ONNX 时，Rust 读取 `resources/models` 的 DistilDRBA v2_lite safetensors 权重与独立计算图，重建该尺寸的采样网格、形状和归一化常量，导出 ONNX 后调用 `trtexec.exe` 编译引擎。尺寸按 64 对齐，支持 64～8192。运行时不调用 Python、Torch 或外部导出脚本。可清空 `.engines` 重建缓存，但应保留 `resources/models`；该导出器专用于随程序提供的 v2_lite 架构，不是任意 PyTorch 模型转换器。`rife --export-onnx WIDTH HEIGHT` 可单独执行导出。

## 项目结构

```text
apps/
  desktop/          Rust 桌面 UI、服务端与播放控制
    Cargo.toml
    src/
  android/          定制 Android APP、AkDanmaku 模块
native/             MPV 适配、CUDA 内核、TensorRT 接口
  rust-core/        原生 CPU 策略 Rust 静态库（独立 Cargo 项目）
tests/              MPV Lua/C 集成验证；Rust 单测随源码存放
tools/              构建与 MPV 源码补丁脚本
docs/               设计、协议和验证说明
  archive/          历史迁移笔记
dist/               自包含交付目录，不提交 Git
  rife-desktop/
    rife.exe        桌面界面和服务端，直接启动
    runtime/mpv-native/  MPV、FFmpeg、CUDA/TensorRT 运行库
    resources/mpv/  播放控制、弹幕和缩略图脚本
    .engines/native/ ONNX 模型、GPU 引擎及元数据
    user-data/      播放记录、队列和偏好
    var/            会话流、缓存、日志和接口凭据
  android/          当前 Android 安装包
var/                本次整理的补丁、验证和回滚资料
```

根目录 `Cargo.toml` 是桌面项目的工作区入口；默认成员是 `apps/desktop`。`native/rust-core` 保持独立构建，供 CMake 静态链接。运行路径以 `rife.exe` 所在的交付目录为准；复制整个 `dist/rife-desktop` 即可运行，不依赖源码目录、当前工作目录或编译工具链。

## 构建

安装 Rust stable（最低 1.89）及 Windows C++/SDK 构建工具；也可使用 `%LOCALAPPDATA%/rife/toolchains` 内工具链（`RIFE_DEV_HOME` 可覆盖开发目录）。在项目根目录运行：

```powershell
./tools/build_rust.ps1 -Release
./tools/build_android.ps1
```

桌面脚本运行测试，将 Release 程序及必要脚本打包到 `dist/rife-desktop`，生成运行依赖的 SHA256 清单；不会覆盖用户数据和模型。原生依赖先由原生构建脚本安装到该目录。Cargo 构建缓存在 `%LOCALAPPDATA%/rife/build/desktop`，不放入项目。Android 脚本运行 standardDebug 构建和单测，将 arm64/universal APK 放入 `dist/android`。Android 构建目录为 `apps/android`；本机 `local.properties` 不提交。

原生后端通过 `tools/build_native_mpv.ps1` 构建，需提供 CUDA/TensorRT SDK；其 CMake 会自动构建 `native/rust-core`。CUDA 核函数继续使用 NVRTC，不要求 nvcc。

```powershell
cargo test --locked
cargo test --locked --manifest-path native/rust-core/Cargo.toml
```

CPUI 固定提交 `35de8b21209f03393e78f4aa59f38ff9b658ab49`，依赖由 Cargo.lock 固定。历史验证文件记载的旧 `src/`、`app-rife/` 路径分别对应当前 `apps/desktop/src/`、`apps/android/`；历史证据不做批量改写。

## 数据与运行

`RIFE_ROOT` 可覆盖完整的便携程序目录。默认端口10000；`rife.exe --check` 检查播放脚本、原生依赖和 CUDA 滤镜，`--headless` 只运行服务端。运行库、模型、用户数据与必要凭据已随桌面服务端集中存放。开发工具链保存在 `%LOCALAPPDATA%/rife/toolchains`，不会随软件分发。历史资料已归档到项目外 `E:/rife-archive`；本次验证和回滚入口保存在 `var/gpu-dual-output-design`。
