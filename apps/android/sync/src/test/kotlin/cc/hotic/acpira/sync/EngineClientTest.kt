package cc.hotic.acpira.sync

import cc.hotic.acpira.model.ClientInfo
import cc.hotic.acpira.model.Draft
import cc.hotic.acpira.model.Hello
import cc.hotic.acpira.model.HostMsg
import cc.hotic.acpira.model.ShellEnv
import cc.hotic.acpira.model.WebviewMsg
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.consumeAsFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.take
import kotlinx.coroutines.flow.toList
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.yield
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertIs
import kotlin.test.assertNotNull
import kotlin.test.assertTrue

/** The envelope order the engine relies on, against a transport the test feeds by hand */
class EngineClientTest {
  private class FakeTransport(val onSend: suspend (String) -> Boolean = { true }) : EngineTransport {
    val incoming = Channel<String>(Channel.UNLIMITED)
    val sent = mutableListOf<String>()
    override fun frames(): Flow<String> = incoming.consumeAsFlow()
    override suspend fun send(text: String): Boolean { sent += text; return onSend(text) }
    override fun close() { incoming.close() }
    fun types() = sent.map { Json.parseToJsonElement(it).jsonObject["type"]!!.jsonPrimitive.content }
  }

  private val hello = Hello(requestId = "h1", client = ClientInfo("test", "0"), env = ShellEnv(hostLanguage = "en"))

  @Test
  fun helloFirstThenAttachThenQueuedActions() = runTest {
    val wire = FakeTransport()
    val client = EngineClient(wire, hello)
    client.start(backgroundScope)
    // Posted before the engine answered: held until the view is attached
    client.post(WebviewMsg.Ready())
    client.post(WebviewMsg.Send("s1", "hi"))
    yield()
    assertEquals(listOf("hello"), wire.types())

    wire.incoming.send("""{"type":"helloOk","requestId":"h1","protocolVersion":1,"sessionsDir":"/tmp"}""")
    assertIs<EngineEvent.Connected>(client.events.first())
    yield()
    assertEquals(listOf("hello", "attachView", "webviewMessage", "webviewMessage"), wire.types())
    val send = Json.parseToJsonElement(wire.sent[3]).jsonObject["message"]!!.jsonObject
    assertEquals("send", send["type"]!!.jsonPrimitive.content)
    // A session action carries a clientId, so a resend after a lost link runs once
    assertNotNull(send["clientId"])
  }

  @Test
  fun hostMessagesOfThisViewOnlyAndUnknownRequestsAnswered() = runTest {
    val wire = FakeTransport()
    val client = EngineClient(wire, hello)
    client.start(backgroundScope)
    // Two envelopes in one frame, split on "\n"
    wire.incoming.send(
      """{"type":"helloOk","requestId":"h1","protocolVersion":1}""" + "\n" +
        """{"type":"hostMessage","viewId":"other","message":{"type":"noSession"}}""",
    )
    wire.incoming.send("""{"type":"hostMessage","viewId":"phone","message":{"type":"noSession"}}""")
    wire.incoming.send("""{"type":"platformRequest","requestId":"r1","request":{"method":"openFile","path":"/x"}}""")
    wire.incoming.send("""{"type":"platformRequest","request":{"method":"toast","level":"info","text":"hey"}}""")
    val events = client.events.take(3).toList()
    assertIs<EngineEvent.Connected>(events[0])
    assertEquals(HostMsg.NoSession, (events[1] as EngineEvent.Host).message)
    assertIs<EngineEvent.Platform>(events[2])
    val answer = wire.sent.map { Json.parseToJsonElement(it).jsonObject }.single { it["type"]!!.jsonPrimitive.content == "platformResponse" }
    assertEquals("r1", answer["requestId"]!!.jsonPrimitive.content)
    assertTrue(answer.containsKey("error"))
  }

  @Test
  fun aClosedWireEndsTheEvents() = runTest {
    val wire = FakeTransport()
    val client = EngineClient(wire, hello)
    client.start(backgroundScope)
    wire.incoming.close()
    assertEquals(listOf<EngineEvent>(EngineEvent.Closed(null)), client.events.toList())
  }

  @Test
  fun anUnansweredHelloGivesTheWireUp() = runTest {
    val wire = FakeTransport()
    val client = EngineClient(wire, hello, helloTimeoutMs = 1_000)
    client.start(backgroundScope)
    val closed = client.events.first()
    assertIs<EngineEvent.Closed>(closed)
    assertTrue(closed.reason.orEmpty().contains("did not answer"), "${closed.reason}")
    assertEquals(listOf("hello"), wire.types())
  }

  @Test
  fun aLostWireHandsOverWhatItMayNotHaveDelivered() = runTest {
    val wire = FakeTransport()
    val client = EngineClient(wire, hello)
    client.start(backgroundScope)
    wire.incoming.send("""{"type":"helloOk","requestId":"h1","protocolVersion":1}""")
    client.events.first()
    // Written just before the wire died: the engine may never have read it
    client.post(WebviewMsg.Send("s1", "written"))
    client.post(WebviewMsg.SelectSession("s1"))
    yield()
    wire.incoming.close()
    client.events.toList()
    // Posted after the end: never written
    client.post(WebviewMsg.Permission("s1", "b1", "allow"))
    val unsent = client.unsent()
    // Session actions only, oldest first, each keeping the clientId it was given so the engine runs it once
    assertEquals(listOf("send", "permission"), unsent.map { it.type })
    val written = Json.parseToJsonElement(wire.sent.last { it.contains("written") }).jsonObject["message"]!!.jsonObject
    assertEquals(written["clientId"]!!.jsonPrimitive.content, unsent[0].clientId)
  }

  @Test
  fun slowUploadKeepsItsPlaceUntilTheNativeWriteFinishes() = runTest {
    for (writtenAge in listOf(null, 1_000L, 60_000L)) {
      val gate = CompletableDeferred<Unit>()
      val writing = CompletableDeferred<Unit>()
      val wire = FakeTransport { line ->
        if (line.contains("clip.mp4")) { writing.complete(Unit); gate.await() }
        true
      }
      var time = 0L
      val client = EngineClient(wire, hello, now = { time })
      val video = WebviewMsg.Send("s", "clip", listOf(Draft.File("file:///clip.mp4", "clip.mp4", "AQID")), clientId = "video")
      val next = WebviewMsg.Send("s", "next", clientId = "next")
      client.start(backgroundScope)
      wire.incoming.send("""{"type":"helloOk","requestId":"h1","protocolVersion":1}""")
      client.post(video)
      client.post(next)
      writing.await()
      time += 65_000
      assertEquals(3, wire.sent.size)
      if (writtenAge != null) {
        gate.complete(Unit)
        yield()
        assertEquals(4, wire.sent.size)
        time += writtenAge
      }
      wire.close()
      client.events.toList()
      gate.complete(Unit)
      yield()
      assertEquals(if (writtenAge == 60_000L) emptyList() else listOf(video, next), client.unsent())
      assertEquals(if (writtenAge == null) 3 else 4, wire.sent.size)
    }
  }

  @Test
  fun failedHelloOrAttachViewWriteClosesInsteadOfReportingConnected() = runTest {
    // 1. Failing the initial hello write ends the client immediately without waiting for helloTimeoutMs.
    val deadHello = object : EngineTransport {
      val incoming = Channel<String>(Channel.UNLIMITED)
      override fun frames(): Flow<String> = incoming.consumeAsFlow()
      override suspend fun send(text: String): Boolean = false
      override fun close() { incoming.close() }
    }
    val c1 = EngineClient(deadHello, hello, helloTimeoutMs = 15_000)
    c1.start(backgroundScope)
    val closed1 = c1.events.first()
    assertIs<EngineEvent.Closed>(closed1)
    assertTrue(closed1.reason.orEmpty().contains("hello"), "${closed1.reason}")

    // 2. Failing the attachView write right after helloOk fails closed instead of emitting Connected.
    val deadAttach = object : EngineTransport {
      val incoming = Channel<String>(Channel.UNLIMITED)
      var writes = 0
      override fun frames(): Flow<String> = incoming.consumeAsFlow()
      override suspend fun send(text: String): Boolean = ++writes == 1
      override fun close() { incoming.close() }
    }
    val c2 = EngineClient(deadAttach, hello)
    c2.start(backgroundScope)
    deadAttach.incoming.send("""{"type":"helloOk","requestId":"h1","protocolVersion":1}""")
    val events = c2.events.toList()
    assertTrue(events.none { it is EngineEvent.Connected })
    val closed2 = assertIs<EngineEvent.Closed>(events.last())
    assertTrue(closed2.reason.orEmpty().contains("attachView"), "${closed2.reason}")
  }
}
