# PC / APP 独立弹幕层（2026-12-06）

本地默认使用 Rust 子进程 `rife.exe --pc-danmaku`：通过 MPV IPC 观察真实播放时钟，在 MPV 拥有的透明、鼠标穿透窗口内使用 DirectComposition / Direct2D / DirectWrite 合成弹幕。DWM VSync 驱动滚动弹幕，不受视频源 FPS 或补帧倍数限制。普通源字幕和 uosc 继续由 MPV 渲染。当前没有把 libmpv 嵌入主程序，也没有更换视频渲染器。

服务端 `user-data/danmaku-settings.json` 是两端唯一持久设置；同一个版本化 JSON 提供 settings、reference、timing、entries、source_comments。PC 读取会话控制文件，APP 通过专属协议下载相同数据。两端共用开关、透明度、字号、区域、速度、延迟；碰撞布局由服务端排布，APP 可按屏幕重新布局。PC 按 d 写带 session_id 的请求，由服务端保存并同步桌面 UI。过期会话不能覆盖设置。保留未排布的原始弹幕，调大区域后可以恢复先前因拥挤而省略的弹幕。

PC 暂停/缓存/跳转时冻结或重定位源时钟；切集复用 MPV 和弹幕进程，只更换 context。暂停且画面不变时阻塞等待 Windows/IPC 事件，不设刷新定时器。字体纹理缓存限制 512 项 / 16 MiB；暖缓存帧只画 GPU 位图。创建 GPU 失败或 8 秒未启动时回退到下述 ASS 路径，正常字幕选择保持不变。独占全屏、HDR、跨不同刷新率显示器移动尚待实际设备验收。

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
