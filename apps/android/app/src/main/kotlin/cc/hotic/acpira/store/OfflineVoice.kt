package cc.hotic.acpira.store

// Speech recognition on the phone with a downloaded model (apps/ios AcpiraSync/OfflineVoice.swift). `remote/TinyVoice.kt`
// implements it over acpira-mobile; a build without that library offers none

/** One language pack, on the phone or not */
data class VoicePack(
  val id: String,
  /** The languages it is chosen for, as two-letter codes */
  val langs: List<String>,
  /** Languages it hears in between without being asked */
  val also: List<String>,
  /** What a first download fetches */
  val bytes: Long,
  val installed: Boolean,
)

data class OfflineTakeOptions(
  val pack: String,
  /** One of the pack's languages */
  val lang: String,
  /** Chinese comes out in Simplified characters */
  val simplified: Boolean,
  /** The microphone's sample rate */
  val rate: Int,
  /** Names and terms to lean towards */
  val words: List<String>,
)

sealed interface OfflineHeard {
  /** Everything said so far */
  data class Text(val value: String) : OfflineHeard
  /** After `stop`: the final text came before this */
  data object Done : OfflineHeard
  data class Failed(val message: String) : OfflineHeard
}

/** One recording becoming text */
interface OfflineTake {
  /** Mono samples; returns at once, from any thread */
  fun push(samples: FloatArray)
  /** No more audio: the last words follow, then `Done` */
  fun stop()
  /** Ends without another word */
  fun cancel()
  /** What was heard next; null once the take is over */
  suspend fun next(): OfflineHeard?
}

/** The packs and the recognizer. Everything but [listen] reads or writes files: off the main thread */
interface OfflineVoice {
  fun packs(): List<VoicePack>
  /** Fetches what the pack still needs; [progress] runs 0..1 over all of it, on the calling thread */
  suspend fun download(pack: String, progress: (Float) -> Unit)
  fun remove(pack: String)
  fun listen(options: OfflineTakeOptions): OfflineTake
}
