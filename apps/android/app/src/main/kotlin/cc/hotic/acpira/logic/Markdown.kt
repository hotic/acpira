package cc.hotic.acpira.logic

// Markdown → block AST, ported from apps/ios AcpiraMarkdown/AcpiraMarkdown.swift: the subset the webview's streamdown
// pipeline renders for agent prose. GFM blocks (headings, paragraphs, nested lists, quotes, fenced code, tables,
// rules), display math and the inline set (code, strong, emphasis, strike, links, images, autolinks, breaks). It
// is safe against half-streamed syntax: an unclosed fence runs to the end, an unclosed delimiter stays literal text.
// Single-dollar math stays off ("$5 and $10").

/** Inline Markdown content */
sealed interface MdInline {
  data class Text(val text: String) : MdInline
  data class Code(val code: String) : MdInline
  data class Strong(val children: List<MdInline>) : MdInline
  data class Emphasis(val children: List<MdInline>) : MdInline
  data class Strike(val children: List<MdInline>) : MdInline
  data class Link(val url: String, val children: List<MdInline>) : MdInline
  /** `![alt](src)`: the source as written (angle brackets dropped), the alt text plain */
  data class Image(val url: String, val alt: String) : MdInline
  data object LineBreak : MdInline
}

enum class MdAlign { None, Left, Center, Right }

/** GitHub-style blockquote alerts (`> [!NOTE]`, `> [!TIP]`, `> [!IMPORTANT]`, `> [!WARNING]`, `> [!CAUTION]`) */
enum class MdAlert(val key: String) {
  Note("note"),
  Tip("tip"),
  Important("important"),
  Warning("warning"),
  Caution("caution");

  companion object {
    fun of(raw: String): MdAlert? = entries.firstOrNull { it.key.equals(raw, ignoreCase = true) }
  }
}

/** One block of a Markdown document */
sealed interface MdBlock {
  data class Heading(val level: Int, val inlines: List<MdInline>) : MdBlock
  data class Paragraph(val inlines: List<MdInline>, val continued: Boolean = false) : MdBlock
  /** Items are block lists; `start` is the first number of an ordered list */
  data class ListBlock(val ordered: Boolean, val start: Int, val items: List<List<MdBlock>>) : MdBlock
  data class Quote(val blocks: List<MdBlock>, val alert: MdAlert? = null) : MdBlock
  data class Code(val lang: String?, val text: String, internal val fullFence: FenceSource? = null) : MdBlock {
    internal val isMermaid get() = lang.equals("mermaid", ignoreCase = true)
    fun copyText(): String = fullFence?.text() ?: text
  }
  data class Table(val align: List<MdAlign>, val header: List<List<MdInline>>, val rows: List<List<List<MdInline>>>) : MdBlock
  data object Rule : MdBlock
  data class Math(val tex: String) : MdBlock
  /** A bounded part of an oversized settled reply; parsed when its page enters the composition. */
  class Slice internal constructor(
    private val source: String,
    internal val start: Int,
    internal val end: Int,
    private val code: FenceChunk? = null,
    private val orderedListStart: Int? = null,
    private val tableHead: TableHead? = null,
  ) : MdBlock {
    fun text(): String = source.substring(start, end)

    fun blocks(): List<MdBlock> {
      if (code != null) return listOf(code.block(source))
      val parsed = parseSlice()
      val first = parsed.firstOrNull() as? ListBlock
      if (first?.ordered == true && orderedListStart != null && first.start != orderedListStart) {
        return listOf(first.copy(start = orderedListStart)) + parsed.drop(1)
      }
      return parsed
    }

    private fun parseSlice(): List<MdBlock> {
      val slice = text()
      if (tableHead != null) return Markdown.parseCachedSlice(source.substring(tableHead.start, tableHead.end) + slice)
      val hardStart = start > 0 && source[start - 1] != '\n'
      val hardEnd = end < source.length && source[end - 1] != '\n'
      if (!hardStart && !hardEnd) return Markdown.parseCachedSlice(slice)
      // Partial lines cannot start blocks, but they can share inline syntax with neighboring lines.
      return BlockParser(Markdown.lines(slice), hardStart, hardEnd).blocks()
    }
  }
}

object Markdown {
  private const val CACHE_LIMIT = 256
  private val cache = object : LinkedHashMap<String, List<MdBlock>>(CACHE_LIMIT, 0.75f, true) {
    override fun removeEldestEntry(eldest: MutableMap.MutableEntry<String, List<MdBlock>>?) = size > CACHE_LIMIT
  }

  // Keep large sources out of the content-keyed LRU. Reused text blocks keep their String identity.
  private var oversized: Pair<String, List<MdBlock>>? = null

  fun parse(source: String): List<MdBlock> = BlockParser(lines(source)).blocks()

  /** Cached AST, or bounded render pages for an oversized settled reply. */
  fun parseCached(source: String): List<MdBlock> {
    if (source.length < STATIC_SLICE_THRESHOLD) return parseCachedSlice(source)
    synchronized(cache) { oversized?.let { if (it.first === source) return it.second } }
    val parsed = OversizedPlain().reveal(source, source.length) ?: sliceOversizedMarkdown(source)
    synchronized(cache) { oversized = source to parsed }
    return parsed
  }

  internal fun parseCachedSlice(source: String): List<MdBlock> {
    synchronized(cache) { cache[source]?.let { return it } }
    val parsed = parse(source)
    synchronized(cache) { cache[source] = parsed }
    return parsed
  }

  fun lines(source: String): List<String> {
    var newline = source.indexOf('\n')
    if (newline < 0) return listOf(source)
    val lines = ArrayList<String>()
    var start = 0
    while (newline >= 0) {
      val end = if (newline > start && source[newline - 1] == '\r') newline - 1 else newline
      lines += source.substring(start, end)
      start = newline + 1
      newline = source.indexOf('\n', start)
    }
    lines += source.substring(start)
    return lines
  }

  /** Plain text of inline content (copy, quotes) */
  fun plain(inlines: List<MdInline>): String = buildString { for (i in inlines) plainInto(i, this) }

  private fun plainInto(inline: MdInline, out: StringBuilder) {
    when (inline) {
      is MdInline.Text -> out.append(inline.text)
      is MdInline.Code -> out.append(inline.code)
      is MdInline.Strong -> inline.children.forEach { plainInto(it, out) }
      is MdInline.Emphasis -> inline.children.forEach { plainInto(it, out) }
      is MdInline.Strike -> inline.children.forEach { plainInto(it, out) }
      is MdInline.Link -> inline.children.forEach { plainInto(it, out) }
      is MdInline.Image -> out.append(inline.alt)
      MdInline.LineBreak -> out.append('\n')
    }
  }

  fun plain(inline: MdInline): String = plain(listOf(inline))
}

/** Compile the patterns once; line classification keeps ordinary prose out of the regex engine. */
private object Patterns {
  val heading = Regex("""^ {0,3}(#{1,6})(?:[ \t]+(.*?))?[ \t]*#*[ \t]*$""")
  val rule = Regex("""^ {0,3}(?:(?:\*[ \t]*){3,}|(?:-[ \t]*){3,}|(?:_[ \t]*){3,})$""")
  val tableDelimiter = Regex("""^ {0,3}\|?[ \t]*:?-+:?[ \t]*(?:\|[ \t]*:?-+:?[ \t]*)*\|?[ \t]*$""")
  val autolink = Regex("""<[a-zA-Z][a-zA-Z0-9+.-]{1,31}:[^\s<>]*>""")
  val bareURL = Regex("""(?:https?://|acpira://session/|www\.)[^\s<]+""")
  val alertMarker = Regex("""^\[!(NOTE|TIP|IMPORTANT|WARNING|CAUTION)\](?:[ \t]+(.*)|[ \t]*)$""", RegexOption.IGNORE_CASE)
}

/**
 * A growing text parsed again from its unsettled tail only (a streamed reply re-parses on every pacing tick). Top-level
 * blocks are independent (the parser's only state between them is the line it is on), and a block's extent is decided
 * by the lines up to the line after the next block's start (a table's delimiter row). Every block whose deciding lines
 * are unchanged is kept as it was, and parsing resumes at the first block start after them, so the result always
 * equals [Markdown.parse] of the whole text
 */
class MarkdownStream {
  private var lines: List<String> = emptyList()
  private var blocks: List<MdBlock> = emptyList()
  /** The first line of each top-level block in `blocks` */
  private var starts: List<Int> = emptyList()

  fun parse(source: String): List<MdBlock> {
    val next = Markdown.lines(source)
    var same = 0
    val common = minOf(next.size, lines.size)
    while (same < common && next[same] == lines[same]) same++
    var keep = 0
    while (keep + 1 < starts.size && starts[keep + 1] + 1 < same) keep++
    val parser = BlockParser(next)
    parser.i = if (keep < starts.size) starts[keep] else 0
    val tail = parser.blocks()
    lines = next
    blocks = blocks.take(keep) + tail
    starts = starts.take(keep) + parser.starts
    return blocks
  }

  /** A top-level break with two complete lines on its far side. Keep its following block mutable. */
  internal fun settledBreak(): Pair<Int, Int>? {
    val keep = starts.indexOfLast { it > 0 && it + 2 < lines.size && BlockParser.isBlank(lines[it - 1]) }
    return if (keep > 0) keep to starts[keep] else null
  }
}

/** The original fence header, shared by the parser and the two bounded render paths. */
internal class MarkdownFence private constructor(
  private val marker: Char, private val width: Int, private val indent: Int, val lang: String?,
) {
  val isMermaid get() = lang.equals("mermaid", ignoreCase = true)

  fun closes(text: String, start: Int = 0, end: Int = text.length): Boolean {
    var i = start
    while (i < end && i - start < 3 && text[i] == ' ') i++
    val first = i
    while (i < end && text[i] == marker) i++
    if (i - first < width) return false
    while (i < end && (text[i] == ' ' || text[i] == '\t')) i++
    return i == end
  }

  /** Incremental counterpart of [closes]: a partial line stays mutable until the closing shape is ruled out. */
  inner class ClosingLine {
    private var spaces = 0
    private var marks = 0
    private var trailing = false
    var code = false; private set
    val closes get() = !code && marks >= width

    fun scan(text: String, start: Int, end: Int) {
      if (code) return
      for (i in start until end) {
        val c = text[i]
        when {
          !trailing && c == marker -> marks++
          marks == 0 && c == ' ' && spaces < 3 -> spaces++
          marks >= width && (c == ' ' || c == '\t') -> trailing = true
          else -> { code = true; return }
        }
      }
    }

    fun reset() {
      spaces = 0
      marks = 0
      trailing = false
      code = false
    }
  }

  private fun stripIndent(text: String, start: Int, end: Int): Int {
    var from = start
    while (from < end && from - start < indent && text[from] == ' ') from++
    return from
  }

  fun code(lines: List<String>) = MdBlock.Code(lang, lines.joinToString("\n") { line ->
    if (indent == 0) line else line.substring(stripIndent(line, 0, line.length))
  })

  fun code(text: String, start: Int, end: Int, midLine: Boolean = false) =
    MdBlock.Code(lang, bodyText(text, start, end, midLine))

  fun bodyText(text: String, start: Int, end: Int, midLine: Boolean = false): String {
    if (indent == 0) return text.substring(start, end).replace("\r\n", "\n")
    return buildString(end - start) {
      var from = if (midLine) start else stripIndent(text, start, end)
      for (lf in from until end) {
        if (text[lf] != '\n') continue
        append(text, from, markdownLineEnd(text, from, lf)).append('\n')
        from = stripIndent(text, lf + 1, end)
      }
      append(text, from, end)
    }
  }

  companion object {
    fun open(text: String, from: Int = 0, until: Int = text.length): MarkdownFence? {
      var start = from
      while (start < until && start - from < 4 && text[start] == ' ') start++
      if (start - from == 4 || start + 2 >= until) return null
      val mark = text[start]
      if ((mark != '`' && mark != '~') || text[start + 1] != mark || text[start + 2] != mark) return null
      var end = start + 3
      while (end < until && text[end] == mark) end++
      val info = text.substring(end, until).trim()
      if (mark == '`' && info.contains('`')) return null
      return MarkdownFence(mark, end - start, start - from, info.substringBefore(' ').ifEmpty { null })
    }
  }
}

/** All pages of one logical fence share this range. The complete body is materialized only on Copy. */
class FenceSource internal constructor(
  private val source: String, private val fence: MarkdownFence, private val start: Int, private val end: Int,
) {
  internal fun text(): String = fence.bodyText(source, start, end)
}

internal class FenceChunk(
  private val fence: MarkdownFence, private val start: Int, private val end: Int,
  private val fullFence: FenceSource? = null, private val midLine: Boolean = false,
) {
  fun block(source: String) = MdBlock.Code(fence.lang, fence.bodyText(source, start, end, midLine), fullFence)
}

/** The content end of a line whose LF (or end-of-input) is at [end]. */
internal fun markdownLineEnd(text: String, start: Int, end: Int): Int =
  if (end < text.length && text[end] == '\n' && end > start && text[end - 1] == '\r') end - 1 else end

internal class ListMarker(val indent: Int, val ordered: Boolean, val number: Int, val content: Int)
internal class TableHead(val start: Int, val end: Int)

internal class BlockParser(
  private val lines: List<String>, private val hardStart: Boolean = false, private val hardEnd: Boolean = false,
) {
  var i = 0
  /** The first line of each block `blocks()` returned */
  val starts = ArrayList<Int>()

  companion object {
    fun indentWidth(line: String): Int {
      var n = 0
      for (c in line) { if (c == ' ') n++ else if (c == '\t') n += 4 else break }
      return n
    }

    fun isBlank(line: String, from: Int = 0): Boolean {
      for (i in from until line.length) if (line[i] != ' ' && line[i] != '\t') return false
      return true
    }

    private fun firstContent(line: String, tabs: Boolean = false): Int {
      var i = 0
      while (i < line.length && (line[i] == ' ' || (tabs && line[i] == '\t'))) i++
      return i
    }

    // A TeX display starts on its own line or takes up one complete line.
    fun mathCloser(line: String, lead: Int = firstContent(line, tabs = true), end: Int = line.length): String? {
      if (lead + 2 > end) return null
      if (line.startsWith("$$", lead)) return "$$"
      if (!line.startsWith("\\[", lead)) return null
      var tail = end
      while (tail > lead + 2 && (line[tail - 1] == ' ' || line[tail - 1] == '\t')) tail--
      return if (tail == lead + 2 || line.startsWith("\\]", tail - 2)) "\\]" else null
    }
    private fun isQuote(line: String) = line.getOrNull(firstContent(line)) == '>'

    fun heading(line: String): Pair<Int, String>? {
      val lead = firstContent(line)
      if (lead > 3 || line.getOrNull(lead) != '#') return null
      val m = Patterns.heading.find(line) ?: return null
      return m.groupValues[1].length to m.groupValues[2]
    }

    fun isRule(line: String): Boolean {
      val lead = firstContent(line)
      if (lead > 3) return false
      return when (line.getOrNull(lead)) {
        '*', '-', '_' -> Patterns.rule.matches(line)
        else -> false
      }
    }

    fun listMarker(line: String): ListMarker? {
      val indent = firstContent(line)
      val first = line.getOrNull(indent) ?: return null
      val ordered = first in '0'..'9'
      var number = 1
      var end = indent + 1
      if (ordered) {
        number = first - '0'
        while (end < line.length && end - indent < 9 && line[end] in '0'..'9') {
          number = number * 10 + (line[end] - '0')
          end++
        }
        val mark = line.getOrNull(end)
        if (mark != '.' && mark != ')') return null
        end++
      } else if (first != '-' && first != '*' && first != '+') return null
      var spaces = 0
      while (spaces < 4 && end + spaces < line.length && line[end + spaces] == ' ') spaces++
      // Match the former regex's `$`: it also allows a final line separator after an empty item.
      if (spaces == 0 && end != line.length && (end != line.lastIndex || line[end] !in "\r\u0085\u2028\u2029")) return null
      return ListMarker(indent, ordered, number, end + maxOf(spaces, 1))
    }

    fun isTableDelimiter(line: String): Boolean = when (line.getOrNull(firstContent(line, tabs = true))) {
      '|', ':', '-' -> Patterns.tableDelimiter.matches(line)
      else -> false
    }

    fun cells(line: String): List<String> {
      var s = line.trim(' ', '\t')
      if (s.startsWith("|")) s = s.drop(1)
      if (s.endsWith("|") && !s.endsWith("\\|")) s = s.dropLast(1)
      // Split on unescaped pipes outside inline code
      val out = ArrayList<String>()
      val cell = StringBuilder()
      var inCode = false
      var prev = ' '
      for (c in s) {
        if (c == '`') inCode = !inCode
        if (c == '|' && !inCode && prev != '\\') { out += cell.toString(); cell.clear() } else cell.append(c)
        prev = c
      }
      out += cell.toString()
      return out.map { it.trim(' ', '\t').replace("\\|", "|") }
    }
    /** Whether a line can interrupt a paragraph */
    fun startsBlock(line: String): Boolean = when (line.getOrNull(firstContent(line, tabs = true))) {
      '`', '~' -> MarkdownFence.open(line) != null
      '#' -> heading(line) != null
      '>' -> isQuote(line)
      '$', '\\' -> mathCloser(line) != null
      '_' -> isRule(line)
      '*', '-' -> isRule(line) || startsList(line)
      '+', in '0'..'9' -> startsList(line)
      else -> false
    }

    private fun startsList(line: String): Boolean {
      val m = listMarker(line) ?: return false
      // An ordered list interrupts a paragraph only from 1; an empty item never does.
      return (!m.ordered || m.number == 1) && !isBlank(line, m.content)
    }

    fun isTableRow(line: String) = !isBlank(line) && !startsBlock(line)
  }

  private fun partialLine(index: Int) = (hardStart && index == 0) || (hardEnd && index == lines.lastIndex)

  private fun tableAt(index: Int): Boolean {
    val delimiter = lines.getOrNull(index + 1) ?: return false
    return when (delimiter.getOrNull(firstContent(delimiter, tabs = true))) {
      '|', ':', '-' -> lines[index].contains('|') && !partialLine(index + 1) && Patterns.tableDelimiter.matches(delimiter)
      else -> false
    }
  }

  fun blocks(): List<MdBlock> {
    val out = ArrayList<MdBlock>()
    while (i < lines.size) {
      val line = lines[i]
      val partial = partialLine(i)
      if (!partial && isBlank(line)) { i++; continue }
      // Every branch below adds exactly one block; one that adds none takes its start back.
      starts += i
      if (!partial) {
        val f = MarkdownFence.open(line)
        if (f != null) { out += fencedCode(f); continue }
        val close = mathCloser(line)
        if (close != null) { out += math(close); continue }
        val h = heading(line)
        if (h != null) { out += MdBlock.Heading(h.first, Inline.parse(h.second)); i++; continue }
        if (isRule(line)) { out += MdBlock.Rule; i++; continue }
        if (isQuote(line)) { out += quote(); continue }
        val marker = listMarker(line)
        if (marker != null) { out += list(marker); continue }
        if (tableAt(i)) { out += table(); continue }
      }
      val block = paragraph()
      // A paragraph of nothing but `<br>` tags adds no block: a model stuck repeating the tag until its output limit
      // filled one reply with thousands of them, and each stood as a paragraph of its own.
      if (!partial && block.inlines.all(Inline::isBlank)) { starts.removeAt(starts.size - 1); continue }
      out += block
    }
    return out
  }

  private fun fencedCode(f: MarkdownFence): MdBlock {
    i++
    val first = i
    while (i < lines.size && !f.closes(lines[i])) i++
    val code = f.code(lines.subList(first, i))
    if (i < lines.size) i++
    return code
  }

  private fun math(close: String): MdBlock {
    val start = i
    var first = lines[i].trim(' ', '\t').drop(2)
    if (first.endsWith(close)) {
      first = first.dropLast(2)
      i++
      return MdBlock.Math(first.trim(' ', '\t'))
    }
    val body = if (first.isEmpty()) ArrayList() else arrayListOf(first)
    i++
    while (i < lines.size) {
      val t = lines[i].trim(' ', '\t')
      if (close == "\\]" && (t.isEmpty() || t.startsWith("\\[") || MarkdownFence.open(lines[i]) != null)) break
      if (t.endsWith(close)) {
        val rest = t.dropLast(2)
        if (rest.isNotEmpty()) body += rest
        i++
        return MdBlock.Math(body.joinToString("\n").trim())
      }
      body += lines[i]; i++
    }
    if (close == "\\]") { i = start; return paragraph() }
    return MdBlock.Math(body.joinToString("\n").trim())
  }

  private fun quote(): MdBlock {
    val inner = ArrayList<String>()
    while (i < lines.size) {
      val line = lines[i]
      val stripped = line.trimStart(' ')
      if (stripped.startsWith(">")) {
        var rest = stripped.drop(1)
        if (rest.startsWith(" ")) rest = rest.drop(1)
        inner += rest; i++
      } else if (!isBlank(line) && inner.isNotEmpty() && !isBlank(inner.last()) && !startsBlock(line)) {
        // Lazy continuation of the quoted paragraph
        inner += line; i++
      } else break
    }
    val first = inner.indexOfFirst { !isBlank(it) }
    val match = if (first >= 0) Patterns.alertMarker.matchEntire(inner[first]) else null
    val alert = match?.let { MdAlert.of(it.groupValues[1]) }
    if (alert != null) {
      val rest = match.groupValues[2]
      if (isBlank(rest)) inner.removeAt(first) else inner[first] = rest
    }
    return MdBlock.Quote(BlockParser(inner).blocks(), alert)
  }

  private fun list(first: ListMarker): MdBlock {
    val items = ArrayList<List<MdBlock>>()
    var m = first
    while (i < lines.size) {
      if (m.ordered != first.ordered || m.indent >= first.content || m.indent > first.indent + 3) break
      // The item's first line, dedented to its content column
      val body = arrayListOf(lines[i].drop(minOf(m.content, lines[i].length)))
      i++
      var blankRun = false
      while (i < lines.size) {
        val line = lines[i]
        if (isBlank(line)) { body += ""; blankRun = true; i++; continue }
        val width = indentWidth(line)
        if (width >= m.content) {
          body += line.drop(minOf(m.content, line.length)); blankRun = false; i++; continue
        }
        // A sibling or an outer block ends the item; a lazy line continues its paragraph
        if (blankRun || listMarker(line) != null || startsBlock(line)) break
        body += line.trim(' ', '\t'); i++
      }
      while (body.isNotEmpty() && isBlank(body.last())) body.removeAt(body.size - 1)
      items += BlockParser(body).blocks()
      // A blank line between items keeps the list going; anything else stops it
      var j = i
      while (j < lines.size && isBlank(lines[j])) j++
      val next = if (j < lines.size) listMarker(lines[j]) else null
      if (next == null || next.ordered != first.ordered || next.indent >= first.content) break
      i = j
      m = next
    }
    return MdBlock.ListBlock(first.ordered, first.number, items)
  }

  private fun table(): MdBlock {
    val header = cells(lines[i]).map(Inline::parse)
    val align = cells(lines[i + 1]).map { spec ->
      when {
        spec.startsWith(":") && spec.endsWith(":") -> MdAlign.Center
        spec.startsWith(":") -> MdAlign.Left
        spec.endsWith(":") -> MdAlign.Right
        else -> MdAlign.None
      }
    }
    i += 2
    val rows = ArrayList<List<List<MdInline>>>()
    while (i < lines.size && !partialLine(i) && isTableRow(lines[i])) {
      val row = cells(lines[i]).map(Inline::parse).toMutableList()
      // Rows take the header's width
      while (row.size < header.size) row += emptyList<MdInline>()
      rows += row.take(header.size)
      i++
    }
    return MdBlock.Table(align, header, rows)
  }

  private fun paragraph(): MdBlock.Paragraph {
    val continued = i == 0 && hardStart
    val line = lines[i]
    val first = if (partialLine(i++)) line else line.trimStart(' ')
    var joined: StringBuilder? = null
    while (i < lines.size) {
      val next = lines[i]
      if (!partialLine(i) && (isBlank(next) || startsBlock(next) || tableAt(i))) break
      val builder = joined ?: StringBuilder(first).also { joined = it }
      builder.append('\n').append(next, firstContent(next), next.length)
      i++
    }
    return MdBlock.Paragraph(Inline.parse(joined?.toString() ?: first), continued)
  }
}

internal object Inline {
  fun parse(text: String): List<MdInline> = when {
    text.isEmpty() -> emptyList()
    hasSyntax(text) -> merge(InlineParser(text).parse(null))
    else -> listOf(MdInline.Text(text))
  }

  private fun hasSyntax(text: String): Boolean {
    for (i in text.indices) when (text[i]) {
      '\\', '\n', '`', '[', '<', '*', '_', '~' -> return true
      'h', 'w', 'a' -> if (InlineParser.startsBareUrl(text, i)) return true
    }
    return false
  }

  /** Adjacent text runs joined into one */
  fun merge(items: List<MdInline>): List<MdInline> {
    val out = ArrayList<MdInline>()
    for (item in items) {
      val prev = out.lastOrNull()
      if (item is MdInline.Text && prev is MdInline.Text) out[out.size - 1] = MdInline.Text(prev.text + item.text)
      else if (item is MdInline.Text && item.text.isEmpty()) continue
      else out += item
    }
    return out
  }

  /** A break or whitespace: shows nothing on its own */
  fun isBlank(inline: MdInline) = inline == MdInline.LineBreak || (inline is MdInline.Text && inline.text.all(Char::isWhitespace))
}

/** Locate complete inline atoms around provisional page cuts without parsing the unread paragraph into an AST. */
internal class InlinePageCuts(private val text: String, private val end: Int) {
  private val parser = InlineParser(text)
  private var scanned = 0
  private var limit = 0
  private var lastLinkSeparator = -1

  fun safeEnd(from: Int, cut: Int): Int {
    var i = maxOf(from, scanned)
    while (i < cut) {
      val atom = when (text[i]) {
        'h', 'w', 'a' -> InlineParser.startsBareUrl(text, i)
        '!' -> text.getOrNull(i + 1) == '['
        '\\', '`', '[', '<' -> true
        else -> false
      }
      if (!atom) { i++; continue }
      if (i >= limit) {
        limit = paragraphEnd(i)
        lastLinkSeparator = limit - 2
        while (lastLinkSeparator > i && !text.startsWith("](", lastLinkSeparator)) lastLinkSeparator--
      }
      val until = parser.atomEnd(i, limit, canLink = i < lastLinkSeparator)
      if (until > cut) {
        scanned = until
        return until
      }
      i = maxOf(i + 1, until)
    }
    scanned = cut
    return cut
  }

  private fun paragraphEnd(from: Int): Int {
    var line = from
    while (line < end) {
      val lf = text.indexOf('\n', line)
      if (lf < 0 || lf + 1 >= end) break
      var lead = lf + 1
      while (lead < end && (text[lead] == ' ' || text[lead] == '\t')) lead++
      if (lead == end || text[lead] == '\n' || text.startsWith("\r\n", lead)) return lf
      line = lf + 1
    }
    return end
  }
}

private class InlineParser(private val chars: String) {
  var i = 0

  companion object {
    const val PUNCTUATION = "!\"#$%&'()*+,-./:;<=>?@[\\]^_`{|}~"
    private const val URL_TRAIL = ".,:;!?)\"'*_~"
    private const val CJK_STOP = "，。；：！？、）》」』"

    fun startsBareUrl(text: String, i: Int): Boolean =
      text.startsWith("http://", i) || text.startsWith("https://", i) || text.startsWith("www.", i) || text.startsWith(SessionLinks.PREFIX, i)
  }

  private fun Char.letterOrNumber() = isLetterOrDigit() || Character.getType(this).let { it == Character.LETTER_NUMBER.toInt() || it == Character.OTHER_NUMBER.toInt() }

  /** Parses until the closing delimiter `close` (consumed by the caller) or the end */
  fun parse(close: String?): List<MdInline> {
    val out = ArrayList<MdInline>()
    val text = StringBuilder()
    fun flush() { if (text.isNotEmpty()) { out += MdInline.Text(text.toString()); text.clear() } }
    while (i < chars.length) {
      if (close != null && chars.startsWith(close, i)) { flush(); return out }
      val c = chars[i]
      // Escapes
      if (c == '\\' && i + 1 < chars.length) {
        val n = chars[i + 1]
        if (n == '\n') { flush(); out += MdInline.LineBreak; i += 2; continue }
        if (PUNCTUATION.indexOf(n) >= 0) { text.append(n); i += 2; continue }
      }
      // Hard break: two trailing spaces; a soft break renders as a space
      if (c == '\n') {
        if (text.endsWith("  ")) { text.setLength(text.length - 2); flush(); out += MdInline.LineBreak }
        // A newline right after a break starts the next line without a leading space
        else if (text.isEmpty() && out.lastOrNull() == MdInline.LineBreak) Unit
        else { val kept = text.trimEnd(' '); text.setLength(kept.length); text.append(' ') }
        i++
        while (i < chars.length && chars[i] == ' ') i++
        continue
      }
      if (c == '`') {
        val width = runLength(i, '`')
        val close = closingBackticks(i + width, width, chars.length)
        if (close >= 0) {
          flush(); out += MdInline.Code(codeSpan(i + width, close)); i = close + width
        } else {
          text.append(chars, i, i + width); i += width
        }
        continue
      }
      if (c == '!' && i + 1 < chars.length && chars[i + 1] == '[') { val image = imageAt(); if (image != null) { flush(); out += image; continue } }
      if (c == '[') { val link = linkAt(); if (link != null) { flush(); out += link; continue } }
      if (c == '<') {
        val width = htmlBreak()
        if (width != null) { flush(); out += MdInline.LineBreak; i += width; continue }
        val image = htmlImage()
        if (image != null) { flush(); out += image; continue }
        val auto = autolink()
        if (auto != null) { flush(); out += auto; continue }
      }
      if (c == 'h' || c == 'w' || c == 'a') { val bare = bareURL(); if (bare != null) { flush(); out += bare; continue } }
      if (c == '*' || c == '_' || c == '~') {
        val styled = delimited()
        if (styled != null) { flush(); out += styled; continue }
        // A run that opens nothing stays literal
        val run = runLength(i, c)
        repeat(run) { text.append(c) }
        i += run
        continue
      }
      text.append(c); i++
    }
    flush()
    return out
  }

  fun atomEnd(start: Int, limit: Int, canLink: Boolean): Int = when (chars[start]) {
    '\\' -> if (start + 1 < limit && (chars[start + 1] == '\n' || chars[start + 1] in PUNCTUATION)) start + 2 else -1
    '`' -> {
      val width = runLength(start, '`', limit)
      val close = closingBackticks(start + width, width, limit)
      if (close < 0) start + width else close + width
    }
    '[' -> if (canLink) withLinkBounds(start, limit) { _, end -> end } ?: -1 else -1
    '!' -> if (canLink) withLinkBounds(start + 1, limit) { _, end -> end } ?: -1 else -1
    '<' -> (htmlImageEnd(start).takeIf { it in 0..limit }) ?: autolinkEnd(start).takeIf { it <= limit } ?: -1
    else -> bareUrlEnd(start, limit)
  }

  private fun runLength(index: Int, c: Char, limit: Int = chars.length): Int {
    var n = 0
    while (index + n < limit && chars[index + n] == c) n++
    return n
  }

  private fun closingBackticks(from: Int, width: Int, limit: Int): Int {
    var j = from
    while (j < limit) {
      if (chars[j] != '`') { j++; continue }
      val run = runLength(j, '`', limit)
      if (run == width) return j
      j += run
    }
    return -1
  }

  private fun codeSpan(start: Int, end: Int): String {
    val body = chars.substring(start, end).replace('\n', ' ')
    return if (body.length >= 2 && body.first() == ' ' && body.last() == ' ' && body.any { it != ' ' }) {
      body.substring(1, body.length - 1)
    } else body
  }

  /** `**strong**`, `*em*`, `_em_`, `__strong__`, `~~strike~~`, `***both***` */
  private fun delimited(): MdInline? {
    val c = chars[i]
    val run = runLength(i, c)
    // The opener must be followed by non-space
    if (i + run >= chars.length || chars[i + run].isWhitespace()) return null
    // Intraword underscores stay literal
    if (c == '_' && i > 0 && chars[i - 1].letterOrNumber()) return null
    if (c == '~' && run != 2) return null
    val width = if (c == '~') 2 else minOf(run, 3)
    val delimiter = c.toString().repeat(width)
    // Find a closer that is preceded by non-space
    var j = i + width
    while (j < chars.length) {
      if (chars[j] == '`') {
        // Skip code spans
        val r = runLength(j, '`')
        var k = j + r
        var closed = false
        while (k < chars.length) { if (chars[k] == '`' && runLength(k, '`') == r) { closed = true; break }; k++ }
        j = if (closed) k + r else j + r
        continue
      }
      if (chars[j] == '\\') { j += 2; continue }
      if (chars[j] == c && chars.startsWith(delimiter, j) && !chars[j - 1].isWhitespace()) {
        val after = j + width
        val next = runLength(j, c)
        // For a single delimiter, a longer run is a different (strong) closer unless it is the outer one
        if (width == 1 && next == 2) { j += 2; continue }
        if (c == '_' && after < chars.length && chars[after].letterOrNumber()) { j++; continue }
        val inner = chars.substring(i + width, j)
        i = after
        val content = Inline.parse(inner)
        return when {
          c == '~' -> MdInline.Strike(content)
          width == 3 -> MdInline.Strong(listOf(MdInline.Emphasis(content)))
          width == 2 -> MdInline.Strong(content)
          else -> MdInline.Emphasis(content)
        }
      }
      j++
    }
    return null
  }

  private inline fun <T> withLinkBounds(start: Int, limit: Int, found: (Int, Int) -> T): T? {
    var depth = 0
    var j = start
    while (j < limit) {
      if (chars[j] == '\\') { j += 2; continue }
      if (chars[j] == '[') depth++
      if (chars[j] == ']') { depth--; if (depth == 0) break }
      j++
    }
    if (j + 1 >= limit || chars[j + 1] != '(') return null
    var k = j + 2
    var parens = 1
    while (k < limit) {
      if (chars[k] == '(') parens++
      if (chars[k] == ')') { parens--; if (parens == 0) return found(j, k + 1) }
      k++
    }
    return null
  }

  private fun linkAt(): MdInline.Link? = withLinkBounds(i, chars.length) { labelEnd, end ->
    // [label](url "title")
    val label = chars.substring(i + 1, labelEnd)
    var target = chars.substring(labelEnd + 2, end - 1).trim(' ', '\t')
    // `<a path with spaces>` keeps its spaces; otherwise a space starts the title
    val close = target.indexOf('>')
    if (target.startsWith("<") && close >= 0) target = target.substring(1, close)
    else if (target.indexOf(' ') >= 0) target = target.substring(0, target.indexOf(' '))
    i = end
    MdInline.Link(target, Inline.parse(label))
  }

  /** `![alt](src "title")`: a link's syntax after the bang; the bang stays text when no link follows */
  private fun imageAt(): MdInline? {
    val start = i
    i++
    val link = linkAt() ?: run { i = start; return null }
    return MdInline.Image(link.url, Markdown.plain(link.children))
  }

  /**
   * The length of a `<br>`, `<br/>` or `<br />` tag at `i`, any case. The webview renders raw HTML in prose, and a
   * line break is the tag agents write there; other tags stay literal text
   */
  private fun htmlBreak(): Int? {
    if (i + 3 >= chars.length || chars[i + 1].lowercaseChar() != 'b' || chars[i + 2].lowercaseChar() != 'r') return null
    var j = i + 3
    while (j < chars.length && chars[j] == ' ') j++
    if (j < chars.length && chars[j] == '/') j++
    if (j >= chars.length || chars[j] != '>') return null
    return j + 1 - i
  }

  /** An inline HTML `<img src="…" alt="…">` tag (any case, optional self-closing `/>`). */
  private fun htmlImage(): MdInline? {
    val parsed = parseHtmlImage(i, chars.length) ?: return null
    i = parsed.end
    return MdInline.Image(parsed.src, parsed.alt)
  }

  private fun htmlImageEnd(start: Int): Int = parseHtmlImage(start, chars.length)?.end ?: -1

  private class ParsedHtmlImage(val src: String, val alt: String, val end: Int)

  private fun parseHtmlImage(start: Int, limit: Int): ParsedHtmlImage? {
    if (start + 5 >= limit ||
      chars[start + 1].lowercaseChar() != 'i' ||
      chars[start + 2].lowercaseChar() != 'm' ||
      chars[start + 3].lowercaseChar() != 'g' ||
      !chars[start + 4].isWhitespace()
    ) return null
    var j = start + 4
    var src: String? = null
    var alt = ""
    while (j < limit) {
      while (j < limit && chars[j].isWhitespace()) j++
      if (j >= limit) return null
      if (chars[j] == '>') break
      if (chars[j] == '/' && j + 1 < limit && chars[j + 1] == '>') { j++; break }
      if (chars[j] == '<') return null
      val nameStart = j
      while (j < limit && !chars[j].isWhitespace() && chars[j] != '=' && chars[j] != '>' && chars[j] != '/' && chars[j] != '<') j++
      if (j == nameStart) return null
      val name = chars.substring(nameStart, j).lowercase()
      while (j < limit && chars[j].isWhitespace()) j++
      var value = ""
      if (j < limit && chars[j] == '=') {
        j++
        while (j < limit && chars[j].isWhitespace()) j++
        if (j >= limit) return null
        if (chars[j] == '"' || chars[j] == '\'') {
          val quote = chars[j++]
          val valueStart = j
          while (j < limit && chars[j] != quote) j++
          if (j >= limit) return null
          value = chars.substring(valueStart, j)
          j++
        } else {
          val valueStart = j
          while (j < limit && !chars[j].isWhitespace() && chars[j] != '>' && chars[j] != '<') {
            if (chars[j] == '/' && j + 1 < limit && chars[j + 1] == '>') break
            j++
          }
          value = chars.substring(valueStart, j)
        }
      }
      if (name == "src") src = decodeHtmlEntities(value).trim()
      else if (name == "alt") alt = decodeHtmlEntities(value)
    }
    if (j >= limit || chars[j] != '>' || src.isNullOrEmpty()) return null
    return ParsedHtmlImage(src, alt, j + 1)
  }

  private fun decodeHtmlEntities(s: String): String {
    if ('&' !in s) return s
    return s
      .replace("&quot;", "\"")
      .replace("&#39;", "'")
      .replace("&apos;", "'")
      .replace("&lt;", "<")
      .replace("&gt;", ">")
      .replace("&amp;", "&")
  }

  private fun autolinkEnd(start: Int) = Patterns.autolink.matchAt(chars, start)?.range?.last?.plus(1) ?: -1

  private fun autolink(): MdInline? {
    val end = autolinkEnd(i)
    if (end < 0) return null
    val body = chars.substring(i + 1, end - 1)
    i = end
    return MdInline.Link(body, listOf(MdInline.Text(body)))
  }

  private fun bareUrlEnd(start: Int, limit: Int): Int {
    if (!startsBareUrl(chars, start) || (start > 0 && chars[start - 1].letterOrNumber())) return -1
    val match = Patterns.bareURL.matchAt(chars, start) ?: return -1
    var end = minOf(limit, match.range.last + 1)
    var imbalance: Int? = null
    while (end > start && chars[end - 1] in URL_TRAIL) {
      if (chars[end - 1] == ')') {
        // Keep a closing paren that balances one inside the URL.
        var balance = imbalance ?: 0
        if (imbalance == null) for (pos in start until end) {
          if (chars[pos] == '(') balance++
          if (chars[pos] == ')') balance--
        }
        if (balance >= 0) break
        imbalance = balance + 1
      }
      end--
    }
    for (pos in start until end) if (chars[pos] in CJK_STOP) return pos
    return if (end > start) end else -1
  }

  /** GFM bare `https://…` / `www.…` links, trailing punctuation excluded. */
  private fun bareURL(): MdInline? {
    val end = bareUrlEnd(i, chars.length)
    if (end < 0) return null
    val url = chars.substring(i, end)
    i = end
    return MdInline.Link(if (url.startsWith("www.")) "http://$url" else url, listOf(MdInline.Text(url)))
  }
}
