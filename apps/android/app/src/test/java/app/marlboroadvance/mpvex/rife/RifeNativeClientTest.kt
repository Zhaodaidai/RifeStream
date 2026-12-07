package app.marlboroadvance.mpvex.rife

import com.sun.net.httpserver.HttpServer
import java.net.InetSocketAddress
import kotlinx.coroutines.runBlocking
import org.junit.Assert.*
import org.junit.Test

class RifeNativeClientTest {
  @Test fun nativeDataUsesEnteredHostAndPreservesChineseOverHttp() = runBlocking {
    val server = HttpServer.create(InetSocketAddress("127.0.0.1", 0), 0)
    server.createContext("/api/rife/v1/state") { exchange ->
      val bytes = """{"protocol":1,"playback":{"active_output":"mobile","mobile_tracks":{"revision":2,"danmaku_data_url":"http://192.168.1.10:10000/mobile-ts/session/danmaku-data.json?v=2","danmaku_delay":2}}}""".toByteArray()
      exchange.sendResponseHeaders(200, bytes.size.toLong())
      exchange.responseBody.use { it.write(bytes) }
    }
    server.createContext("/mobile-ts/session/danmaku-data.json") { exchange ->
      assertEquals("v=2", exchange.requestURI.query)
      val bytes = """{"entries":[{"time":1.25,"text":"中文弹幕","mode":5}],"settings":{"opacity":60}}""".toByteArray()
      exchange.responseHeaders.set("Content-Type", "application/json; charset=utf-8")
      exchange.sendResponseHeaders(200, bytes.size.toLong())
      exchange.responseBody.use { it.write(bytes) }
    }
    server.start()
    try {
      val base = "http://127.0.0.1:${server.address.port}/"
      val client = RifeClient(base)
      val tracks = client.state().tracks!!
      assertEquals(base + "mobile-ts/session/danmaku-data.json?v=2", tracks.nativeDanmaku)
      assertEquals(2.0, tracks.delay, .001)
      val data = RifeDanmaku.prepare(client.danmaku(tracks.nativeDanmaku!!))
      assertEquals("中文弹幕", data.items.single().content)
      assertEquals(1250L, data.items.single().position)
    } finally { server.stop(0) }
  }
}
