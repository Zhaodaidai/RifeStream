# rife — Rust / CPUI

Windows 原生桌面控制程序。前端采用 [CPUI](https://github.com/DEEIX-AI/cpui)，服务端和播放控制采用 Rust。网页 UI、旧 Python 控制代码与 BAT 启动入口已经移除。

## 启动

直接运行 `dist/rife-desktop/rife.exe`。默认监听 `0.0.0.0:10000`，同一程序同时运行桌面界面与手机 API。设置页的“安装播放协议”按钮为当前 Windows 用户关联 `mpv://` 和 `ush://`，不需要独立安装脚本。

手机继续使用 `apps/android` 的 rife APP：填写电脑 IP，即可跟随播放、换集和跳转。Android 播放器、libmpv 和现有 v1 协议保持兼容，本次没有把已经验证的 Android 播放器重写为桌面框架。

## 功能与链路

- 播放列表：本地文件、媒体直链、官方分集链接；播放、停止、上下集、进度跳转、断点续播、播放记录。
- 输出互斥：本地 MPV 或手机 APP。两端共用 RIFE 模型和倍率（2×、2.5×、3×、3.5×、4×），默认 2.5×。超过源帧率上限（默认 30 FPS）时两级均关闭。
- 手机 APP 串流只使用 RIFE，保留电脑的 FXFG 设置。电脑本地播放时，在 RIFE 模型下方可独立选择 FXFG（默认关闭、2×、3×、4×）。对 8-bit NV12 和 10-bit P010 的 SDR 视频使用 Frayxel v0.7.0-dev19 D3D11 标准版，CUDA 与 D3D11 在同一块显卡交换帧。P010 通过 RGBA16 UNORM 纹理插帧并以 P010 输出，HDR 不启用 FXFG。24 FPS × RIFE 3× × FXFG 2× = 144 FPS。切镜时保持前帧，片尾补齐时长。设置在下次播放或切集时生效。实际呈现帧率受显卡和屏幕限制。
- 本地启用 FXFG 时默认预取同一对源帧内的下一张 RIFE 帧。预取深度为 1，切换视频或跳转时清空。启动桌面程序前设置 `RIFE_ASYNC=0` 可关闭预取。设置 `RIFE_TIMING=1` 后，结束播放时 MPV 日志会输出最近最多 2048 个样本的 P50/P95/P99（毫秒）。`rife` 和 `fxfg` 为各阶段主机耗时，`anchor-wait` 为取插帧结果的等待时间，`batch` 为滤镜准备一批输出的时间，均不代表屏幕实际呈现间隔。
- 片头/片尾跳过、可选 1080p 缩放、主/备用解析接口管理。
- 哔哩哔哩、腾讯、爱奇艺、优酷、芒果目录适配代码采用 Rust；网络接口可用性随平台变化，未把代码迁移等同于五平台实网验收。
- 源字幕与字体采用无损侧文件；PC 使用 Rust 独立 GPU 弹幕层，APP 使用 AkDanmaku，两端由 Rust 服务端统一管理数据和设置。ASS 保留为 PC 故障回退。

数据平面继续使用已验证的原生 MPV + NVDEC → CUDA 原生 RIFE → 本地显示，或 NVENC → 连续 HTTP MPEG-TS + AAC。HEVC Main10/P010 保持 10-bit，服务端不使用 HLS 输出。MPV 的 C/C++ 适配层调用与 Frelio 相同的 AnimeJaNai 原生 CUDA 内核；Android APP 为 Kotlin/libmpv。

## 模型与运行时

运行不需要 Python、Torch、ONNX Python 包或浏览器。原生二进制随桌面程序保存在 `dist/rife-desktop/runtime/mpv-native`；Python 运行时和依赖 Python 的离线工具已从仓库移除。

设置页可选择 **RIFE 4.25** 或 **RIFE 4.22 Lite**。模型位于 `resources/models/rife`，Rust 启动播放时验证 SHA256。使用用户提供的 Frelio `aji.dll` / `aji_trt.dll` 推理库；`async_build=2` 禁止引擎构建和后端回退，初始化必须确认所选模型的 `Native kernels` 日志。需要 RTX 30 系或更新的 NVIDIA 显卡。旧配置的 DistilDRBA 模型自动迁移为 RIFE 4.25，旧的两端目标帧率字段不再使用。

DistilDRBA 权重、专用 ONNX 导出器、TensorRT 10 引擎缓存和构建工具已移除。Frelio 的 `aji_trt.dll` 本身仍导入 `nvinfer_11.dll` 与 `cudart64_13.dll`；保留这两个加载依赖，但实际补帧强制使用原生 CUDA 内核，不生成 TensorRT 引擎。NV12/P010、手机 H.264/HEVC Main10 编码、HTTP MPEG-TS/AAC 和 Android v1 协议保留。手机独占出口逐帧编码生产者结果，不再设置独立的手机目标帧率。

## 项目结构

```text
apps/
  desktop/          Rust 桌面 UI、服务端与播放控制
    Cargo.toml
    src/
  android/          定制 Android APP、AkDanmaku 模块
native/             MPV CUDA 帧适配、libaji 原生 RIFE 接口
  vendor/animejanai/  Frelio 推理 C ABI 头文件与来源说明
tests/              MPV Lua/C 集成验证；Rust 单测随源码存放
tools/              构建与 MPV 源码补丁脚本
docs/               设计、协议和验证说明
  archive/          历史迁移笔记
dist/               自包含交付目录，不提交 Git
  rife-desktop/
    rife.exe        桌面界面和服务端，直接启动
    runtime/mpv-native/  MPV、FFmpeg、CUDA 原生 RIFE 运行库
    resources/mpv/  播放控制、弹幕和缩略图脚本
    resources/models/rife/  两种 RIFE FP16 ONNX 与 SHA256
    user-data/      播放记录、队列和偏好
    var/            会话流、缓存、日志和接口凭据
  android/          当前 Android 安装包
var/                本次整理的补丁、验证和回滚资料
```

根目录 `Cargo.toml` 是桌面项目的工作区入口；默认成员是 `apps/desktop`。运行路径以 `rife.exe` 所在的交付目录为准；复制整个 `dist/rife-desktop` 即可运行，不依赖源码目录、当前工作目录或编译工具链。

## 构建

安装 Rust stable（最低 1.89）及 Windows C++/SDK 构建工具；也可使用 `%LOCALAPPDATA%/rife/toolchains` 内工具链（`RIFE_DEV_HOME` 可覆盖开发目录）。在项目根目录运行：

```powershell
./tools/build_rust.ps1 -Release
./tools/build_android.ps1
```

桌面脚本运行测试，将 Release 程序及必要脚本打包到 `dist/rife-desktop`，生成运行依赖的 SHA256 清单；不会覆盖用户数据和模型。原生依赖先由原生构建脚本安装到该目录。Cargo 构建缓存在 `%LOCALAPPDATA%/rife/build/desktop`，不放入项目。Android 脚本运行 standardDebug 构建和单测，将 arm64/universal APK 放入 `dist/android`。Android 构建目录为 `apps/android`；本机 `local.properties` 不提交。

原生适配器通过 `tools/build_native_mpv.ps1` 构建，需要 CUDA 驱动头文件和导入库，不要求 nvcc、NVRTC 或 TensorRT SDK。用 `tools/import_frelio_runtime.ps1 -FrelioRoot C:/path/to/frelio` 导入模型和四个推理 DLL，或向原生构建脚本传 `-FrelioRoot`。

```powershell
cargo test --locked
```

CPUI 固定提交 `35de8b21209f03393e78f4aa59f38ff9b658ab49`，依赖由 Cargo.lock 固定。历史验证文件记载的旧 `src/`、`app-rife/` 路径分别对应当前 `apps/desktop/src/`、`apps/android/`；历史证据不做批量改写。

## 数据与运行

`RIFE_ROOT` 可覆盖完整的便携程序目录。默认端口10000；`rife.exe --check` 检查播放脚本、原生依赖和 CUDA 滤镜，`--headless` 只运行服务端。运行库、模型、用户数据与必要凭据已随桌面服务端集中存放。开发工具链保存在 `%LOCALAPPDATA%/rife/toolchains`，不会随软件分发。历史资料已归档到项目外 `E:/rife-archive`；本次验证和回滚入口保存在 `var/gpu-dual-output-design`。

## 红果短剧与青空动漫

桌面侧边栏新增“红果短剧”和“青空动漫”：打开目录、搜索、翻页、查看分集并加入现有播放队列。历史记录增加同名筛选，按剧保留观看进度，两站同名作品分别归档。队列保存稳定分集标识，播放或切集时重新取流。红果加密视频通过内置站源运行库解密后交给现有 MPV/RIFE 链路。

青空页面点击“登录 / 管理青空账号”，在本机浏览器输入青空次元账号密码，拖动拼图验证码后登录，再返回 rife 播放。可在同一页面查看登录状态或退出；凭证保存在便携目录 `user-data/guoapp`，不保存密码。登录服务只绑定回环地址，使用随机访问路径。

`tools/build_rust.ps1` 自动构建并打包原生站源辅助程序；构建需要 Go 1.26.10+，运行无需安装 Go。源码及来源、许可证保存在 `native/vendor/guoapp`。

两个站源的关键词搜索统一位于“在线搜索”的平台选项；侧边栏的红果、青空页面提供上游分类选择与翻页。作品封面按四列网格展示，封面左下角显示总集数。红果 HEIC 封面由便携包内 FFmpeg 在后台解码。
