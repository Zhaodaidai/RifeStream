package app.marlboroadvance.mpvex.rife

import com.sun.net.httpserver.HttpServer
import java.net.InetSocketAddress
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

class RifeSessionTest {
  @Test fun stalledNativeRendererDoesNotBlockHttpSeekOrPolling() = runBlocking {
    val reads=AtomicInteger();val posted=CompletableDeferred<Double>();val entered=CompletableDeferred<Unit>()
    val progress=CompletableDeferred<JSONObject>()
    val progressPosts=AtomicInteger()
    val firstProgressAttempt=CompletableDeferred<Unit>()
    val events=java.util.concurrent.CopyOnWriteArrayList<String>()
    val server=HttpServer.create(InetSocketAddress("127.0.0.1",0),0)
    var version: String?=null
    fun response(exchange: com.sun.net.httpserver.HttpExchange, text: String) {
      version=exchange.requestHeaders.getFirst("X-Rife-Client-Version")
      val bytes=text.toByteArray();exchange.sendResponseHeaders(200,bytes.size.toLong());exchange.responseBody.use{it.write(bytes)}
    }
    val payload="""{"protocol":1,"playback":{"active_output":"mobile","session_id":"a","playback_id":1,"start":0,"duration":1440,"phase":"ready","mobile_url":"/mobile-hls/a/index.m3u8"}}"""
    server.createContext("/api/rife/v1/state") { exchange -> reads.incrementAndGet();response(exchange,payload) }
    server.createContext("/api/rife/v1/seek") { exchange ->
      val body=JSONObject(exchange.requestBody.bufferedReader().readText());posted.complete(body.getDouble("seconds"));response(exchange,payload)
    }
    server.createContext("/api/rife/v1/events") { exchange ->
      events.add(JSONObject(exchange.requestBody.bufferedReader().readText()).getString("event"));response(exchange,"{\"ok\":true}")
    }
    server.createContext("/api/rife/v1/progress") { exchange ->
      val sample=JSONObject(exchange.requestBody.bufferedReader().readText())
      if (progressPosts.incrementAndGet()==1) {
        exchange.sendResponseHeaders(503,-1);exchange.close()
        firstProgressAttempt.complete(Unit)
        return@createContext
      }
      progress.complete(sample)
      response(exchange,"{\"protocol\":1,\"ok\":true}")
    }
    server.start()
    val session=RifeSession(RifeClient("127.0.0.1:${server.address.port}"),null,{ _, _ -> entered.complete(Unit);awaitCancellation() },{throw AssertionError(it)})
    var running=launch { session.run() }
    try {
      withTimeout(3000){entered.await()}
      session.progress("http://127.0.0.1:${server.address.port}/mobile-hls/a/index.m3u8",100.0,true)
      withTimeout(3000){firstProgressAttempt.await()}
      running.cancelAndJoin()
      running=launch { session.run() } // Same paused sample survives lifecycle restart without a new clock event.
      val sample=withTimeout(3000){progress.await()}
      assertEquals(100.0,sample.getDouble("position"),.001)
      assertTrue(sample.getBoolean("paused"))
      assertEquals("a",sample.getString("session_id"))
      assertEquals(1,sample.getLong("playback_id"))
      repeat(10) { session.progress("http://127.0.0.1:${server.address.port}/mobile-hls/a/index.m3u8",100.0,true) }
      delay(100)
      assertEquals(2,progressPosts.get()) // Failed request retried; identical paused samples suppressed.
      session.seek(1000.0)
      assertEquals(1000.0,withTimeout(3000){posted.await()},.001)
      withTimeout(3000){while(reads.get()<3 || !events.contains("seek_accepted"))delay(20)}
      assertTrue(version == app.marlboroadvance.mpvex.BuildConfig.VERSION_NAME)
      assertTrue(events.contains("seek_requested"));assertTrue(events.contains("seek_sent"))
    } finally {running.cancelAndJoin();server.stop(0)}
  }
}
