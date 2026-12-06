# rife Android 定制版

原始 mpvEx 位于 ../app；定制源代码位于 app-rife，保留上游 LICENSE。应用名 rife，安装包 app.rife.player.debug。

## 使用

1. 电脑启动 rife 桌面程序，选择手机播放，并选择影片。
2. 手机与电脑连接同一局域网，在 rife 输入服务端 IP（默认端口 10000，可填写 IP:端口）。连接信息自动保存。
3. APP 自动获取当前播放会话，跟随换集；直接拖动 APP 进度条向服务端提交源视频时间。无需复制播放链接。
4. 源字幕在播放器字幕菜单选择；弹幕使用服务端匹配的 ASS 侧文件，设置在电脑桌面界面 调整。

## 当前链路

GET /api/rife/v1/state、POST /api/rife/v1/seek 使用专用协议 v1。跳转携带 session_id/playback_id，拒绝过期请求；请求合并和状态轮询独立于播放器 I/O。PLAYBACK_RESTART 确认新流后结束跳转等待。

视频使用连续 HTTP MPEG-TS，保留 HEVC Main10/P010 输出，音频为 AAC。当前会话文件为 stream.ts，保留最近三个会话；单个长会话文件仍会增长。字幕和弹幕通过独立侧文件加载。

播放器复用现有 Activity/Surface/libmpv，通过 stop/loadfile 切换会话；initialize 之后显式设 idle=yes，避免底层 idle=once 导致核心退出。用户已确认 1.0.4 手机上可跳转。1.0.5 是代码清理版，删除废弃字段和无效成员，安装后仍需手机验收。

## 构建与验证

使用 runtime/android-build 的 JDK 21 和 Android SDK：

    gradlew.bat :app:assembleStandardDebug :app:testStandardDebugUnitTest --no-daemon --max-workers=2

安装包位于 ../dist/rife。服务端事件记录于 var/rife-client-events.jsonl，不向外部发送。
