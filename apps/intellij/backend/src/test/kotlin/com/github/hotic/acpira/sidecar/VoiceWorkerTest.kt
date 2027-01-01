package com.github.hotic.acpira.sidecar

import com.google.gson.JsonParser
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assume.assumeFalse
import org.junit.Test
import java.util.concurrent.Executors
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit

// The same two cases as the Node and Rust workers', over a shell script as the process
class VoiceWorkerTest {
    private val got = LinkedBlockingQueue<String>()
    private val io = Executors.newSingleThreadExecutor()
    private val info = JsonParser.parseString("""{"type":"voice","op":"info"}""")

    private fun scripted(script: String): VoiceWorker {
        assumeFalse(System.getProperty("os.name").startsWith("Windows"))
        return VoiceWorker({ listOf("/bin/sh", "-c", script) }, { emptyMap() }, { io.execute(it) }, {}) { view, m -> got.add("${view ?: "*"} $m") }
    }

    private fun next() = got.poll(10, TimeUnit.SECONDS)

    @Test fun `an idle process is closed and the next message starts another`() {
        val w = scripted("""while read -r l; do echo "{\"view\":\"v\",\"msg\":$$}"; echo '{"idle":1}'; done; echo '{"view":"v","msg":"closed"}'""")
        io.execute { w.send("v", info) }
        val first = next()
        // Its input ended, so it said its last line; that is no crash
        assertEquals("v \"closed\"", next())
        io.execute { w.send("v", info) }
        assertNotEquals(first, next())
        assertEquals("v \"closed\"", next())
    }

    @Test fun `a crash reaches every page and the next message starts over`() {
        val w = scripted("read -r l; exit 134")
        repeat(2) {
            io.execute { w.send("v", info) }
            assertEquals("""* {"type":"voice","state":"gone"}""", next())
        }
    }
}
