# PC / APP 独立弹幕层（2026-12-06）

本地默认使用 Rust 子进程 `rife.exe --pc-danmaku`：通过 MPV IPC 观察真实播放时钟，在 MPV 拥有的透明、鼠标穿透窗口内使用 DirectComposition / Direct2D / DirectWrite 合成弹幕。DWM VSync 驱动滚动弹幕，不受视频源 FPS 或补帧倍数限制。普通源字幕和 uosc 继续由 MPV 渲染。当前没有把 libmpv 嵌入主程序，也没有更换视频渲染器。

服务端 `user-data/danmaku-settings.json` 是两端唯一持久设置；同一个版本化 JSON 提供 settings、reference、timing、entries、source_comments。PC 读取会话控制文件，APP 通过专属协议下载相同数据。两端共用开关、透明度、字号、区域、速度、延迟；碰撞布局由服务端排布，APP 可按屏幕重新布局。PC 按 d 写带 session_id 的请求，由服务端保存并同步桌面 UI。过期会话不能覆盖设置。保留未排布的原始弹幕，调大区域后可以恢复先前因拥挤而省略的弹幕。

PC 暂停/缓存/跳转时冻结或重定位源时钟；切集复用 MPV 和弹幕进程，只更换 context。暂停且画面不变时阻塞等待 Windows/IPC 事件，不设刷新定时器。透明度为零时隐藏覆盖层并停止绘制。

2026-12-08 清晰度修复：先按实际窗口物理像素绘制 DirectWrite 字形，缓存四分之一像素的横向相位，用整数像素 1:1 贴图取代对旧抗锯齿位图的二次线性过滤。高分辨率/高密度时自动使用半像素相位，保持连续滚动，不退化成整像素跳动。字图显存限制 64 MiB / 1024 张，布局限制 2048 项；可见弹幕不参与缓存淘汰，超预算使用预先记录的 GPU 字形命令，避免反复创建纹理。缓存只在字体实际像素尺寸或数据版本改变时重建；移动窗口或单独改变黑边不清空字图。诊断状态增加 cache_bytes、rasterizations、cache_hits、vector_fallbacks、subpixel_phases。

参考 [uosc_danmaku render.lua](https://github.com/Tony15246/uosc_danmaku/blob/74ade6cbed91bd58aee219010ded9d96598262cf/modules/render.lua) 的播放器源时间定位、二分活动窗口与暂停停止更新；对照 [mpv-dandanplay-danmaku](https://github.com/Cryspia/mpv-dandanplay-danmaku/tree/061eab3f8ea8df5b5bcf3198b45b6cda24a253cd) 的独立 ASS 叠加思路。本项目继续使用独立 DWM 覆盖层，使运动刷新不依赖视频帧率；未复制上述项目代码。GPU 创建失败仍回退至 ASS，ASS 路径的运动刷新取决于视频输出帧率，不宣称该故障回退也独立于补帧。

本机 RTX 3080 Ti：正常字号下四种子像素截图与直接 DirectWrite 绘制参考逐像素相同。40 条 / 4K 的四轮交替对照，热缓存 draw+Present 提交中位数约 0.98→0.49 ms/帧；这是提交墙钟耗时，不是 GPU 执行时间。字图约 41 MiB，连续 600 帧没有重栅格化；1080p 200 条约 55 MiB、约 0.33 ms/帧。更极端的 4K 200 条会走命令回放并明显增加绘制负载，64 MiB 仅约束字图纹理，不承诺任何密度下都跑满屏幕刷新率。

真实 MPV 24 FPS 输入补至约 48 / 96 FPS 时，独立弹幕均约 239–240 Hz；暂停一秒无重绘，短采样 CPU 增量为 0 ms；透明度零停止绘制，seek/恢复正常。该结果来自短时固定夹具，不代表所有显示器、字体、密度或 HDR 的验收。实际滚动仍与视频争用 GPU，结构隔离不等于零资源竞争。

证据沿用四角色事务 E:/rife-revisions/native-rife-20261208-093038，新增 danmaku-pixel-quality.json、danmaku-paired-performance.json、danmaku-delivered-results.json 与对照 PNG。

以下为保留的 ASS 故障回退与历史说明：

# MPV 原生弹幕

现有来源选择与解析保持不变：手动 Bilibili 分集来源 → 条目自带 olink → 保守自动匹配。
网络加载在播放 worker 的后台线程执行，不阻塞视频启动；每个会话使用独立的 JSON / ASS 文件，结束后清理。

## 高帧率渲染

参考 [Cryspia/mpv-dandanplay-danmaku](https://github.com/Cryspia/mpv-dandanplay-danmaku) 的原生 ASS 第二字幕轨方案。
[uosc_danmaku](https://github.com/Tony15246/uosc_danmaku/blob/main/modules/render.lua) 使用按播放器时间更新的 OSD 叠加层；本项目最初的 30 Hz Lua 绘制已替换。

Rust 将既有规范化弹幕安排到防碰撞轨道，并生成带 `\move` / `\pos`、颜色和透明度的 ASS。
MPV/libass 随每个输出视频帧计算动画位置，直接交给原生视频输出合成。
Lua 的 0.5 秒轮询只加载新来源、同步设置并报告状态，不绘制运动帧，因此不限制弹幕帧率。
30 FPS 视频补帧 3 倍时弹幕随 90 FPS 视频更新；23.976 FPS 视频 4 倍时随约 95.904 FPS 视频更新。
显示器刷新率、视频输出帧率和弹幕滚动速度是不同的量，修改弹幕速度不会改变刷新频率。

显式设置 `secondary-sub-ass-override=no`，防止 MPV 默认剥离第二字幕的动画与定位标签。
加载/替换弹幕时保留主字幕选择，按文件名重新取得 MPV 分配的字幕轨 ID；关闭弹幕时恢复此前的第二字幕及其选项。
弹幕显示时会占用第二字幕槽，普通主字幕可同时显示。

## 控制

- 网页「MPV 弹幕设置与来源」：开关、透明度、字号、区域、速度、延迟，播放中即时同步。
- MPV **D**：临时开关；禁用状态启动时也可按 D 触发加载。
- 正延迟表示弹幕晚出现，暂停、跳转和播放倍速由 MPV 原生字幕时间轴处理。
- 「重新匹配 / 加载弹幕」可重试来源；过期请求不能覆盖已更换的条目。
- 原浏览器 `rife.danmaku` 偏好仅在服务端尚未配置时迁移一次，不覆盖已保存设置。

设置保存在 `user-data/danmaku-settings.json`。网络/解析错误仅反馈弹幕状态，不污染视频播放错误。
图片表情转为 alt 文本或方框占位；远程 HTML、ASS 控制标签不会被执行。

## 本机验证（2026-11-18）

Windows / RTX 3080 Ti，实际腾讯片源《吞噬星空》第 94 话，3840×2160、30 FPS、DistilDRBA v2_lite 3 倍。
来源返回 18,084 条弹幕，原生第二字幕轨已显示；按用户当时的 1/4 屏、27 号字、0.5 倍速度做防碰撞调度。
采样位置 94.008667 → 98.008667 秒，滤镜输出约 89.999973 FPS，播放/解码丢帧计数均为 0。
这是一段短时实测，不代表所有分辨率、倍率和负载都能达到同样性能。

证据：`var/mpv-danmaku-validation.json`、`var/mpv-danmaku-highfps-proof.png`。
回归覆盖设置验证、原生 ASS 动画生成、注入转义、防追尾、过期来源隔离、后台退出、主字幕保留、轨道 ID 更新、开关/延迟和偏好迁移。

```bat
runtime\python.exe -m unittest discover -s tests
node tests/test_mpv_danmaku_controls.js
node tests/test_web_danmaku.js
node tests/test_web_danmaku_engine.js
```
