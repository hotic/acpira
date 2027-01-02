package cc.hotic.acpira.logic

internal const val STATIC_SLICE_THRESHOLD = 48 * 1024
private const val PLAIN_CHUNK = 4 * 1024

internal fun plainParagraph(text: String, continued: Boolean) =
  MdBlock.Paragraph(listOf(MdInline.Text(text)), continued = continued)

/** The incremental plain-text gate from oversizedPlain.ts. The caller resets it on a new text lineage. */
internal class OversizedPlain {
  private enum class Line { Start, Digits, Marker, Body }

  private var checked = 0
  private var start = 0
  private var rejected = false
  private var line = Line.Start
  private var lastNewline = -1
  private var trimLeading = true
  private var chunks = ArrayList<MdBlock>()

  fun reveal(text: String, length: Int): List<MdBlock>? {
    if (length < PLAIN_CHUNK || rejected) return null
    if (!scan(text, length) || line == Line.Marker) return null

    // A paragraph has no soft break into the still-empty last line.
    val visible = if (line == Line.Start && lastNewline >= 0) lastNewline else length
    while (start + PLAIN_CHUNK < visible) {
      var end = graphemeEnd(text, start + PLAIN_CHUNK, start, visible)
      // Keep soft whitespace inside a text box when possible rather than at the edge of one.
      val limit = minOf(visible, end + 32)
      while (end < limit && (collapsible(text[end - 1]) || collapsible(text[end]))) {
        end = graphemeEnd(text, end + 1, start, visible)
      }
      if (end >= visible) break
      if (text[end] == '\n' && text[end - 1] == ' ' && graphemeEnd(text, end - 1, start, visible) == end - 1) end--
      chunks += paragraph(text, end)
      var i = end
      while (i > start && text[i - 1] == ' ') i--
      if (i > start) trimLeading = text[i - 1] == '\n'
      start = end
    }
    return PlainSnapshot(chunks, chunks.size, paragraph(text, visible))
  }

  private fun paragraph(text: String, end: Int): MdBlock.Paragraph {
    var from = start
    if (trimLeading) while (from < end && text[from] == ' ') from++
    val raw = text.substring(from, end)
    var newline = raw.indexOf('\n')
    if (newline < 0) return plainParagraph(raw, continued = start != 0)
    val normalized = buildString(raw.length) {
      var pos = 0
      while (newline >= 0) {
        var bound = newline
        while (bound > pos && raw[bound - 1] == ' ') bound--
        append(raw, pos, bound).append(' ')
        pos = newline + 1
        while (pos < raw.length && raw[pos] == ' ') pos++
        newline = raw.indexOf('\n', pos)
      }
      append(raw, pos, raw.length)
    }
    return plainParagraph(normalized, continued = start != 0)
  }

  private fun scan(text: String, length: Int): Boolean {
    // The longest token is four code units. Recheck only the part that can straddle the last reveal.
    for (i in maxOf(0, checked - 3) until length) {
      val ch = text[i]
      val syntax = when (ch) {
        '*', '`', '~', '#', '<', '>', '|', '$', '[', '\\', '&', '@', '\r', '\u0000' -> true
        ']' -> i + 1 < length && (text[i + 1] == '(' || text[i + 1] == ':')
        ':' -> i + 3 <= length && text.startsWith("://", i)
        'w', 'W' -> i + 4 <= length && text.startsWith("www.", i, ignoreCase = true)
        '-' -> i + 3 <= length && text.startsWith("---", i)
        '=' -> i + 3 <= length && text.startsWith("===", i)
        else -> false
      }
      if (syntax) return reject()
      if (i < checked) continue
      if (ch == '_') {
        if (checked == 0) return reject()
        // Do not decide on an underscore at the very end until there is a right neighbor.
        if (checked + 1 == text.length) return false
        if (!asciiAlnum(text[checked - 1]) || !asciiAlnum(text[checked + 1])) return reject()
      }
      val space = ch == ' ' || ch == '\t'
      line = when {
        ch == '\n' -> {
          if (line == Line.Start || line == Line.Marker || text.startsWith("  ", checked - 2)) return reject()
          lastNewline = checked
          Line.Start
        }
        line == Line.Start -> when {
          space -> {
            if (checked < 4 && (checked == 3 || ch == '\t')) return reject()
            Line.Start
          }
          ch == '=' || ch == '-' -> return reject()
          ch == '+' -> Line.Marker
          ch in '0'..'9' -> Line.Digits
          else -> Line.Body
        }
        line == Line.Digits -> when (ch) {
          '.', ')' -> Line.Marker
          in '0'..'9' -> Line.Digits
          else -> Line.Body
        }
        line == Line.Marker -> if (space) return reject() else Line.Body
        else -> Line.Body
      }
      checked++
    }
    return true
  }

  private fun reject(): Boolean {
    rejected = true
    chunks = ArrayList()
    return false
  }

  // Existing snapshots see their fixed prefix of an append-only list even as new chunks settle.
  private class PlainSnapshot(private val prefix: List<MdBlock>, private val count: Int, private val tail: MdBlock) :
    AbstractList<MdBlock>(), RandomAccess {
    override val size get() = count + 1
    override fun get(index: Int): MdBlock = when {
      index in 0 until count -> prefix[index]
      index == count -> tail
      else -> throw IndexOutOfBoundsException("block $index of $size")
    }
  }
}

private fun asciiAlnum(c: Char) = c in '0'..'9' || c in 'A'..'Z' || c in 'a'..'z'
private fun collapsible(c: Char) = c == ' ' || c == '\t' || c == '\n' || c == '\u000C'

private const val TARGET_CHARS = 20 * 1024
private const val MAX_LOOKBACK = 64 * 1024
private const val TARGET_LINES = 64
private const val BLANK_SEARCH_LINES = 24

/** Plan bounded pages without building ASTs for their unread content. */
internal fun sliceOversizedMarkdown(text: String): List<MdBlock> = StaticSlices(text).build()

private fun tailCuts(text: String): List<Int> {
  val cuts = ArrayList<Int>()
  var end = text.length
  while (end > 0) {
    cuts += end
    end = carveTailSlice(text, end)
  }
  cuts.reverse()
  return cuts
}

/** Keep the tail-first cuts except where they cross Markdown that needs structure shared across pages. */
private class StaticSlices(private val text: String) {
  private val slices = ArrayList<MdBlock>()
  // An all-list reply can be planned in a single forward pass without carving the entire source first.
  private val cuts by lazy(LazyThreadSafetyMode.NONE) { tailCuts(text) }
  private var start = 0
  private var cut = 0

  fun build(): List<MdBlock> {
    var line = 0
    var math: String? = null
    var afterBlank = true
    while (line < text.length) {
      val next = nextLine(line)
      val end = markdownLineEnd(text, line, if (text[next - 1] == '\n') next - 1 else next)
      var lead = line
      while (lead < end && (text[lead] == ' ' || text[lead] == '\t')) lead++
      if (math == "\\]" && (lead == end || text.startsWith("\\[", lead) || MarkdownFence.open(text, line, end) != null)) math = null
      if (math != null) {
        if (endsMath(line, end, math)) math = null
      } else {
        val fence = MarkdownFence.open(text, line, end)
        if (fence != null) {
          line = consumeFence(line, next, fence)
          afterBlank = true
          continue
        }
        val close = BlockParser.mathCloser(text, lead, end)
        if (close != null) {
          if (!endsMath(lead + 2, end, close)) math = close
        } else {
          if (lead == line && text[line] in '0'..'9') {
            val number = orderedNumber(line, end)
            if (number >= 0 && (afterBlank || number == 1)) {
              line = consumeOrdered(line, number)
              afterBlank = false
              continue
            }
          }
          val rows = tableBody(line, end, next)
          if (rows != null) {
            line = consumeTable(line, rows)
            afterBlank = false
            continue
          }
        }
      }
      afterBlank = lead == end
      line = next
    }
    ordinaryThrough(text.length)
    return slices
  }

  private fun consumeFence(header: Int, body: Int, fence: MarkdownFence): Int {
    var line = body
    var end = text.length
    var bodyEnd = end
    while (line < text.length) {
      val lf = text.indexOf('\n', line).let { if (it < 0) text.length else it }
      val next = minOf(lf + 1, text.length)
      if (fence.closes(text, line, markdownLineEnd(text, line, lf))) {
        end = next
        bodyEnd = beforeBreak(body, line)
        break
      }
      line = next
    }
    if (end - header > TARGET_CHARS || crossesCut(header, end)) {
      ordinaryThrough(header)
      var from = body
      var fullFence: FenceSource? = null
      // A diagram is one program; feeding its renderer the suffix would drop the diagram type and declarations.
      if (!fence.isMermaid) while (bodyEnd - from > TARGET_CHARS) {
        val goal = from + TARGET_CHARS
        var until = goal
        while (until > from && text[until - 1] != '\n') until--
        if (until == from) until = graphemeEnd(text, goal, from, bodyEnd)
        if (until >= bodyEnd) break
        if (fullFence == null) fullFence = FenceSource(text, fence, body, bodyEnd)
        add(until, code = FenceChunk(fence, from, beforeBreak(from, until), fullFence, midLine = midLine(from)))
        from = until
      }
      add(end, code = FenceChunk(fence, from, bodyEnd, fullFence, midLine = midLine(from)))
    }
    return end
  }

  private fun midLine(offset: Int) = offset > 0 && text[offset - 1] != '\n'

  private fun tableBody(header: Int, headerEnd: Int, delimiter: Int): Int? {
    if (delimiter == text.length) return null
    var lead = delimiter
    while (lead < text.length && (text[lead] == ' ' || text[lead] == '\t')) lead++
    if (lead == text.length || text[lead] !in "|:-") return null
    if ((header until headerEnd).none { text[it] == '|' }) return null
    val body = nextLine(delimiter)
    val spec = text.substring(delimiter, beforeBreak(delimiter, body))
    if (!BlockParser.isTableDelimiter(spec) || BlockParser.startsBlock(text.substring(header, headerEnd))) return null
    return body
  }

  private fun consumeTable(header: Int, body: Int): Int {
    val pageEnds = ArrayList<Int>()
    var line = body
    var pageStart = header
    var rows = 0
    while (line < text.length) {
      val next = nextLine(line)
      if (!BlockParser.isTableRow(text.substring(line, beforeBreak(line, next)))) break
      if (rows == TARGET_LINES || (rows > 0 && next - pageStart > TARGET_CHARS)) {
        pageEnds += line
        pageStart = line
        rows = 0
      }
      rows++
      line = next
    }
    if (pageEnds.isNotEmpty() || crossesCut(header, line)) {
      ordinaryThrough(header)
      val head = TableHead(header, body)
      for (end in pageEnds) add(end, tableHead = if (start == header) null else head)
      add(line, tableHead = if (start == header) null else head)
    }
    return line
  }

  private fun consumeOrdered(first: Int, number: Int): Int {
    val pages = ArrayList<Pair<Int, Int>>()
    var line = first
    var end = first
    var items = 0
    var firstItem = 0
    var pageStart = first
    while (line < text.length) {
      val next = nextLine(line)
      val lf = if (text[next - 1] == '\n') next - 1 else next
      val contentEnd = markdownLineEnd(text, line, lf)
      if (orderedNumber(line, contentEnd) >= 0 && next - line <= TARGET_CHARS) {
        if (items - firstItem == TARGET_LINES || next - pageStart > TARGET_CHARS) {
          pages += line to number + firstItem
          pageStart = line
          firstItem = items
        }
        items++
        end = next
      } else {
        var i = line
        while (i < contentEnd && (text[i] == ' ' || text[i] == '\t')) i++
        if (i < contentEnd) break
      }
      line = next
    }
    if (items == 0) return nextLine(first)
    // A following indented or lazy line may still belong to the last item. Do not detach mixed lists.
    if ((line > end || line == text.length) && (pages.isNotEmpty() || crossesCut(first, end))) {
      ordinaryThrough(first)
      for ((until, firstNumber) in pages) add(until, orderedListStart = firstNumber)
      add(end, orderedListStart = number + firstItem)
    }
    return line
  }

  private fun orderedNumber(from: Int, end: Int): Int {
    var i = from
    var number = 0
    while (i < end && i - from < 9 && text[i] in '0'..'9') {
      number = number * 10 + (text[i] - '0')
      i++
    }
    return if (i > from && i + 1 < end && (text[i] == '.' || text[i] == ')') && text[i + 1] == ' ') number else -1
  }

  private fun nextLine(from: Int): Int = text.indexOf('\n', from).let { if (it < 0) text.length else it + 1 }

  private fun beforeBreak(from: Int, end: Int): Int =
    if (end > from && text[end - 1] == '\n') markdownLineEnd(text, from, end - 1) else end

  private fun endsMath(from: Int, end: Int, close: String): Boolean {
    var i = end
    while (i > from && (text[i - 1] == ' ' || text[i - 1] == '\t')) i--
    return i - from >= 2 && text.startsWith(close, i - 2)
  }

  private fun crossesCut(from: Int, until: Int): Boolean {
    val index = cuts.binarySearch(from)
    return cuts[if (index >= 0) index + 1 else -index - 1] < until
  }

  private fun ordinaryThrough(end: Int) {
    if (start == end) return
    val inline = InlinePageCuts(text, end)
    while (cut < cuts.size && cuts[cut] < end) {
      val candidate = cuts[cut++]
      if (candidate <= start) continue
      var boundary = candidate
      while (boundary < end) {
        val glyph = graphemeEnd(text, boundary, start, end)
        boundary = if (glyph == end || (!midLine(glyph) && followsBlankLine(text, glyph, start))) glyph else inline.safeEnd(start, glyph)
        if (boundary == glyph) break
      }
      if (boundary < end) add(boundary)
    }
    add(end)
  }

  private fun add(end: Int, code: FenceChunk? = null, orderedListStart: Int? = null, tableHead: TableHead? = null) {
    slices += MdBlock.Slice(text, start, end, code, orderedListStart, tableHead)
    start = end
  }
}

private fun carveTailSlice(text: String, end: Int): Int {
  val goal = maxOf(0, end - TARGET_CHARS)
  val floor = maxOf(0, end - MAX_LOOKBACK)
  var fence = false
  var math = false
  var lines = 0
  var nearest = -1
  var balanced = -1
  var lineEnd = end
  for (start in end - 1 downTo floor) {
    if (start > 0 && text[start - 1] != '\n') continue
    var i = start
    while (i < minOf(start + 3, lineEnd) && text[i] == ' ') i++
    if (i + 2 < lineEnd && (text[i] == '`' || text[i] == '~') && text[i + 1] == text[i] && text[i + 2] == text[i]) fence = !fence
    if (!fence && mathDelimiter(text, i, lineEnd)) math = !math
    lineEnd = start
    if (++lines < TARGET_LINES && start > goal) continue
    if (start == 0) {
      if (nearest < 0 || (balanced < 0 && !fence && !math)) return 0
      break
    }
    if (nearest < 0) nearest = start
    if (!fence && !math) {
      if (followsBlankLine(text, start, floor)) return start
      if (balanced < 0) balanced = start
      if (lines >= TARGET_LINES + BLANK_SEARCH_LINES) break
    }
  }
  if (balanced >= 0) return balanced
  if (nearest >= 0) return nearest

  // A hard cut is provisional. Round it forwards from a known boundary when building the pages.
  return goal
}

private fun mathDelimiter(text: String, from: Int, end: Int): Boolean {
  var last = end - 1
  while (last >= from && (text[last] == ' ' || text[last] == '\t' || text[last] == '\n' || text[last] == '\r')) last--
  if (last <= from) return false
  val opens = text.startsWith("$$", from) || text.startsWith("\\[", from)
  val closes = text.startsWith("$$", last - 1) || text.startsWith("\\]", last - 1)
  // A single `$$` is an opener or closer; two non-overlapping pairs fit one formula on a line.
  return opens != closes || (opens && last - from < 3)
}

private fun followsBlankLine(text: String, start: Int, floor: Int): Boolean {
  var i = start - 2
  if (i >= floor && text[i] == '\r') i--
  while (i >= floor && (text[i] == ' ' || text[i] == '\t')) i--
  return i >= floor && text[i] == '\n'
}
