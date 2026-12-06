# DistilDRBA 原生 MPV 播放

使用 **DistilDRBA v2_lite** 对本地文件或 HTTP/HTTPS 片源进行 自动整数倍补帧（低于 60 FPS 取不超过 130 FPS 的最大整数倍率；60 FPS 及以上统一 ×2）。
播放路径为 MPV NVDEC → CUDA / TensorRT → CUDA/Vulkan → gpu-next。
可保留原始分辨率，或勾选「缩小到 1080P 后补帧」。解码后的画面不经 CPU 内存往返；仍存在显存内转换和复制。

## 安装与检查

在 Windows 项目目录执行：

```bat
tools\install_distildrba.bat
tools\install_native_mpv.bat
```

只检查原生构建依赖：

```bat
tools\install_native_mpv.bat --check
runtime\python.exe run.py check
```

原生播放器位于 `runtime\mpv-native`，需要兼容 CUDA 的 NVIDIA 显卡和驱动。
缺少 `distildrba_cuda.dll` 表示原生播放器尚未构建，不代表模型安装失败。
首次遇到新的分辨率时需要生成 TensorRT 引擎，之后复用本机缓存。
后续架构见 [GPU 帧双出口设计](docs/gpu-dual-output-design.md)（已接入互斥本地/手机播放、音频与 HLS），现有本机实测见 [Windows 验证记录](docs/native-windows-validation.md)。

## 使用

```bat
runtime\python.exe run.py webui
runtime\python.exe run.py stream "D:\video\input.mkv" --factor 4
runtime\python.exe run.py stream "https://example.com/video.mkv" --factor 4
```

浏览器打开 `http://127.0.0.1:10000`；局域网设备可使用运行后端的电脑 IP。
网页用于添加媒体、管理列表、播放/停止、切集、设置补帧倍率和跳过片头。
MPV 窗口在运行后端的电脑上打开，暂停、跳转、音量、字幕和音轨在 MPV 中控制。
播放状态读取 MPV 的实际位置与暂停状态。

已移除 HLS 转码输出、HLS 服务和网页内嵌播放器。原始网络媒体链接仍可直接交给 MPV。
旧设置中的 HLS 自动迁移到 MPV；显式请求 HLS 输出会报错。
设置保存中的 `interpolationModel is not defined` 已修复，模型固定为 DistilDRBA v2_lite。

## 在线搜片与选集

在 WebUI 顶栏点「搜索」，选择哔哩哔哩、腾讯视频、爱奇艺、优酷或芒果 TV。搜索片名后点封面进入选集，按每 50 集切换范围，支持跨范围勾选和全选本组。也可输入「凡人修仙传 200集」或粘贴官方播放链接。选中一集可打开官方播放页，选中多集可批量加入列表或加入后播放首个选中分集。芒果 TV 优先使用平台搜索；接口受限时使用网页索引定位官方作品页，Bing 未命中时再查 360 和搜狗，按官方页片名过滤无关作品；封面和分集仍来自芒果 TV。

顶栏「解析接口管理」直接填写完整接口链接，例如 `https://example.com/api/?4k&key=…&url=`，播放时自动在末尾拼接经过编码的官方播放地址。可另填备用接口链接，在 DASH 分片不可读时回退；留空关闭回退。支持自定义 HTTP/HTTPS 接口，无需单独填写密钥。配置保存在本机 `var/resolvers.json`，原 Coffee / VIP 密钥配置自动转换为完整链接。

选择播放时会重新解析官方链接，同一播放会话内拖动进度时复用直链。B 站普通视频页（`/video/BV…`、`/video/av…`）也会走配置的解析接口，不会直接交给 ffprobe；分 P 参数 `p` 会保留，分享跟踪参数会移除。B 站番剧分集自动使用该集的官方弹幕。

搜索和选集隐藏预告、先导片与抢先看内容。默认优先请求 4K，没有 4K 时使用接口返回的较低清晰度。

平台搜索与分集接口参考 [danmu_api](https://github.com/huangxd-/danmu_api/tree/main/danmu_api/sources) 和 [Bilibili API Collect](https://github.com/SocialSisterYi/bilibili-API-collect)。

## GPU 缩放后补帧

网页勾选「缩小到 1080P 后补帧」，下次播放生效；CLI 使用 `--scale-1080p`。
按比例适配 1920×1080 边界，不拉伸、不放大小片源；3840×2160 → 1920×1080，3840×1632 → 1920×816。
输出尺寸对齐到偶数，模型填边与可见尺寸分开处理。

缩放采用 [FFmpeg CUDA Lanczos-2](https://github.com/FFmpeg/FFmpeg/blob/447b72d90f2c0738c973e33532cfd325e2f3c9a5/libavfilter/vf_scale_cuda.cu) 的窗函数，缩小时扩展采样范围抑制混叠。
缩放融合到现有 CUDA YUV→RGB 转换中，原始帧和补帧均输出同一尺寸，保留 NV12/P010 位深与色彩元数据。
不下载像素到 CPU，不新增 Python/FFmpeg 视频管道。缩小分辨率有信息损失，不承诺数学无损。

## 弹幕

弹幕搜索、解析、缓存、逐集来源覆盖与已有网页资源均保留，现已接入原生 MPV。
控制台的「MPV 弹幕设置与来源」可调整开关、透明度、字号、区域、速度和延迟，播放中即时同步；当前集可保存 Bilibili 番剧分集链接，清空后恢复原有来源/自动匹配。
MPV 按 **D** 临时显示/隐藏弹幕。弹幕跟随暂停、跳转和播放倍速，使用独立的第二字幕轨保留主字幕。
弹幕生成带 `\move` 的 ASS，由 MPV/libass 按视频输出帧率渲染；例如 30 FPS 片源补帧 3 倍时随 90 FPS 视频更新，没有 Lua 30 FPS 绘制限制。
沿用「手动来源 → 自带 olink → 保守自动匹配」顺序，加载失败不阻断播放。图片表情在 ASS 中使用 alt 文本或方框占位，不执行远程 HTML。
实现参考 [mpv-dandanplay-danmaku](https://github.com/Cryspia/mpv-dandanplay-danmaku) 的原生 ASS 第二字幕轨，以及 [uosc_danmaku](https://github.com/Tony15246/uosc_danmaku) 的来源与播放时间分离设计。

## URL 协议

支持 `ush://MPV?<gzip-base64 MPV command>` 和 `mpv://<percent-encoded HTTP/HTTPS URL>`。
协议请求会加入播放列表，在网页点击播放即可。

```bat
runtime\python.exe run.py protocol install --force
runtime\python.exe run.py protocol uninstall
```

协议可携带独立音频、Origin、Referer、Cookie、User-Agent、代理、标题和起始位置。
本地文件请通过 CLI 或网页添加。

## 播放启动耗时

项目放在网络共享目录时，可显式准备本机播放运行文件缓存：

```bat
runtime\python.exe tools\stage_native_runtime.py
```

运行文件复制到 `%LOCALAPPDATA%\rife\local-player`，校验后记录在 `var/native-runtime.json`。
后续启动自动选择本机副本，原始文件版本改变或副本缺失则回退原目录；重新执行命令更新缓存。
模型、引擎、播放器配置仍沿用原位置。此缓存约占 1.5 GB 本机空间，不复制约 2 GB 的引擎构建资源库。
设置 `RIFE_NATIVE_RUNTIME_DISABLE=1` 可临时停用。

交替比较原始目录与已准备的本机运行文件，保持能力检查缓存开启：

```bat
runtime\python.exe tools\benchmark_startup.py --runtime-comparison --runs 5 --sample-seconds 3 --output var\startup-benchmark-runtime-comparison.json
```

固定当前播放列表条目从 0 秒开始，交替测量能力检查缓存关闭／开启各 5 次：

```bat
runtime\python.exe tools\benchmark_startup.py --runs 5 --sample-seconds 10
```

此命令实际打开 MPV，每轮结束停止播放，并更新正常续播记录。运行时不要同时操作播放器或切集。
结果写入 `var/startup-benchmark.json`，含首帧 trace、短时掉帧计数、音画同步差和输出帧率。
播放中暂停的样本不能用于稳态性能结论；这些短样本也不能代表整集表现。
`RIFE_MPV_CAPABILITY_CACHE=0` 可强制重复能力检查以进行对照；默认按播放器和 DLL 文件版本复用检查结果。

每次网页播放／跳转及 CLI 播放自动生成 `var/startup-timing/<trace_id>.jsonl`，
父进程的解析、探测与播放子进程通过同一个 trace 关联。记录不包含媒体链接、请求头和解析密钥。
播放子进程首次观察到 MPV `playback-restart` 后输出 `[startup]` 排名，网页启动时写入
`var/webui.log`；该事件作为首帧就绪的近似，不是显示器实际呈现时间。轮询最多额外引入约 50 ms 观测延迟。

```bat
runtime\python.exe -m rife.timing
runtime\python.exe -m rife.timing var\startup-timing\<trace_id>.jsonl
```

默认查看最近更新的报告；并发播放时可指定 trace 文件。`exclusive_ms` 为扣除嵌套阶段的独占耗时，
排名按此列排序；`inclusive_ms` 为含子阶段的总耗时，不能再与子阶段相加。
同名阶段累计显示尝试数和失败数，可看出主备解析与 FFprobe 重试的总成本。
`uninstrumented_ms` 为阶段外时间，较大时不应把最大已测阶段直接视为全部等待的根因。

重点阶段：`resolver_request`、`dash_manifest`、`ffprobe`、`validate_mpv`、
`stop_previous_stream`、`worker_boot`、`gpu_identity`、`file_hash`、`onnx_export`、
`tensorrt_build`、`mpv_open_to_first_frame`。最后一项包含 MPV 打开媒体、缓冲及原生滤镜初始化。
`outcome=first_frame` 才表示观察到首帧就绪；
`request_failed`、`no_first_frame` 和 `incomplete` 不代表启动成功，`pending` 表示未结束阶段。
首次遇到新尺寸可与同片第二次启动对比，确认冷引擎构建是否为瓶颈。
报告保留在本地，不自动删除，可按需清理 `var/startup-timing/`。

### MPV 内部分段

更新后重启 WebUI 并重新播放，使用相同 `rife.timing` 命令即可看到 `[mpv]` 分段，无需重编译 MPV：

- `script_loaded -> start_file`：计时脚本加载到开始处理媒体。
- `start_file -> file_loaded`：媒体打开及轨道加载区间，可能包含网络、清单、解复用和初始化，不能当作纯网络耗时。
- `file_loaded -> video_reconfig`：若事件按此顺序发生，为轨道加载到首次视频重配置通知的区间。
- `video_reconfig -> playback_restart`：到首次播放恢复的剩余等待，可能包含解码、滤镜、缓冲及渲染准备。
- `before_script_and_observation_overhead`：上述 MPV 事件区间之外的启动与 Python 观测余量，不是纯进程创建时间。

事件按实际收到的顺序展示，`video_reconfig` 只是重配置通知，不保证是滤镜初始化完成点。
此分段使用 MPV 单调时钟，不与 Python 时钟直接相减；首帧信号文件写入和轮询成本计入观测余量。
这些区间属于原有 `mpv_open_to_first_frame`，不能再加到总启动耗时。
旧报告没有这些事件，不能事后补算。

更深一层的 `[mpv-native]` 需要重新编译并替换 `distildrba_cuda.dll`（使用现有
`tools/build_native_mpv.ps1` 或原生安装构建流程；仅更新 Python/Lua 不会更新 DLL）。
新版 DLL 会测量 CUDA 上下文／流准备、NVRTC 内核编译及模块加载、TensorRT 插件、引擎文件读取、
运行时创建、引擎反序列化、执行上下文创建、GPU 缓冲分配及张量绑定。
这些计时在已有原生调用之间采样，不额外同步 GPU；启动结束后才写一次独立文件。
它们是 CPU 墙钟调用耗时，不是 GPU profiler 数据，不包含 DLL 加载前的工作或首次推理。
原生阶段与 MPV 生命周期区间重叠，仅作归因，不再加入顶层排名。
未更新 DLL 时报告会明确显示 `unavailable`，不会把缺失数据记成 0 ms。

## 项目结构与验证

- `rife/`：原生播放、会话、网页接口、协议与弹幕处理。
- `native/`：MPV 滤镜及 CUDA/TensorRT 后端。
- `web/`：MPV 控制台与保留的弹幕资源。
- `runtime/`：便携 Python、FFprobe、模型依赖和播放器，不纳入版本控制。
- `var/`：播放列表、日志与会话状态。

```bat
runtime\python.exe -m unittest discover -s tests
node tests/test_web_requests.js
node tests/test_mobile_ui.js
node tests/test_target_fps_ui.js
node tests/test_mpv_danmaku_controls.js
```


### 进度条缩略图

MPV 的 uosc 进度条支持鼠标悬停画面预览，使用项目内附带的 thumbfast。
本地文件和可定位的 HTTP/HTTPS 视频均启用；网络请求头与代理自动继承。
预览按需生成，最大 320×180，闲置 15 秒后释放预览进程；主播放补帧不受预览滤镜影响。
首次悬停或网络跳转可能需要短暂等待。不支持定位的直播流不显示缩略图。
连续悬停时合并 HLS 定位请求，只处理最新位置，并复用已生成的当前预览。HLS 预览从目标附近的分片取帧，分片边界处的画面时间可能和鼠标位置略有偏差。

静态单文件 DASH（SegmentBase）按原清单拆出视频与音频地址交给 MPV，保持原始分辨率和音轨，
避免 DASH 解复用器在未缓存位置 seek 卡住；thumbfast 直接读取同一视频轨。
实现参考 [yt-dlp 的 Bilibili DASH 分轨](https://github.com/yt-dlp/yt-dlp/blob/master/yt_dlp/extractor/bilibili.py)
与 [MPV 独立音轨加载](https://github.com/mpv-player/mpv/blob/master/player/loadfile.c)，预览沿用
[thumbfast](https://github.com/po5/thumbfast)。
清单选轨和媒体信息在同一次播放会话中复用，启动子进程及网页跳转不重复解析和探测。
没有视频下载、重封装或 Python 像素管道，主播放仍走 NVDEC → CUDA/TensorRT → Vulkan；
独立缩略图进程的软件缩图不计入主播放的 GPU 零拷贝路径。
动态 DASH、加密清单、多 Period 和 SegmentTemplate 保留 MPV 原生解复用。


## 本地 MPV / 手机播放（互斥出口）

重启 WebUI 并刷新页面，在播放出口中选择本地 MPV 或手机播放，然后点击播放。两种出口互斥，切换在下次播放/跳转生效。本地默认目标130 FPS，手机默认70 FPS，分别保存；实际按片源选择整数补帧倍率。

手机模式使用 rife 定制 APP：输入服务端 IP（默认端口 10000），自动跟随当前播放、换集和跳转。服务端通过专用控制协议与连续 HTTP MPEG-TS 提供 HEVC Main10/AAC；无需复制链接。源字幕和弹幕由 MPV 侧文件显示，设置仍在电脑 WebUI 调整。

服务端对片源只执行一次视频解码/补帧。8-bit NV12 输出 H.264；10-bit SDR P010 保持原位深，使用 GPU 帧复制和 HEVC Main 10 编码，不再进行 P010→NV12 转换。FFmpeg 复制压缩视频并把音频转 AAC，输出 HLS。仍需编码传输，HLS 有缓冲延迟；HDR 色调映射未接入。

手机模式使用 rife 定制 APP：输入服务端 IP（默认端口 10000），自动跟随当前播放、换集和跳转。服务端通过专用控制协议与连续 HTTP MPEG-TS 提供 HEVC Main10/AAC；无需复制链接。源字幕和弹幕由 MPV 侧文件显示，设置仍在电脑 WebUI 调整。
