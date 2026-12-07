package app.marlboroadvance.mpvex.rife

import org.junit.Assert.*
import org.junit.Test

class RifeTimelineTest {
  @Test fun oneMappingForSeekbarProgressAndSubtitles() {
    val t = RifeTimeline(391.266, 1440.0, 1.421333)
    assertEquals(391.266, t.sourceTime(1.421333), .000001)
    assertEquals(-389.844667, t.subtitleDelay, .000001)
    assertEquals(1440.0, t.sourceTime(2000.0), .001)
    assertEquals(0.0, RifeTimeline(0.0, 0.0, 1.4).sourceTime(0.0), .001)
    assertEquals(998.6, RifeTimeline(0.0, 0.0, 1.4).sourceTime(1000.0), .001)
  }

  @Test fun pauseDedupRateLimitAndSessionReset() {
    val s = RifeState("media", "a", 1.0, "episode", 0.0, 100.0, true, null)
    val gate = RifeProgressGate()
    var sent = 0
    repeat(120) { if (gate.allow("media",s,12.0,true,it * 500_000_000L)) sent++ }
    assertEquals(1,sent)
    assertTrue(gate.allow("media",s,12.0,false,60_000_000_000L))
    assertFalse(gate.allow("media",s,12.1,false,60_100_000_000L))
    assertTrue(gate.allow("media",s,12.2,true,60_200_000_000L))
    assertTrue(gate.allow("media",s,4.0,false,60_250_000_000L))
    assertTrue(gate.allow("media",s.copy(session="b",playbackId=2.0),4.0,false,60_260_000_000L))
    val moving = RifeProgressGate()
    sent=0
    repeat(100) { if(moving.allow("media",s,it/100.0,false,it*10_000_000L)) sent++ }
    assertEquals(2,sent)
  }
}
