package app.marlboroadvance.mpvex.rife

import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

class RifeDanmakuTest {
  @Test fun clockDoesNotSeekEveryVideoFrameAndResynchronizesDiscontinuities() {
    val clock = RifeDanmakuClock()
    assertTrue(clock.sample(10000, 0, false))
    repeat(130) { assertFalse(clock.sample(10000 + it * 8L, 10000 + it * 8L + 20, false)) }
    assertTrue(clock.sample(11040, 11020, true))
    repeat(130) { assertFalse(clock.sample(11040, 11040, true)) }
    assertTrue(clock.sample(11040, 11040, false))
    assertTrue(clock.sample(1000, 11050, false))
    assertTrue(clock.sample(50000, 11060, false))
  }

  @Test fun sourceDataPreservesChineseModesColorsAndServerSettings() {
    val data = RifeDanmaku.prepare(JSONObject("""{"settings":{"fontSize":36,"speed":2,"area":25,"opacity":60},"entries":[{"time":1.25,"text":"中文弹幕","mode":5,"color":16711680},{"time":2,"text":"底部","mode":4},{"time":-1,"text":"无效"}]}"""))
    assertEquals(2, data.items.size)
    assertEquals("中文弹幕", data.items[0].content)
    assertEquals(1250L, data.items[0].position)
    assertEquals(5, data.items[0].mode)
    assertEquals(16711680, data.items[0].textColor)
    assertEquals(4, data.items[1].mode)
    assertEquals(4000L, data.config.rollingDurationMs)
    assertEquals(2000L, data.config.durationMs)
    assertEquals(1f, data.config.alpha, .001f)
    assertEquals(.25f, data.config.screenPart, .001f)
    assertEquals(1.5f, data.config.textSizeScale, .001f)
  }
  @Test fun screenAreaPreservesAllFiveServerPresets() {
    for (area in listOf(10, 25, 50, 75, 100)) {
      val payload = JSONObject().put("settings", JSONObject().put("area", area)).put("entries", org.json.JSONArray())
      assertEquals(area / 100f, RifeDanmaku.prepare(payload).config.screenPart, .001f)
    }
  }
  @Test fun durationUsesSharedServerTiming() {
    val data = RifeDanmaku.prepare(JSONObject("""{"settings":{"speed":1},"timing":{"rolling_ms":12000,"fixed_ms":6000},"entries":[]}"""))
    assertEquals(12000L, data.config.rollingDurationMs)
    assertEquals(6000L, data.config.durationMs)
  }
}
