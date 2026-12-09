package app.marlboroadvance.mpvex.rife

import com.sun.net.httpserver.HttpServer
import java.net.InetSocketAddress
import kotlinx.coroutines.runBlocking
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

class RifeClientTest {
  @Test fun exitStopSurvivesPlayerScopeAndHandlesEarlyExit() = runBlocking {
    var posted: JSONObject? = null
    val stopped = java.util.concurrent.CountDownLatch(1)
    val server = HttpServer.create(InetSocketAddress("127.0.0.1", 0), 0)
    server.createContext("/api/rife/v1/state") { exchange ->
      val data = """{"protocol":1,"playback":{"active_output":"mobile","mobile_url":"/mobile-ts/owned/stream.ts","session_id":"owned","playback_id":9}}""".toByteArray()
      exchange.sendResponseHeaders(200, data.size.toLong()); exchange.responseBody.use { it.write(data) }
    }
    server.createContext("/api/rife/v1/stop") { exchange ->
      posted = JSONObject(exchange.requestBody.bufferedReader().readText())
      val data = """{"ok":true}""".toByteArray()
      exchange.sendResponseHeaders(200, data.size.toLong()); exchange.responseBody.use { it.write(data) }
      stopped.countDown()
    }
    server.start()
    try {
      val client = RifeClient("http://127.0.0.1:${server.address.port}/")
      val player = RifeSession(client, client.base + "mobile-ts/owned/stream.ts", { _, _ -> }, {})
      player.stopOnExit() // No run()/poll: player was closed immediately.
      player.stopOnExit() // Activity finish and onStop must share one request.
      assertTrue(stopped.await(5, java.util.concurrent.TimeUnit.SECONDS))
      assertEquals("owned", posted!!.getString("session_id"))
      assertEquals(9L, posted!!.getLong("playback_id"))
    } finally { server.stop(0) }
  }

  @Test fun mobileQueueControlUsesSessionAndReportsAvailableDirections() = runBlocking {
    var posted: JSONObject? = null
    val server = HttpServer.create(InetSocketAddress("127.0.0.1",0),0)
    server.createContext("/api/rife/v1/queue/next") { exchange ->
      posted = JSONObject(exchange.requestBody.bufferedReader().readText())
      val data = """{"protocol":1,"playback":{"active_output":"mobile","session_id":"next-session","playback_id":8,"current":{"title":"下一集"},"queue":{"can_previous":true,"can_next":false}}}""".toByteArray()
      exchange.sendResponseHeaders(200,data.size.toLong()); exchange.responseBody.use { it.write(data) }
    }
    server.start()
    try {
      val client=RifeClient("http://127.0.0.1:${server.address.port}/")
      val next=client.queue("next", RifeState(null,"old-session",7.0,"当前",0.0,10.0,true,null))
      assertEquals("old-session", posted!!.getString("session_id"))
      assertEquals(7.0, posted!!.getDouble("playback_id"), .001)
      assertEquals("下一集", next.title)
      assertTrue(next.canPrevious)
      assertFalse(next.canNext)
    } finally { server.stop(0) }
  }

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
