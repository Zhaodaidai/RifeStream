/*
 * The MIT License (MIT)
 *
 * Copyright 2021 Kwai, Inc. All rights reserved.
 *
 * Permission is hereby granted, free of charge, to any person obtaining a copy of
 * this software and associated documentation files (the "Software"), to deal in
 * the Software without restriction, including without limitation the rights to
 * use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of
 * the Software, and to permit persons to whom the Software is furnished to do so,
 * subject to the following conditions:
 *
 * The above copyright notice and this permission notice shall be included in all
 * copies or substantial portions of the Software.
 *
 * THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
 * IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS
 * FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR
 * COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER
 * IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN
 * CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
 */

package com.kuaishou.akdanmaku.utils

/** A monotonic source clock shared by layout and presentation. Small errors slew, never seek. */
class DanmakuTimer(private val nanoTime: () -> Long = System::nanoTime) {
  var lastFrameTime = nanoTime()
    private set
  private var currentNanoTime = 0.0
  private var correctionNano = 0.0

  var factor = 1.0f
    @Synchronized get
    @Synchronized set(value) {
      val next = value.takeIf { it.isFinite() && it > 0f } ?: 1f
      if (field == next) return
      advance(nanoTime())
      field = next
    }

  var paused = true
    @Synchronized get
    @Synchronized set(value) {
      if (field == value) return
      advance(nanoTime())
      field = value
    }

  var deltaTimeSeconds = 0f
    private set

  val currentTimeMs: Long
    @Synchronized get() = (currentNanoTime / 1_000_000).toLong()

  /** Sample once per draw; no millisecond quantization in moving glyph positions. */
  val presentationTimeMs: Double
    @Synchronized get() {
      val elapsed = if (paused) 0.0 else (nanoTime() - lastFrameTime).coerceAtLeast(0).toDouble() * factor
      return (currentNanoTime + elapsed + correctionNano.coerceIn(-elapsed * .02, elapsed * .02)) / 1_000_000
    }

  @Synchronized
  fun start(startTimeMs: Long? = null, factor: Float = this.factor) {
    if (startTimeMs != null) {
      currentNanoTime = startTimeMs * 1_000_000.0
      correctionNano = 0.0
    }
    lastFrameTime = nanoTime()
    this.factor = factor
    paused = false
    deltaTimeSeconds = 0f
  }

  /** The caller handles real seeks; this never invalidates layouts or caches. */
  @Synchronized
  fun synchronize(positionMs: Long) {
    advance(nanoTime())
    correctionNano = positionMs * 1_000_000.0 - currentNanoTime
  }

  @Synchronized
  fun step(deltaTimeSeconds: Float? = null) {
    val now = nanoTime()
    if (deltaTimeSeconds == null) {
      advance(now)
    } else {
      val elapsed = if (paused) 0.0 else deltaTimeSeconds.coerceAtLeast(0f) * 1_000_000_000.0 * factor
      val correction = correctionNano.coerceIn(-elapsed * .02, elapsed * .02)
      currentNanoTime += elapsed + correction
      correctionNano -= correction
      this.deltaTimeSeconds = ((elapsed + correction) / 1_000_000_000).toFloat()
      lastFrameTime = now
    }
  }

  private fun advance(now: Long) {
    val elapsed = if (paused) 0.0 else (now - lastFrameTime).coerceAtLeast(0).toDouble() * factor
    val correction = correctionNano.coerceIn(-elapsed * .02, elapsed * .02)
    currentNanoTime += elapsed + correction
    correctionNano -= correction
    deltaTimeSeconds = ((elapsed + correction) / 1_000_000_000).toFloat()
    lastFrameTime = now
  }
}
