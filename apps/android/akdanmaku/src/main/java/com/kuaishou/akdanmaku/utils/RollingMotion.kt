package com.kuaishou.akdanmaku.utils

/** Immutable trajectory inputs; no layout, bitmap allocation or rounding on a display tick. */
internal object RollingMotion {
  class Velocity {
    private var screenWidth = Float.NaN
    private var textWidth = Float.NaN
    private var durationMs = 0L
    private var value = 0.0

    fun get(screen: Float, text: Float, duration: Long): Double {
      if (screenWidth != screen || textWidth != text || durationMs != duration) {
        screenWidth = screen
        textWidth = text
        durationMs = duration
        value = (screen + text).toDouble() / duration.coerceAtLeast(1)
      }
      return value
    }
  }
  fun x(screenWidth: Float, startTimeMs: Long, velocityPxPerMs: Double, timeMs: Double): Float =
    screenWidth - ((timeMs - startTimeMs) * velocityPxPerMs).toFloat()
}