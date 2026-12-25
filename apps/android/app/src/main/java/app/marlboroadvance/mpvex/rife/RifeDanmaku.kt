package app.marlboroadvance.mpvex.rife

import android.view.View
import com.kuaishou.akdanmaku.DanmakuConfig
import com.kuaishou.akdanmaku.data.DanmakuItemData
import com.kuaishou.akdanmaku.render.SimpleRenderer
import com.kuaishou.akdanmaku.ui.DanmakuPlayer
import com.kuaishou.akdanmaku.ui.DanmakuView
import org.json.JSONObject
import kotlin.math.abs
import kotlin.math.ceil

/** Decisions use the real source clock, never the seekbar preview or encoder lead. */
class RifeDanmakuClock {
  private var paused = true
  private var initialized = false
  fun sample(positionMs: Long, engineMs: Long, stopped: Boolean): Boolean {
    val seek = !initialized || paused != stopped || abs(positionMs - engineMs) > 120
    paused = stopped
    initialized = true
    return seek
  }
}

class RifeDanmaku(private val view: DanmakuView) {
  private var player: DanmakuPlayer? = null
  private var clock = RifeDanmakuClock()
  private var sourceSeconds = 0.0
  private var paused = true
  private var foreground = true
  private var playbackSpeed = 1f
  private var running = false
  val isReady: Boolean get() = player != null

  companion object {
    fun prepare(payload: JSONObject): RifeDanmakuData {
      val settings = payload.optJSONObject("settings") ?: JSONObject()
      val speed = settings.optDouble("speed", 1.0).coerceIn(.1, 2.0)
      val font = settings.optInt("fontSize", 24).coerceIn(12, 36)
      val timing = payload.optJSONObject("timing")
      val area = settings.optInt("area", 50).let { preset -> listOf(10, 25, 50, 75, 100).minBy { kotlin.math.abs(it - preset) } }
      val config = DanmakuConfig(
        durationMs = timing?.optLong("fixed_ms", (4000 / speed).toLong()) ?: (4000 / speed).toLong(),
        rollingDurationMs = timing?.optLong("rolling_ms", (8000 / speed).toLong()) ?: (8000 / speed).toLong(),
        screenPart = area / 100f,
        alpha = 1f,
        textSizeScale = font / 24f, bold = false,
      )
      val entries = payload.getJSONArray("entries")
      val items = ArrayList<DanmakuItemData>(entries.length())
      val density = view.resources.displayMetrics.density
      val usableHeight = view.height.takeIf { it > 0 } ?: (view.resources.displayMetrics.heightPixels / density).toInt()
      val textHeight = ceil(font * 1.4f * density).toInt().coerceAtLeast(1)
      val regionHeight = (usableHeight * area / 100f).toInt().coerceAtLeast(1)
      val laneCount = (regionHeight / textHeight).coerceAtLeast(1)
      val regionTop = (usableHeight - regionHeight) / 2
      for (index in 0 until entries.length()) {
        val entry = entries.getJSONObject(index)
        val time = entry.optDouble("time", -1.0)
        val text = entry.optString("text")
        if (!time.isFinite() || time < 0 || text.isBlank()) continue
        val mode = entry.optInt("mode", 1)
        val row = index % laneCount
        val lane = if (mode == 4) laneCount - row - 1 else row
        val offset = regionTop + lane * textHeight
        items.add(DanmakuItemData(index.toLong(), (time * 1000).toLong(), text,
          mode, offset, entry.optInt("color", 0xffffff)))
      }
      return RifeDanmakuData(config, items)
    }
  }

  fun replace(data: RifeDanmakuData) {
    clear()
    val (config, items) = data
    if (items.isEmpty()) return
    player = DanmakuPlayer(SimpleRenderer()).also {
      it.bindView(view)
      it.updateConfig(config)
      it.updateData(items)
    }
    view.visibility = View.VISIBLE
    sync(sourceSeconds, paused)
  }

  fun sync(seconds: Double, stopped: Boolean, speed: Float = playbackSpeed) {
    playbackSpeed = speed
    sourceSeconds = seconds
    paused = stopped
    val p = player ?: return
    val position = (seconds * 1000).toLong().coerceAtLeast(0)
    val freeze = stopped || !foreground
    p.updatePlaySpeed(speed)
    if (clock.sample(position, p.getCurrentTimeMs(), freeze)) p.seekTo(position)
    if (freeze) {
      if (running) p.pause()
      running = false
      view.invalidate()
    } else if (!running) {
      p.start()
      running = true
    }
  }

  fun foreground(value: Boolean) {
    foreground = value
    sync(sourceSeconds, paused)
  }

  fun clear() {
    player?.release()
    player = null
    running = false
    clock = RifeDanmakuClock()
    view.danmakuPlayer = null
    view.visibility = View.GONE
  }
}

data class RifeDanmakuData(val config: DanmakuConfig, val items: List<DanmakuItemData>)
