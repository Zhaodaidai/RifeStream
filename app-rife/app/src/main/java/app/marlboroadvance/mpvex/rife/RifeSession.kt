package app.marlboroadvance.mpvex.rife

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock

/** HTTP control must never wait for native video or subtitle I/O. */
class RifeSession(
  private val client: RifeClient,
  initialUrl: String?,
  private val onState: suspend (RifeState, FollowAction) -> Unit,
  private val onError: (String) -> Unit,
) {
  private val follower = StreamFollower(initialUrl)
  private val transport = Mutex()
  private val states = Channel<RifeState>(Channel.CONFLATED)
  private data class Seek(val seconds: Double, val session: String?, val playback: Double?)
  private data class Event(val name: String, val state: RifeState?, val seconds: Double?, val detail: String?)
  private val seeks = Channel<Seek>(Channel.CONFLATED)
  private val events = Channel<Event>(64)
  @Volatile private var latest: RifeState? = null
  suspend fun run(): Unit = coroutineScope {
    launch {
      for (event in events) {
        try { client.report(event.name, event.state, event.seconds, event.detail) }
        catch (e: CancellationException) { throw e }
        catch (_: Exception) { /* Diagnostics cannot interrupt playback. */ }
      }
    }
    launch {
      for (state in states) {
        try {
          val action = follower.update(state)
          if (action is FollowAction.Load) report("load_requested")
          onState(state, action)
        } catch (e: CancellationException) { throw e }
          catch (e: Exception) { report("render_failed", e.message); onError("播放器加载失败，正在重试：${e.message}") }
      }
    }
    launch {
      var connected = false
      while (isActive) {
        try {
          transport.withLock { accept(client.state()) }
          if (!connected) { connected = true; report("connected") }
        } catch (e: CancellationException) { throw e }
          catch (e: Exception) { onError("服务端暂不可用，正在重连：${e.message}") }
        delay(1000)
      }
    }
    launch {
      for (first in seeks) {
        delay(300)
        var target = first
        while (true) { val next = seeks.tryReceive().getOrNull() ?: break; target = next }
        try {
          transport.withLock {
            val current = client.state()
            if (!current.mobile) throw IllegalStateException("服务端当前不是手机播放")
            if (target.session != current.session || target.playback != current.playbackId) {
              accept(current)
              throw IllegalStateException("播放已切换，请在新一集加载后跳转")
            }
            report("seek_sent", seconds=target.seconds)
            accept(client.seek(target.seconds, current))
            report("seek_accepted", seconds=target.seconds)
          }
        } catch (e: CancellationException) { throw e }
          catch (e: Exception) { report("seek_failed", e.message, target.seconds); onError("跳转失败：${e.message}") }
      }
    }
  }
  private fun accept(state: RifeState) { latest = state; states.trySend(state) }
  fun seek(seconds: Double) {
    report("seek_requested", seconds=seconds)
    seeks.trySend(Seek(seconds, latest?.session, latest?.playbackId))
  }
  fun fileLoaded(url: String) {
    follower.loaded(url)
    report("playback_restart", url)
    latest?.let { states.trySend(it) }
  }
  fun report(name: String, detail: String? = null, seconds: Double? = null) {
    events.trySend(Event(name, latest, seconds, detail?.take(300)))
  }
}
