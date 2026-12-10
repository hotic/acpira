package cc.hotic.acpira.logic

import cc.hotic.acpira.ui.StreamParse
import cc.hotic.acpira.ui.prosePageRange
import cc.hotic.acpira.ui.prose.FlowChart
import cc.hotic.acpira.ui.prose.QuoteText
import java.text.BreakIterator
import org.junit.Test
import kotlin.test.assertEquals
import kotlin.test.assertIs
import kotlin.test.assertNull
import kotlin.test.assertSame
import kotlin.test.assertTrue

class OversizedMarkdownTest {
  private fun text(blocks: List<MdBlock>): String = blocks.joinToString("") { Markdown.plain(assertIs<MdBlock.Paragraph>(it).inlines) }

  @Test fun streamingPlainChunksAreLosslessAndKeepTheirSettledPrefix() {
    val source = "alpha_word letters 中文👩🏽‍💻 e\u0301 steady text. ".repeat(800)
    val parse = StreamParse()
    val first = parse(source, 9_000)
    val second = parse(source, 14_000)
    assertTrue(first.size >= 3)
    assertSame(first.first(), second.first())
    assertEquals(source.substring(0, 9_000), text(first))
    assertEquals(source.substring(0, 14_000), text(second))
    assertTrue(second.all { Markdown.plain(assertIs<MdBlock.Paragraph>(it).inlines).length <= 4_096 + 48 })
    val whole = Graphemes.of(source)
    val boundaries = (0..whole.size).map(whole::offset).toSet()
    var offset = 0
    for (block in second.dropLast(1)) {
      offset += text(listOf(block)).length
      assertTrue(offset in boundaries, "cut inside a grapheme at $offset")
    }
    val replacement = source.replaceFirst("alpha_word", "new_prefix")
    assertEquals(replacement, text(parse(replacement)))
    assertEquals(replacement.take(7_000), text(parse(replacement, 7_000)))
    val markdown = "# New draft\n\n[web](https://example.com) **working**"
    assertEquals(Markdown.parse(markdown), parse(markdown))
  }

  @Test fun syntaxArrivingAcrossARevealBoundaryRestoresMarkdown() {
    val prefix = "word ".repeat(1800)
    val parser = StreamParse()
    val link = prefix + "www.example.com"
    assertTrue(parser(link, prefix.length + 3).size > 1)
    assertEquals(Markdown.parse(link), parser(link))
    val underline = prefix + "thing_word"
    parser(underline.take(prefix.length + 6))
    assertEquals(underline, text(parser(underline)))
    val cases = listOf(
      "a\n\n" to "text", "a\n-" to " item", "alpha\n12" to ". item", "dash x--" to "- text",
      "plain [^" to "note]", "see https:/" to "/example.com", "first line  " to "\nsecond",
    )
    for ((left, right) in cases) {
      val document = prefix + left + right
      val next = StreamParse()
      next(document, prefix.length + left.length)
      assertEquals(Markdown.parse(Remend.repair(document).trim('\n')), next(document), right)
    }
  }

  @Test fun promotedRichMarkdownMatchesAWholeRepairedParseThroughRewrites() {
    val section = "**Summary** and [reference](https://example.com) alongside `code_word`.\r\n\r\n" +
      "```kt\r\nval measure = 1\r\nprintln(measure)\r\n```\r\n\r\n" +
      "A paragraph with **emphasis** and a second line.\r\nThis part is settled.\r\n\r\n"
    val doc = section.repeat(30) + "**partial"
    val parse = StreamParse()
    for (end in 1..doc.length step 47) {
      val visible = doc.take(end)
      assertEquals(Markdown.parse(Remend.repair(visible).trim('\n')), parse(doc, end), "offset $end")
    }
    assertEquals(Markdown.parse(Remend.repair(doc)), parse(doc))
    val edited = doc.replaceFirst("Summary", "Second draft")
    assertEquals(Markdown.parse(Remend.repair(edited)), parse(edited))
  }

  @Test fun anUnbalancedPrefixCannotChangeTailRepair() {
    for (opening in listOf("*unclosed", "_unclosed", "\\(unclosed", "[unclosed", "\$\$\nUnclosed")) {
      val source = opening + "\n\n" + "Paragraph with a line.\nAnd a follow-up.\n\n".repeat(70) + "Later **unfinished"
      val parse = StreamParse()
      for (end in 1025..source.length step 211) {
        val visible = source.take(end)
        assertEquals(Markdown.parse(Remend.repair(visible).trim('\n')), parse(source, end), "$opening @ $end")
      }
    }
  }

  @Test fun aClosedSingleEmphasisOpenerCanStillAffectRepairAtTheEnd() {
    val prefix = "_Emphasis in the first block._\n\n" + "Complete paragraph.\nAnother line.\n\n".repeat(52)
    val parse = StreamParse()
    parse(prefix)
    val source = prefix + "Ambiguous trailing delimiter_"
    assertEquals(Markdown.parse(Remend.repair(source)), parse(source))
  }

  @Test fun giantStaticListIsPagedWithoutDroppingAnySource() {
    val source = (1..5000).joinToString("\n\n") { "$it. A checkpoint in the earlier session." }
    val planned = Markdown.parseCached(source).map { assertIs<MdBlock.Slice>(it) }
    assertTrue(planned.size > 2)
    assertEquals(source, planned.joinToString("") { it.text() })
    assertTrue(planned.all { it.end - it.start <= 64 * 1024 })
    assertSame(planned.first(), Markdown.parseCached(source).first())
    val first = assertIs<MdBlock.ListBlock>(planned.first().blocks().single())
    assertEquals(1, first.start)
    assertTrue(first.items.size in 1..64)
    val last = assertIs<MdBlock.ListBlock>(planned.last().blocks().single())
    assertEquals(5000, last.start + last.items.size - 1)
  }

  @Test fun oversizedStaticPlainUsesTheSameChunksAsTheStream() {
    val source = "Plain glyphs e\u0301 👩🏽‍💻 中文 and within_word text ".repeat(1_500)
    val blocks = Markdown.parseCached(source)
    assertTrue(blocks.size > 1)
    assertEquals(source, text(blocks))
    assertEquals(blocks, StreamParse()(source))
  }

  @Test fun boundedStaticPagesKeepShortFencesIntactAndSplitVeryLongLines() {
    val fence = "A paragraph.\n\n```kt\nval a = 1\n\nval b = 2\n```\n\n"
    val source = fence.repeat(1400)
    val planned = Markdown.parseCached(source).map { assertIs<MdBlock.Slice>(it) }
    val rendered = planned.flatMap { it.blocks() }
    assertEquals(Markdown.parse(source), rendered)
    val longLine = ("|long text 👩🏽‍💻 ").repeat(5_000)
    val sliced = Markdown.parseCached(longLine).map { assertIs<MdBlock.Slice>(it) }
    assertEquals(longLine, sliced.joinToString("") { it.text() })
    assertEquals(longLine, text(sliced.flatMap { it.blocks() }))
  }

  @Test fun softBreaksMatchMarkdownEvenWhenTheyCrossPlainChunkBoundaries() {
    val source = "   " + "a".repeat(4090) + " \n" + " ".repeat(80) +
      "first line \n  another line\n\tthird line ".repeat(260) + "\n  "
    val plain = OversizedPlain()
    for (end in listOf(4096, 4130, 4170, 4200, source.length)) {
      val expected = assertIs<MdBlock.Paragraph>(Markdown.parse(source.take(end)).single())
      val blocks = checkNotNull(plain.reveal(source, end))
      assertEquals(Markdown.plain(expected.inlines), text(blocks), "offset $end")
    }
  }

  @Test fun anIncompleteLinkOrImageLeavesThePlainFastPath() {
    val prefix = "a".repeat(4500)
    for (suffix in listOf(" [docs", " ![docs")) {
      val source = prefix + suffix
      val parse = StreamParse()
      parse(prefix)
      assertNull(OversizedPlain().reveal(source, source.length))
      val repaired = Remend.repair(source)
      assertTrue(repaired != source)
      assertEquals(Markdown.parse(repaired), parse(source))
    }
  }

  @Test fun staticFencePagesKeepLanguageAndTreatInteriorHeadingsAsCode() {
    val body = "## inside\r\nconst sample = 'this line may not become prose';\r\n```js\r\n".repeat(1700)
    val source = "Before.\r\n\r\n````js highlight\r\n$body`````\r\n\r\n# After"
    val pages = Markdown.parseCached(source).map { assertIs<MdBlock.Slice>(it) }
    assertEquals(source, pages.joinToString("") { it.text() })
    val blocks = pages.flatMap { it.blocks() }
    assertIs<MdBlock.Paragraph>(blocks.first())
    assertEquals(MdBlock.Heading(1, listOf(MdInline.Text("After"))), blocks.last())
    val code = blocks.subList(1, blocks.lastIndex).map { assertIs<MdBlock.Code>(it) }
    assertTrue(code.size > 2)
    assertTrue(code.all { it.lang == "js" && it.text.length <= 20 * 1024 })
    assertEquals(body.removeSuffix("\r\n").replace("\r\n", "\n"), code.joinToString("\n") { it.text })
  }

  @Test fun aFullInlineLinkInAHardCutLineStillParsesAsALink() {
    val link = MdInline.Link("https://example.com", listOf(MdInline.Text("docs")))
    val source = "x".repeat(74_000) + " [docs](https://example.com) " + "y".repeat(11_000)
    val pages = Markdown.parseCached(source).map { assertIs<MdBlock.Slice>(it) }
    assertEquals(source, pages.joinToString("") { it.text() })
    val inlines = pages.flatMap { page -> assertIs<MdBlock.Paragraph>(page.blocks().single()).inlines }
    assertEquals(listOf(link), inlines.filterIsInstance<MdInline.Link>())
    assertEquals(source.replace("[docs](https://example.com)", "docs"), Markdown.plain(inlines))
  }

  @Test fun aHardCutInsideAnInlineAtomMovesOutsideTheAtom() {
    val atoms = listOf(
      "[docs](https://example.com/path)",
      "[nested [label]](https://example.com/a(b) \"title\")",
      "![photo](https://example.com/photo.png)",
      "<https://example.com/path>",
      "https://example.com/a(b)",
      "``one ` two``",
    )
    for (atom in atoms) {
      val prefix = "x".repeat(75_000) + " "
      val inside = atom.length / 2
      val source = prefix + atom + " " + "y".repeat(20 * 1024 - (atom.length - inside) - 1)
      val pages = Markdown.parseCached(source).map { assertIs<MdBlock.Slice>(it) }
      assertTrue(pages.size > 1)
      assertEquals(source, pages.joinToString("") { it.text() })
      assertTrue(pages.none { it.end in prefix.length + 1 until prefix.length + atom.length }, atom)
      val whole = assertIs<MdBlock.Paragraph>(Markdown.parse(source).single()).inlines
      val actual = pages.flatMap { it.blocks() }.flatMap { assertIs<MdBlock.Paragraph>(it).inlines }
      assertEquals(whole.filterNot { it is MdInline.Text }.single(), actual.filterNot { it is MdInline.Text }.single(), atom)
      assertEquals(Markdown.plain(whole), Markdown.plain(actual), atom)
    }
  }

  @Test fun aMultilineInlineAtomStaysInOneParagraphEvenOnAHardCutPage() {
    val source = "x".repeat(75_000) + " [docs\ncontinued](https://example.com/path) " + "y".repeat(60_000)
    val pages = Markdown.parseCached(source).map { assertIs<MdBlock.Slice>(it) }
    val inlines = pages.flatMap { it.blocks() }.flatMap { assertIs<MdBlock.Paragraph>(it).inlines }
    assertEquals(listOf(MdInline.Link("https://example.com/path", listOf(MdInline.Text("docs continued")))), inlines.filterIsInstance<MdInline.Link>())
  }

  @Test fun allThreeThousandTableRowsRetainTheOriginalHeaderAndAlignment() {
    val source = "Before.\n\n| a | b |\n| :- | -: |\n" + (1..3000).joinToString("\n") { "| $it | checkpoint $it |" } + "\n\n# After"
    val whole = assertIs<MdBlock.Table>(Markdown.parse(source)[1])
    val pages = Markdown.parseCached(source).map { assertIs<MdBlock.Slice>(it) }
    assertEquals(source, pages.joinToString("") { it.text() })
    val blocks = pages.flatMap { it.blocks() }
    assertIs<MdBlock.Paragraph>(blocks.first())
    assertIs<MdBlock.Heading>(blocks.last())
    val tables = blocks.drop(1).dropLast(1).map { assertIs<MdBlock.Table>(it) }
    assertEquals(64, tables.first().rows.size)
    assertEquals(listOf("65", "checkpoint 65"), tables[1].rows.first().map(Markdown::plain))
    assertTrue(tables.all { it.header == whole.header && it.align == listOf(MdAlign.Left, MdAlign.Right) && it.rows.size in 1..64 })
    assertEquals(3000, whole.rows.size)
    assertEquals(whole.rows, tables.flatMap { it.rows })
  }

  @Test fun aNineThousandEdgeMermaidFenceIsOneCompleteDiagram() {
    val diagram = (1..9_000).joinToString("\n", prefix = "flowchart TD\n") { "A$it-->A${it + 1}" }
    val source = "```mermaid\n$diagram\n```"
    val pages = Markdown.parseCached(source).map { assertIs<MdBlock.Slice>(it) }
    val code = assertIs<MdBlock.Code>(pages.single().blocks().single())
    assertTrue(code.isMermaid)
    assertEquals(diagram, code.text)
    assertEquals(9_000, FlowChart.parse(code.text)?.edges?.size)
    assertEquals(listOf(code), StreamParse()(source))
  }

  @Test fun copyingAnyCodePageCopiesItsEntireLogicalFence() {
    val body = "  " + "x".repeat(20 * 1024 - 2) + "  continuation\r\n" +
      "  foo bar\r\nno indent here\r\n\r\n".repeat(3_000)
    val source = "  ```kt\r\n${body}  ```\r\n"
    val pages = Markdown.parseCached(source).map { assertIs<MdBlock.Slice>(it) }
    val full = assertIs<MdBlock.Code>(Markdown.parse(source).single()).text
    assertTrue(pages.size > 2)
    val codes = pages.map { assertIs<MdBlock.Code>(it.blocks().single()) }
    val reference = checkNotNull(codes.first().fullFence)
    assertTrue(codes[1].text.startsWith("  continuation\n"))
    for (code in codes) {
      assertTrue(code.text.length <= 20 * 1024)
      assertSame(reference, code.fullFence)
      assertEquals(code.text, QuoteText.of(code))
      assertEquals(full, QuoteText.forCopy(code))
    }
  }

  @Test fun staticSlicesNeverCutInsideAnOversizedGrapheme() {
    val source = "*e" + "\u0301".repeat(160_000) + "*"
    val breaker = BreakIterator.getCharacterInstance().apply { setText(source) }
    val pages = Markdown.parseCached(source).map { assertIs<MdBlock.Slice>(it) }
    assertEquals(source, pages.joinToString("") { it.text() })
    for (page in pages) {
      assertTrue(breaker.isBoundary(page.start), "slice start ${page.start}")
      assertTrue(breaker.isBoundary(page.end), "slice end ${page.end}")
    }
    assertTrue(pages.any { it.start <= 1 && it.end >= source.lastIndex })
  }

  @Test fun everyOrderedPageContinuesNumberingFromTheCountOfItsPredecessors() {
    val source = (1..4500).joinToString("\n") { "1. Checkpoint item $it" }
    val pages = Markdown.parseCached(source).map { assertIs<MdBlock.Slice>(it) }
    assertEquals(source, pages.joinToString("") { it.text() })
    val lists = pages.map { assertIs<MdBlock.ListBlock>(it.blocks().single()) }
    assertEquals(65, lists[1].start)
    var next = 1
    lists.forEach { list ->
      assertTrue(list.ordered)
      assertEquals(next, list.start)
      assertTrue(list.items.size in 1..64)
      next += list.items.size
    }
    assertEquals(4501, next)
  }

  @Test fun pagesOpenAtTheTailAndLoadEarlierWithoutHidingTheLiveEdge() {
    val pages = Markdown.parseCached("1. A long list item for every page.\n".repeat(5000))
    val initial = prosePageRange(pages.size, 1, tailFirst = true)
    assertEquals(listOf(pages.last()), initial.map(pages::get))
    assertEquals(pages.takeLast(3), prosePageRange(pages.size, 3, tailFirst = true).map(pages::get))
    val parse = StreamParse()
    val received = "p".repeat(4096 * 70) + " live"
    val first = parse(received)
    assertTrue(first.size > 64)
    val visible = prosePageRange(first.size, 64, tailFirst = true).map(first::get)
    assertEquals(64, visible.size)
    assertTrue(text(visible).endsWith("live"))
    val updated = parse(received + " edge")
    assertTrue(text(prosePageRange(updated.size, 64, tailFirst = true).map(updated::get)).endsWith("live edge"))
  }

  @Test fun aGrowingFenceSettlesCodeLinesAndKeepsItsPrefixAfterClosing() {
    for (marker in listOf("```", "~~~~")) {
      val line = "## inside [docs](https://example.com) \\ keep this verbatim\n"
      val body = line.repeat(1300)
      val leading = if (marker.startsWith('~')) "\r\n  \r\n" else ""
      val source = "${leading}${marker}js\n${body}last line"
      val parse = StreamParse()
      val early = parse(source, 18_400)
      assertTrue(early.size > 2)
      val late = parse(source)
      assertSame(early.first(), late.first())
      val code = late.map { assertIs<MdBlock.Code>(it) }
      assertTrue(code.all { it.lang == "js" && it.text.length <= 8 * 1024 })
      assertEquals(body + "last line", code.joinToString("\n") { it.text })
      val provisionalClose = "$source\n$marker"
      assertEquals(late, parse(provisionalClose))
      val notACloser = "$provisionalClose still code"
      assertTrue(assertIs<MdBlock.Code>(parse(notACloser).last()).text.endsWith("$marker still code"))
      val closed = parse("$notACloser\n$marker\n\n## after")
      assertSame(late.first(), closed.first())
      assertEquals("after", Markdown.plain(assertIs<MdBlock.Heading>(closed.last()).inlines))
      val rewritten = parse("${marker}kt\nnew code\n$marker")
      assertEquals(listOf(MdBlock.Code("kt", "new code")), rewritten)
    }
  }

  @Test fun aMegabyteOfSingleLineLiveCodeFreezesBoundedChunksBeforeTheLineEnds() {
    val header = "```js\n"
    val body = "a".repeat(1024 * 1024)
    val source = header + body
    val parse = StreamParse()
    var first: MdBlock? = null
    for (size in listOf(64 * 1024, 256 * 1024, body.length)) {
      val codes = parse(source, header.length + size).map { assertIs<MdBlock.Code>(it) }
      assertTrue(codes.size > 1, "body of $size chars was not chunked")
      assertTrue(codes.all { it.lang == "js" && it.text.length in 1..8192 })
      assertEquals(body.take(size), codes.joinToString("") { it.text })
      first?.let { assertSame(it, codes.first()) }
      first = codes.first()
    }
    val closed = parse("$source\r\n```\r\n\n## after")
    assertSame(first, closed.first())
    assertEquals(body, closed.dropLast(1).joinToString("") { assertIs<MdBlock.Code>(it).text })
    assertIs<MdBlock.Heading>(closed.last())
  }

  @Test fun aLongLiveLineRetainsContinuationSpacesAndTheNextRealLineBreak() {
    val header = "   ```js\r\n"
    val first = "a".repeat(8192 - 3)
    val source = "$header   $first   tail"
    val parse = StreamParse()
    val open = parse(source)
    assertEquals(listOf(MdBlock.Code("js", first), MdBlock.Code("js", "   tail")), open)
    parse("$source\r")
    val closed = parse("$source\r\n   next line\r\n   ```\r\n\nDone.")
    assertSame(open.first(), closed.first())
    assertEquals("   tail\nnext line", assertIs<MdBlock.Code>(closed[1]).text)
    assertIs<MdBlock.Paragraph>(closed[2])
  }

  @Test fun aLongFalseCloserCanFreezeButAValidOneRemainsProvisional() {
    val header = "```js\n"
    val spacing = " ".repeat(16 * 1024)
    val parse = StreamParse()
    val candidate = "$header   ```$spacing"
    assertEquals(listOf(MdBlock.Code("js", "")), parse(candidate))
    assertEquals(listOf(MdBlock.Code("js", "")), parse("$candidate\r\n"))
    for (body in listOf("    ```$spacing", "``` $spacing`", "`` $spacing")) {
      val codes = StreamParse()(header + body).map { assertIs<MdBlock.Code>(it) }
      assertTrue(codes.size > 1)
      assertTrue(codes.all { it.text.length <= 8192 })
      assertEquals(body, codes.joinToString("") { it.text })
    }
  }

  @Test fun aLiveFenceAndThePacerKeepAnOversizedGraphemeIntact() {
    val cluster = "e" + "\u0301".repeat(160_000)
    val body = "a".repeat(8191) + cluster + "👩🏽‍💻" + "b".repeat(12_000)
    val source = "```js\n$body"
    val parse = StreamParse()
    val opening = parse(source, source.length - 12_007)
    assertEquals(body.dropLast(12_007), opening.joinToString("") { assertIs<MdBlock.Code>(it).text })
    val codes = parse(source).map { assertIs<MdBlock.Code>(it) }
    assertEquals(body, codes.joinToString("") { it.text })
    val breaker = BreakIterator.getCharacterInstance().apply { setText(body) }
    var end = 0
    for (code in codes) {
      end += code.text.length
      assertTrue(breaker.isBoundary(end), "code cut $end")
    }
    val paced = "*$cluster*"
    val pacer = StreamPacer(streaming = true)
    pacer.receive(paced.take(64 * 1024), streaming = true, now = 0.1)
    pacer.receive(paced, streaming = true, now = 0.2)
    assertEquals(listOf(0, 1, paced.lastIndex, paced.length), (0..pacer.target.size).map(pacer.target::offset))
  }

  @Test fun aZwjEmojiIsOneGraphemeEvenWhenReceivedAcrossChunks() {
    val pacer = StreamPacer(streaming = true)
    val before = "naïve\r\n中文"
    val prefixCount = Graphemes.of(before).size
    val emoji = "👩🏽‍💻"
    val source = before + emoji + "e\u0301🇨🇳!"
    for (end in 1..source.length) {
      val chunk = source.take(end)
      pacer.receive(chunk, streaming = true, now = end * 0.032)
      val expected = Graphemes.of(chunk)
      assertEquals((0..expected.size).map(expected::offset), (0..pacer.target.size).map(pacer.target::offset), "offset $end")
    }
    assertEquals(emoji, pacer.target[prefixCount])
    assertEquals("e\u0301", pacer.target[prefixCount + 1])
    assertEquals("🇨🇳", pacer.target[prefixCount + 2])
  }
}
