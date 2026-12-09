package cc.hotic.acpira.local

import android.app.KeyguardManager
import android.content.Context
import android.net.LocalServerSocket
import android.net.LocalSocket
import android.net.LocalSocketAddress
import android.os.Build
import android.os.PowerManager
import android.os.Process
import android.util.Log
import org.json.JSONObject
import java.io.File
import kotlin.concurrent.thread

/**
 * Where the engine's driver asks for the screen: a socket in the app's own files, one JSON request per line and one
 * JSON reply per line (rust/crates/acpira-computer `android/link.rs` lists the requests). Only this app's own
 * processes are answered: the engine it started, and the driver that engine starts.
 */
object ScreenLink {
  private var server: LocalServerSocket? = null
  /** Kept so the bound socket is not collected under its server */
  private var bound: LocalSocket? = null
  private var path: File? = null
  /** The reader and hands of the service instance they were made for */
  private var screen: Triple<ScreenService, ScreenReader, ScreenHands>? = null

  /** Starts listening, once; the socket's path is what the engine is given as `ACPIRA_PHONE_LINK` */
  @Synchronized
  fun start(context: Context): File {
    path?.let { return it }
    val file = File(context.noBackupFilesDir, "screen.sock")
    file.delete()
    val socket = LocalSocket(LocalSocket.SOCKET_STREAM)
    socket.bind(LocalSocketAddress(file.path, LocalSocketAddress.Namespace.FILESYSTEM))
    val listening = LocalServerSocket(socket.fileDescriptor)
    bound = socket
    server = listening
    path = file
    val app = context.applicationContext
    thread(name = "acpira-screen-link", isDaemon = true) {
      while (true) {
        val client = runCatching { listening.accept() }.getOrNull() ?: break
        thread(name = "acpira-screen-client", isDaemon = true) { serve(app, client) }
      }
    }
    return file
  }

  private fun serve(context: Context, client: LocalSocket) {
    runCatching {
      client.use {
        if (it.peerCredentials.uid != Process.myUid()) return
        val lines = it.inputStream.bufferedReader()
        val out = it.outputStream
        while (true) {
          val line = lines.readLine() ?: break
          if (line.isBlank()) continue
          out.write((answer(context, line).toString() + "\n").toByteArray())
          out.flush()
        }
      }
    }.onFailure { Log.i("acpira", "screen link closed: $it") }
  }

  private fun refuse(text: String) = JSONObject().put("ok", false).put("text", text)

  /** One request at a time, whoever asks: two drivers never touch the screen at once */
  @Synchronized
  private fun answer(context: Context, line: String): JSONObject = try {
    val request = JSONObject(line)
    val service = ScreenService.instance
    when (val op = request.optString("op")) {
      "status" -> JSONObject()
        .put("ok", true)
        .put("service", service != null)
        .put("locked", locked(context))
        .put("sdk", Build.VERSION.SDK_INT)
      else -> if (service == null) refuse(OFF) else run(service, op, request)
    }
  } catch (refusal: Refusal) {
    refuse(refusal.message ?: "refused")
  } catch (error: Exception) {
    // A view that went away mid-request, a system call that threw: the agent reads why and tries again
    Log.w("acpira", "screen request failed", error)
    refuse("the screen could not do that (${error.javaClass.simpleName}: ${error.message})")
  }

  private fun locked(context: Context): Boolean {
    val keyguard = context.getSystemService(KeyguardManager::class.java)?.isKeyguardLocked == true
    val asleep = context.getSystemService(PowerManager::class.java)?.isInteractive == false
    return keyguard || asleep
  }

  private fun run(service: ScreenService, op: String, request: JSONObject): JSONObject {
    val (_, reader, hands) = screen?.takeIf { it.first === service }
      ?: ScreenReader(service).let { Triple(service, it, ScreenHands(service, it)) }.also { screen = it }
    fun long(key: String) = if (request.isNull(key)) null else request.optLong(key)
    fun double(key: String) = if (request.isNull(key)) null else request.optDouble(key)
    fun node() = long("node") ?: throw Refusal("$op needs a node")
    val ok = JSONObject().put("ok", true)
    return when (op) {
      "screen" -> reader.screen(request.optBoolean("apps"))
      "read" -> reader.read(if (request.isNull("window")) null else request.optInt("window"), long("node"), request.optLong("ms", READ_WITHIN))
      "open" -> ok.also { hands.open(request.optString("package")) }
      "click" -> ok.also { hands.click(node(), request.optBoolean("long"), request.optInt("count", 1)) }
      "tap" -> ok.also { hands.tap(request.optDouble("x").toFloat(), request.optDouble("y").toFloat(), request.optBoolean("long"), request.optInt("count", 1)) }
      "type" -> ok.also { hands.type(long("node"), request.optString("text")) }
      "set" -> ok.also { hands.set(node(), request.optString("value")) }
      "key" -> ok.also { hands.key(request.optString("keys"), request.optInt("repeat", 1)) }
      "scroll" -> ok.also { hands.scroll(long("node"), double("x"), double("y"), request.optInt("down"), request.optInt("right")) }
      "mark" -> ok.put("count", ScreenService.changes.get())
      "settle" -> hands.settle(request.optLong("mark"), request.optLong("quiet"), request.optLong("first"), request.optLong("max")).let { (events, waited, timedOut) ->
        ok.put("events", events).put("waited", waited).put("timedOut", timedOut)
      }
      "shot" -> ok.put(
        "jpeg",
        hands.shot(
          request.optDouble("x").toInt(), request.optDouble("y").toInt(), request.optDouble("w").toInt(), request.optDouble("h").toInt(),
          request.optInt("width"), request.optInt("height"), request.optInt("quality", DEFAULT_QUALITY),
        ),
      )
      else -> refuse("unknown request: $op")
    }
  }

  private const val OFF = "Acpira's accessibility service is off, so the screen cannot be read or touched. Ask the user to turn it on: Acpira's settings, Local mode"
  private const val READ_WITHIN = 1200L
  private const val DEFAULT_QUALITY = 62
}
