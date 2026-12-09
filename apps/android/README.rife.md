# rife Android 定制版

定制源码位于 `apps/android`，保留上游 LICENSE。应用名 rife，安装包 app.rife.player.debug。

## 使用

1. 电脑启动 `dist/rife-desktop/rife.exe`，选择手机播放和影片。
2. 手机连接同一局域网，输入电脑 IP（默认端口 10000，也可填写 IP:端口）。连接信息自动保存。
3. APP 自动跟随换集，并支持上下集、暂停、进度跳转，不需要复制链接。
4. 源字幕在播放器中选择；独立 AkDanmaku 弹幕层的数据和设置由 Rust 服务端统一管理。

## 当前链路

专用协议 v1 使用 `/api/rife/v1`。视频为连续 HTTP MPEG-TS，保持 HEVC Main10/P010，音频为 AAC；不使用 HLS。字幕和弹幕走独立数据通道。

跳转携带 session_id/playback_id，拒绝过期请求。播放器复用 Activity/Surface/libmpv；服务端统一处理播放时间与会话切换。

## 构建

在项目根目录运行 `./tools/build_android.ps1`。脚本使用 `%LOCALAPPDATA%/rife/toolchains/android-build` 内 JDK 21 和 SDK，可通过 `RIFE_DEV_HOME` 改变开发目录。

脚本执行 standardDebug 构建及 JVM 单测，将当前 arm64/universal 安装包和 SHA256 清单放入 `dist/android`。
