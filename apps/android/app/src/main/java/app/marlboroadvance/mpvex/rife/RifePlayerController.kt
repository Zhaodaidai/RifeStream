package app.marlboroadvance.mpvex.rife

import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleOwner
import androidx.lifecycle.lifecycleScope
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.launch

class RifePlayerController(
  owner: LifecycleOwner,
  server: String,
  initialUrl: String?,
  onState: suspend (RifeState, FollowAction) -> Unit,
  onError: (String) -> Unit,
) {
  private val session = RifeSession(RifeClient(server), initialUrl, onState, onError)
  init {
    owner.lifecycleScope.launch {
      owner.repeatOnLifecycle(Lifecycle.State.STARTED) { session.run() }
    }
  }
  fun seek(seconds: Double) = session.seek(seconds)
  fun stopOnExit() = session.stopOnExit()
  fun progress(media: String, position: Double, paused: Boolean) = session.progress(media, position, paused)
  fun queue(direction: String) = session.queue(direction)
  fun fileLoaded(url: String) = session.fileLoaded(url)
  fun report(name: String, detail: String? = null) = session.report(name, detail)
}
