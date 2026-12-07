package app.marlboroadvance.mpvex.rife

import org.junit.Assert.*
import org.junit.Test

class RifeProtocolTest {
  private fun state(url: String?, mobile: Boolean = true) = RifeState(url,"session",1.0,"Episode",391.266,1440.0,mobile,null)
  @Test fun defaultsAndExplicitPorts() {
    assertEquals("http://192.168.10.184:10000/", RifeProtocol.server("192.168.10.184"))
    assertEquals("http://192.168.10.184:8080/", RifeProtocol.server("192.168.10.184:8080"))
    assertEquals("https://example.test:10000/", RifeProtocol.server("https://example.test/"))
    assertEquals("http://[::1]:10000/", RifeProtocol.server("[::1]"))
  }
  @Test fun invalidServerInputsRejected() {
    for (input in listOf("", "ftp://host", "http://user:pass@host", "host:99999", "host/path", "host/?token=x")) {
      assertThrows(IllegalArgumentException::class.java) { RifeProtocol.server(input) }
    }
  }
  @Test fun preservesEnteredServerOnMultiNicAndRelativePaths() {
    val base=RifeProtocol.server("192.168.10.184")
    assertEquals("http://192.168.10.184:10000/mobile-hls/new/index.m3u8", RifeProtocol.media(base,"/mobile-hls/new/index.m3u8"))
    assertEquals("http://192.168.10.184:10000/mobile-hls/new/index.m3u8", RifeProtocol.media(base,"http://127.0.0.1:10000/mobile-hls/new/index.m3u8"))
    assertNull(RifeProtocol.media(base,""))
  }
  @Test fun followsEpisodeAndSeekUrlExactlyOnce() {
    val follow=StreamFollower("a")
    follow.loaded("a")
    assertEquals(FollowAction.Wait,follow.update(state("a")))
    assertEquals(FollowAction.Load("b"),follow.update(state("b")))
    follow.loaded("b")
    assertEquals(FollowAction.Wait,follow.update(state("b")))
    assertEquals(FollowAction.Wait,follow.update(state(null)))
    assertEquals(FollowAction.Wait,follow.update(state(null)))
    assertEquals(FollowAction.Load("c"),follow.update(state("c")))
  }
  @Test fun localModeStopsStaleMobileStream() {
    val follow=StreamFollower("a")
    follow.loaded("a")
    assertEquals(FollowAction.Stop,follow.update(state("a",false)))
    assertEquals(FollowAction.Load("a"),follow.update(state("a")))
  }
  @Test fun sourceSeekClampsFullEpisodeAndRejectsNan() {
    assertEquals(391.266,RifeProtocol.seek(391.266,1440.0),.00001)
    assertEquals(1439.75,RifeProtocol.seek(2000.0,1440.0),.00001)
    assertThrows(IllegalArgumentException::class.java) { RifeProtocol.seek(Double.NaN,1440.0) }
    assertThrows(IllegalArgumentException::class.java) { RifeProtocol.seek(-1.0,1440.0) }
  }
  @Test fun seekPreparationKeepsPlayerAndFailedOpenRetriesWithoutReconnect() {
    val follow=StreamFollower(retryMillis=8000)
    assertEquals(FollowAction.Load("old"),follow.update(state("old"),0))
    follow.loaded("old")
    assertEquals(FollowAction.Wait,follow.update(state(null),1000))
    assertEquals(FollowAction.Load("seek"),follow.update(state("seek"),2000))
    assertEquals(FollowAction.Wait,follow.update(state("seek"),9000))
    assertEquals(FollowAction.Load("seek"),follow.update(state("seek"),10000))
    follow.loaded("old") // late old-file event cannot acknowledge the new stream
    assertEquals(FollowAction.Load("seek"),follow.update(state("seek"),18000))
    follow.loaded("seek")
    assertEquals(FollowAction.Wait,follow.update(state("seek"),30000))
    assertEquals(FollowAction.Stop,follow.update(state(null).copy(phase="stopped"),31000))
  }

}
