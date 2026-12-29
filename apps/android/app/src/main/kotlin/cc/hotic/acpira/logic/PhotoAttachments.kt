package cc.hotic.acpira.logic

import java.io.ByteArrayOutputStream
import java.io.InputStream
import kotlin.math.roundToInt

/** The engine accepts up to 10 MiB inline. Larger originals stay byte-for-byte file attachments. */
internal const val MAX_IMAGE_BYTES = 10 shl 20
private const val PHOTO_SIDE = 1024
private const val MAX_LONG_SIDE = 8000

/** Match Harmony's scrolling screenshot rule. The strip only needs a small preview, regardless of what is sent. */
internal fun photoSize(width: Int, height: Int, preview: Boolean = false): Pair<Int, Int> {
  val long = maxOf(width, height)
  val short = minOf(width, height)
  val edge = if (!preview && long >= 2 * short) short else long
  val scale = minOf(1.0, PHOTO_SIDE.toDouble() / edge, MAX_LONG_SIDE.toDouble() / long)
  return maxOf(1, (width * scale).roundToInt()) to maxOf(1, (height * scale).roundToInt())
}

/** A content provider can omit the length. Stop at the message budget instead of reading an unbounded file. */
internal fun InputStream.attachmentBytes(limit: Int): ByteArray? {
  val out = ByteArrayOutputStream()
  val buffer = ByteArray(DEFAULT_BUFFER_SIZE)
  while (true) {
    val count = read(buffer)
    if (count < 0) return out.toByteArray()
    if (count > limit - out.size()) return null
    out.write(buffer, 0, count)
  }
}
