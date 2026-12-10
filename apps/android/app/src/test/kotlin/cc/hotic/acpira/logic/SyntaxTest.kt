package cc.hotic.acpira.logic

import org.junit.Test
import kotlin.test.assertEquals
import kotlin.test.assertNull
import kotlin.test.assertSame

class SyntaxTest {
  @Test fun oversizedCodeBypassesTheHighlighterInsteadOfOnlyBypassingItsCache() {
    val tokens = listOf(listOf(CodeToken("ok", null)))
    var calls = 0
    fun highlight(language: String): List<List<CodeToken>> {
      assertEquals("js", language)
      calls++
      return tokens
    }
    assertSame(tokens, SyntaxHighlighter.tokenizeUpToLimit("x".repeat(8192), "js", ::highlight))
    assertNull(SyntaxHighlighter.tokenizeUpToLimit("x".repeat(8193), "js", ::highlight))
    assertNull(SyntaxHighlighter.tokenizeUpToLimit("x".repeat(1024 * 1024), "js", ::highlight))
    assertEquals(1, calls)
  }
}
