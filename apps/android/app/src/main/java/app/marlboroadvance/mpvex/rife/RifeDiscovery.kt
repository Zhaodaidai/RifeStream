package app.marlboroadvance.mpvex.rife

import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.Inet4Address
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.NetworkInterface
import java.net.SocketTimeoutException
import java.net.URI
import java.util.UUID
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.withContext
import org.json.JSONObject

data class DiscoveredServer(val name: String, val base: String)

object RifeDiscovery {
  const val PORT = 10001

  internal fun decode(data: String, host: String, nonce: String): DiscoveredServer? = runCatching {
    val json = JSONObject(data)
    require(json.optString("service") == "rife" && json.optInt("protocol") == 1)
    require(json.getString("nonce") == nonce)
    val port = json.getInt("port")
    require(port in 1..65535)
    DiscoveredServer(json.optString("name").take(80).ifBlank { "rife Desktop" },
      RifeProtocol.server("http://$host:$port/"))
  }.getOrNull()

  suspend fun scan(remembered: String?, onFound: suspend (DiscoveredServer) -> Unit) = withContext(Dispatchers.IO) {
    val destinations = linkedSetOf(InetAddress.getByName("255.255.255.255"))
    runCatching {
      NetworkInterface.getNetworkInterfaces().toList().filter { it.isUp && !it.isLoopback }.forEach { network ->
        network.interfaceAddresses.mapNotNull { it.broadcast }.forEach { destinations.add(it) }
      }
    }
    runCatching { URI(remembered.orEmpty()).host?.let { destinations.add(InetAddress.getByName(it)) } }
    val nonce = UUID.randomUUID().toString()
    val request = JSONObject().put("service", "rife").put("protocol", 1).put("nonce", nonce).toString().toByteArray()
    val seen = mutableSetOf<String>()
    DatagramSocket(null).use { socket ->
      socket.broadcast = true
      socket.bind(InetSocketAddress(0))
      socket.soTimeout = 200
      val deadline = System.nanoTime() + 4_500_000_000L
      var nextSend = 0L
      while (System.nanoTime() < deadline) {
        currentCoroutineContext().ensureActive()
        val now = System.nanoTime()
        if (now >= nextSend) {
          destinations.forEach { host -> runCatching { socket.send(DatagramPacket(request, request.size, host, PORT)) } }
          nextSend = now + 1_000_000_000L
        }
        val packet = DatagramPacket(ByteArray(2048), 2048)
        try { socket.receive(packet) } catch (_: SocketTimeoutException) { continue }
        if (packet.address !is Inet4Address) continue
        val server = decode(String(packet.data, packet.offset, packet.length, Charsets.UTF_8), packet.address.hostAddress!!, nonce) ?: continue
        if (seen.add(server.base)) onFound(server)
      }
    }
  }
}
