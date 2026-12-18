# 本地 MPV：复用 CUDA 缩放帧（2026-12-18）

native/backend.cpp：用现有两个 Surface 按源帧 sequence 奇偶交替存储。相邻帧对共用一帧，同对多次补帧复用两帧；fraction=0 只需要第一帧。前提是同一 backend 固定尺寸/格式，同 ID 同像素；vf_rife_cuda.c 在 reset 时 sequence += 2。没有新增显存面、保留解码器引用或移除完成同步。手机共用后端，未做手机实测。

RTX 3080 Ti，v4.25，7/2，NVDEC → CUDA → gpu-next/Vulkan，640×360 窗口。旧/新同源编译参数 g++ -std=c++17 -O3 -static -shared -DRIFE_CUDA_BUILD；仅测量版本用 steady_clock 包围 render 到流同步结束，前 140 次不计时间。交替 AB/BA/AB，关闭审计、音频和字幕，untimed，无丢帧调度。下列数值为每轮累计毫秒，包含 CPU、等待和 GPU 工作，不是单 kernel 时长或屏幕帧率。

- 3840×2160 → 1920×1080，24 FPS testsrc2 H264 NV12 72 帧，252 次 render，每轮计 112 次。旧 888.3548 / 861.0468 / 859.2788，新 608.9666 / 637.5435 / 634.5114。缩放调用 504 → 72（含预热）。
- 1920×1080 → 1280×720，23.976 FPS HEVC P010，167 秒精确起播，1131 次 render，计 991 次。旧 4606.1803 / 4664.1218 / 4633.8975，新 4073.6798 / 4069.7657 / 4039.939。缩放调用 2262 → 324。
- 独立 CPU 回读审计：4K 缩放 252、P010 缩放 231、NV12 4× 缩放 101、P010 原尺寸 231 帧；逐帧比较 SHA256、顺序、epoch、phase、时间戳、时长、尺寸和格式，零差异。安装版再核对 4K 252 帧通过。
- 原尺寸 1080p 基线：独立播放器 --framedrop=no，音轨静音，5–66 秒 62 个有效样本，滤镜估算 83.914–83.922 FPS；不能据此推断默认丢帧策略或节电幅度。

本机证据、临时基准脚本及原 DLL：%LOCALAPPDATA%\rife\build\mpv-perf-1218（original-rife_cuda.dll）。诊断采样按需由父进程设置 RIFE_PERFORMANCE_SAMPLE=1。下一轮优先测原尺寸默认呈现模式下的帧间隔和整卡功耗。
