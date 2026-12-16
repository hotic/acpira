package cc.hotic.acpira.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.layout.FirstBaseline
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import cc.hotic.acpira.R
import cc.hotic.acpira.design.LocalMotion
import cc.hotic.acpira.design.Lucide
import cc.hotic.acpira.design.Metrics
import cc.hotic.acpira.design.Palette
import cc.hotic.acpira.design.ProseMetrics
import cc.hotic.acpira.design.Type
import cc.hotic.acpira.design.WebMetrics
import cc.hotic.acpira.design.WebType
import cc.hotic.acpira.i18n.t
import cc.hotic.acpira.logic.Markdown
import cc.hotic.acpira.logic.MarkdownFence
import cc.hotic.acpira.logic.MarkdownStream
import cc.hotic.acpira.logic.MdAlert
import cc.hotic.acpira.logic.MdBlock
import cc.hotic.acpira.logic.MdInline
import cc.hotic.acpira.logic.OversizedPlain
import cc.hotic.acpira.logic.Remend
import cc.hotic.acpira.logic.StreamFade
import cc.hotic.acpira.logic.StreamPace
import cc.hotic.acpira.logic.StreamPacer
import cc.hotic.acpira.logic.SyntaxHighlighter
import cc.hotic.acpira.logic.graphemeEnd
import cc.hotic.acpira.logic.markdownLineEnd
import cc.hotic.acpira.model.TextBlock
import cc.hotic.acpira.ui.prose.BlockSelection
import cc.hotic.acpira.ui.prose.CodeSurface
import cc.hotic.acpira.ui.prose.InlineInks
import cc.hotic.acpira.ui.prose.InlineText
import cc.hotic.acpira.ui.prose.LIST_MARKER_TAG
import cc.hotic.acpira.ui.prose.MathBlock
import cc.hotic.acpira.ui.prose.MermaidDiagram
import cc.hotic.acpira.ui.prose.ProseTable
import cc.hotic.acpira.ui.prose.proseTextStyle
import kotlinx.coroutines.delay
import kotlin.math.roundToInt

// Ported from apps/ios Prose/Prose.swift (chat/Prose.tsx + styles/prose.css): agent Markdown. Blocks stack with a
// --gap; every typographic rule (heading scale, list markers, quote rail, table frame, inline code chip) follows
// prose.css. `ProseTone.Thought` is the quieter reasoning scale: fg-2 ink, headings at body size, strong one shade up
// instead of fg-strong. A streamed text is paced out and fades in (StreamProse); `$$` math, mermaid diagrams and code
// colours draw natively (ui/prose/).

enum class ProseTone { Reply, Thought }

/** Resolved type and inks for a prose tone (Prose.swift ProseStyle) */
@Immutable
data class ProseStyle(val tone: ProseTone, val ink: Color, val strongInk: Color, val accent: Color, val code: Color) {
  /**
   * Both tones read at text-1: the webview's thought class asks for text-2, but streamdown's class merge drops `text-2`
   * next to `text-fg-2`, so thoughts render at the inherited text-1 size and leading
   */
  val body: TextStyle get() = WebType.text1
  val inks get() = InlineInks(ink, strongInk, accent, code)

  fun heading(level: Int): TextStyle {
    if (tone != ProseTone.Reply) return body
    val factor = when (level) { 1 -> ProseMetrics.h1; 2 -> ProseMetrics.h2; 3 -> ProseMetrics.h3; else -> 1f }
    // line-height stays --text-1-lh
    return body.copy(fontSize = (body.fontSize.value * factor).roundToInt().sp)
  }

  /** A quote reads its whole content in fg-2 */
  fun quiet(fg2: Color) = copy(ink = fg2)
}

@Composable
fun rememberProseStyle(tone: ProseTone, ink: Color? = null): ProseStyle {
  // --accent under accent = agent: the agent's colour is not on the phone yet, so links take the brand's
  val accent = Palette.command
  val fg1 = Palette.fg1
  val fg2 = Palette.fg2
  val strong = Palette.fgStrong
  return remember(tone, ink, accent, fg1, fg2, strong) {
    ProseStyle(
      tone = tone,
      ink = ink ?: if (tone == ProseTone.Reply) fg1 else fg2,
      strongInk = if (tone == ProseTone.Reply) strong else fg1,
      accent = accent,
      code = fg1,
    )
  }
}

/**
 * How many blocks, or items of one list, a prose stack draws before it asks for more. A model looping until its output
 * limit wrote tens of thousands of paragraphs into one reply, and drawing them all froze the app
 */
private const val PROSE_PAGE = 200
private const val PLAIN_PROSE_PAGE = 64

/**
 * A Markdown document in the transcript's prose. `streaming`: the text is still arriving, so its unfinished tail is
 * repaired first (streamdown's streaming mode). `color` overrides the tone's ink. `onQuote` takes the text a selection
 * quotes into the composer; null leaves the selection menu to the system's own actions
 */
@Composable
fun Prose(
  markdown: String,
  modifier: Modifier = Modifier,
  color: Color? = null,
  tone: ProseTone = ProseTone.Reply,
  streaming: Boolean = false,
  onQuote: ((String) -> Unit)? = null,
) {
  val parse = if (streaming) remember { StreamParse() } else null
  val blocks = remember(markdown, parse) { parse?.invoke(markdown) ?: Markdown.parseCached(markdown.trim('\n')) }
  if (blocks.isNotEmpty()) ProseBlocks(blocks, rememberProseStyle(tone, color), modifier, top = true, onQuote = onQuote, live = streaming)
}

/**
 * chat/Prose.tsx with streamMotion.ts: a streamed text is paced out at the agent's measured speed and every newly shown
 * glyph fades in. A text that mounts already complete renders at once; once the stream ends, the backlog flushes and
 * the last fades finish, the view settles into a static Prose. Motion off shows the received text
 */
@Composable
fun StreamProse(
  block: TextBlock,
  modifier: Modifier = Modifier,
  tone: ProseTone = ProseTone.Reply,
  onQuote: ((String) -> Unit)? = null,
) = StreamProse(block.markdown, block.streaming == true, modifier, tone, block.id, onQuote)

@Composable
fun StreamProse(
  markdown: String,
  streaming: Boolean,
  modifier: Modifier = Modifier,
  tone: ProseTone = ProseTone.Reply,
  /** The block's identity, so a row scrolled back in (or composed again) does not replay its reveal */
  id: String? = null,
  onQuote: ((String) -> Unit)? = null,
) {
  var pacer by remember(id) { mutableStateOf(if (streaming) StreamPacer(streaming = true) else null) }
  val p = pacer
  // A stream that just sealed stays in this composition until its backlog and fades finish.
  if (useStaticProse(streaming, p)) {
    Prose(markdown, modifier, tone = tone, onQuote = onQuote)
    return
  }
  val motion = LocalMotion.current
  val entrance = LocalEntranceScope.current
  // A block entering a live turn paces from its first glyph; one composed again, or opened mid-turn, shows its text
  val rowEnter = remember(entrance.scope, id) { entrance.live && (id == null || EntranceLedger.claim("${entrance.scope}\u0000prose:$id")) }
  // The pacer is a mutable value: each step that moves it bumps this, so its readers compose again
  var version by remember(id) { mutableIntStateOf(0) }
  val parse = remember(id) { StreamParse() }
  val style = rememberProseStyle(tone)

  LaunchedEffect(markdown, streaming, motion, id) {
    val next = pacer ?: StreamPacer(streaming = true).also { pacer = it }
    val initial = next.target.size == 0 && next.count == 0 && version == 0
    next.receive(markdown, streaming, nowSeconds(), skip = !motion || (initial && !rowEnter))
    if (!motion && next.finished) pacer = null
    version++
  }
  LaunchedEffect(p, motion) {
    if (p == null || !motion) return@LaunchedEffect
    var last = nowSeconds()
    while (true) {
      delay((StreamPace.standard.tick * 1000).toLong())
      val next = pacer ?: return@LaunchedEffect
      val now = nowSeconds()
      val before = next.count
      val fading = next.reveals.size
      next.tick(now, now - last)
      last = now
      if (next.finished) {
        pacer = null
        return@LaunchedEffect
      }
      if (next.count != before || next.reveals.size != fading) version++
    }
  }

  @Suppress("UNUSED_EXPRESSION") version
  when {
    p != null && motion -> {
      // A block mounted after its entrance settled shows its existing text on the first frame
      val resume = p.target.size == 0 && !rowEnter
      val text = if (resume) markdown else p.target.text
      val length = if (resume) markdown.length else p.target.offset(p.count)
      if (length > 0) {
        val blocks = parse(text, length)
        ProseBlocks(blocks, style, modifier, top = true, onQuote = onQuote, live = true, fade = if (resume) null else StreamFade(p.count, p.reveals))
      } else {
        // Holds the place for the first tick
        Box(modifier.height(Metrics.s0))
      }
    }
    else -> {
      val blocks = parse(markdown)
      if (blocks.isNotEmpty()) ProseBlocks(blocks, style, modifier, top = true, onQuote = onQuote, live = true)
    }
  }
}

internal fun useStaticProse(streaming: Boolean, pacer: StreamPacer?) = !streaming && pacer == null

private fun nowSeconds() = System.nanoTime() / 1e9

/** Keeps settled blocks between reveal ticks; only the unsettled tail needs Markdown repair. */
internal class StreamParse {
  private var stream = MarkdownStream()
  private var plain = OversizedPlain()
  private var source = ""
  private var revealed = 0
  private var blocks: List<MdBlock> = emptyList()
  private var settledEnd = 0
  private val settled = ArrayList<MdBlock>()
  private var nextPromotionAt = PROMOTE_AT
  private var fence: LiveFence? = null

  operator fun invoke(text: String, length: Int = text.length): List<MdBlock> {
    if (text === source && length == revealed) return blocks
    if (length < revealed || (text !== source && !text.startsWith(source))) {
      // A replacement invalidates both the Markdown prefix and the plain-text scan state.
      stream = MarkdownStream()
      plain = OversizedPlain()
      settledEnd = 0
      settled.clear()
      fence = null
      nextPromotionAt = PROMOTE_AT
    }
    source = text
    revealed = length
    blocks = plain.reveal(text, length) ?: parseTail(text, length)
    return blocks
  }

  private fun parseTail(text: String, length: Int): List<MdBlock> {
    while (true) {
      val active = fence ?: LiveFence.open(text, settledEnd, length) ?: break
      fence = active
      val closedAt = active.advance(text, length, settled)
      if (closedAt == null) return settled + active.tail(text, length)
      settledEnd = closedAt
      fence = null
      stream = MarkdownStream()
      nextPromotionAt = PROMOTE_AT
    }
    val tail = text.substring(settledEnd, length)
    val repaired = Remend.repair(tail).trimEnd('\n')
    val parsed = stream.parse(repaired)
    val result = if (settled.isEmpty()) parsed else settled + parsed
    if (tail.length >= nextPromotionAt) {
      nextPromotionAt = tail.length + MIN_PREFIX
      promote(tail, repaired, parsed)
    }
    return result
  }

  private fun promote(tail: String, repaired: String, parsed: List<MdBlock>) {
    val (keep, line) = stream.settledBreak() ?: return
    var cut = 0
    repeat(line) { cut = repaired.indexOf('\n', cut) + 1 }
    if (cut < MIN_PREFIX || !tail.regionMatches(0, repaired, 0, cut)) return
    val nextLine = tail.indexOf('\n', cut)
    if (nextLine < 0 || tail.indexOf('\n', nextLine + 1) < 0) return
    if (!Remend.neutralPrefix(tail.substring(0, cut))) return
    settledEnd += cut
    settled.addAll(parsed.subList(0, keep))
    stream = MarkdownStream()
    nextPromotionAt = PROMOTE_AT
  }

  private companion object {
    const val PROMOTE_AT = 768
    const val MIN_PREFIX = 256
  }
}

/** Complete lines settle first; long lines can also settle once they cannot be closing markers. */
private class LiveFence(private val fence: MarkdownFence, start: Int) {
  private val closing = fence.ClosingLine()
  private var chunkStart = start
  private var lineStart = start
  private var scanFrom = start
  private var midLine = false
  private var chunked = false

  fun advance(text: String, length: Int, settled: MutableList<MdBlock>): Int? {
    var lf = scanFrom
    while (lf < length) {
      while (lf < length && text[lf] != '\n') lf++
      // Leave a final CR unclassified until we know whether it belongs to a CRLF.
      val contentEnd = if (lf > lineStart && text[lf - 1] == '\r') lf - 1 else lf
      closing.scan(text, scanFrom, contentEnd)
      if (lf == length) {
        if (closing.code && !fence.isMermaid) splitLine(text, contentEnd, settled)
        scanFrom = contentEnd
        return null
      }
      if (closing.closes) {
        if (lineStart > chunkStart || !chunked) settled += codeThrough(text, lineStart)
        return lf + 1
      }
      if (!fence.isMermaid) {
        splitLine(text, contentEnd, settled)
        if (contentEnd - chunkStart >= CHUNK) settle(text, lf + 1, settled)
      }
      lineStart = lf + 1
      closing.reset()
      scanFrom = ++lf
    }
    return null
  }

  fun tail(text: String, length: Int): List<MdBlock> {
    if (closing.closes) {
      return if (lineStart > chunkStart || !chunked) listOf(codeThrough(text, lineStart)) else emptyList()
    }
    if (chunkStart == length && chunked) return emptyList()
    return listOf(codeThrough(text, length))
  }

  private fun splitLine(text: String, end: Int, blocks: MutableList<MdBlock>) {
    if (end - chunkStart <= CHUNK) return
    if (chunkStart < lineStart) settle(text, lineStart, blocks)
    while (end - chunkStart > CHUNK) {
      val cut = graphemeEnd(text, chunkStart + CHUNK, chunkStart, end)
      // Keep the last cluster mutable until the next character (or the real line break) arrives.
      if (cut == end) return
      settle(text, cut, blocks, continuesLine = true)
    }
  }

  private fun settle(text: String, end: Int, blocks: MutableList<MdBlock>, continuesLine: Boolean = false) {
    blocks += codeThrough(text, end)
    chunkStart = end
    midLine = continuesLine
    chunked = true
  }

  private fun codeThrough(text: String, end: Int): MdBlock.Code {
    val contentEnd = if (end > chunkStart && text[end - 1] == '\n') markdownLineEnd(text, chunkStart, end - 1) else end
    return fence.code(text, chunkStart, contentEnd, midLine)
  }

  companion object {
    private const val CHUNK = SyntaxHighlighter.HIGHLIGHT_MAX_CHARS

    fun open(text: String, start: Int, length: Int): LiveFence? {
      if (length - start < CHUNK) return null
      var line = start
      var lead = start
      while (lead < length) {
        when (text[lead]) {
          ' ', '\t' -> lead++
          '\n' -> line = ++lead
          '\r' -> if (lead + 1 < length && text[lead + 1] == '\n') lead++ else return null
          else -> break
        }
      }
      if (lead >= length || lead - line > 3 || text[lead] !in "`~") return null
      val lf = text.indexOf('\n', lead)
      if (lf < 0 || lf >= length) return null
      val fence = MarkdownFence.open(text, line, markdownLineEnd(text, line, lf)) ?: return null
      return LiveFence(fence, lf + 1)
    }
  }
}

internal fun prosePageRange(size: Int, shown: Int, tailFirst: Boolean): IntRange =
  if (tailFirst) maxOf(0, size - shown) until size else 0 until minOf(shown, size)

/**
 * A stack of blocks. `top` gives each block its own selection (one block owns its menu); nested stacks (list items,
 * quotes) select with their block. `fade` is the streamed tail's, handed to the last block alone
 */
@Composable
private fun ProseBlocks(
  blocks: List<MdBlock>,
  style: ProseStyle,
  modifier: Modifier = Modifier,
  top: Boolean = false,
  onQuote: ((String) -> Unit)? = null,
  fade: StreamFade? = null,
  live: Boolean = false,
) {
  val continued = (blocks.getOrNull(1) as? MdBlock.Paragraph)?.continued == true
  val sliced = blocks.firstOrNull() is MdBlock.Slice
  val tailFirst = sliced || continued || live || top
  val page = when {
    sliced -> 1
    continued -> PLAIN_PROSE_PAGE
    else -> PROSE_PAGE
  }
  var shown by remember(page) { mutableIntStateOf(page) }
  Column(modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(if (continued) Metrics.s0 else Metrics.gap)) {
    if (tailFirst && blocks.size > shown) ProseMore(blocks.size - shown, earlier = true) { shown += page }
    for (index in prosePageRange(blocks.size, shown, tailFirst)) {
      key(index) {
        val block = blocks[index]
        val tail = if (index == blocks.lastIndex) fade else null
        val liveTail = live && index == blocks.lastIndex
        if (block is MdBlock.Slice) {
          // Pages stay inside the same turn item, so loading history still uses ThreadWindow.holdPlace.
          val slice = remember(block) { block.blocks() }
          ProseBlocks(slice, style, top = top, onQuote = onQuote)
        } else if (top) {
          BlockSelection(block, onQuote) { ProseBlock(block, style, index == 0, tail, liveTail) }
        } else {
          ProseBlock(block, style, index == 0, tail, liveTail)
        }
      }
    }
    if (!tailFirst && blocks.size > shown) ProseMore(blocks.size - shown) { shown += page }
  }
}

/** Reveal another page, holding the current scroll position. */
@Composable
private fun ProseMore(rest: Int, modifier: Modifier = Modifier, earlier: Boolean = false, onClick: () -> Unit) {
  val holdScroll = LocalHoldScroll.current
  Text(
    if (earlier) stringResource(R.string.prose_show_earlier) else t("session.showMore", "n" to rest),
    color = Palette.fg3, fontSize = Type.text2, lineHeight = Type.text2Line,
    modifier = modifier.clickable { holdScroll(); onClick() },
  )
}

/** One block; the streamed tail's fade reaches text only (tables, code and math appear whole) */
@Composable
private fun ProseBlock(block: MdBlock, style: ProseStyle, first: Boolean, fade: StreamFade?, liveTail: Boolean) {
  when (block) {
    is MdBlock.Paragraph -> if (block.inlines.none { it is MdInline.Image }) {
      InlineText(block.inlines, style.body, style.inks, fade = fade)
    } else {
      // A paragraph holding an image turns into a block (MediaViews.swift ImageParagraph, Prose.tsx): the text runs
      // between images stand as paragraphs of their own, each image as an agent image card between them
      Column(verticalArrangement = Arrangement.spacedBy(Metrics.gap)) {
        for (run in imageRuns(block.inlines)) {
          val image = run.singleOrNull() as? MdInline.Image
          if (image != null) MarkdownImage(image.url, image.alt) else InlineText(run, style.body, style.inks, fade = fade)
        }
      }
    }
    is MdBlock.Heading -> {
      val ink = if (style.tone == ProseTone.Reply) Palette.fgStrong else style.strongInk
      InlineText(
        block.inlines, style.heading(block.level), style.inks.copy(ink = ink, strongInk = ink),
        weight = FontWeight.SemiBold, fade = fade,
        // :not(:first-child) gets margin-top: var(--gap) on top of the block gap
        modifier = Modifier.padding(top = if (first) Metrics.s0 else Metrics.gap),
      )
    }
    is MdBlock.ListBlock -> ProseList(block, style, fade, liveTail)
    is MdBlock.Quote -> ProseQuote(block.blocks, style, fade, liveTail, block.alert)
    // A mermaid block the flowchart parser reads is drawn natively; any other diagram goes to mermaid itself in a web
    // view, and stays source if mermaid cannot read it either, as a failed render does in the webview
    is MdBlock.Code -> if (block.isMermaid) {
      MermaidDiagram(block.text, fallback = { CodeSurface(block.text, block.lang) })
    } else CodeSurface(block.text, block.lang)
    is MdBlock.Table -> ProseTable(
      block.align, block.header, block.rows, style.inks, style.inks.copy(ink = Palette.fg2),
    )
    MdBlock.Rule -> Box(
      Modifier.padding(vertical = Metrics.gap).fillMaxWidth().height(Metrics.hairline).background(Palette.conversationLine),
    )
    is MdBlock.Math -> MathBlock(block.tex)
    is MdBlock.Slice -> error("Render the slice through ProseBlocks")
  }
}

/**
 * Lists: `li::marker` in fg-3 outside the content box. Matches prose.css and Prose.swift: `li { padding-block: 0 }`,
 * `li + li` and `li > :is(ul, ol)` take 8 dp, and other sibling blocks inside one item take half the reply's gap.
 */
@Composable
private fun ProseList(list: MdBlock.ListBlock, style: ProseStyle, fade: StreamFade?, liveTail: Boolean) {
  var shown by remember { mutableIntStateOf(PROSE_PAGE) }
  val density = LocalDensity.current
  val size = style.body.fontSize.value
  fun ems(ratio: Float): Dp = with(density) { (size * ratio).roundToInt().sp.toDp() }
  val indent = ems(ProseMetrics.listIndent)
  val space = ems(ProseMetrics.markerSpace)
  Column(verticalArrangement = Arrangement.spacedBy(Metrics.s2)) {
    val rest = list.items.size - shown
    val more = Modifier.padding(start = indent)
    if (liveTail && rest > 0) ProseMore(rest, more, earlier = true) { shown += PROSE_PAGE }
    for (index in prosePageRange(list.items.size, shown, liveTail)) {
      key(index) {
        val item = list.items[index]
        Row {
          Box(Modifier.width(indent).alignBy(FirstBaseline)) {
            ListMarker(list.ordered, list.start + index, style, space, ems(ProseMetrics.disc), ems(ProseMetrics.discAfter))
          }
          Column(Modifier.weight(1f).alignBy(FirstBaseline), verticalArrangement = Arrangement.spacedBy(Metrics.gapHalf)) {
            item.forEachIndexed { i, b ->
              val last = index == list.items.lastIndex && i == item.lastIndex
              val blockFade = if (last) fade else null
              if (i > 0 && b is MdBlock.ListBlock) {
                Box(Modifier.padding(top = Metrics.s2 - Metrics.gapHalf)) {
                  ProseBlock(b, style, first = false, fade = blockFade, liveTail = last && liveTail)
                }
              } else {
                ProseBlock(b, style, i == 0, blockFade, last && liveTail)
              }
            }
          }
        }
      }
    }
    if (!liveTail && rest > 0) ProseMore(rest, more) { shown += PROSE_PAGE }
  }
}

/** "1." or a disc, right-aligned in the marker column, then a space's width before the text */
@Composable
private fun ListMarker(ordered: Boolean, number: Int, style: ProseStyle, space: Dp, disc: Dp, discAfter: Dp) {
  val fg3 = Palette.fg3
  val marker = remember(ordered, number) {
    buildAnnotatedString {
      append(if (ordered) "$number." else "•")
      addStringAnnotation(LIST_MARKER_TAG, "", 0, length)
    }
  }
  if (ordered) {
    Text(
      marker, style = proseTextStyle(style.body), color = fg3, textAlign = TextAlign.End, softWrap = false,
      modifier = Modifier.fillMaxWidth().padding(end = space),
    )
  } else {
    // Chrome's disc: a filled circle about a third of an em, centred on the bullet glyph's box
    Box(Modifier.fillMaxWidth().padding(end = space + discAfter), contentAlignment = Alignment.CenterEnd) {
      Text(
        marker, style = proseTextStyle(style.body), color = Color.Transparent, softWrap = false,
        modifier = Modifier.drawBehind { drawCircle(fg3, radius = disc.toPx() / 2, center = Offset(size.width / 2, size.height / 2)) },
      )
    }
  }
}

@Composable
private fun alertAccent(alert: MdAlert): Color = when (alert) {
  MdAlert.Note -> Palette.command
  MdAlert.Tip -> Palette.ok
  MdAlert.Important -> Palette.summon
  MdAlert.Warning -> Palette.warn
  MdAlert.Caution -> Palette.danger
}

private fun alertIcon(alert: MdAlert): String = when (alert) {
  MdAlert.Note -> "info"
  MdAlert.Tip -> "lightbulb"
  MdAlert.Important -> "messageSquareWarning"
  MdAlert.Warning -> "triangleAlert"
  MdAlert.Caution -> "octagonAlert"
}

/** A block quote or GitHub alert: padded gap × pad, a 2 px rail on the left (Prose.swift ProseQuote) */
@Composable
private fun ProseQuote(
  blocks: List<MdBlock>, style: ProseStyle, fade: StreamFade?, liveTail: Boolean, alert: MdAlert? = null,
) {
  val rail = if (alert != null) alertAccent(alert) else Palette.lineStrong
  val bodyStyle = if (alert != null) style else style.quiet(Palette.fg2)
  val density = LocalDensity.current
  val titleGap = with(density) { (style.body.fontSize.value * 0.45f).roundToInt().sp.toDp() }
  Column(
    modifier = Modifier.fillMaxWidth().drawBehind {
      val w = QUOTE_RAIL.toPx()
      drawRoundRect(rail, size = Size(w, size.height), cornerRadius = CornerRadius(Metrics.rSm.toPx()))
    }.padding(vertical = Metrics.gap, horizontal = Metrics.pad),
    verticalArrangement = Arrangement.spacedBy(Metrics.gap),
  ) {
    if (alert != null) {
      Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(titleGap)) {
        Lucide(alertIcon(alert), tint = rail, size = WebMetrics.icon)
        Text(
          t("prose.alert.${alert.key}"),
          style = proseTextStyle(style.body).copy(fontWeight = FontWeight.SemiBold),
          color = rail,
        )
      }
    }
    if (blocks.isNotEmpty()) ProseBlocks(blocks, bodyStyle, fade = fade, live = liveTail)
  }
}

/** The quote's rail: 2 px (prose.css `border-left: 2px`) */
private val QUOTE_RAIL = 2.dp

/** A paragraph's inlines cut at its images: each image alone, the text between as runs, blank runs dropped */
private fun imageRuns(inlines: List<MdInline>): List<List<MdInline>> {
  val out = ArrayList<List<MdInline>>()
  var run = ArrayList<MdInline>()
  fun flush() {
    if (Markdown.plain(run).isNotBlank()) out += run
    run = ArrayList()
  }
  for (inline in inlines) {
    if (inline is MdInline.Image) { flush(); out += listOf(inline) } else run += inline
  }
  flush()
  return out
}
