package app.marlboroadvance.mpvex.rife

import java.net.URI

object RifeProtocol {
  const val SERVER_EXTRA = "rife_server"
  fun server(input: String): String {
    val value = input.trim()
    require(value.isNotEmpty()) { "请输入服务端 IP" }
    val uri = URI(if (value.contains("://")) value else "http://$value")
    require(uri.scheme in listOf("http", "https") && !uri.host.isNullOrBlank() && uri.userInfo == null && uri.query == null && uri.fragment == null && (uri.path.isNullOrEmpty() || uri.path == "/")) { "请输入 IP 或 IP:端口，例如 192.168.10.184:10000" }
    val port = if (uri.port == -1) 10000 else uri.port
    require(port in 1..65535) { "服务端端口无效" }
    return URI(uri.scheme, null, uri.host, port, "/", null, null).toASCIIString()
  }
  fun media(base: String, path: String?): String? {
    if (path.isNullOrBlank() || path == "null") return null
    val uri = URI(base).resolve(path)
    require(uri.scheme in listOf("http", "https")) { "播放链接协议无效" }
    // Follow the address the user entered, even on multi-NIC servers.
    val host = URI(base)
    return URI(host.scheme, null, host.host, host.port, uri.path, uri.query, null).toASCIIString()
  }
  fun seek(seconds: Double, duration: Double): Double {
    require(seconds.isFinite() && seconds >= 0) { "跳转时间无效" }
    return if (duration > 0) seconds.coerceAtMost((duration - .25).coerceAtLeast(0.0)) else seconds
  }
}

data class RifeState(
  val media: String?, val session: String?, val playbackId: Double?,
  val title: String, val start: Double, val duration: Double,
  val mobile: Boolean, val error: String?, val tracks: RifeTracks? = null,
  val phase: String = "preparing",
  val canPrevious: Boolean = false,
  val canNext: Boolean = false,
) {
  val timeline = RifeTimeline(start, duration, tracks?.timestampBase ?: 1.4)
}
data class RifeTracks(val revision: String, val subtitle: String?, val danmaku: String?, val timestampBase: Double, val delay: Double, val nativeDanmaku: String? = null)

sealed interface FollowAction {
  data class Load(val url: String) : FollowAction
  data object Stop : FollowAction
  data object Wait : FollowAction
}
class StreamFollower(initialUrl: String? = null, private val retryMillis: Long = 8000) {
  private var loaded: String? = null
  private var requested: String? = initialUrl
  private var requestedAt = System.currentTimeMillis()
  fun loaded(url: String) {
    if (url == requested) loaded = url // Ignore delayed events from the previous session.
  }
  fun update(state: RifeState, now: Long = System.currentTimeMillis()): FollowAction {
    val next = state.media.takeIf { state.mobile }
    if (!state.mobile || state.phase in listOf("stopped", "failed")) {
      val hadStream = requested != null || loaded != null
      requested = null; loaded = null
      return if (hadStream) FollowAction.Stop else FollowAction.Wait
    }
    // A seek temporarily has no manifest. Keep the player alive until replacement is ready.
    if (next == null || next == loaded) return FollowAction.Wait
    if (next == requested && now - requestedAt < retryMillis) return FollowAction.Wait
    requested = next; loaded = null; requestedAt = now
    return FollowAction.Load(next)
  }
}
