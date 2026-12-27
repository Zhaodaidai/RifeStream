package com.kuaishou.akdanmaku.utils

import org.junit.Assert.*
import org.junit.Test

class DanmakuTimerTest {
  @Test fun velocityCacheInvalidatesOnlyForGeometryOrDuration() {
    val velocity = RollingMotion.Velocity()
    repeat(10000) { assertEquals(.265, velocity.get(1920f, 200f, 8000), .00000001) }
    assertEquals(.53, velocity.get(1920f, 200f, 4000), .00000001)
    assertEquals(.29, velocity.get(960f, 200f, 4000), .00000001)
    assertEquals(.34, velocity.get(960f, 400f, 4000), .00000001)
    assertEquals(1360.0, velocity.get(960f, 400f, 0), .00000001)
  }
  @Test fun precisePresentationFollowsDisplayWhenLayoutIsLate() {
    for (hz in listOf(60, 90, 120, 144, 165, 240)) {
      var now = 0L
      val timer = DanmakuTimer { now }
      timer.start(3_600_000)
      val velocity = (1920.0 + 200) / 8000
      var previous = RollingMotion.x(1920f, 3_600_000, velocity, timer.presentationTimeMs)
      for (i in 1..hz * 4) {
        now = (i * 1_000_000_000.0 / hz).toLong()
        // Simulate a worker publishing only once in four display frames.
        if (i % 4 == 0) timer.step()
        val x = RollingMotion.x(1920f, 3_600_000, velocity, timer.presentationTimeMs)
        assertEquals("$hz Hz frame $i", velocity * 1000 / hz, (previous - x).toDouble(), .0004)
        previous = x
      }
    }
  }

  @Test fun burstyClockReportsCannotJumpOrReversePositions() {
    for (hz in listOf(60, 120, 240)) {
      var now = 0L
      val timer = DanmakuTimer { now }
      timer.start(30_000)
      var previous = timer.presentationTimeMs
      for (i in 1..hz * 10) {
        now = (i * 1_000_000_000.0 / hz).toLong()
        val t = now / 1_000_000.0
        if (i % 5 != 0) timer.synchronize((30_000 + t - if (i % 3 == 0) 22 else 3).toLong())
        val position = timer.presentationTimeMs
        val step = (position - previous) * hz / 1000
        assertTrue("$hz Hz step $step", step in .979..1.021)
        assertTrue(kotlin.math.abs(position - 30_000 - t) < 25)
        previous = position
      }
    }
  }

  @Test fun pauseResumeAndSpeedChangesPreservePosition() {
    var now = 0L
    val timer = DanmakuTimer { now }
    timer.start(1000)
    now = 1_500_500_000
    val beforePause = timer.presentationTimeMs
    timer.paused = true
    now += 10_000_000_000
    assertEquals(beforePause, timer.presentationTimeMs, .0001)
    timer.start()
    assertEquals(beforePause, timer.presentationTimeMs, .0001)
    now += 1_000_000_000
    timer.factor = 2f
    val beforeSpeed = timer.presentationTimeMs
    now += 500_000_000
    assertEquals(beforeSpeed + 1000, timer.presentationTimeMs, .0001)
    timer.start(400)
    assertEquals(400.0, timer.presentationTimeMs, .0001)
  }

  @Test fun pendingErrorConvergesUnderFrequentReportsAndDoesNotDriftAfterwards() {
    var now = 0L
    val timer = DanmakuTimer { now }
    timer.start(10_000)
    for (i in 1..1920) {
      now = (i * 1_000_000_000.0 / 240).toLong()
      timer.synchronize((10_000 + now / 1_000_000.0 - 80).toLong())
      timer.factor = 1f
    }
    assertEquals(17_920.0, timer.presentationTimeMs, 1.1)
    val position = timer.presentationTimeMs
    now += 30_000_000_000
    assertEquals(position + 30_000, timer.presentationTimeMs, 1.1)
  }

  @Test fun manualStepHonorsPauseAndPlaybackSpeed() {
    val timer = DanmakuTimer { 0 }
    timer.start(0, 2f)
    timer.step(.125f)
    assertEquals(250, timer.currentTimeMs)
    timer.paused = true
    timer.step(1f)
    assertEquals(250, timer.currentTimeMs)
  }
}