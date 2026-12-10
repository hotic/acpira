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
  private var chunks = ArrayList<MdBlock>()

  fun reveal(text: String, length: Int): List<MdBlock>? {
    if (length < PLAIN_CHUNK || rejected) return null
    if (!scan(text, length) || line == Line.Marker) return null

    while (start + PLAIN_CHUNK < length) {
      var end = graphemeEnd(text, start + PLAIN_CHUNK, start, length)
      // Keep soft whitespace inside a text box when possible rather than at the edge of one.
      val limit = minOf(length, end + 32)
      while (end < limit && (collapsible(text[end - 1]) || collapsible(text[end]))) {
        end = graphemeEnd(text, end + 1, start, length)
      }
      if (end >= length) break
      chunks += plainParagraph(text.substring(start, end), continued = start != 0)
      start = end
    }
    return PlainSnapshot(chunks, chunks.size, plainParagraph(text.substring(start, length), continued = start != 0))
  }

  private fun scan(text: String, length: Int): Boolean {
    // The longest token is four code units. Recheck only the part that can straddle the last reveal.
    for (i in maxOf(0, checked - 3) until length) {
      val syntax = when (text[i]) {
        '*', '`', '~', '#', '<', '>', '|', '$', '\\', '&', '@', '\r', '\u0000' -> true
        ']' -> i + 1 < length && (text[i + 1] == '(' || text[i + 1] == ':' || text[i + 1] == '[')
        '[' -> i + 1 < length && text[i + 1] == '^'
        ':' -> i + 3 <= length && text.startsWith("://", i)
        'w', 'W' -> i + 4 <= length && text.startsWith("www.", i, ignoreCase = true)
        '-' -> i + 3 <= length && text.startsWith("---", i)
        '=' -> i + 3 <= length && text.startsWith("===", i)
        else -> false
      }
      if (syntax) return reject()
    }
    while (checked < length) {
      val ch = text[checked]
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

/** Plan the pages without parsing the unread part of the reply (oversizedStatic.ts). */
internal fun sliceOversizedMarkdown(text: String): List<MdBlock> {
  val slices = ArrayList<MdBlock>()
  var end = text.length
  while (end > 0) {
    val start = carveTailSlice(text, end)
    slices += MdBlock.Slice(text, start, end)
    end = start
  }
  slices.reverse()
  return slices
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

  // An unbroken line still has bounded layout. Don't cut within a surrogate pair or emoji sequence.
  val low = if (floor > 0 && text[floor].isLowSurrogate()) floor - 1 else floor
  val cut = graphemeEnd(text, goal, low, end)
  if (cut < end) return cut
  val first = graphemeEnd(text, low + 1, low, end)
  return if (first < end) first else low
}

private fun mathDelimiter(text: String, from: Int, end: Int): Boolean {
  var last = end - 1
  while (last >= from && (text[last] == ' ' || text[last] == '\t' || text[last] == '\n' || text[last] == '\r')) last--
  if (last <= from) return false
  val opens = text[from] == '$' && text[from + 1] == '$'
  val closes = text[last] == '$' && text[last - 1] == '$'
  // A single `$$` is an opener or closer; two non-overlapping pairs fit one formula on a line.
  return opens != closes || (opens && last - from < 3)
}

private fun followsBlankLine(text: String, start: Int, floor: Int): Boolean {
  var i = start - 2
  if (i >= floor && text[i] == '\r') i--
  while (i >= floor && (text[i] == ' ' || text[i] == '\t')) i--
  return i >= floor && text[i] == '\n'
}
