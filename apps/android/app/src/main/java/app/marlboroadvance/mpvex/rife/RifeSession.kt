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
  private val initialUrl: String?,
  private val onState: suspend (RifeState, FollowAction) -> Unit,
  private val onError: (String) -> Unit,
) {
  private val follower = StreamFollower(initialUrl)
  private val transport = Mutex()
  private val states = Channel<RifeState>(Channel.CONFLATED)
  private data class Seek(val seconds: Double, val session: String?, val playback: Double?)
  private data class Event(val name: String, val state: RifeState?, val seconds: Double?, val detail: String?)
  private val seeks = Channel<Seek>(Channel.CONFLATED)
  private val queueSteps = Channel<String>(Channel.CONFLATED)
  private data class Progress(val position: Double, val paused: Boolean, val state: RifeState)
  private val progressUpdates = Channel<Progress>(Channel.CONFLATED)
  private val progressGate = RifeProgressGate()
  private var latestProgress: Progress? = null
  private var acknowledgedProgress: Progress? = null
  private val events = Channel<Event>(64)
  @Volatile private var latest: RifeState? = null
  private var exiting = false
  fun stopOnExit() {
    if (exiting) return
    exiting = true
    // Application-owned work survives destruction of the player Activity.
    RifeExitStop.send(client, latest, initialUrl)
  }
  suspend fun run(): Unit = coroutineScope {
    // Lifecycle cancellation may interrupt a paused sample without another clock event.
    latestProgress?.takeIf { it != acknowledgedProgress }?.let { progressUpdates.trySend(it) }
    launch {
      for (first in progressUpdates) {
        var p = first
        while (isActive) {
          while (true) { p = progressUpdates.tryReceive().getOrNull() ?: break }
          if (latest?.session != p.state.session || latest?.playbackId != p.state.playbackId) break
          try { client.progress(p.position, p.paused, p.state); acknowledgedProgress = p; break }
          catch (e: CancellationException) { throw e }
          catch (_: Exception) { delay(1000) } // Retry the latest sample without blocking native I/O.
        }
      }
    }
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
      for (direction in queueSteps) {
        try {
          transport.withLock {
            val current = client.state()
            if (!current.mobile) throw IllegalStateException("服务端当前不是手机播放")
            accept(client.queue(direction, current))
          }
        } catch (e: CancellationException) { throw e }
          catch (e: Exception) { onError("切换分集失败：${e.message}") }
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
  private fun accept(state: RifeState) { if (!exiting) { latest = state; states.trySend(state) } }
  fun progress(media: String, position: Double, paused: Boolean) {
    val state = latest ?: return
    if (!state.mobile || state.media != media || !position.isFinite()) return
    if (progressGate.allow(media, state, position, paused)) {
      val sample = Progress(state.timeline.clamp(position), paused, state)
      latestProgress = sample
      progressUpdates.trySend(sample)
    }
  }
  fun seek(seconds: Double) {
    report("seek_requested", seconds=seconds)
    seeks.trySend(Seek(seconds, latest?.session, latest?.playbackId))
  }
  fun queue(direction: String) { if (direction == "previous" || direction == "next") queueSteps.trySend(direction) }
  fun fileLoaded(url: String) {
    follower.loaded(url)
    report("playback_restart", url)
    latest?.let { states.trySend(it) }
  }
  fun report(name: String, detail: String? = null, seconds: Double? = null) {
    events.trySend(Event(name, latest, seconds, detail?.take(300)))
  }
}
