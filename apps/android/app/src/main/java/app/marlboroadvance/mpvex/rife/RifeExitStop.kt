package app.marlboroadvance.mpvex.rife

import android.util.Log
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch
import kotlinx.coroutines.delay
import kotlinx.coroutines.withTimeout

internal object RifeExitStop {
  private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
  fun send(client: RifeClient, state: RifeState?, initialUrl: String?) {
    scope.launch {
      var failure: Exception? = null
      var target = state
      repeat(3) {
        try {
          withTimeout(4000) {
            // A quick Back may happen before the first poll. Only stop the URL we opened.
            if (target == null) {
              val current = client.state()
              if (initialUrl == null || current.media != initialUrl) return@withTimeout
              target = current
            }
            val owned = target ?: return@withTimeout
            if (!owned.mobile || owned.session == null || owned.playbackId == null) return@withTimeout
            client.stop(owned)
          }
          return@launch
        } catch (e: Exception) { failure = e }
        delay(300)
      }
      Log.w("rife", "退出播放器时停止服务端失败", failure)
    }
  }
}
