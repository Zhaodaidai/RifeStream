package app.marlboroadvance.mpvex.rife

import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.InetAddress
import java.net.SocketTimeoutException
import kotlin.concurrent.thread
import kotlinx.coroutines.*
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

class RifeDiscoveryTest {
  @Test fun validatesIdentityNoncePortAndSenderAddress() {
    fun response(service: String = "rife", nonce: String = "test", port: Int = 12345) =
      JSONObject().put("service", service).put("protocol", 1).put("nonce", nonce)
        .put("name", "Living room PC").put("port", port).put("host", "untrusted.example").toString()
    assertEquals(DiscoveredServer("Living room PC", "http://192.168.1.20:12345/"),
      RifeDiscovery.decode(response(), "192.168.1.20", "test"))
    assertNull(RifeDiscovery.decode(response(service = "other"), "127.0.0.1", "test"))
    assertNull(RifeDiscovery.decode(response(nonce = "stale"), "127.0.0.1", "test"))
    assertNull(RifeDiscovery.decode(response(port = 0), "127.0.0.1", "test"))
    assertNull(RifeDiscovery.decode(response(port = 65536), "127.0.0.1", "test"))
    assertNull(RifeDiscovery.decode("invalid", "127.0.0.1", "test"))
  }

  @Test fun realUdpDiscoveryDeduplicatesAndCancels() = runBlocking {
    val server = DatagramSocket(RifeDiscovery.PORT, InetAddress.getByName("127.0.0.1"))
    server.soTimeout = 200
    val worker = thread {
      while (!server.isClosed) {
        try {
          val packet = DatagramPacket(ByteArray(2048), 2048)
          server.receive(packet)
          val query = JSONObject(String(packet.data, 0, packet.length))
          val reply = JSONObject().put("service", "rife").put("protocol", 1)
            .put("nonce", query.getString("nonce")).put("name", "Fixture PC").put("port", 12345)
            .toString().toByteArray()
          repeat(2) { server.send(DatagramPacket(reply, reply.size, packet.address, packet.port)) }
        } catch (_: SocketTimeoutException) { }
          catch (_: java.net.SocketException) { break }
      }
    }
    try {
      val found = mutableListOf<DiscoveredServer>()
      withTimeout(7000) { RifeDiscovery.scan("http://127.0.0.1:12345/") { found.add(it) } }
      // Broadcast discovery can also find real desktops on the test network.
      val fixture = DiscoveredServer("Fixture PC", "http://127.0.0.1:12345/")
      assertEquals(listOf(fixture), found.filter { it.base == fixture.base })
      assertEquals(found.size, found.distinctBy { it.base }.size)
      val scan = launch { RifeDiscovery.scan(null) {} }
      delay(100)
      withTimeout(1000) { scan.cancelAndJoin() }
      println("APP_DISCOVERY_VERIFIED udp=true deduplicated=true custom_port=12345 cancellation=true")
    } finally { server.close(); worker.join(1000) }
  }
}
