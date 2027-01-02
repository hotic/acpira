package cc.hotic.acpira.store

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.async
import kotlinx.coroutines.runBlocking
import org.junit.Test
import java.util.concurrent.atomic.AtomicInteger
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith

class MediaLoaderTest {
  @Test fun cardAndViewerShareStagingAndCanRetryAfterFailure() = runBlocking {
    val stages = AtomicInteger()
    val release = CompletableDeferred<Unit>()
    val loader = MediaLoader(
      fetch = { _, _ -> error("no blob") },
      stage = { _, _, _ -> stages.incrementAndGet(); release.await(); null },
    )
    val source = MediaSource.HostFile("s", "preview.gif")
    val viewers = List(2) {
      async(start = CoroutineStart.UNDISPATCHED) { assertFailsWith<MediaLoader.Failure> { loader.image(source) } }
    }
    release.complete(Unit)
    viewers.forEach { it.await() }
    assertEquals(1, stages.get())
    assertFailsWith<MediaLoader.Failure> { loader.image(source) }
    assertEquals(2, stages.get())
  }
}
