package cc.hotic.acpira.remote

import android.content.Context
import android.util.Log
import cc.hotic.acpira.store.OfflineHeard
import cc.hotic.acpira.store.OfflineTake
import cc.hotic.acpira.store.OfflineTakeOptions
import cc.hotic.acpira.store.OfflineVoice
import cc.hotic.acpira.store.VoicePack
import java.io.File
import java.io.IOException
import java.net.HttpURLConnection
import java.net.URL
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import uniffi.acpira_mobile.VoiceFile
import uniffi.acpira_mobile.VoiceHeard
import uniffi.acpira_mobile.VoiceOptions
import uniffi.acpira_mobile.VoicePacks
import uniffi.acpira_mobile.VoiceTake

/**
 * `OfflineVoice` over acpira-mobile (apps/ios AcpiraRemote/TinyVoice.swift). The packs sit outside backups: they can
 * always be fetched again
 */
class TinyVoice(context: Context) : OfflineVoice {
  private val cache = context.cacheDir
  private val store = VoicePacks(File(context.noBackupFilesDir, "voice").path)

  override fun packs(): List<VoicePack> = store.list().map { VoicePack(it.id, it.langs, it.also, it.bytes.toLong(), it.installed) }

  override suspend fun download(pack: String, progress: (Float) -> Unit) {
    val files = store.missing(pack)
    val total = files.sumOf { it.bytes.toLong() }.coerceAtLeast(1).toFloat()
    var before = 0L
    for (file in files) {
      fetch(file) { progress(((before + it) / total).coerceAtMost(1f)) }
      before += file.bytes.toLong()
    }
  }

  /** A source that is down, or answers with something else, hands over to the next one */
  private suspend fun fetch(file: VoiceFile, got: (Long) -> Unit) {
    var last: Exception = IOException("no source for ${file.name}")
    for (url in file.urls) {
      val part = File.createTempFile("voice-", ".gz", cache)
      try {
        read(url, part, got)
        // Checks the digest and unpacks; the download is gone afterwards either way
        store.accept(file.name, part.path)
        return
      } catch (e: Exception) {
        currentCoroutineContext().ensureActive()
        Log.w("acpira-voice", "$url: $e")
        last = e
      } finally {
        part.delete()
      }
    }
    throw last
  }

  private suspend fun read(url: String, into: File, got: (Long) -> Unit) {
    val link = URL(url).openConnection() as HttpURLConnection
    try {
      link.connectTimeout = QUIET_MS
      link.readTimeout = QUIET_MS
      // The digest is of the .gz itself: nothing on the way may unpack it
      link.setRequestProperty("Accept-Encoding", "identity")
      if (link.responseCode != HttpURLConnection.HTTP_OK) throw IOException("HTTP ${link.responseCode} from $url")
      link.inputStream.use { body ->
        into.outputStream().use { out ->
          val chunk = ByteArray(CHUNK)
          var all = 0L
          while (true) {
            currentCoroutineContext().ensureActive()
            val n = body.read(chunk)
            if (n < 0) break
            out.write(chunk, 0, n)
            all += n
            got(all)
          }
        }
      }
    } finally {
      link.disconnect()
    }
  }

  override fun remove(pack: String) = store.remove(pack)

  override fun listen(options: OfflineTakeOptions): OfflineTake = TinyTake(
    store.listen(VoiceOptions(options.pack, options.lang, options.simplified, options.rate.toUInt(), options.words)),
  )

  private companion object {
    /** Without a byte for this long the next source is tried */
    const val QUIET_MS = 15_000
    const val CHUNK = 256 * 1024
  }
}

private class TinyTake(private val take: VoiceTake) : OfflineTake {
  override fun push(samples: FloatArray) = take.push(samples.asList())
  override fun stop() = take.stop()
  override fun cancel() = take.cancel()
  override suspend fun next(): OfflineHeard? = when (val heard = take.next()) {
    is VoiceHeard.Text -> OfflineHeard.Text(heard.text)
    is VoiceHeard.Done -> OfflineHeard.Done
    is VoiceHeard.Failed -> OfflineHeard.Failed(heard.message)
    null -> null
  }
}
