package cc.hotic.acpira.logic

import java.io.ByteArrayInputStream
import org.junit.Test
import kotlin.test.assertContentEquals
import kotlin.test.assertEquals
import kotlin.test.assertNull

class PhotoAttachmentsTest {
  @Test fun longScreenshotDoesNotSendItsStripPreview() {
    assertEquals(727 to 8000, photoSize(1080, 11880))
    assertEquals(8000 to 727, photoSize(11880, 1080))
    assertEquals(93 to 1024, photoSize(1080, 11880, preview = true))
    assertEquals(600 to 4000, photoSize(600, 4000))
    assertEquals(1024 to 768, photoSize(4032, 3024))
  }

  @Test fun aStreamWithoutALengthFitsExactlyOrIsRejectedWithoutTruncation() {
    val bytes = ByteArray(10001) { it.toByte() }
    assertContentEquals(bytes, ByteArrayInputStream(bytes).attachmentBytes(bytes.size))
    assertNull(ByteArrayInputStream(bytes).attachmentBytes(bytes.size - 1))
  }
}
