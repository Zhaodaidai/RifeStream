package app.marlboroadvance.mpvex.rife

import com.sun.net.httpserver.HttpServer
import java.net.InetSocketAddress
import kotlinx.coroutines.runBlocking
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

class RifeClientTest {
  @Test fun followsNewEpisodeAndSourceSeekThroughRealHttp() = runBlocking {
    var snapshot = """{"active_output":"mobile","mobile_url":"/mobile-hls/a/index.m3u8","session_id":"a","playback_id":1,"start":391.266,"duration":1440,"current":{"title":"第一集"},"mobile_tracks":{"revision":1,"subtitle_url":null,"danmaku_url":null,"timestamp_base":1.421333}}"""
    var posted: JSONObject? = null
    val server = HttpServer.create(InetSocketAddress("127.0.0.1",0),0)
    server.createContext("/api/rife/v1/state") { exchange ->
      val data=("{\"protocol\":1,\"playback\":"+snapshot+"}").toByteArray();exchange.sendResponseHeaders(200,data.size.toLong());exchange.responseBody.use{it.write(data)}
    }
    server.createContext("/api/rife/v1/seek") { exchange ->
      posted=JSONObject(exchange.requestBody.bufferedReader().readText())
      snapshot="""{"active_output":"mobile","mobile_url":null,"session_id":"seek-session","playback_id":3,"start":1000,"duration":1440}"""
      val data=("{\"protocol\":1,\"playback\":"+snapshot+"}").toByteArray();exchange.sendResponseHeaders(200,data.size.toLong());exchange.responseBody.use{it.write(data)}
    }
    server.start()
    try {
      val base="http://127.0.0.1:${server.address.port}/"
      val client=RifeClient(base)
      val follow=StreamFollower()
      val first=client.state()
      assertEquals(FollowAction.Load(base+"mobile-hls/a/index.m3u8"),follow.update(first))
      assertNull(first.tracks?.subtitle)
      snapshot="""{"active_output":"mobile","mobile_url":"/mobile-hls/b/index.m3u8","session_id":"b","playback_id":2,"start":0,"duration":1440,"current":{"title":"第二集"}}"""
      val next=client.state()
      assertEquals("第二集",next.title)
      assertEquals(FollowAction.Load(base+"mobile-hls/b/index.m3u8"),follow.update(next))
      val seeking=client.seek(1000.0,next)
      assertEquals(1000.0,posted!!.getDouble("seconds"),.001)
      assertEquals("b",posted!!.getString("session_id"))
      assertEquals(2.0,posted!!.getDouble("playback_id"),.001)
      assertEquals(FollowAction.Wait,follow.update(seeking))
      snapshot="""{"active_output":"mobile","mobile_url":"/mobile-hls/seek-session/index.m3u8","session_id":"seek-session","playback_id":3,"start":1000,"duration":1440}"""
      assertEquals(FollowAction.Load(base+"mobile-hls/seek-session/index.m3u8"),follow.update(client.state()))
    } finally { server.stop(0) }
  }
}
