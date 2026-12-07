package app.marlboroadvance.mpvex.rife

import app.marlboroadvance.mpvex.BuildConfig
import java.io.IOException
import java.util.concurrent.TimeUnit
import kotlin.coroutines.resume
import kotlin.coroutines.resumeWithException
import kotlinx.coroutines.suspendCancellableCoroutine
import okhttp3.Call
import okhttp3.Callback
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.RequestBody.Companion.toRequestBody
import org.json.JSONObject

class RifeClient(input: String) {
  val base = RifeProtocol.server(input)
  private val http = OkHttpClient.Builder().connectTimeout(3, TimeUnit.SECONDS)
    .readTimeout(30, TimeUnit.SECONDS).callTimeout(35, TimeUnit.SECONDS).build()
  suspend fun danmaku(url: String): JSONObject = request(url.removePrefix(base))
  suspend fun state(): RifeState = decode(request("api/rife/v1/state"))
  suspend fun stop(state: RifeState) {
    request("api/rife/v1/stop", JSONObject().put("session_id", state.session)
      .put("playback_id", state.playbackId?.toLong()))
  }
  suspend fun progress(position: Double, paused: Boolean, state: RifeState) {
    request("api/rife/v1/progress", JSONObject().put("session_id", state.session)
      .put("playback_id", state.playbackId?.toLong()).put("position", position).put("paused", paused))
  }
  suspend fun seek(seconds: Double, state: RifeState): RifeState {
    val body = JSONObject().put("seconds", RifeProtocol.seek(seconds, state.duration))
    state.session?.let { body.put("session_id", it) }
    state.playbackId?.let { body.put("playback_id", it.toLong()) }
    return decode(request("api/rife/v1/seek", body))
  }
  suspend fun queue(direction: String, state: RifeState): RifeState {
    require(direction == "previous" || direction == "next")
    val body = JSONObject().put("session_id", state.session).put("playback_id", state.playbackId?.toLong())
    return decode(request("api/rife/v1/queue/$direction", body))
  }
  suspend fun report(event: String, state: RifeState?, seconds: Double?, detail: String?) {
    val body = JSONObject().put("event", event).put("client_version", BuildConfig.VERSION_NAME)
      .put("client_time_ms", System.currentTimeMillis())
    state?.session?.let { body.put("session_id", it) }
    seconds?.let { body.put("seconds", it) }
    detail?.let { body.put("detail", it) }
    request("api/rife/v1/events", body)
  }
  private suspend fun request(path: String, body: JSONObject? = null): JSONObject = suspendCancellableCoroutine { continuation ->
    val builder = Request.Builder().url(base + path).header("Cache-Control", "no-cache").header("X-Rife-Client-Version", BuildConfig.VERSION_NAME)
    if (body != null) builder.post(body.toString().toRequestBody("application/json; charset=utf-8".toMediaType()))
    val call = http.newCall(builder.build())
    continuation.invokeOnCancellation { call.cancel() }
    call.enqueue(object : Callback {
      override fun onFailure(call: Call, e: IOException) { if (continuation.isActive) continuation.resumeWithException(e) }
      override fun onResponse(call: Call, response: Response) {
        try {
          response.use {
            val text = it.body.string()
            if (!it.isSuccessful) throw IOException(runCatching { JSONObject(text).optString("error") }.getOrNull()?.takeIf(String::isNotBlank) ?: "服务端 HTTP ${it.code}")
            val result = JSONObject(text)
            if (continuation.isActive) continuation.resume(result)
          }
        } catch (e: Exception) { if (continuation.isActive) continuation.resumeWithException(e) }
      }
    })
  }
  private fun decode(payload: JSONObject): RifeState {
    require(payload.optInt("protocol") == 1) { "请更新服务端以使用 rife 专属协议 v1" }
    val json = payload.getJSONObject("playback")
    val t = json.optJSONObject("mobile_tracks")
    fun field(key: String) = json.optString(key).takeIf { it.isNotBlank() && it != "null" }
    val tracks = t?.let {
      RifeTracks(it.optString("revision"), RifeProtocol.media(base, it.optString("subtitle_url")),
        RifeProtocol.media(base, it.optString("danmaku_url")), it.optDouble("timestamp_base", 1.4), it.optDouble("danmaku_delay", 0.0), RifeProtocol.media(base, it.optString("danmaku_data_url")))
    }
    return RifeState(RifeProtocol.media(base, field("mobile_url")), field("session_id"),
      json.optDouble("playback_id").takeIf(Double::isFinite), json.optJSONObject("current")?.optString("title")?.takeIf(String::isNotBlank) ?: "rife",
      json.optDouble("start", 0.0), json.optDouble("duration", 0.0), field("active_output") == "mobile", field("last_error"), tracks, field("phase") ?: "preparing",
      json.optJSONObject("queue")?.optBoolean("can_previous") ?: false, json.optJSONObject("queue")?.optBoolean("can_next") ?: false)
  }
}
