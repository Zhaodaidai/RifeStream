package app.marlboroadvance.mpvex.rife

/** One source-clock mapping for the seekbar, remote progress and subtitle tracks. */
data class RifeTimeline(val start: Double, val duration: Double, val timestampBase: Double) {
  private val offset = start - timestampBase
  val subtitleDelay: Double get() = -offset
  fun clamp(seconds: Double): Double = seconds.coerceAtLeast(0.0).let {
    if (duration > 0.0) it.coerceAtMost(duration) else it
  }
  fun sourceTime(streamTime: Double): Double = clamp(offset + streamTime)
}

/** Native property events are frequent; HTTP needs at most two moving samples per second.
 * Pause/resume, backward seeks and session changes bypass the interval. */
class RifeProgressGate(private val intervalNanos: Long = 500_000_000L) {
  private data class Key(val media: String, val session: String?, val generation: Double?)
  private var key: Key? = null
  private var position = 0.0
  private var paused = false
  private var sentAt = 0L
  fun allow(media: String, state: RifeState, nextPosition: Double, nextPaused: Boolean, now: Long = System.nanoTime()): Boolean {
    val changedSession = key?.let { it.media != media || it.session != state.session || it.generation != state.playbackId } ?: true
    val changedPosition = nextPosition != position
    if (!changedSession && nextPaused == paused && (!changedPosition || (!nextPaused && nextPosition >= position && now - sentAt < intervalNanos))) return false
    if (changedSession) key = Key(media, state.session, state.playbackId)
    position = nextPosition; paused = nextPaused; sentAt = now
    return true
  }
}
