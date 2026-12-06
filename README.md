# rife — Rust / CPUI

Windows 原生桌面控制程序。前端采用 [CPUI](https://github.com/DEEIX-AI/cpui)，服务端和播放控制采用 Rust。网页 UI、旧 Python 控制代码与 BAT 启动入口已经移除。

## 启动

直接运行 `dist/rife-desktop/rife.exe`。默认监听 `0.0.0.0:10000`，同一程序同时运行桌面界面与手机 API。设置页的“安装播放协议”按钮为当前 Windows 用户关联 `mpv://` 和 `ush://`，不需要独立安装脚本。

手机继续使用 `app-rife` 的 rife APP：填写电脑 IP，即可跟随播放、换集和跳转。Android 播放器、libmpv 和现有 v1 协议保持兼容，本次没有把已经验证的 Android 播放器重写为桌面框架。

## 功能与链路

- 播放列表：本地文件、媒体直链、官方分集链接；播放、停止、上下集、进度跳转、断点续播、播放记录。
- 输出互斥：本地 MPV 或手机 APP。默认本地目标 130 FPS、手机目标 70 FPS，可独立设置。整数插帧倍数仍限定 2..12，目标值不表示强制恒定帧率。
- 片头/片尾跳过、可选 1080p 缩放、主/备用解析接口管理。
- 哔哩哔哩、腾讯、爱奇艺、优酷、芒果目录适配代码采用 Rust；网络接口可用性随平台变化，未把代码迁移等同于五平台实网验收。
- 源字幕与字体采用无损侧文件，弹幕由 Rust 解析 XML/JSON 并生成 ASS，保留 MPV 双字幕渲染。弹幕可指定 Bilibili 分集或 XML/JSON 来源。

数据平面继续使用已验证的原生 MPV + NVDEC → CUDA/TensorRT → 本地显示，或 NVENC → 连续 HTTP MPEG-TS + AAC。HEVC Main10/P010 保持 10-bit，服务端不使用 HLS 输出。MPV/CUDA 后端仍是原有 C/C++，Android APP 仍为 Kotlin/libmpv；Rust 重构的是桌面 UI、服务端和控制平面。

## 模型与运行时

运行不需要 Python、Torch、ONNX Python 包或浏览器。原生二进制保存在 `runtime/mpv-native`；历史 Python 运行时文件没有自动删除，但新程序不会调用它们。

Rust 校验 GPU/驱动、TensorRT 和引擎 SHA256，可复用 `.engines/native` 的旧引擎元数据。需要重建时直接调用 `trtexec.exe`，读取已有 ONNX。全新尺寸须提供对应的 `distildrba-WIDTHxHEIGHT.onnx`，尺寸按 64 对齐；未提供模型时会明确报错。旧的运行时 Torch 导出逻辑已经移除，此版本不提供权重到 ONNX 的通用导出器。

## 构建

安装 Rust stable（最低 1.89）。本项目验证使用本地 `runtime/rust` 工具链：

```powershell
./tools/build_rust.ps1 -Release
```

构建脚本执行 Rust 测试并生成 `dist/rife-desktop/rife.exe` 和 SHA256。CPUI 固定在官方提交 `35de8b21209f03393e78f4aa59f38ff9b658ab49`，依赖固定在 Cargo.lock。

```text
rife.exe --help
rife.exe --check
rife.exe --headless --port 10000
```

`RIFE_ROOT` 可指定项目/数据根目录。数据继续使用 `var/playlist.json`、`var/playback-progress`、`var/resolvers.json`、`var/danmaku-settings.json`。不含网页静态资源服务，根 URL 返回 404。

## 验证与限制

Rust 单元/HTTP 测试覆盖默认帧率、输出互斥、URI 解析、MPEG-TS/AAC 命令、会话保护、追加 TS、替换断流、侧文件 Range 等。独立实际 GPU 测试已验证 HEVC Main10 + AAC 和跳转到 5 秒后的新流。

Rust 版仍需手机端实际回归。CPUI 窗口与 API 启动已确认，窗口截图接口超时，视觉验收未记为通过。长会话 TS 暂以文件增长方式缓存，保留最近三个会话，并非有界内存队列。平台目录与自动弹幕匹配尚不能视为所有片源都通过实网验收。

原始 mpvEx 源码保存在 `app/`；定制版在 `app-rife/`，保留各自上游 LICENSE。迁移前完整状态在 Git `83172ea`，可回退。
设置页实际 CPUI 离屏渲染：`var/gpu-dual-output-design/rust-migration/settings.png`。新增自然 EOF 验证：完成 TS 使用 Content-Length，经 HTTP 完整解码通过；本地 MPV 源时间推进通过。协议注册在隔离 HKCU 测试键中核对，通过后清理；实际关联由设置页按钮触发。
