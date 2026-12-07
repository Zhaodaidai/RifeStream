# 补帧后 GPU 帧双出口设计

日期：2026-12-06。状态：原生 GPU 帧分发及诊断空消费者已接入源码；手机编码、音频旁路与推流尚未实现，双出口尚未完成真机验证。

## 目标与不可偏离的边界

- 同一播放会话只解码一次、执行一套 DistilDRBA v2_lite / TensorRT 补帧，再对补帧后的 GPU 帧分流。
- 本地出口继续使用定制 MPV 的 CUDA/Vulkan 互操作及 gpu-next，直接消费补帧结果，不经过 NVENC、网络和二次解码。
- 手机出口独立消费同一批补帧结果，通过 NVENC 编码和流媒体分发播放。编码压缩仅作用于手机分支。
- 不改为“手机和本地 MPV 都拉编码流”，不录屏，不新增第二套解码/补帧实例，不传输 CPU rawvideo 管道。
- 本地画质优先：默认保留片源可见分辨率、支持范围内的位深和色彩元数据；不因手机能力开启共享的 1080P 缩放或降低本地补帧倍率。
- “极致画质”指本地无额外有损编码，不宣称模型、色彩转换、渲染或现有支持边界数学无损。本轮不扩大 HDR、隔行或动态分辨率支持。

## 架构决策：先保留 MPV 作为会话宿主

不先重写播放器，也不先抽离独立媒体处理进程。沿用现有 MPV 解封装、NVDEC、原生补帧滤镜和本地呈现，在滤镜最终输出处增加同进程原生帧分发器。Python/WebUI 只负责控制，不接触逐帧像素。

```text
片源 → MPV 解封装 / NVDEC → CUDA 预处理 → TensorRT v2_lite
                                             ↓
                                完整输出序列（原始帧 + 生成帧）
                                             ↓
                           GPU 帧分发器（引用、PTS、完成事件）
                                  ├── 本地：原尺寸 GPU 帧
                                  │       → MPV CUDA/Vulkan → gpu-next
                                  └── 手机：有界异步队列
                                          → 独立 GPU 缩放/色彩适配（必要时）
                                          → NVENC → 封装/分发 → 手机
音频：MPV 本地播放；另一路音频包/样本 → 手机封装，同源时间轴
```

分流点必须覆盖原始帧直通及全部生成帧，不能只挂在 TensorRT enqueueV3 后。候选代码点为 native/mpv/vf_distildrba_cuda.c 的 process() 最终输出路径、interpolate() 原帧引用路径，以及 native/backend.cpp 的完成边界；具体接口待实现时确定。

## GPU 帧契约与所有权

帧分发已实现 session_id、epoch、sequence、pts、duration、frame_ref；可见裁剪、像素格式、位深及颜色元数据随独立 mp_image 引用保留。ready_event 字段预留为空，producer_stream/cuda_context 与 ready 表示现有生产依赖，尚未实现 CUDA 事件化发布。

生成帧沿用后端同步完成边界，ready=true；原帧直通保守标记 ready=false，并携带解码 stream。当前空消费者不读取 GPU 像素；后续编码分支必须先实现原帧解码依赖等待，不能把空事件当作完成通知。

- 生产者发布前建立像素完成依赖；本地和编码分支各持独立引用，所有消费者完成后才允许复用帧池槽位。
- 手机队列持有真实硬件帧/资源引用，不能借用滤镜栈变量、裸指针或已经归还的输出缓冲。
- 保留当前安全同步作为首版基线。引入 ready_event 时必须同时验证推理到渲染、推理到编码、编码结束到回收三个边界；不能只删除 cudaStreamSynchronize。
- NVENC 输入资源注册、映射、编码完成与解除映射必须有明确所有权。允许编码分支在显存内复制到自己的输入池，不以“零复制”为由长期钉住本地帧池。
- GPU 队列和帧池均设帧数、字节数与最长持有时间预算；预算依据实际分辨率、格式和设备显存配置，不预先承诺固定并发量。

## 本地优先与手机背压隔离

- 手机关闭时不创建编码器、网络会话或手机持帧队列，保留现有本地路径。
- 手机提交为非阻塞操作；队列满时淘汰尚未送编码的旧帧，释放引用并记录丢帧，不阻塞 MPV 输出。
- 已提交编码的帧等待硬件完成再释放。分支退出先停止接收，再清理待处理帧，最后等待在途任务安全回收。
- 原始/插值帧选择按 PTS 调度；必要时手机单独限帧或缩放，不修改共享补帧结果、本地分辨率和本地时间戳。
- 不承诺共享 GPU 时绝对零性能影响。持续影响本地呈现时先降低手机分支负载；仍不满足本地预算则关闭手机分支并报告原因。
- NVENC 初始化、网络或客户端故障只将手机分支置为 failed，不停止本地播放。共享解码或补帧核心失败仍按现有显式失败策略处理。

## 时间轴、音频与播放控制

- 两个视频出口继承相同源 PTS 和 duration；手机分支根据同一时间轴封装，不能以发送时间重新生成视频时钟。
- 音频不能从补帧帧中获得。需在 MPV 解封装/音频管线增加独立接口，取得携带时间戳的包或样本；兼容时透传，不兼容时仅手机分支转码。本地音频路径保持。
- 播放暂停、seek、切集属于共享会话控制；手机单独断开只取消订阅。首版不提供两端独立选片/seek，也不承诺两端逐帧同步呈现。
- seek/切集递增 epoch，淘汰未提交旧帧并拒收旧回调；在途资源完成后回收，重置模型上下文和手机音视频时间基准。
- 新时间段从可解码关键帧启动，更新初始化信息/不连续标记；禁止旧音频或旧编码包混入新会话。
- 本地窗口关闭视为结束共享会话；“关闭本地窗口后手机继续播放”的无窗口宿主属于后续范围，不在首版暗中改变生命周期。

## 手机传输决策

首版采用 H.264 + AAC + HLS，目标为浏览器兼容与常规观看，不承诺低延迟；手机能否稳定解码目标分辨率/帧率须实机验证。按设备能力限制的尺寸/帧率只作用于手机分支。

分发侧可以使用独立封装/服务组件，但只能接收压缩音视频及控制消息，不能再次解码或补帧。若封装需要取出压缩码流，不把这类小于原始像素的数据传输误称为逐帧 rawvideo 往返。

HLS 使用有界分片保留和会话隔离，seek 后更新播放地址/清单时间段并清理旧内容。当前项目已移除 HLS，恢复分发和浏览器播放是待实现的新工作，不宣称现有接口可用。

WebRTC 低延迟输出、H.265/AV1、互联网穿透、多档自适应码率、账号鉴权均不在首版实现范围；默认仅受限局域网访问，不直接暴露公网。

## 实施顺序与验收门槛

1. 基线：固定 GPU、片源、模型/引擎、倍率、渲染配置和测试片段，记录本地帧输出校验、色彩/位深、呈现掉帧、P95/P99 耗时及峰值显存。
2. 帧分发：只添加契约、引用和生命周期测试；手机出口先用空消费者，不改现有本地同步。验证原帧与生成帧完整性、禁用分支无残留资源。
3. 编码：接入独立输入池和 NVENC，验证同输入下本地 GPU 输出像素与基线一致，手机输出帧序/PTS 正确，无第二套解码和推理。
4. 音频与分发：接入音频时间轴、HLS 与手机播放器；验证实际手机音画同步、连接/断开及长时播放。仅视频文件编码成功不算完成。
5. 隔离：注入慢客户端、断网、编码失败、连续 seek/切集和反复启停；验证本地不等待手机队列、旧 epoch 不泄漏、资源有界且可回收。
6. 优化：前述全部通过后再尝试事件化、多流或 CUDA Graph；每项独立对照基线，不以异步调用提交耗时冒充 GPU 完成耗时。

实施前在同一基线机器锁定本地呈现 P95/P99、掉帧、显存及音画误差的具体数值预算；本设计尚无实测值，不编造阈值或性能提升。硬性门槛为本地不经有损编码、无手机分支引入的本地像素变化、资源预算内有界运行、手机故障不牵连本地；未满足性能预算时手机分支降级或停止。

## 当前完成与下一步

已完成源码：在 process() 输出汇合处发布完整帧序列；本地仍直接交给 MPV。新增独立帧引用、有界队列、帧数/字节/队龄限制、队列竞争时直接丢弃手机副本、reset epoch 清理及空消费者线程退出。原帧、生成帧和尾帧均进入分发点。原有同步和 TensorRT ABI 保持。

CPU 模拟验证覆盖：原有调度、分发元数据/引用、慢消费者队列淘汰、在途引用预算、队龄过期、reset、线程创建/引用分配失败、反复启停与 ASan/UBSan。模拟指针/时间戳校验不等于 GPU 像素一致性或性能验证。

待完成：第 1 阶段真实 GPU 画质/性能基线、第 2 阶段 Windows 原生产物编译与实播、NVENC、音频旁路、HLS、手机播放和故障注入真机验证。当前 Linux 环境的 nvidia-smi 无法连接驱动，不能给出真实 FPS、P95/P99、显存或本地画质实测结论。

### 诊断开关（不是手机播放开关）

默认不设置 DISTILDRBA_FRAME_SINK，不创建分发器或线程。重新构建原生 MPV 后，可在启动服务或 CLI 的终端设置：

```bat
set DISTILDRBA_FRAME_SINK=null
set DISTILDRBA_DISPATCH_MAX_FRAMES=4
set DISTILDRBA_DISPATCH_MAX_MIB=64
set DISTILDRBA_DISPATCH_MAX_HOLD_MS=100
runtime\python.exe run.py stream "D:\video\input.mkv"
```

以上为可调初值，不是已通过实机预算的数值。上限分别为 8 帧、16384 MiB、10000 ms；会话 ID 使用现有 DISTILDRBA_NATIVE_SESSION。非法预算或缺失会话 ID 时只拒绝诊断分支，并记录错误，本地继续。null 只释放引用，不编码、不生成媒体地址、不启动网络服务。

预算包含排队及已取出但尚未完成的帧引用。字节数按 pitch 和硬件帧池高度估算，限制的是分支持有的表面引用，不代表解码池/驱动总显存。退出时 MPV 日志输出 published、consumed、dropped、busy_drops、peak_frames 和 peak_bytes，供随后基线对照；普通逐帧路径不写磁盘日志。

源码验证：python3 -m unittest discover -s tests -p test_native_mpv.py；RIFE_TEST_SANITIZERS=1 python3 -m unittest discover -s tests -p test_frame_dispatch.py。Windows 真机仍需按上文第 1、2 阶段验收后才能推进编码接入。

下一步完成第 1、2 阶段真机门槛，再进入第 3 阶段 NVENC；不先重写播放器、不把本地 MPV 改成拉编码流。


### Windows 实机推进（2026-12-06）

RTX 3080 Ti 12 GiB、595.79 驱动；MSYS2 原生 MPV 构建成功并已安装。CUDA/TensorRT DLL 与 ABI 保持现状。固定输入为 4 秒 1440×1080、24 FPS H.264 测试图，v2_lite、2 倍补帧，NVDEC → CUDA/TensorRT → gpu-next/Vulkan 实播通过。

空消费者 published=192、consumed=192、dropped=0、busy_drops=0、peak_frames=1、peak_bytes=2506752。这是分支引用预算，不是总显存。BASELINE、MODIFIED、ROLLBACK 与新版关闭分支均 exit 0，保持 1440×1080 CUDA/NV12、BT.709 limited 输出；首张视频截图文件 SHA256 相同，只证明该采样画面一致，不等于全帧 GPU 像素验证。

旧预编译 MPV 对照启动 exit 1、播放日志为空，原因未确认；基线改为从保存的分发前滤镜源码，在同一构建树和依赖下重建。ROLLBACK.sh TARGET_EXE --windows-machine 在独立修改版副本实际执行，恢复基线哈希后实播通过。新版运行文件保留。

20 项原生测试通过；分发夹具修正 Windows 的 setenv/unsetenv 适配后通过，Windows CRT 空字符串代表删除变量，该项仅在 POSIX 验证；本轮未运行 ASan/UBSan。探针初版 video-pts 属性无数据，已改 time-pos；回滚初版缺 MSYS 工具 PATH，已修正 login shell；文档读取默认 GBK 失败已改显式 UTF-8。失败不计入通过结果。

证据见 var/gpu-dual-output-design/windows-machine/。尚缺正式 P95/P99、持续掉帧、总显存峰值、全帧像素及 seek/长期压力验证。手机 NVENC、音频旁路和 HLS 尚未实现，继续按上述门槛推进。


### 循环、seek 和完整片段画面对照（2026-12-06）

继续复用同一四角色，本轮只增加诊断探针与证据，不改帧分发或 TensorRT 生产代码。BASELINE、MODIFIED（DISTILDRBA_FRAME_SINK=null）、ROLLBACK 各运行约 35 秒；循环播放同一固定片段，均完成 3 次精确 seek、1 次暂停/恢复并正常退出。它们是短时压力对照，不能称作长时稳定性验收。

| 指标 | BASELINE | MODIFIED | ROLLBACK |
| --- | ---: | ---: | ---: |
| 进程退出码 | 0 | 0 | 0 |
| 呈现丢帧计数的采样最大值 | 2 | 0 | 2 |
| 解码丢帧计数的采样最大值 | 0 | 0 | 0 |
| 整卡显存采样峰值 MiB | 1437 | 1787 | 1704 |
| 三次 seek 请求到 playback-restart 毫秒 | 221.336 / 37.982 / 123.514 | 217.078 / 49.155 / 312.793 | 225.927 / 41.585 / 200.241 |

计数可能在 seek/循环时复位，采样最大值不是全程累计丢帧。整卡显存包含桌面/其他应用与驱动缓存，既不是进程独占显存，也不能由三轮峰值相减推算分发开销。三次 seek 不足以估计可信 P95/P99，更不能当作 GPU 推理时间。开启分支本轮 published=1778、consumed=1778、dropped=0、busy_drops=0，peak_frames=1、peak_bytes=2506752。回滚在修改版独立副本上执行成功，恢复 f71cf1bc34fec9e4d7666c7d447a0350a5464d9c44d7998771328f9c5c87aa6b 基线 SHA256。

画面对照使用 screenshot-sw=yes、video-sync=desync、关闭渲染插值，逐步暂停采集固定片段开头的 48 个连续输出帧。两版 PTS 序列和对应 PNG SHA256 全部相同，覆盖 0 至 0.979167 秒的原帧与生成帧。该诊断明确执行 CPU 回读；正常产品播放仍为原 GPU 路径。它验证同一截图转换后的帧输出，不等于对全部 CUDA 表面/色彩格式逐字节验证，也不扩大 HDR/10-bit 支持结论。

早期默认渲染截图探针：首次两版 exit 3、无截图；改用定时采样后两版虽 exit 0，但时间点未对齐，96 张中 55 张对应哈希不同，不能据此判定生产像素变化。改为软件截图及 desync 后，先 48 帧通过；扩展 192 帧时 0.15 秒周期再次导致时间戳错位，首次完整探针 exit 0 但比较断言 exit 1。改为 0.3 秒周期扩展到 192 张仍出现重复采样，因此完整片段对照未通过；只认可前述单独 48 帧对照。保留所有失败记录。另修正 Windows 不区分大小写导致 rollback.json 与 ROLLBACK.json 重名的问题，命令证据独立保存 rollback-command.json 并重新执行恢复及哈希检查。

证据：windows-machine/soak/、windows-machine/pixels-sw/ 与 windows-machine/pixels-full-stable/；脚本位于 windows-machine/soak.py、pixels_full_stable.py。后续仍需正式呈现耗时 P95/P99、较长片段和更长时间压力、设备/格式矩阵与队列故障注入；当前尚未接入 NVENC、音频或 HLS，不宣称手机可播放。


### 独立目标帧率设置（2026-12-06）

UI 新增“本地 MPV 目标 FPS”和“手机端目标 FPS”，独立持久化字段 local_target_fps（默认 130）和 mobile_target_fps（默认 70），允许 24～240 的整数。旧设置自动使用默认值，部分保存保留另一端值；非法输入在 UI/API 拒绝。设置下次播放生效，重启 WebUI 并刷新页面加载新版本。

本地播放、切集和后端 seek 传递本地目标到 --target-fps；CLI 默认 130，显式 --factor 仍优先。整数倍率为 clamp(floor(目标 FPS / 片源 FPS), 2, 12)，与原生倍率范围一致。目标是倍率选择的上限参考，不是强制精确重采样：24 FPS 在目标 130/100/70 时分别选择 5/4/2 倍，输出 120/96/48 FPS。最低 2 倍可能超过较低目标；极低片源受 12 倍限制。UI 已说明该边界。

手机端目标独立保存并显示为待手机输出接入后生效，本轮不创建编码器或手机播放地址，不把手机目标应用到本地 MPV。后续共享补帧后的手机分支还需独立选帧限速，不能把手机设置再次启动一套补帧。

同输入事务探针：BASELINE 无两个字段且固定 130；MODIFIED 默认 130/70、独立保存 100/60、24 FPS 下目标 130/100/70 得到倍率 5/4/2；ROLLBACK 在独立修改副本执行 --fps-target-before，恢复原字段行为、字面输出和所有四个源文件原始哈希，新测试文件移除，当前工作区保留修改版。233 项 Python 测试完成（7 跳过），UI 默认值/独立提交/焦点保护及请求队列回归通过。

首轮全套测试的 NVRTC 内置 DLL 查找失败，补入现有 runtime/mpv-native 到测试 PATH 后通过，未修改 GPU 代码或 DLL。新增播放入口测试首次误用不存在的 Playlist.add，改用实际 PlaylistItem 夹具后通过。完整命令、stdout/stderr、哈希与回滚记录保留 fps-target/。


### 原生最终输出逐帧校验（2026-12-06）

已解决完整片段截图探针的重复/漏采问题：增加 native/output_audit.h，在 process() 最终输出点观察每张原帧、生成帧和尾帧。DISTILDRBA_OUTPUT_AUDIT 未设置时不创建文件、不分配 SHA/CPU 帧、不执行 GPU 回读，正常本地 CUDA/TensorRT → Vulkan 路径保持。诊断显式开启时将 CUDA 帧复制至 CPU，逐行 SHA256 校验 NV12/P010 有效图像区域，不包含 pitch 填充；同时记录 sequence、epoch、phase、PTS、duration、尺寸与像素格式。readback_hash_ns 包含回读与哈希，绝不是纯 GPU 推理耗时，不用于正常呈现性能结论。

Windows 原生产物已重新编译并安装。固定 1440×1080、24→48 FPS、4 秒片段，当前版本关闭分发（CONTROL）与开启 null 分发（MODIFIED）均记录完整 192 帧，逐帧原始 YUV SHA256、PTS、时长、序号及相位完全一致，覆盖 0～3.979166666666667 秒；相位 0/1 交替，无 GUI 采样重复/遗漏。它证明本测试片段开启分发不会改变帧内容，不扩大 HDR、10-bit 或其他设备验证范围，也不是新旧滤镜算法的全格式等价证明。

同输入 BASELINE 为本轮前原生程序，忽略新诊断变量、无校验 CSV，播放 exit0；MODIFIED 生成 192 行完整记录、播放 exit0；ROLLBACK 在独立修改版 exe 实际恢复本轮前哈希，再以同输入实播 exit0、无 CSV。独立源码副本执行 --output-audit-source-before 也恢复两个修改文件的原始字节并移除新头文件。工作区仍保留新版。

重复输出路径使用排他创建：COLLISION 播放 exit0，原校验文件字节不变，日志明确报告校验失败而本地继续。另一次 seek/循环测试记录 389 帧、epoch 0/1/2/3，sequence 连续，各 epoch 内 PTS 严格递增。关闭诊断后再实播 exit0，日志无校验输出。

233 项 Python 回归完成（7 跳过）；额外带 MinGW 的帧分发夹具通过。启用编译器的全套检查触发既有 timing 测试中文文件名问题（233 项中 1 error、2 跳过），该项不计通过，未改无关计时实现；普通完整回归及本轮真实 GPU/Windows 构建结果单独保留。所有原始命令/输出/CSV/比较结果位于 output-audit/，本轮二进制基线为 output-audit/mpv-before.exe。

本轮闭合完整帧序列一致性缺口，仍未接入 NVENC、独立编码输入池、音频或 HLS。正式呈现性能 P95/P99、长时与故障隔离仍需独立验收；诊断模式有 CPU 回读，不能拿其耗时当作生产性能。后续按原设计接入编码，不使用第二套解码/补帧或 CPU rawvideo 推流。


### NVENC 视频分支首个实机结果（2026-12-06）

用户确认新版本地实播正常后，本轮实现默认关闭的 experimental nvenc_mkv 消费者。分流点仍在 MPV 补帧最终输出：同一次 NVDEC/TensorRT 产出的原帧/生成帧进入有界队列。编码回调在队列锁外执行，排队+在途引用共享预算，慢回调不持生产队列锁，满队列淘汰尚未处理的手机副本；本地直接输出。手机分支独立 CUDA 硬件帧池，等待原始解码 stream 后做 GPU→GPU 复制，再由 FFmpeg libavcodec 的 h264_nvenc 编码，libavformat 仅封装压缩视频。无第二个解码器/补帧器，无 CPU rawvideo；CUDA/TensorRT DLL、ABI、推理同步未改。诊断哈希的 CPU 回读仍须独立显式开启。

目前仅 H.264/NV12、原尺寸视频、8Mbps、低延迟预设、4 个 NVENC surfaces；P010 在编码分支拒绝，不改变本地路径。输出为逐 epoch 独立 Matroska 视频文件，不是手机流。每段从首帧重新编码并关键帧起始，段内相对源 PTS 单调；seek 后旧在途任务只会落在旧 epoch 文件，新的 epoch 新建编码器/文件。帧率选择基于源 PTS 限流，不补造高于共享输入的帧；MPV 源 PTS、色彩属性不改。因整数毫秒封装和可变帧时间，容器 avg_frame_rate 可与目标不同，验证以帧数和实际 PTS 为准。

新增 --mobile-target-fps 默认 70，从 UI mobile_target_fps 经播放/后端 seek 传至实验编码环境，与本地 target_fps 独立。正常 UI 仍不启用实验分支，不生成手机地址，尚待音频、HLS、尺寸适配和手机播放器。临时测试可设置 DISTILDRBA_FRAME_SINK=nvenc_mkv、DISTILDRBA_MOBILE_OUTPUT=绝对路径前缀，文件为 PREFIX.epoch-N.mkv；重复路径拒绝覆盖，父目录必须已存在。仅测试使用，不默认写媒体文件。

RTX 3080 Ti、固定 1440×1080、4 秒、24→48 FPS：BASELINE 不支持 nvenc_mkv、正常本地播放，无编码文件；MODIFIED 192 帧全部编码成 H.264，可完整解码；CONTROL/BASELINE/MODIFIED/LIMIT/BAD_PATH/ROLLBACK 本地每轮 192 帧原始 YUV 哈希和时间戳完全相同。ROLLBACK 在独立修改 exe 实际恢复本轮前 SHA256，同输入无编码文件且正常播放；独立源码回滚恢复本轮前所有修改文件哈希，删除新编码头文件，当前工作区保留新版。

独立限帧：共享 48 FPS、手机设 24，输出 96 帧，limited=96；共享 72 FPS、手机默认 70，输出 280 帧，对应约 4 秒。均以 ffprobe 读帧及 FFmpeg 全解码验证，PTS 单调、首帧关键帧、BT.709 limited 元数据保留。seek 生成 epoch-0/1 两个可独立解码文件，本轮分别 51/176 帧，队列预算 peak_frames=4、peak_bytes=10008576，淘汰 4 个手机副本，本地继续。正常 48 FPS 编码 peak_frames=2、peak_bytes=4995072。这是引用预算而非总显存/编码池总量。

无效输出目录与重复已有路径均只令视频分支 failed，本地完整播放 exit0、哈希不变；已存在文件字节保持。新增夹具验证回调锁外运行、慢消费者期间仍能发布、在途预算和 reset 清理、失败回调停止接收及引用释放。完整 Python 233 项完成（7 跳过），单独 Windows C 分发夹具通过（sanitizer 未执行），UI FPS 和请求回归通过。

工具/实现修正：首版编译 misleading-indentation 警告已修正并重建；编码元数据和 packet duration 补充、退出先等待消费完成再 flush。初次 FFmpeg null 验证默认编码 time_base 在 seek 段发生量化、打印非单调 DTS；源文件 ffprobe 帧 PTS 始终递增。改为 passthrough 且 enc_time_base=1:1000000 后全解码无 stderr，保留初始失败输出。不以中间验证计作通过。

本轮只达到视频编码里程碑，不等于双出口完成。尚无音频、HLS、手机实播；未完成 P010 转 8-bit/缩放、长时及卡死驱动/慢磁盘退出时限等验证。磁盘写与 NVENC 在独立消费线程中，本地提交非阻塞，但线程 join 没有硬超时，异常驱动或永久 IO 阻塞的退出隔离仍是待解决项，不应默认启用。实验媒体文件未做滚动保留，测试外不能长时开启。下一步接入有界媒体分发/音频时间轴并继续隔离验收，保留本地原尺寸呈现。

证据与复现：nvenc-video/probe.py、extra.py、verify.py，最终本轮目录见 nvenc-video/latest.json；各 epoch 文件、原始哈希 CSV、日志及 literal stdout/stderr 均保留。回滚模式 --nvenc-video-before TARGET_EXE（脚本实际调用顺序为 ROLLBACK.sh TARGET_EXE --nvenc-video-before），源码为 --nvenc-video-source-before。


### 互斥播放出口、音频与 HLS（2026-12-06）

本轮落实用户的新约束：UI 的 output 只允许 mpv/mobile 二选一，一次播放只启动所选出口。本地 MPV 目标默认 130 FPS，手机默认 70 FPS，分别保存；目标仍按整数补帧倍率和手机 PTS 限帧选择，不能保证任意片源精确达到目标帧数。切换设置在下一次播放或后端跳转重建会话时生效，不会同时在电脑弹出 MPV 和手机播放。

手机链路已实现：MPV 单次 NVDEC/TensorRT 补帧 → 最终 CUDA 帧分发 → 独立 GPU 帧池与 NVENC H.264 → 回环 TCP 上的压缩 MPEG-TS → FFmpeg HLS。手机模式使用无窗口 null VO、独立 CUDA 解码设备；本地路径仍为 gpu-next。null VO 接收的是 2×2 时钟占位帧，不再触发真实硬件画面的 CPU 回读。手机视频只在 GPU 解码/补帧一次，封装进程对视频使用 copy。

音频当前由 FFmpeg 从同一源地址单独提取音轨并转 AAC（可无音轨），不是读取 MPV 内部音频包，也不是共享一次源解复用；请求头/代理和源起点同时传入，音频从零重定时。后端跳转会重启整条手机会话并生成新地址。浏览器自身暂停不会暂停服务端补帧。HLS 使用约 2 秒切片、6 片窗口与有限删除保留，目录保留最近三个会话；实际延迟受关键帧和播放器缓冲影响，不承诺实时低延迟。

网页内置原生 HLS/hls.js 播放，提供局域网页面链接和按源时间跳转。HLS 静态路由只允许当前有效手机会话的清单/切片，旧会话及停止后返回 404，禁止读取日志和路径穿越。hls.js v1.7.4 随项目本地提供并保留 BSD 许可证，不依赖公网 CDN。构建脚本同步打包 FFmpeg 运行时。

实机证据：真实 GPU 经 HTTP API 手机播放，清单在 streaming 状态就绪；清单及切片 HTTP 200；seek 重建成功且旧地址失效；停止后地址失效。有音轨、无音轨和非零起点定长片段均以生产 CLI 跑通。最终 seek 证据含 H.264 478 包和 AAC 472 包，起始时间差约 21.33 ms，FFmpeg 全解码 exit0 且 stderr 为空。这里只验证所用本地夹具，不将该起始差外推为所有来源全程唇音同步结论。

BASELINE 配置探针拒绝 mobile；MODIFIED 接受 output=mobile 并构造对应 CLI；ROLLBACK 在独立源码副本执行 --mobile-hls-source-before 后恢复同样拒绝行为、全部本轮原文件哈希且移除新增文件。独立 exe 回滚也已执行：BASELINE/MODIFIED/ROLLBACK 本地播放均 exit0，192 帧原始 YUV SHA256 和时间戳完全一致，恢复 exe 哈希等于基线。工作区和已安装 MPV 保留新版。

239 项 Python 回归完成（7 跳过），手机 UI、请求队列与独立目标帧数 JS 回归通过；独立原生分发夹具通过（sanitizer 未执行）。早期 null VO 无 CUDA 设备与非零起点提前断流错误已修正并重建；初始失败日志保留在 mobile-hls/，不能作为通过记录。

边界：尚未在用户的实体手机浏览器验证、未做长时网络及异常驱动退出验收；当前手机仅 H.264/NV12，未接 P010/HDR 转换和缩放，外置字幕/弹幕不烧录进手机画面。需重新启动 WebUI 并刷新页面加载新 UI；同一局域网手机打开界面提供的链接，选手机播放并点视频播放。此节是最新实现状态，覆盖上文历史阶段的“尚无音频/HLS”描述。


### 手机 P010 实机故障修复（2026-12-06）

用户会话 f090628b66024dc7b44d593cfe0177e3 在 HEVC Main 10、2880×2160、391.266 秒起点出现 player exit4。mpv.log 明确显示 CUDA[p010]，编码 0 帧、mobile-video failed；FFmpeg 尚未接到视频。根因是手机 H.264 编码分支只接受 NV12，不是控制台中文乱码；片源地址已经成功打开。

修复 native/mobile_encode.h::distildrba_mobile_open/consume：接受 SDR P010，在手机独立 NV12 帧池上运行 CUDA PTX，按高位 P010 样本转 8-bit，保留原色彩范围/矩阵；同步转换流后再提交 NVENC。NV12 原路径继续 GPU 复制。本地 P010 帧不修改，无 CPU 像素传输、无第二次视频解码/补帧，HDR 色调映射仍不支持。已重新编译并安装 runtime/mpv-native/mpv.exe。

采用用户原始 HTTP 源、相同 391.266 秒起点、4 秒片段、手机目标70和1080p缩放实测：BASELINE player4；MODIFIED player0/mobile0，H.264+AAC HLS 可完整解码，解码 exit0 且 stderr 为空；ROLLBACK 在独立修改版 exe 实际执行 --p010-mobile-before 后恢复基线 SHA256，同输入再次 player4。源码独立副本执行 --p010-mobile-source-before，编码头文件与 README 恢复精确原始字节。工作区与已安装 MPV 保持修复版。

独立 GPU 数值验证覆盖35×9非整块边界、1440×1080亮度和1440×540色度：输出全部样本等于输入10-bit值右移2位，pitch填充和额外行未被改写。该测试显式回读验证数据，生产转换本身全在GPU。NV12生产手机回归 exit0；本地 BASELINE/MODIFIED/ROLLBACK 实播均 exit0、192帧原始YUV SHA256和PTS一致。239项Python完成（7跳过）；独立分发夹具通过（sanitizer未执行）。

第一次回滚复验遇到源站 HTTP500、尚未进入播放器，不计原故障复现；保留失败记录并重试，同源回滚成功复现 player4。文档更新脚本首次使用系统默认GBK读UTF-8 README失败（exit1），改为显式UTF-8后成功，原字节快照保持。证据与命令、原始日志、源码/EXE快照、HLS片段及ffprobe记录位于 var/gpu-dual-output-design/p010-mobile/。本次仅验证所取片段，实体手机浏览器和长时播放仍待验证。本节覆盖前述历史的“手机不支持P010”限制。


### 撤回降位深转换，改为 mpvEx 局域网播放链接（2026-12-06）

按用户要求，先实际执行 --p010-mobile-source-before 和 --p010-mobile-before，恢复 native/mobile_encode.h、README 和 mpv.exe 至 P010 转换前字节。运行中的本项目无窗口手机 MPV 占用 exe 导致首次复制失败（cp: Device or resource busy、exit1）；记录确切进程18748路径及命令后停止该播放器，重试成功，逐文件比较精确相同。未撤销已完成的音频/HLS/独立FPS功能。保留本轮前快照及回滚模式，不覆盖旧证据。

随后实现新的传输方式：native/mobile_encode.h::distildrba_mobile_open 保持源 AVHWFramesContext 的 NV12/P010 软件格式；P010 使用 hevc_nvenc profile main10，NV12 使用 h264_nvenc。consume 根据 P010 的双字节样本复制两张 GPU 平面到同位深独立帧池，无 P010→NV12 kernel，无降位深、无 CPU rawvideo、无第二视频解码/补帧。仍需编码传输，不能把 P010 原始 GPU 帧当网络流；压缩10-bit HEVC在客户端解码后得到P010。源音频单独提取转AAC，FFmpeg对压缩视频copy，HLS结构和生命周期保留。HDR色调映射仍未接入。

web/index.html 删除内嵌 video 和 hls.js 加载，显示只读局域网播放链接、复制按钮和媒体超链接。rife/webui.py::state_payload 新增 mobile_playback_url，为局域网IP、实际服务端口和当前HLS路径组成的绝对HTTP媒体地址；保留 mobile_page_url 控制页面地址和原 mobile_url 相对路径。web/mobile.js 只更新文本/链接，支持Clipboard API及普通HTTP页面的选中复制退路，未就绪/停止/本地出口清空媒体链接。服务端跳转生成新链接，需复制到mpvEx重新打开；浏览器不再加载/解码视频。UI仍互斥选择本地MPV或手机播放，默认目标130/70分别保存。

真实原始地址、起点391.266秒、4秒、手机目标70和1080p缩放测试：本轮BASELINE（前次转换版）player0/mobile0、H.264 yuv420p；MODIFIED player0/mobile0、HEVC Main10 yuv420p10le、1440×1080、48000/1001 FPS并带AAC；ROLLBACK在独立新exe执行 --mpvex-main10-before 后恢复前次转换版精确哈希，同输入又为H.264 8-bit且两进程exit0。新Main10 HLS 379包完整FFmpeg解码exit0、stderr为空。独立源码副本执行 --mpvex-main10-source-before，所有本轮原文件字节/哈希恢复；工作区和已安装MPV保留新版。

局域网绑定HTTP测试从 state_payload 读取完整媒体URL，清单及相对切片可读取；本机MPV gpu-next/Vulkan+NVDEC从该URL播放，日志明确cuda[p010]，exit0；停止后相同URL返回404。首次测试使用null VO无法创建CUDA解码设备，虽然音频导致进程exit0，视频检查失败，因此不计播放通过；保留该日志，改为gpu-next重跑后确认视频P010。测试服务已关闭，证据中的临时端口链接不是当前可用链接。

240项Python完成（7跳过）；新链接UI测试验证无video/Hls、复制两种路径、会话更换和陈旧链接清空，请求队列与FPS回归通过。原有NV12生产手机回归exit0；本地BASELINE/MODIFIED/ROLLBACK均exit0、192帧原始YUV SHA256及PTS一致。本轮证据在 var/gpu-dual-output-design/mpvex-main10/。手机实体mpvEx未测试；需重启WebUI、刷新页面、选手机并播放，然后复制“局域网播放链接”到mpvEx网络入口，不能用控制页面链接代替。本节为最新行为，覆盖上文转换修复/浏览器播放器历史。


### rife 定制 Android APP（2026-12-06）

原始 app 目录保持原字节，定制源码位于 app-rife，安装包位于 dist/rife。APP 名为 rife，包名 app.rife.player.debug；连接页只输入服务端 IP（默认10000端口），保存后下次自动连接，移除启动首页/最近播放导航及媒体扫描。控制器每秒读取 api/state，按会话跟随换集/跳转并替换媒体地址，断网保留当前播放并重试，播完等待下一集。服务端选择手机播放。

PlayerViewModel/PlayerControls/GestureHandler 将进度条和手势映射到完整源时间，通过 api/seek 重建手机会话；使用 session_id/playback_id 防止旧集请求覆盖新集，拖动预览后仅提交一次。MPVView 禁用 rebase-start-time，保留 HLS 原始时钟并用服务端 source_start/timestamp_base 对齐进度和字幕。

rife/mobile_tracks.py 独立提取源字幕及字体附件到 Matroska 字幕侧文件（copyts、字幕与附件 copy，不解码视频），客户端使用 sub-add；原有字幕菜单保留轨道选择。弹幕复用本地 DanmakuBridge 生成 ASS，以独立 secondary-sid 加载并保留 ASS 布局；两者依源起点校准时间。HTTP 侧文件支持 Range/206/416，仅当前有效会话可读，停止后404。原 Main10/P010传输与本地130/手机70目标不变。

已实际构建 ARM64 与通用 debug 签名 APK，7项Android单元测试通过；244项Python回归完成（7跳过）及三组JS回归通过。真实HTTP源字幕/六个字体附件提取成功，电脑MPV经HTTP读取Main10视频、源字幕和夹具弹幕，双轨同时显示；夹具弹幕不能视为上游弹幕服务实播验收。第一次网络字幕测试超时，补上HTTP范围请求后重试通过。真实WebUI同源seek重建成功，当前局域网地址 http://192.168.10.184:10000/，源字幕ready。实体手机定制APP仍需安装验证；用户此前确认的是原mpvEx播放。

源码事务探针 BASELINE 为 mpvEx、原首页、无自动跟随/服务端seek/字幕接口；MODIFIED 为 rife、IP连接、自动跟随、源时间seek与字幕弹幕接口；ROLLBACK 在独立副本实际执行 --rife-app-source-before 后完全恢复基线输出，13个原文件哈希一致，8个新增文件移除。此探针是源码合同验证，不是实体手机UI测试；工作区保留修改版。补丁在原始APP完整副本上实际应用且精确重建；源码ZIP保留LICENSE并排除本机SDK/build缓存。

最终实机服务端复测：发现并修正 MobileTracks.danmaku 创建 DanmakuBridge 缺少必需 item 参数的问题；回归测试改用真实构造函数及临时播放列表，仅替换弹幕数据加载器。重启本项目服务端并同源跳转后，源字幕ready、真实3027条弹幕ready，两个侧文件URL均已发布。未宣称Android手机画面验收完成。回归首次重跑缺少runtime/mpv-native PATH导致NVRTC内建DLL加载失败（exit1），补足原有构建环境后244项回归完成、7跳过、exit0；保留失败原始记录。


### rife APP 进度跳转与专属协议 v1（2026-12-06）

用户实机反馈：拖动即提示“等待服务端新一集或跳转后的流”，必须返回再连接。旧 StreamFollower 在清单暂缺时发 Stop，且一发出 Load 就把地址记作已加载；若首次打开失败，同一地址永久 Wait，不会自动恢复。本次改为准备期 Wait 保持播放器，收到 MPV PLAYBACK_RESTART 才确认加载，8秒未确认重试当前会话地址。忽略旧会话延迟确认。PlayerActivity.applyRifeState 直接串行 loadfile replace，保持同一播放器，不再走通用 onNewIntent 的异步加载；清除 start 偏移为 none，不对直播HLS执行原生seek。源时间跳转仍由服务端重建处理，源字幕/弹幕只在实际当前媒体路径匹配时挂载。

APP 改用 GET /api/rife/v1/state、POST /api/rife/v1/seek，响应 {protocol:1,playback:{...}}，提供 preparing/ready/stopped/failed 阶段，跳转必须携带 session_id/playback_id 防止旧集请求。该专属控制协议自动协商当前媒体地址；底层仍以HTTP HLS传输HEVC Main10与AAC，不另造视频容器。网页移除播放URL文本框、复制按钮、HLS超链接、控制页链接与重复的跳转输入，保留 rife APP 状态说明。旧通用API为网页及既有调用保留兼容。

新版1.0.1-rife，版本码提高以支持覆盖安装，包名及调试签名证书延续。ARM64和通用APK已构建并验签；Android 8项协议/HTTP测试通过，Python246项完成（7跳过）与JS请求队列、APP状态UI、独立FPS测试通过。原始 app 保留，定制源码ZIP及应用补丁已重新生成，在原始完整副本实际应用补丁后逐字节验证。

真实服务端专属协议测试：同一电脑MPV进程19060在841秒与811秒两个源位置之间前后切换，分别约6500ms/6016ms，均加载新会话、时间连续前进、1440宽视频、NVDEC与cuda[p010]，旧地址404；无需重启该MPV进程。此为电脑端同一MPV持续播放验证，不能替代实体Android触摸验收；ADB无连接设备。服务端已运行本次更新，手机需覆盖安装新版APK并刷新网页。

同一Kotlin源协议探针实际编译/执行：BASELINE seek_gap=Stop first_open=Load unconfirmed_retry=Wait confirmed=Wait；MODIFIED seek_gap=Wait first_open=Load unconfirmed_retry=Load confirmed=Wait；ROLLBACK在独立源码副本实际执行--rife-app-seek-before后完全恢复BASELINE，14个原文件哈希一致，新增tests/test_rife_protocol.py移除。工作区与安装包保留修改版。证据位于var/gpu-dual-output-design/rife-app-seek。

保留失败及更正：SDK内置非embeddable编译器缺少IntelliJ Logger（exit1），改用Gradle缓存的embeddable编译器通过；首次真实接口测试服务端重启后无活动会话，受保护seek返回400，先恢复既有媒体后重试；首个GPU播放探针以最小化窗口运行导致视频链失败，未记通过，同时移除start=0触发的直播seek错误，改为start=none及正常gpu-next窗口后前后跳转通过。所有失败日志保留，不归因于用户占用。


### 手机跳转再次反馈：控制与原生I/O隔离，1.0.2（2026-12-06）

手机仍需退出重连。实际日志最近14000行中，192.168.10.217有855次旧/api/state调用、0次专属v1调用，旧/api/seek多次200且服务端新会话正常生成；不能据此确认用户装上了1.0.1，也不能把该IP所有调用都确定归属APP。ADB无连接设备，因此本轮不宣称实体手机已修复。

发现RifePlayerController将accept/onState（包含原生loadfile/sub-add）放在HTTP控制共用mutex内，网络字幕/视频I/O阻塞会阻止后续seek/轮询。新增RifeSession纯协程控制层，HTTP互斥只保护HTTP事务，状态通过合并通道交给独立渲染协程；PlayerActivity字幕独立任务且媒体路径检查，取消后禁止旧任务继续写新会话字幕状态；原生network-timeout=5秒。跳转失败释放进度预览。

新增服务端/api/rife/v1/events，客户端异步回传版本、seek请求/发送/接受、load请求/派发、file-loaded和playback-restart等事件；失败不影响播放，记录var/rife-client-events.jsonl并限制轮转大小。请求带X-Rife-Client-Version，连接页显示BuildConfig.VERSION_NAME。新版1.0.2同包名、版本码提高，提供rife-1.0.2-arm64-v8a.apk及通用版本命名，避免覆盖同名链接混淆。

真实HTTP/JVM新增测试刻意令onState无限等待，仍观察到seek=1000请求、seek_accepted事件及持续状态读取；Android9项测试通过。Python247项完成（7跳过）、JS三组通过，APK验签/包名通过。源码探针BASELINE共享控制原生锁、无分离通道/事件/版本显示；MODIFIED不共享锁并具备上述机制；ROLLBACK独立副本执行--rife-app-seek2-before后恢复完全相同基线输出，10个原文件哈希恢复、3个新增文件移除。此探针为源码合同，非手机播放验收。原app保持未修改，应用补丁在原始完整副本重建一致。

运行服务端重启命令在执行前被工具策略拒绝，无进程被改动，不尝试绕过；用户需重新启动服务端加载事件接口。APP本身仍需覆盖安装并确认连接页1.0.2后实测。若再次失败，以事件区分请求未发出、服务端未就绪、load未派发及播放未恢复，不再以电脑MPV播放代替手机验收。证据目录var/gpu-dual-output-design/rife-app-seek2。


### 手机跳转后源站HTTP500：ffprobe有限重试（2026-12-06）

实机日志已确认手机1.0.2专属协议seek=278被接受，新会话cb875829abcc414aa99d83f2f764c5e0在首帧前ffprobe即收到HTTP500。不是手机未发请求或旧版本。本次修改rife/stream.py::probe_media，对HTTP/HTTPS的429/500/502/503/504最多额外重试2次，间隔0.5/1秒，保留请求头、代理及相同输入；有总timeout时扣除耗时、不重置预算。403/404、本地错误和无HTTP状态的超时不重试；持续失败保留最终HTTP错误，不伪装成功。未更改APP/APK。

真实本地HTTP夹具第一次500、后续返回视频，使用真实ffprobe相同命令验证：BASELINE result=ffprobe media request failed: HTTP500、requests=1；MODIFIED metadata_ready 1440x1080、requests=2；ROLLBACK独立副本执行--probe-retry-before后恢复BASELINE，原stream.py与文档哈希精确恢复。工作区保持修改版。此为瞬时500恢复验证，不承诺真实源站持续故障可恢复。用户源站是否仅瞬时错误未证实。服务端需重启以加载修改，未改变现有运行进程。证据var/gpu-dual-output-design/probe-retry。


### 移除手机HLS，连续HTTP MPEG-TS与Android核心保活（2026-12-06）

按用户新要求，手机出口不再生成/读取m3u8或切片，mobile.transport_command 使用 -c:v copy、AAC、-f mpegts输出每会话stream.ts；VAR/mobile-ts保留最近三个会话，WebUI只允许/mobile-ts/{session}/stream.ts及字幕/弹幕侧文件。活跃流HTTP200、Transfer-Encoding chunked、无Range和Content-Length，跟随新增字节，旧会话替换/停止则关闭，完成会话使用普通有长度文件响应。保留内嵌字幕/字体侧文件与独立ASS弹幕并改用新路径。原位深P010/HEVC Main10未变；电脑本地MPV代码和原生exe未改。

Android1.0.4：放弃每次跳转recreate，维持原Activity/Surface/core，显式idle=yes、stop旧连接、loadfile新epoch，等待playback-restart。检查依赖AAR反汇编发现BaseMPVView.initialize在initOptions之后覆盖idle=once，因此在player.initialize之后再次设置idle=yes；此为旧核心可能退出的具体风险修正，尚未通过手机实测确认根因。HTTP输入禁用原生seekable，只通过服务端源时间跳转。源码保留app-rife；未交付的1.0.3重建路径已撤销。

真实源391.266秒/4秒测试，生产MPV/TensorRT/NVENC/MPEG-TS流程exit0，输出HEVC Main10 yuv420p10le和AAC，目录无HLS清单。HTTP读取完整TS的FFmpeg解码exit0且stderr为空。真实HTTP增长读取测试验证追加字节、Range忽略、替换关闭、旧会话404与旧HLS路径404；Python252项完成（7跳过），Android9项和JS三组通过。初始长连接结束时无长度/纯chunked在所用FFmpeg出现EOF I/O错误，完成会话改为精确Content-Length普通文件返回后完整解码通过；活跃流增长/替换只做HTTP行为验收，不外推为Android稳定性保证。

执行相同mux命令探针：BASELINE为HLS index.m3u8；MODIFIED为mpegts stream.ts且无-hls_time；ROLLBACK在独立副本实际执行--mobile-ts-before恢复HLS输出与11个原文件精确哈希、新增test_mobile_ts.py移除。工作区保留新版。此为命令/源码回滚验证，非手机画面验收。手机ADB无设备，必须更新APP与重启服务端后验证，不宣称停帧已修复。

打包首次APK未完成且zipflinger线程互锁，旧守护进程gradlew --stop停止后clean/no-daemon/max-workers=2完整构建成功；提前验签读到半成品缺少MANIFEST失败记录保留，最终APK重新复制验签通过。两次命令使用错误相对Python路径已改绝对路径；探针初次exec模块残留transport_command使基线误读，清除旧符号后真实BASELINE/MODIFIED/ROLLBACK通过。证据var/gpu-dual-output-design/mobile-ts。

限制：连续流当前使用磁盘缓存而非有界环形队列，保留三个会话不等于固定磁盘上限；长片会占用磁盘，后续需增加按字节回收及重连位置策略。HTTP采用专属控制接口，未实现WebSocket，未宣称消除所有缓冲或实现无缝跳转。运行中的服务端尚未重启；旧APP/旧服务不可混用新路径。


### 手机跳转实机确认后的收敛清理（2026-12-06）

用户确认 1.0.4 手机 APP 跳转成功。本次清理版 1.0.5 删除孤立的浏览器 HLS 播放器、DanmakuOverlay、hls.js/DanmuJs 依赖及各自废弃测试，共 12 个文件、783939 字节；移除 index.html 中对应脚本标签。保留本地 MPV 弹幕设置、服务端字幕/弹幕侧文件和输入源自身 HLS 支持。

服务端 state_payload 删除 mobile_page_url/mobile_playback_url；APP RifeClient.decode 只读取专用协议 mobile_url；PlayerActivity 仅删除未读取的 rifeTitle；mobile.py 仅删除 os/time 两个未使用 import。已比较函数 AST 和 PlayerActivity 去除上述三行后的完整文本，证明 MPEG-TS 媒体函数及已实测的 idle=yes/stop/loadfile/时间映射机制不变。同步 README 使用说明与当前 TS 协议测试夹具；1.0.5 APK 已构建和验签，尚未声称新清理版通过手机实测。原始 app 源码的定制补丁重建核对通过。

BASELINE/MODIFIED/ROLLBACK 使用同样命令 python -m unittest tests.test_mobile tests.test_rife_protocol，分别 9 项通过。ROLLBACK.sh --cleanup-before 在独立副本恢复全部 23 个原文件，逐一 SHA256 与基线一致，当前工作区仍保留清理结果。Python 全量 252 项（7 跳过）、5 个 JS 脚本、Android 单元测试全部通过。初次 Python 全量失败为 PATH 未含 runtime/mpv-native，补齐后通过；临时回滚树缺 var 日志目录及错误 Bash 路径已修正，保留错误记录。

验证、构建日志、逐步输出和交付哈希位于 var/gpu-dual-output-design/cleanup。此次未重启在线服务，服务器使用新代码需下次启动；没有触碰原生 MPV/CUDA/TensorRT 二进制。

### Rust / CPUI 桌面与控制层迁移（2026-12-06）

桌面入口改为 dist/rife-desktop/rife.exe；CPUI 固定官方提交 35de8b21209f03393e78f4aa59f38ff9b658ab49。Rust 接管设置、列表、播放/跳转、专属 HTTP 协议、TS/字幕/弹幕侧文件和在线媒体目录；删除原 Python 应用代码、Python 测试、网页 UI。原生 MPV/CUDA/TensorRT 与 Android Kotlin/libmpv 保留原实现，本次不是将这些底层模块改写为 Rust。

按用户最新要求，安装协议.bat、启动webui.bat 已删除，启动rife.bat 不存在；CPUI 设置页新增“安装播放协议”，异步注册当前用户的 mpv:// 和 ush://，先备份已有注册项，并查询核对实际命令。注册函数已在独立临时 HKCU 键中真实执行、验证和清理，未将用户生产协议关联测试性覆盖。冷启动协议会选中 URI 对应条目；压缩 ush URI 保留音轨、请求头、开始时间和代理。

默认本地 130 FPS、手机 70 FPS，输出互斥；23.976 源分别倍率 5/2，目标值不等同于固定输出帧率。手机继续专属控制加连续 MPEG-TS，无 HLS。修正监控与跳转竞争、后台进度写入条件、启动失败子进程回收；自然结束等待复用器写完并保留完成文件，以 Content-Length 返回，活跃流仍忽略 Range 并跟随增长。

Rust 11 项测试、clippy -D warnings 和 Release 构建通过；真实 GPU 夹具验证手机跳转到 5 秒后新流 ready，输出 HEVC Main10 yuv420p10le + AAC。本地 MPV 播放时间推进；手机 27 秒开始到自然 EOF 后保留完整 TS，HTTP FFmpeg 解码 exit0、无错误输出。CPUI 离屏实际渲染显示协议按钮、输出单选和 130/70 设置；窗口/API 曾启动，但系统窗口截图超时，未记为 UI 点击验收。新 Rust 服务尚未通过 Android 实机回归。

相同 node probe.mjs TARGET 命令分别观察 BASELINE：web/Python、旧批处理、无内置按钮；MODIFIED：CPUI/Rust、三个批处理均不存在、有内置按钮；ROLLBACK：在独立副本实际执行 ROLLBACK.sh --rust-before 后恢复基线输出与逐文件 SHA256。旧版 Python 仅在归档基线/回滚验证中执行，新程序不调用 Python。工作区保留修改版。完整命令、字面输出、状态、哈希、补丁重建证据在 var/gpu-dual-output-design/rust-migration 与原四角色记录。

限制：模型需要已有 ONNX/引擎；没有通用 weights→ONNX 的 Rust 导出器，缺失时明确报错。在线目录/自动弹幕需继续实网覆盖；增长 TS 仍为磁盘缓存。上游 Meson 原生构建仍可能依赖 Python 构建工具，不属于程序运行时。当前未提交 Git，未替换用户正在运行的实例。

### 原生窗口、平台封面和 Bilibili 搜索修复（2026-12-06）

src/main.rs 设置 Windows GUI subsystem，最终 EXE 的 PE Subsystem=2；旧版本为 Console=3。双击入口由 Windows 按 GUI 程序启动，不分配原有 API listening 控制台。仍保留重定向的诊断输出。未因测试而结束用户正在运行的实例。

Bilibili 原 Rust 请求使用的 User-Agent 缺少 (KHTML, like Gecko)，且未迁移旧版的 WBI 搜索。相同“凡人修仙传”真实 Rust 请求修复前返回 HTTP412、测试 exit101；添加 WBI 签名、访客标识、Referer 与完整 User-Agent 后实网返回作品 ss28747，分集接口返回323条，实际封面解码960x1280。早期 WBI 测试曾收到 code0/v_voucher，现明确报告验证要求，不将其伪装为空搜索结果。未提供全平台可用性保证。

搜索页和播放记录页新增 CPUI Bitmap 封面；后台下载、PNG/JPEG/WebP 解码、磁盘缓存，不在 UI 帧中执行网络。作品 cover/provider/id/title 随分集添加写入 online_work，并进入进度记录；兼容旧记录中的 online_work/cover；缺封面的已知平台页面可在后台尝试元数据查询。失败显示占位。新增封面与元数据、记录分类及移除列表后的封面保留测试。

按用户后续要求删除 src/desktop.rs 的 Seek action、seek 字段、秒数输入框和“跳转”按钮；保留播放时间显示、服务端 /api/rife/v1/seek、Controller::seek 和两端 MPV 原生进度条。播放记录 UI 现在分别显示“平台视频”和“本地视频”及条数、空分区提示，不再混排。分类沿用官方平台页面来源判断，普通本地文件和直链归本地。

CPUI 实际离屏搜索/播放记录/播放列表 PNG 已生成并查看，确认封面、两类分区以及无桌面跳转输入控件；14项普通测试通过，1项实网检查默认忽略并已单独执行通过；clippy -D warnings 和 Release 构建通过。PE 检查不等同于系统窗口点击验收；本次隔离服务 Start-Process 命令被工具策略拒绝，未尝试重复该操作，以 Rust 实网测试和 CPUI 离屏渲染验证功能。

BASELINE/MODIFIED/ROLLBACK 相同 node probe.mjs TARGET、相同源和 EXE 输入：基线 Console3、无封面绘制/记录分区、有桌面跳转；修改版 GUI2、有封面/分区、无桌面跳转，服务端 seek 均保留；独立副本执行 ROLLBACK.sh --native-ui-before 后恢复原始行为和所有相关字节哈希。工作区保持修改版。证据 var/gpu-dual-output-design/native-ui-fixes，沿用原四角色补丁、验证、回滚记录。未提交 Git。


### Linear 原生桌面 UI 与设置页分离

继续使用锁定的 CPUI 0.1.4（35de8b2），通过 design.rs 统一主题、字号、间距与原生组件。去除系统装饰框，顶栏提供拖动、最小化、最大化/还原、关闭。侧栏为播放设置、在线搜索、历史记录；左下角 MPV/APP 即时切换出口。右侧为播放队列，点击名称派发播放，垃圾桶派发删除，长标题限制宽度并提供完整提示。

顶栏齿轮打开独立“设置”页（tab2），放置帧率与画面、解析接口、系统集成；播放设置页只保留媒体操作、来源、片头片尾和弹幕。设置页不重复提供出口切换。默认本地130FPS、手机70FPS保持原模型。保留原业务、搜索封面、历史分区、两端MPV原生跳转。

完成16项测试、clippy及Release构建；实际CPUI离屏渲染检查中文、100%/150%缩放和800宽布局。自动交互验证设置页分离、名称播放与删除事件、键盘开关、菜单/对话框、出口保存和窗口命令。静态Context空闲帧不重绘、不安排计时唤醒；后台仅状态变化或封面完成唤醒。进程性能结果以linear-ui/stable-perf.json的valid字段为准；窗口关闭/用户输入污染采样不作为空闲结果，启动trace是热缓存测量。未修改Android和视频管线。证据沿用原四角色，ROLLBACK.sh --linear-ui-before 可在独立副本恢复本轮开始的字节，累计补丁另行完整重放验证。


### 设置自动保存与移除手动弹幕源

Desktop::ui 比较编辑前后设置，变更后自动提交片头片尾/画面、弹幕和解析接口；后台合并连续同类编辑，停止约250ms后写盘，空闲无轮询写入。移除保存播放偏好、保存弹幕设置、保存画面设置、保存解析接口、保存当前影片弹幕源及手动弹幕源输入；原自动匹配业务保持。关闭窗口提交Flush屏障，最多等待2秒处理已有操作。

CPUI真实输入测试：片头片尾开关、弹幕开关、1080p、解析接口文本，后台落盘并重新读出值；17项通过、1项实网忽略，clippy和Release通过。原导航/队列/窗口/键盘回归继续通过。相同probe在BASELINE观察到5个按钮及手动源输入，MODIFIED为0按钮、无手动源、有自动提交和合并；独立副本ROLLBACK恢复基线并逐文件匹配哈希。沿用四角色，新增auto-save证据，回滚参数--auto-save-before；累计补丁重放检查字节一致。未提交Git。


弹幕自动保存错误：用户明确要求删除旧配置，不做迁移/兼容。移除 user-data/danmaku-settings.json 内旧字段 reload_token，保留有效弹幕参数（enabled=true、opacity=100、fontSize=30、area=25、speed=0.5、delay=0）。用干净配置验证自动保存及重读，并确认未知输入/非法值依旧拒绝。18项测试通过（1项网络测试忽略）、clippy -D warnings和Release通过。原dist/rife.exe当前由PID 21096的本地headless服务占用，因此修复Release交付为 dist/rife-desktop/rife.exe，未停止运行中的服务。

弹幕自动保存故障：旧配置残留 reload_token。按用户要求直接删除旧键，不加入兼容逻辑；保留有效弹幕偏好。Release修复交付为 dist/rife-desktop/rife.exe，因为正在运行的headless进程锁定 rife.exe。


在线搜索分集选择：不在分集页绘制封面。按集数建立 50 集区间栏（1-50、51-100 等）；点选区间后仅显示该 50 集的复选项，可按当前区间全选，跨区间保留选择，最后批量加入队列。CPUI交互测试以120集夹具点击51-100、核验50项、全选并断言批量事件携带50集。


Rust 版 B 站弹幕修复：用户反馈迁移后 B 站弹幕不显示。播放目录确认本地 SxxExx 视频自动匹配失败，评论列表为空；错误不是 B 站验证。实测 comment.bilibili.com 返回 `Content-Encoding: deflate`，响应体为 raw DEFLATE；reqwest 严格 zlib 解码报 `deflate decompression error`（Rust/Python库行为差异）。现禁用该请求的透明解码并兼容 zlib/raw deflate 两种流。当前《全金属狂潮》S01E09 实网取到 3028 条，生成 2871 条 ASS 轨道项，state=ready。另修正 mpv Windows 路径大小写/斜线比较，加载未分配轨 ID 时仅发出一次 sub-add，解决日志里同一 ASS 被添加多次。实际 mpv 本地夹具播放8秒：sub-add=1、Track added=1、无 Lua 错误。

### 本地 MPV 队列保持单进程切集（2026-12-06）

本地输出现在启用 MPV `keep-open=yes` 和常驻 `rife_queue.lua`。程序选择队列条目、MPV uosc Playlist 选择条目、上一集/下一集，以及 MPV 自然播完都会把目标条目交给同一 Controller，再通过带 revision 的原子命令文件要求现存播放器 `loadfile replace`。在 MPV `on_load` 阶段更新会话状态、进度路径、音视频源参数和 TensorRT engine/factor，重建有标记的 `distildrba-cuda` 滤镜链；复用原进程和窗口，不再 stop/kill 后新建 MPV。切换本地与手机输出仍按既有互斥逻辑关闭旧出口。

播放队列以轻量 JSON 镜像供 uosc Playlist 菜单展示；点击名称、MPV 工具栏的 items/playlist、上一集/下一集和快捷键均回传条目 ID，由服务端更新同一播放状态。会话 ID 隔离进度/字幕/弹幕目录，旧进程的延迟请求会被丢弃。Seek 也复用本地 MPV 进程，只替换当前媒体并按目标时间加载。

同一 MPV 0.40.0 二文件夹具：BASELINE 两次独立启动分别为 PID 10456/20752、各一次 `file-loaded`；MODIFIED 单次 PID 3312 连续两次 `file-loaded`、exit 0；ROLLBACK 两次独立启动为 PID 20196/18184，MPV `on_load` 钩子两次，Lua/滤镜命令错误 0。夹具使用 null VO、暂停和无 GPU 测试标记，只验证常驻窗口控制面与队列切换，不代替用户真实 GPU/画面实测。Rust 21 项通过、2 项网络测试忽略，Clippy `-D warnings` 通过。

本地 MPV 关闭策略：本地播放器进程退出只结束当前本地会话，不自动推进队列，也不重新打开 MPV；手机端流结束后的既有自动推进逻辑保留。验证测试 `closing_local_mpv_does_not_open_the_next_episode` 断言本地成功退出和故障退出均不推进，而手机播放成功结束仍可推进。

手机弹幕帧率：手机 RIFE 输出默认 70 FPS，本地默认 130 FPS。两端弹幕均使用 MPV/libass 的原生 ASS 轨道，但手机视频帧率较低且可能与屏幕刷新率不整除，视觉运动会出现不均匀帧间隔。定制 APP 在 RIFE 会话启用 `video-sync=display-resample` 与 `interpolation=yes`，让 MPV 按显示时钟补间输出帧；普通本地文件仍沿用原 MPV 配置。现有测试机未连接，手机实际呈现帧率、耗电和热表现仍待设备实测，不能据桌面构建结果宣称已经达到本地 MPV 的丝滑程度。

手机专属队列控制：增加 `/api/rife/v1/queue/{previous|next}`，携带当前 session_id/playback_id 并要求当前出口为 mobile；旧会话或越界方向被拒绝。状态协议返回是否存在前/下一集，APP 中央播放控件据此显示并禁用对应按钮，切换继续使用已验证的服务端流跟随机制。Repeat、Shuffle、仅音频播放不再出现在可配置控件或播放器控件中。

### APP 暂停与服务端进度同步（2026-12-06）

原手机出口显示的是服务端 headless MPV 的编码时间，APP 暂停不会暂停编码，因此桌面进度继续前进。现在 APP 每 500ms 在当前已加载流上采集 libmpv 的 time-pos/pause，经源视频时间偏移换算后向 `/api/rife/v1/progress` 上报。会话 ID、播放代数和当前 mobile 出口均需匹配，旧流样本被拒绝；HTTP 上报独立于渲染、状态轮询和跳转，不阻塞播放器。服务端手机出口的 position/paused 与历史进度以实际手机播放为准，不使用编码进度；编码器进度写入独立 encoder-progress.json。本地 MPV 原有进度链路保持不变。

相同 HTTP 夹具：BASELINE 暂停上报接口 404，服务端进度随编码器从 140→160→180→200 秒前进；MODIFIED 接口 200，手机上报播放110秒→暂停115秒→保持暂停115秒→恢复116秒，服务端严格复现该序列，旧会话上报400。独立副本执行回滚后再次运行同一夹具验证基线行为。Rust 23项通过、2项实网忽略，Clippy通过；Android 1.0.6 Debug构建与10项单测通过，单测另验证暂停上报携带会话/代数、时间轴换算以及不阻塞seek。ADB无连接设备，未宣称手机端实测完成。

### 三端进度逻辑收敛（2026-12-06，APP 1.0.7）

进度写入职责按出口收敛：本地历史仅由 status.lua 保存，手机历史仅由 Controller::mobile_progress 保存；删除 Controller 500ms 监控中重复读写历史及额外 snapshot。手机样本使用类型化缓存：完全相同直接返回，仅暂停标志改变只更新内存，位置或会话改变才保存完整历史元数据，不再读取旧 JSON 拼接。本地状态缓存按路径、修改时间与文件长度失效；手机快照完全跳过编码器状态文件，保持唯一的手机播放时钟。

本地 MPV 状态只在有效内容改变时落盘，updated_at 不再触发重复写入；暂停与无活动文件时停止进度采样计时器，恢复播放时重启，弹幕属性改变仍触发状态更新。EOF/关闭/切集时的进度保存和会话重绑继续保留。生产 Lua 加载到 bundled MPV 的同一夹具中：20 次重复暂停检查的额外状态写入从 20 次降至 0 次；真实 MPV 暂停后状态时间戳不再变化，恢复与原生精确 seek 仍正确推进。

APP 删除 ViewModel 42ms JNI 轮询与 Activity 500ms JNI 轮询，统一订阅 libmpv time-pos/pause/path 属性。RifeTimeline 集中时间偏移、字幕延时、有效范围换算，进度条、Android MediaSession 与上报共用一次源时间计算，拖动预览与真实播放采样分开。移动样本最多每 500ms 上报；暂停/恢复、回退及新会话绕过节流，相同暂停样本不发送。独立上报协程合并最新样本，网络失败每秒重试，期间跳转和状态轮询不受阻塞。

对照：10 次相同暂停样本，服务端历史版本数从 10 降为 1；单纯暂停/恢复切换且位置不变不再写历史。APP 门控测试 120 次相同暂停输入仅放行 1 次，100 个移动事件（1秒窗口）放行 2 次，暂停/恢复及会话切换立即放行；真实 HTTP 单测先返回503，再重试成功，10个相同暂停样本不增加HTTP请求数。Rust 25项通过、2项实网忽略；Android12项通过；Clippy及Release/Debug构建通过。手机未连接，未测实际设备CPU/功耗，不将计数夹具结果等同于真机性能。


## Android independent danmaku engine (APP 1.0.8)

Reference repositories cloned outside the project:
- E:/rife-reference/AkDanmaku, commit 48c0af485b093593e944581ef57da730ff2d7258 (MIT).
- E:/rife-reference/DanmakuFlameMaster, commit e2846461a09e33720a049f628f09c653f55531f0 (comparison only).

The Android app now compiles a pinned AkDanmaku source module. Its Canvas View sits between the MPV video surface and Compose controls. Source subtitles remain MPV primary subtitles; secondary ASS danmaku loading is removed from the Android Rife path. Local MPV is unchanged.

The active-session media endpoint exposes danmaku-data.json as application/json with settings. tracks.json publishes a revisioned danmaku_data_url and delay; current-session checks also protect this data. Settings refresh now publishes the new control revision in the same call (previously one poll late). The app downloads/parses data off the UI thread, cancels old requests, checks stream identity before binding, and retries failures on subsequent state updates. A retained HTTP client avoids creating a new connection pool per revision.

One shared source clock feeds playback progress and the native overlay. The engine advances on display VSync independently of video frame rate; corrections occur on initial binding, pause/resume and drift over 120 ms rather than seeking each video frame. Buffering freezes the shared clock. Positive delay holds the overlay until its source time begins. Native bitmap caching, text layout, collision avoidance and object pools come from AkDanmaku.

Rife changes to upstream: pause removes VSync callbacks on their owning Looper; semaphore wakeup permits pause/release/resume without waiting forever for a draw; a paused seek requests one frozen layout; release detaches the View and cleans up on the worker; server rolling duration is honored rather than replaced on viewport changes; per-frame tracing is off unless explicitly enabled. No libGDX Android backend or new native .so is included. MIT notice is retained in source and APK assets.

While the overlay is active in a resumed Activity, the app requests the highest supported display mode at the current physical resolution. It restores the previous preference on pause, buffering, data removal or leaving the Activity. Android may override this preference; it does not establish an observed phone refresh rate.

Verification: Rust tests, strict clippy, Android JVM tests and APK assembly; real loopback HTTP fixture for JSON MIME/Chinese data and stale-session refusal. The same fixture is run against preserved baseline, modified, and rolled-back copies. These checks do not measure visual smoothness, refresh rate, dropped frames, CPU, GPU or battery on a phone. No adb device is attached, so pause/resume rendering, source subtitle coexistence, seeks and episode switches still require installation and real-device verification.

Delivery: dist/rife-desktop/rife.exe and dist/rife/rife-1.0.8-{arm64-v8a,universal}.apk. Restart the updated server and install the updated APK together. Rollback mode: ROLLBACK.sh TARGET_COPY_DIRECTORY --native-danmaku-before.


## 2026-12-06：PC 独立弹幕层与 APP 统一管理

PC 默认以 Rust 原生 DirectComposition / Direct2D / DirectWrite 透明从属窗口叠加弹幕；MPV 保持现有视频、音频、源字幕、uosc 和补帧路径。鼠标穿透、不抢焦点、不设全局置顶。独立弹幕子进程跟随 MPV 生命周期，切集不被字幕工作进程清理逻辑终止。

两端共用一个服务端设置文件及版本化 JSON（schema=1、reference、timing、entries、source_comments）；APP 1.0.9 读取服务端时长。PC d 开关携带会话标识回写服务端，桌面 UI 同步；不匹配会话的控制请求被拒绝。设置重新排布使用原始弹幕，避免反复调整后逐步丢失。PC 原生 GPU 失败时自动启用 ASS 回退，继续保留视频源字幕。

实测与构建证据见 `var/gpu-dual-output-design/pc-danmaku/`。新增回滚模式 `ROLLBACK.sh TARGET_COPY --pc-danmaku-before`，只作用于指定副本。窗口采用外部 MPV 的从属覆盖层；并非 libmpv 同窗嵌入。HDR/独占全屏和多显示器跨屏未确认。


## 2026-12-07 PC 覆盖层跨进程点击穿透修复

`overlay_window` 增加 WS_EX_LAYERED，并设置全局 alpha=255，配合 WS_EX_TRANSPARENT，使 USER32 命中测试跳过弹幕窗口。原 HTTRANSPARENT 只对同线程的下层窗口继续测试，不能满足独立 MPV 进程。实机相同中心点命中：修改前为弹幕 HWND，修改后为 MPV HWND。暂停、跳转、全屏、最小化及切集回归通过。窗口图像自动捕获超时，未宣称鼠标控件逐项视觉验收。


## 2026-12-07 独立弹幕层重复计算优化

ActiveWindow 缓存当前弹幕集合及下一出现/消失边界，在有效时间区间内复用，不再每显示帧扫描过去 80 秒的弹幕。跳转到有效区间外、倒退、换集和设置版本变化重新计算。滚动标记与集合一起缓存。Shared context/dimensions 使用 Arc，避免逐帧深拷贝 JSON；IPC 一次序列化并整包写入，替代同步管道上的分段写入；透明度每帧计算一次。保持跨进程鼠标穿透。

单测 10000 个稳定时间点与逐次全量筛选结果一致，新路径仅筛选一次；边界、延迟和倒退结果一致。实机 307 次循环仅一次集合筛选，弹幕约 239 FPS，暂停 2 秒 CPU 时间增量 0。不是整机 CPU 降低比例；渲染和 Windows 合成开销仍存在。32 项测试通过、2 项跳过，Release 与 Clippy 通过。


## 2026-12-07 原生后端 Rust 迁移第一阶段

新增 native/rust-core 独立无第三方依赖 staticlib，静态链接进原 distildrba_cuda.dll，保持 MPV ABI=2，不新增运行时进程或 DLL。缓存四帧描述、索引轮转、序列断点判定、推理窗口绑定/分数调度、启动计时与 JSON 输出、引擎文件读取和缓冲所有权已迁到 Rust。原 frame_cache.h / startup_trace.h 只保留 C ABI/RAII 适配；backend.cpp 不再用 C++ vector/istreambuf_iterator 读取模型，不再维护绑定窗口状态。

Rust fs::read 直接提供借用字节给 TensorRT deserialize，避免 C++ 迭代式读取引起的反复扩容。帧政策只传四帧描述和四个索引，不传像素；相同序列不重新打包，连续序列复用三帧，仅准备新帧；相同窗口不重复绑定。CUDA 核函数完全保留。原 CUDA 事件依赖和每帧完成同步继续保留，未在缺少 MPV/NVENC 跨流生命周期证明时移除。

Release CMake/Ninja/MSVC + Rust 静态库真实构建；Rust 四项单测和 Clippy 通过。1472x1088 4倍补帧实机审计：NV12 和 P010 各25帧的像素 SHA256、PTS、duration、sequence、phase、格式完全一致。审计显式启用 CPU 回读仅用于验证，不作为生产零拷贝耗时证据。一次同工具链源码对照的引擎读取阶段：原 C++47.66ms、Rust3.68ms；非整体启动速度/统计基准。原运行时 DLL 未含启动 trace，本次同时对旧源码重建以比较对应阶段。

本阶段尚未迁移 MPV C 层 frame_dispatch.h 的线程队列、output_audit.h 的可选回读诊断，以及 CUDA 资源和 TensorRT 对象所有权。C++ 目前已减少 CPU 策略，尚未完全收敛成 TensorRT-only 薄层。后续需单独验证队列 epoch/引用寿命和跨流就绪事件。


## 2026-12-07 项目目录整理

桌面 Rust 源码 src/ 移至 apps/desktop/src/，原包 Cargo.toml 移至 apps/desktop/Cargo.toml，根清单改为工作区入口；profile 和 Cargo.lock 保留根目录。Android app-rife/ 整体移至 apps/android/（含忽略的本机配置/缓存，不删除）；根目录迁移笔记移至 docs/archive/migration-notes/。runtime、dist、user-data、.engines、target、var 原位保留。独立 native/rust-core 保持原构建边界。运行时找根逻辑不变；唯一依赖 CARGO_MANIFEST_DIR 的实网测试输出改回项目根。新增 tools/build_android.ps1 为新位置的构建入口。历史证据保留旧路径，当前映射见 README。


## 2026-12-07 便携交付目录与 Git 清理

桌面服务端运行根目录改为 rife.exe 所在目录，播放脚本从 resources/mpv 加载。runtime/mpv-native、.engines、user-data 和必要凭据随 dist/rife-desktop 存放；开发工具链迁到本机 LOCALAPPDATA/rife/toolchains。构建脚本集中加载开发环境，构建缓存位于 LOCALAPPDATA/rife/build/desktop。交付脚本显式等待 GUI 程序的 --check 退出，验证原生依赖后生成 SHA256 清单。

项目外启动的交付副本通过依赖检查，API HTTP 200 并保留 16 条队列；81 份用户数据和模型哈希保持一致。Rust 测试 32 通过、2 忽略，Android 构建成功。P010 实机插帧产生 25 个输出帧，除计时字段外所有审计字段与整理前一致。

旧网站/发布素材、测试程序、历史会话和验证支持资料迁到项目外归档。删除约 6.40 GiB 可重建缓存（文件逻辑大小）。Git 旧 backup/main-before-runtime-cleanup-20261017 分支和不可达对象按用户要求清理，主分支提交 ID 与工作区、暂存区保持不变；.git 从 8.10 GiB 减到约 4.22 MiB，fsck 通过。临时 Git 备份同样已回收旧对象，未保留 8 GB 副本。

四角色回滚支持 --portable-before，在指定的独立副本上恢复源码和原始可执行文件；已清理的生成缓存及旧 Git 对象不重新创建。历史操作回滚资料从外部归档继续访问。


## 2026-12-07 仙逆 123 集：补齐便携目录的 ONNX 模型

复现同一播放队列条目：HTTP 400，Cached ONNX digest not found。便携目录缺少 1920x832 与 1920x1088 两个 ONNX，摘要与旧本机模型缓存准确对应。将模型按标准尺寸文件名安装到 dist/rife-desktop/.engines/native，保留原始模型字节；为当前显卡重新构建 1920x832 TensorRT 引擎并同步到正式目录。

打包脚本新增 ONNX SHA256 与引擎元数据完整性校验，缺失时在打包阶段报告尺寸和摘要；SHA256SUMS 包含实际 ONNX 资产。桌面 Release EXE 和播放器二进制均未修改，不需要重新编译应用。

同一集首次重建后遇到解析源 TLS EOF；引擎预热后同一条目重新播放 HTTP 200，服务端观测本地 MPV 进度 5.922 秒，streaming=true，last_error=null。先前网络失败原始日志保留，未将其计作播放成功。

独立副本执行 --onnx-before 后，恢复全部基线文件摘要并复现同一集 HTTP 400；重新应用模型与引擎后 HTTP 200、进度 5.914 秒。MPV 日志确认 DistilDRBA v2_lite x5、CUDA→TensorRT→CUDA、1920x816 cuda[nv12] 输出及 WASAPI 音频。


## 2026-12-07 凡人修仙传 124：预告误入正片队列及 TV DASH 请求头

当前队列 5fb399d0-2c0e-48b1-940b-ecb3f89d1f46 原 URL ep788468。官方 season API 将正片与预告混排，同名 124 的 ep788468 标记预告、duration=28000；正片 ep785563 标记会员、duration=1294080。旧程序一次成功播放 28 秒预告，另一次回滚重测遭遇 DASH I/O error，网络结果并不稳定。

bilibili::episode_rows 从主分集中过滤 badge 含预告的条目，不依赖时长判断，不剔除会员或免费正片。online::resolve 对 B 站 MPD 读取其中 platform=android_tv_yst 标记，保留对应 BiliDroid 客户端 User-Agent 供 ffprobe 和 MPV 分片请求复用；非 TV 与其他平台维持原请求头。

当前队列保留原 ID、标题、设置，只把该条目 URL 改成 ep785563。Release 构建通过，34 测试通过、2 忽略；新增同名预告/正片与请求头分支回归。真实分集 API 验证正片仍在、预告不再出现在分集列表。

同一队列 ID、start=0：BASELINE HTTP 200 但 duration=28（错误的预告）；MODIFIED HTTP 200、duration=1295、进度 3.088 秒且 streaming=true；ROLLBACK 在独立副本恢复原始源码/Release/队列哈希，HTTP 400 DASH I/O error；重新应用修复后 HTTP 200、duration=1295、进度 3.016 秒且无 last_error。日志确认 x5 GPU 插帧、3840x2160 缩放至 1920x1080、cuda[nv12] 输出及 WASAPI 音频。

四角色继续复用；ROLLBACK.sh --fanren-before 仅恢复指定独立副本，正式目录保留修复结果，不恢复当前用户进度。


## 2026-12-07 凡人修仙传 153–155：稳定读取 TV DASH

当前三个队列条目 ep1231561、ep1231562、ep1231563 均为完整正片，官方链接没有修改。原服务端 154 报 ffprobe DASH manifest I/O error。相同签名 URL 的自动探测失败而 -f dash 成功；原 Release 单次基线 154 又成功，确认问题间歇发生而非每次必现。

最终改动：online::tv_dash_inputs 对 TV DASH 的单视频/单音频 SegmentBase 点播清单，在 Rust 内解析并保留完整签名 URL，把视频和音频分别交给现有媒体管线；请求头继续复用 BiliDroid。分段模板、相对 URL 或多个 Representation 不强行转换，保留原 DASH 入口。未落地本地 MPD，也不代理/下载整段视频。pipeline::input_format 对仍使用 .mpd 的输入显式指定 DASH，覆盖 ffprobe、MPV 首次播放、Lua 切集、手机音频与字幕 FFmpeg 输入；手机压缩视频输入不误加 DASH。切到其他格式时重置文件级 demuxer 格式。

中间尝试仅强制 DASH：153/154 成功，155 仍出现 I/O error；本地 MPD 快照又导致 FFmpeg 无法继承 HTTP 分片请求头、返回 403，因此未保留快照方案。最终直接完整音视频源绕开重复清单读取，原媒体无转码损失。

Release 构建通过；36 测试通过、2 忽略。回归覆盖 URL query 不误判 DASH、手机音频输入与压缩输入区别、签名 XML 转义、音轨保留、相对 URL 与 SegmentTemplate 回退。

连续播放验证：153 duration=1227.2，154 duration=1206.0，155 duration=1259.32；三集均 HTTP 200、streaming=true、position>3 秒、last_error=null。IPC 确认三集同一 MPV PID 9948，均有选中的外部 AAC 音轨。独立副本回滚恢复全部原始源码/Release/资源摘要后，153/154 HTTP 400 DASH I/O error，155 本次成功（网络结果非确定）。重新应用正式修复后，三集又连续 HTTP 200、同一 MPV 进程、音轨均选中，进度 3.024/3.048/3.016 秒。

正式交付目录已更新，包内 SHA256 清单重新生成；当前队列与用户偏好未改。ROLLBACK.sh --dash-before 仅对指定副本恢复旧 DASH 处理和可执行文件。


## 2026-12-07 播放链接文件名与弹幕匹配

链接添加时只读取 URL 路径的末尾文件名，并进行 UTF-8 百分号解码；查询参数和片段不进入标题，文件名中的 +、&、= 保留。手动标题优先。启动时仅修复与旧自动标题相同的队列项；重复添加同一链接也修复该标题。弹幕自动匹配解析已编码的文件名，识别 SxxExx 或数字分集。

验证：完整 Rust 测试、Release 构建、隔离 API 相同输入的修改前/修改后/回滚对比；编码的全金属狂潮 E09 实时 Bilibili 匹配得到 3030 条弹幕、2873 条排程，状态 ready。当前 E01 队列项只更新标题，保持来源与 ID。证据位于 var/gpu-dual-output-design/url-title。


## 手机端音频输出

设置页可选择“APP 音频”或“服务端音频”，默认 APP 音频。APP 音频时，转码的 AAC 随视频流交给手机播放；服务端音频时，手机流静音，独立服务端 MPV 提前暂停预热，等 APP 已连续上报前进的播放进度后，对齐 APP 当前源时间再发声。APP 进度是同步主时钟，暂停/恢复会同步；当前漂移收敛策略见下文。APP 跳转重建手机流后，旧音频进程随之停止，新音频重新预热。旧配置缺少该字段时默认 APP 音频。此前参考 Syncplay 的 ready 状态、暂停/seek 同步和 1 秒 seek 阈值；本次降低音频专用阈值（https://github.com/Syncplay/syncplay，commit 49e2a1bf36e5be1fc397c5bea14bed350609a9ed，syncplay/client.py::_determinePlayerStateChange）。

### 服务端音频时延收敛

手机视频仍以 APP 的播放进度为主时钟。服务端现在在手机视频管线启动时就创建独立 MPV，提前打开同一个音轨并保持暂停，音频输出设备可在无声状态预热；在 APP 连续报告正在播放前不会发声。收到首个有效推进样本后，服务端将源时间补偿本次 IPC 等待耗时，精确 seek 后解除暂停。MPV 音频缓冲设为 40 ms。

同步仍由手机进度样本触发；漂移小于等于 40 ms 时恢复正常速度，其他小漂移用最多 ±3% 的速度微调，大于 250 ms 才精确 seek。APP 暂停时服务端暂停并复位速度；恢复时重新对齐。此设计只减少冷启动、缓冲和可校正漂移，不保证跨设备时钟或网络延迟为零。

参考 Moonlight Android 的低延迟音频路径：小缓冲区、音频队列积压约 40 ms 后丢弃过时 PCM（https://github.com/moonlight-stream/moonlight-android/blob/b48494cb96bff23d8886c4775cc4f39a1075495d/app/src/main/java/com/limelight/binding/audio/AndroidAudioRenderer.java）。这里只借鉴有限缓冲与避免播放陈旧音频的原则；Moonlight 的流媒体音频时钟/解码架构不同，不能直接把它的 Android AudioTrack 实现移植到本项目的服务端 MPV 与手机独立时钟。

## 手机流预设码率 50 Mbps

手机视频 NVENC 编码器目标平均码率由 8,000,000 bps 调整至 50,000,000 bps（50 Mbps）。该值在 native/mobile_encode.h 的移动视频 NVENC 初始化中设置；H.264 和 HEVC Main 10 分支共用该目标值，分辨率与插帧帧率仍由当前播放设置决定。修改后重新构建 MPV 0.40.0 原生播放器，再运行桌面依赖检查与发布打包；CUDA/TensorRT DLL 保留原版。50 Mbps 是编码器目标平均码率，不是保证的瞬时线路码率；网络不足时可能缓冲或丢帧，实际画质仍受内容和 NVENC 码控影响。