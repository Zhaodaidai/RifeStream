# 原生 CUDA RIFE 替换

2026-12-08。桌面设置统一为 `model`（rife-v4.25 / rife-v4.22-lite）、`max_source_fps`（默认 30）和 `interpolation`（2x / 2.5x / 4x，默认 2.5x）。原帧率大于上限时使用 1/1 直通；等于上限仍补帧。旧 DistilDRBA 配置自动迁移，两端目标帧率字段不再使用。保存的改动在下次播放或切集生效。

本地：NVDEC CUDA 硬件帧 → libaji CUDA 原生 RIFE → CUDA NV12/P010 硬件帧 → MPV gpu-next/Vulkan。传入现有 CUDA 上下文和设备帧指针，保留输出硬件帧池、显存同步和颜色元数据。主路径不上传/下载 CPU 像素，不经 NVENC、网络或有损重编码。原有显式审计开关是测试用回读，默认关闭。

手机：同一补帧器 → NVENC → 连续 HTTP MPEG-TS/AAC → 既有 Android APP。独占手机出口逐帧编码，移除旧手机 FPS 限制器，不再通过诊断队列丢弃启动时的帧。NVENC 仍采用独立 GPU 输入池，不传 CPU rawvideo。

复用用户提供的 Frelio aji.dll、aji_trt.dll、nvinfer_11.dll、cudart64_13.dll 与两份 FP16 ONNX。第三方加载依赖保留；cached-only policy 2 禁止引擎构建/回退，必须看到所选模型的 Native kernels 日志才接受配置。原 TensorRT 10、trtexec、NVRTC、cuBLAS 12、DistilDRBA 权重与引擎缓存已移出程序目录，存入回滚档案。

RTX 3080 Ti 实测：48 项 Rust 测试通过、5 项条件测试忽略；80 组原生时间戳/EOF/缩放/重置检查通过，帧分发回归通过。两种模型均通过 8-bit/10-bit 原生 GPU 推理，另测 GPU 缩放。本地 MPV 两次实播确认 NVDEC 与 gpu-next 全链路 cuda[nv12]/cuda[p010]。手机路径 8 组 640×360 短片经过真实 NVENC、HTTP MPEG-TS 读取与音视频解码，包括 24→48/60/96、23.976→60000/1001、30→120 和 60 FPS 超阈值直通。未连接实体手机，本次未宣称 Android 真机或长时压力测试完成。

证据索引：E:/rife-revisions/native-rife-20261208-093038/VERIFICATION.txt；逐帧与元数据结果见同目录 integration-results.json、phone-*.stdout.txt 和 local-*.log。首次集成发现旧限帧器误丢帧、诊断队列启动丢帧，修正后以上 8 组通过。Clippy -D warnings 检出了 controller.rs、danmaku.rs、server.rs 的三处既有风格告警，未扩大本次补帧替换去修改这些代码。


## 未缓冲跳转的进度修复

本地 status.lua 在 seek 等待网络数据时不再将 MPV 的 time-pos（请求目标或临时 0）直接作为已播放进度。seek/ seeking=true 锁住确认位置，seeking=false 不提前解锁；playback-restart 后从 playback-time 提交新位置。paused-for-cache 期间也不持久化过渡值；shutdown 保存最后确认位置。状态 JSON 新增 seeking、buffering 标记。start-file 和队列会话切换清除旧确认状态。

确定性复现：旧脚本在等待跳转时状态变为 600，过渡阶段历史被写为 0，跳转中退出历史为 800；修复后这三项分别保持 10、10 和最后重启确认的 601。真实 HTTP Range 测试将 120 秒视频跳到 90 秒未缓存区域，服务器延迟两秒返回，基线提前报告目标 90，修复后在重启前保留确认位置，恢复后更新至约 90.28 秒；两轮退出码均为 0，硬件路径继续 NVDEC/CUDA RIFE/gpu-next。证据在同一四角色目录的 seek-buffer/；该复现使用本地受控 HTTP 服务，不依赖外站。


## 播放列表原片：10 分钟起播后连续往更早位置跳转

按用户明确的完整流程重新复现：从播放列表《全金属狂潮》S01E01 原始 HTTP 文件的 600 秒开始，RIFE 4.22 Lite、2×、1440×1080 CUDA 输出、音频、Rust 播放接口和 MPV 队列/状态脚本均保留。连续回退 540→450→360 秒，在第三次请求时原版直接显示 1369.952 秒（片尾）。日志先出现 Stream ends prematurely，随后 HTTP 500；之前的状态脚本修复不能解决该传输故障。

pipeline::start 的本地模式现在传入 stream-lavf-o：reconnect=1、reconnect_on_network_error=1、reconnect_on_http_error=5xx、reconnect_max_retries=4、reconnect_delay_max=2、reconnect_delay_total_max=8、respect_retry_after=0。重试同一字节偏移，队列内重载沿用同一 MPV 进程选项。未启用 reconnect_at_eof，不把真正结束变成循环，不改变 CUDA 推理/渲染接口。

修复后真实原片完整链路连续回退 84 次，无误到片尾；另经只转发原片字节的本地 Range 代理，对首次 Range 请求注入 HTTP500，41 个范围恢复重试并完成 21 次跳转。证据：同一角色目录 playlist-seek/stress-baseline.events、stress-baseline.mpv.log、stress-modified.events、injected-modified.events 和 injected-http-requests.json。49 项 Rust 测试通过、5 项条件测试忽略。已有运行实例须关闭并重启服务端及本地 MPV，才能使用编译进新版程序的重试参数。持续性网络故障超过重试预算仍可能失败，不宣称任意服务端错误都能恢复。
