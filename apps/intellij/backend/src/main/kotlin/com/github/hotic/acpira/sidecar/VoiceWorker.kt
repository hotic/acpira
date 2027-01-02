package com.github.hotic.acpira.sidecar

import com.google.gson.JsonElement
import com.google.gson.JsonObject
import java.nio.charset.StandardCharsets

// The shell's side of voice input: the page's `voice` messages go to a listening process of the IDE's own, `acpira voice`, and its
// answers to the page they name (rust/crates/acpira-voice/src/worker.rs has the protocol). It is a child of the IDE because macOS
// grants the microphone to the app the user talks into; the first message starts it, and it goes when it has been idle. Mirror of
// packages/engine-client/voice.ts. `serial` runs a task on the one thread everything here is called on
class VoiceWorker(
    private val argv: () -> List<String>,
    private val env: () -> Map<String, String>,
    private val serial: (() -> Unit) -> Unit,
    private val log: (String) -> Unit,
    // A message for the page of one view, or for every page (null)
    private val deliver: (view: String?, message: JsonElement) -> Unit,
) {
    private class Running(val process: Process) { var wrote = 0L }

    @Volatile private var running: Running? = null

    // A page's `voice` message as it came
    fun send(view: String, message: JsonElement) {
        val r = running ?: try {
            start().also { running = it }
        } catch (e: Exception) {
            log("voice: ${e.message ?: e}")
            return goneWithoutAWord()
        }
        write(r, JsonObject().apply { addProperty("view", view); add("msg", message) })
    }

    // The page of `view` closed or reloads: what it was recording ends
    fun pageGone(view: String) {
        running?.let { write(it, JsonObject().apply { addProperty("view", view); addProperty("gone", true) }) }
    }

    // Its end of input is the worker's end
    fun stop() {
        val r = running ?: return
        running = null
        runCatching { r.process.outputStream.close() }
    }

    private fun write(r: Running, line: JsonObject) {
        r.wrote++
        // A process that just died says so through its exit
        runCatching { r.process.outputStream.run { write("$line\n".toByteArray(StandardCharsets.UTF_8)); flush() } }
    }

    private fun start(): Running {
        val pb = ProcessBuilder(argv())
        pb.environment().putAll(env())
        val r = Running(pb.start())
        val pid = r.process.pid()
        daemonThread("acpira-voice-stdout-$pid") {
            pumpEnvelopes(r.process.inputStream, "voice stdout") { serial { onLine(r, it) } }
            // After its last line, unlike the process's own exit
            serial { ended(r) }
        }
        daemonThread("acpira-voice-stderr-$pid") {
            r.process.errorStream.bufferedReader(StandardCharsets.UTF_8).useLines { lines -> lines.forEach(log) }
        }
        return r
    }

    private fun onLine(r: Running, line: JsonObject) {
        line.get("msg")?.let { deliver(line.get("view")?.takeIf { v -> v.isJsonPrimitive }?.asString, it) }
        // With a line still on its way the count differs, and the process stays for that one
        if (running === r && line.get("idle")?.asLong == r.wrote) stop()
    }

    private fun ended(r: Running) {
        if (running !== r) return
        // Not closed by us: it crashed, and a page may still be showing a recording
        running = null
        log("voice: the listening process ended")
        goneWithoutAWord()
    }

    private fun goneWithoutAWord() = deliver(null, JsonObject().apply { addProperty("type", "voice"); addProperty("state", "gone") })
}
