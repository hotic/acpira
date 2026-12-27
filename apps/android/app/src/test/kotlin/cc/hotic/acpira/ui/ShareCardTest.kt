package cc.hotic.acpira.ui

import cc.hotic.acpira.model.AgentTurn
import cc.hotic.acpira.model.Attachment
import cc.hotic.acpira.model.ImageRef
import cc.hotic.acpira.model.SteerBlock
import cc.hotic.acpira.model.TextBlock
import cc.hotic.acpira.model.ToolCallBlock
import cc.hotic.acpira.model.ToolContent
import cc.hotic.acpira.model.ToolKind
import cc.hotic.acpira.model.ToolStatus
import cc.hotic.acpira.store.MediaLoader
import cc.hotic.acpira.store.MediaSource
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import org.junit.Test
import java.util.concurrent.atomic.AtomicInteger
import kotlin.test.assertEquals
import kotlin.test.assertTrue

class ShareCardTest {
  @Test fun mediaSourcesIncludesOnlyReplyAndKeptImages() {
    val turn = AgentTurn(
      blocks = listOf(
        ToolCallBlock(
          id = "folded-read", kind = ToolKind.read, verb = "Read", status = ToolStatus.completed,
          contents = listOf(ToolContent.Image(blob = "folded.png", mimeType = "image/png")),
        ),
        ToolCallBlock(
          id = "kept-gen", kind = ToolKind.other, verb = "Generate", verbKey = "verb.imagegen", status = ToolStatus.completed,
          contents = listOf(ToolContent.Image(blob = "kept.png", mimeType = "image/png")),
        ),
        SteerBlock(
          id = "steer-1", text = "look",
          attachments = listOf(Attachment.Image(blob = "steer.png", mimeType = "image/png")),
        ),
        TextBlock(
          markdown = "Here is ![chart](chart.png) and ![dup](chart.png)",
          phase = "final",
          images = listOf(ImageRef(uri = "chart.png", blob = "chart-blob.png", mimeType = "image/png")),
        ),
      ),
    )
    val content = ShareContent(turn)
    assertEquals(
      listOf(
        MediaSource.Blob("s1", "kept.png"),
        MediaSource.Blob("s1", "chart-blob.png"),
      ),
      content.mediaSources("s1"),
    )
  }

  @Test fun captureTargetBoundsPixelsAndSide() {
    val (normal, normalScale) = ShareTokens.captureTarget(2160f, 3000f)
    assertEquals(1f, normalScale)
    assertEquals(2160, normal.width)
    assertEquals(3000, normal.height)

    for ((w, h) in listOf(2160f to 12_000f, 2160f to 40_000f, 1000f to 200_000f)) {
      val (target, k) = ShareTokens.captureTarget(w, h)
      assertTrue(k <= 1f)
      assertTrue(target.width.toLong() * target.height.toLong() <= ShareTokens.maxPixels.toLong())
      assertTrue(target.width <= ShareTokens.maxSide.toInt())
      assertTrue(target.height <= ShareTokens.maxSide.toInt())
    }
  }

  @Test fun preloadDeduplicatesAndRunsConcurrently() = runBlocking {
    val count = AtomicInteger(0)
    val inFlight = AtomicInteger(0)
    val maxInFlight = AtomicInteger(0)
    val loader = MediaLoader(fetch = { _, _ ->
      count.incrementAndGet()
      val cur = inFlight.incrementAndGet()
      maxInFlight.updateAndGet { maxOf(it, cur) }
      delay(40)
      inFlight.decrementAndGet()
      throw MediaLoader.Failure("test-only")
    })
    loader.preload(
      listOf(
        MediaSource.Blob("s1", "a.png"),
        MediaSource.Blob("s1", "b.png"),
        MediaSource.Blob("s1", "c.png"),
        MediaSource.Blob("s1", "a.png"),
      ),
    )
    assertEquals(3, count.get())
    assertTrue(maxInFlight.get() >= 2, "expected concurrent preload, got maxInFlight=${maxInFlight.get()}")
  }
}
