package cc.hotic.acpira.local

import android.content.Context
import android.util.Log
import cc.hotic.acpira.store.EngineAddress
import java.io.File
import java.net.InetAddress
import java.net.ServerSocket
import java.security.SecureRandom
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlin.concurrent.thread

/**
 * Local mode's engine: the same `acpira` a computer runs, on this phone. It ships in the APK under a native library's
 * name (scripts/build-engine.sh), since Android only lets an app execute what it installed as one, and runs as a
 * child process serving the development wire (`acpira --ws`) on a loopback port whose token only this app knows. Its
 * home is the app's own files: settings, sessions and provider keys never leave the phone.
 *
 * The engine starts the built-in agent and the computer-use driver as children of its own, and the driver finds the
 * screen through [ScreenLink], whose socket the engine is told about here.
 */
object LocalEngine {
  private var process: Process? = null
  private var address: EngineAddress? = null

  private fun binary(context: Context) = File(context.applicationInfo.nativeLibraryDir, "libacpira.so")

  /** Whether this build carries an engine at all */
  fun available(context: Context): Boolean = binary(context).canExecute()

  /** Whether the user chose local mode (the settings' switch, the connect page's second action) */
  fun chosen(context: Context): Boolean = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getBoolean(CHOSEN, false)

  fun choose(context: Context, on: Boolean) {
    context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit().putBoolean(CHOSEN, on).apply()
  }

  /**
   * The running engine's address, starting it when there is none. Blocks until it listens: never on the main thread.
   * Throws with the engine's own last words when it does not come up
   */
  @Synchronized
  fun start(context: Context): EngineAddress {
    address?.takeIf { process?.isAlive == true }?.let { return it }
    val root = File(context.filesDir, "local").apply { mkdirs() }
    val home = File(root, ".acpira").apply { mkdirs() }
    stopStale(root)
    val port = ServerSocket(0, 1, InetAddress.getLoopbackAddress()).use { it.localPort }
    val token = ByteArray(TOKEN_BYTES).also(SecureRandom()::nextBytes).joinToString("") { "%02x".format(it) }
    val builder = ProcessBuilder(binary(context).path, "--ws", port.toString(), "--home", home.path, "--token", token)
      .directory(root)
      .redirectErrorStream(true)
    builder.environment().apply {
      put("HOME", root.path)
      put("TMPDIR", context.cacheDir.path)
      put(LINK_ENV, ScreenLink.start(context).path)
    }
    val started = builder.start()
    File(root, PID_FILE).writeText(pidOf(started)?.toString().orEmpty())
    val listening = CountDownLatch(1)
    val last = ArrayDeque<String>()
    thread(name = "acpira-engine-log", isDaemon = true) {
      runCatching {
        started.inputStream.bufferedReader().forEachLine { line ->
          Log.i("acpira-engine", line)
          synchronized(last) {
            last.addLast(line)
            if (last.size > KEPT_LINES) last.removeFirst()
          }
          if (LISTENING in line) listening.countDown()
        }
      }
      // The engine ended: whoever waits for it to listen stops waiting
      listening.countDown()
    }
    val up = listening.await(START_WITHIN, TimeUnit.SECONDS) && started.isAlive
    if (!up) {
      started.destroy()
      throw IllegalStateException("the engine did not start: " + synchronized(last) { last.joinToString(" | ") })
    }
    process = started
    return EngineAddress(port, token).also { address = it }
  }

  @Synchronized
  fun stop() {
    process?.destroy()
    process = null
    address = null
  }

  private fun pidOf(process: Process): Int? = runCatching {
    process.javaClass.getDeclaredField("pid").apply { isAccessible = true }.getInt(process)
  }.getOrNull()

  /**
   * An engine left by an app process the system ended (a child outlives it) still holds its port and its children:
   * it is ended before a new one starts. Only a process of this app whose program is the engine is signalled
   */
  private fun stopStale(root: File) {
    val file = File(root, PID_FILE)
    val pid = runCatching { file.readText().trim().toInt() }.getOrNull() ?: return
    val program = runCatching { File("/proc/$pid/cmdline").readText() }.getOrNull().orEmpty()
    if ("libacpira.so" in program) android.os.Process.killProcess(pid)
    file.delete()
  }

  /** The variable the driver reads the screen's socket from (rust/crates/acpira-computer `android/link.rs`) */
  private const val LINK_ENV = "ACPIRA_PHONE_LINK"
  /** What `acpira --ws` logs once it accepts connections (cli.rs `harness`, sidecar/ws.rs) */
  private const val LISTENING = "harness listening"
  private const val PID_FILE = "engine.pid"
  private const val PREFS = "local"
  private const val CHOSEN = "on"
  private const val TOKEN_BYTES = 16
  private const val KEPT_LINES = 8
  /** Seconds: a first start on a slow phone creates its stores */
  private const val START_WITHIN = 30L
}
