package cc.hotic.acpira.logic

// A port of apps/ios AcpiraMarkdown/Remend.swift, itself a port of remend 1.3.1: the incomplete-markdown repair
// streamdown 2.6 runs over a streaming reply before parsing (`mode="streaming"`, its default options: links in protocol
// mode, block KaTeX on, inline KaTeX off). An unclosed `**`, `` ` ``, `~~`, `$$` or link at the tail is closed so the
// partial text renders styled instead of showing its markers. Kotlin strings index UTF-16 units, as JavaScript does,
// so every rule matches the original character for character.

object Remend {
  /** The href remend gives a link whose URL has not arrived yet */
  const val INCOMPLETE_LINK = "streamdown:incomplete-link"

  /** The tail-repaired markdown a streaming block renders */
  fun repair(text: String): String = repair(text, triggers(text))

  private fun repair(text: String, mask: Int): String {
    // A single trailing space is dropped; two are a hard break.
    var n = if (text.endsWith(' ') && (text.length < 2 || text[text.length - 2] != ' ')) text.dropLast(1) else text
    if (mask == 0) return n
    val run = RemendRun()
    if (mask and TILDE != 0) n = run.singleTilde(n)
    if (mask and GT != 0) n = run.comparisonOperators(n)
    if (mask and LT != 0) n = run.htmlTags(n)
    if (mask and SETEXT != 0) n = run.setextHeadings(n)
    if (mask and BRACKET != 0) n = run.links(n)
    if (n.endsWith("]($INCOMPLETE_LINK)")) return n
    if (mask and STAR != 0) {
      n = run.boldItalic(n)
      n = run.bold(n)
    }
    if (mask and UNDERSCORE != 0) n = run.italicDoubleUnderscore(n)
    if (mask and STAR != 0) n = run.italicSingleAsterisk(n)
    if (mask and UNDERSCORE != 0) n = run.italicSingleUnderscore(n)
    if (mask and TICK != 0) n = run.inlineCode(n)
    if (mask and TILDE != 0) n = run.strikethrough(n)
    if (mask and DOLLAR != 0) n = run.katex(n)
    return n
  }

  /** At a proven block break, only settle a prefix whose repair state cannot carry into the tail. */
  internal fun neutralPrefix(prefix: String): Boolean {
    val mask = triggers(prefix)
    if (mask == 0 && !prefix.contains("\\(")) return true
    val run = RemendRun()
    if (mask and TICK != 0 && (prefix.occurrences("```") % 2 != 0 || run.inCode(prefix, prefix.length) ||
        RemendRun.singleBackticks(prefix) % 2 != 0)) return false
    // The single-emphasis repairs inspect the first opener as well as parity. A closed earlier span can still
    // affect an ambiguous delimiter at the end, so don't detach a prefix containing such an opener.
    if (mask and STAR != 0 && (RemendRun.tripleStars(prefix) % 2 != 0 || RemendRun.doubleStars(prefix) % 2 != 0 ||
        RemendRun.singleStars(prefix) % 2 != 0 || RemendRun.singleStarOpener(prefix) >= 0)) return false
    if (mask and UNDERSCORE != 0 && (RemendRun.doubleUnderscores(prefix) % 2 != 0 ||
        RemendRun.singleUnderscores(prefix) % 2 != 0 || RemendRun.singleUnderscoreOpener(prefix) >= 0)) return false
    if (mask and TILDE != 0 && prefix.occurrences("~~") % 2 != 0) return false
    if (mask and DOLLAR != 0 && prefix.occurrences("$$") % 2 != 0) return false
    if (RemendRun.hasMath(prefix) && RemendRun.inMath(prefix, prefix.length)) return false
    return repair(prefix, mask) == prefix
  }

  private fun triggers(text: String): Int {
    var mask = 0
    for (c in text) mask = mask or when (c) {
      '~' -> TILDE
      '>' -> GT
      '<' -> LT
      '-', '=' -> SETEXT
      '[' -> BRACKET
      '*' -> STAR
      '_' -> UNDERSCORE
      '`' -> TICK
      '$' -> DOLLAR
      else -> 0
    }
    return mask
  }

  private const val TILDE = 1
  private const val GT = 1 shl 1
  private const val LT = 1 shl 2
  private const val SETEXT = 1 shl 3
  private const val BRACKET = 1 shl 4
  private const val STAR = 1 shl 5
  private const val UNDERSCORE = 1 shl 6
  private const val TICK = 1 shl 7
  private const val DOLLAR = 1 shl 8
}

/** JavaScript's `\s` (Unicode white space); Java's `\s` is ASCII only */
private const val WS = "\\t\\n\\u000B\\f\\r \\u00A0\\u1680\\u2000-\\u200A\\u2028\\u2029\\u202F\\u205F\\u3000\\uFEFF"

private object RP {
  val comparison = Regex("""^([$WS]*(?:[-*+]|\d+[.)]) +)>(=?[$WS]*[$]?\d)""", RegexOption.MULTILINE)
  val bareListItem = Regex("""\A[$WS]*[-*+][$WS]+\z""")
  val oneLineFence = Regex("\\A```[^`\\n]*```?\\z")
  val htmlTail = Regex("""<[a-zA-Z/][^>]*\z""")
  val tilde = Regex("""([\p{L}\p{N}_])~(?!~)(?=[\p{L}\p{N}_])""")
}

/** JavaScript `substring`: clamped, swapped when reversed */
private fun String.jsSub(a: Int, b: Int = length): String {
  var lo = a.coerceIn(0, length)
  var hi = b.coerceIn(0, length)
  if (lo > hi) { val t = lo; lo = hi; hi = t }
  return substring(lo, hi)
}

private fun String.js(i: Int): Char? = if (i in indices) this[i] else null

/** JavaScript's whitespace for `trim` / `trimEnd` */
private fun jsSpace(c: Char) = when (c.code) {
  in 0x09..0x0D, 0x20, 0xA0, 0x1680, in 0x2000..0x200A, 0x2028, 0x2029, 0x202F, 0x205F, 0x3000, 0xFEFF -> true
  else -> false
}

private fun String.jsTrimEnd() = trimEnd(::jsSpace)

private fun String.onlyMarkersFrom(start: Int): Boolean {
  for (i in start until length) when (val c = this[i]) {
    '_', '~', '*', '`' -> Unit
    else -> if (!jsSpace(c)) return false
  }
  return true
}

/** Non-overlapping occurrences, as `match(/x/g).length` */
private fun String.occurrences(needle: String): Int {
  var n = 0
  var i = 0
  while (true) {
    val j = indexOf(needle, i)
    if (j == -1) return n
    n++; i = j + needle.length
  }
}

/** `k`: a space, tab or newline */
private fun blank(c: Char?) = c == ' ' || c == '\t' || c == '\n'

/** `f`: a word character (`[\p{L}\p{N}_]` over one UTF-16 unit; a lone surrogate is not one) */
private fun word(c: Char?): Boolean {
  if (c == null) return false
  if (c in '0'..'9' || c in 'A'..'Z' || c in 'a'..'z' || c == '_') return true
  return when (Character.getType(c).toByte()) {
    Character.UPPERCASE_LETTER, Character.LOWERCASE_LETTER, Character.TITLECASE_LETTER, Character.MODIFIER_LETTER,
    Character.OTHER_LETTER, Character.DECIMAL_DIGIT_NUMBER, Character.LETTER_NUMBER, Character.OTHER_NUMBER -> true
    else -> false
  }
}

/** Toggles a fence at a triple backtick starting at `i` */
private fun fenceAt(n: String, i: Int) = n[i] == '`' && i + 2 < n.length && n[i + 1] == '`' && n[i + 2] == '`'

/** Visit emphasis markers, jumping over the prose and the complete or open backtick fences between them. */
private inline fun outsideFences(n: String, marker: Char, visit: (Int) -> Int) {
  var at = n.indexOf(marker)
  if (at < 0) return
  var fence = n.indexOf("```")
  while (at >= 0) {
    if (fence >= 0 && fence < at) {
      val end = n.indexOf("```", fence + 3)
      if (end < 0) return
      fence = n.indexOf("```", end + 3)
      if (at < end + 3) at = n.indexOf(marker, end + 3)
    } else {
      at = n.indexOf(marker, at + visit(at))
    }
  }
}

private class RemendRun {
  /** `c`'s lookup for the last text it saw */
  private var cachedText: String? = null
  private var cachedLookup: BooleanArray? = null

  /** `kn`: for each offset, whether it sits inside inline code or a fence */
  private fun codeLookup(n: String): BooleanArray? {
    var tick = n.indexOf('`')
    if (tick < 0) return null
    val lookup = BooleanArray(n.length + 1)
    var inline = false
    var fence = false
    var open = -1
    while (tick >= 0) {
      var width = 1
      if (n.js(tick - 1) != '\\') {
        if (fenceAt(n, tick)) {
          fence = !fence
          width = 3
        } else if (!fence) inline = !inline
        // The state changes immediately after the marker's first character.
        if (inline || fence) {
          if (open < 0) open = tick + 1
        } else if (open >= 0) {
          java.util.Arrays.fill(lookup, open, tick + 1, true)
          open = -1
        }
      }
      tick = n.indexOf('`', tick + width)
    }
    if (open >= 0) java.util.Arrays.fill(lookup, open, lookup.size, true)
    return lookup
  }

  /** `c`: is offset `r` inside code */
  fun inCode(n: String, r: Int): Boolean {
    if (cachedText != n) {
      cachedText = n
      cachedLookup = codeLookup(n)
    }
    return cachedLookup?.get(minOf(r, n.length)) ?: false
  }

  companion object {
    /** `In`: part of a triple backtick */
    fun partOfFence(n: String, r: Int) = fenceAt(n, r) || (r > 0 && fenceAt(n, r - 1)) || (r > 1 && fenceAt(n, r - 2))

    /** `E`: unescaped single backticks */
    fun singleBackticks(n: String): Int {
      var r = 0
      var e = n.indexOf('`')
      while (e >= 0) {
        if (n.js(e - 1) != '\\' && !partOfFence(n, e)) r++
        e = n.indexOf('`', e + 1)
      }
      return r
    }

    /** `d`: is offset `r` strictly inside a complete inline code span */
    fun insideInlineCode(n: String, r: Int): Boolean {
      if (n.indexOf('`', r + 1) < 0) return false
      var open = false
      var fence = false
      var start = -1
      var s = 0
      while (s < n.length) {
        if (n[s] == '\\' && s + 1 < n.length && n[s + 1] == '`') { s += 2; continue }
        if (fenceAt(n, s)) { fence = !fence; s += 3; continue }
        if (!fence && n[s] == '`') {
          if (open) {
            if (start < r && r < s) return true
            open = false; start = -1
          } else {
            open = true; start = s
          }
        }
        s++
      }
      return false
    }

    private enum class MathState { None, InlineLatex, BlockLatex, InlineDollar, BlockDollar }

    /** `h`: is offset `r` inside `$…$`, `$$…$$`, `\(…\)` or `\[…\]` */
    fun inMath(n: String, r: Int): Boolean {
      var e = MathState.None
      var i = 0
      while (i < n.length && i < r) {
        if (n[i] == '\\' && n.js(i + 1) == '$') { i += 2; continue }
        if (n[i] == '\\') {
          val next = n.js(i + 1)
          val o = when {
            next == '[' && e == MathState.None -> MathState.BlockLatex
            next == ']' && e == MathState.BlockLatex -> MathState.None
            next == '(' && e == MathState.None -> MathState.InlineLatex
            next == ')' && e == MathState.InlineLatex -> MathState.None
            else -> null
          }
          if (o != null) { e = o; i += 2; continue }
        }
        if (n[i] == '$' && !(e == MathState.InlineLatex || e == MathState.BlockLatex)) {
          val double = n.js(i + 1) == '$'
          if (double) e = if (e == MathState.BlockDollar) MathState.None else MathState.BlockDollar
          else if (e != MathState.BlockDollar) e = if (e == MathState.InlineDollar) MathState.None else MathState.InlineDollar
          if (double) i++
        }
        i++
      }
      return e != MathState.None
    }

    /** `Z` */
    fun hasMath(n: String) = n.contains('$') || n.contains("\\(") || n.contains("\\[")

    /** `m`: inside a link / image URL `](…)` */
    fun inLinkURL(n: String, r: Int): Boolean {
      var e = r - 1
      while (e >= 0) {
        if (n[e] == ')') return false
        if (n[e] == '(') {
          if (!(e > 0 && n[e - 1] == ']')) return false
          var k = r
          while (k < n.length) {
            if (n[k] == ')') return true
            if (n[k] == '\n') return false
            k++
          }
          return false
        }
        if (n[e] == '\n') return false
        e--
      }
      return false
    }

    /** `j`: inside an HTML tag */
    fun inHTMLTag(n: String, r: Int): Boolean {
      var e = r - 1
      while (e >= 0) {
        if (n[e] == '>') return false
        if (n[e] == '<') {
          val i = n.js(e + 1) ?: return false
          return i in 'a'..'z' || i in 'A'..'Z' || i == '/'
        }
        if (n[e] == '\n') return false
        e--
      }
      return false
    }

    /** `p`: the line holding `r` is a thematic break of `c` (three or more, nothing else but spaces) */
    fun ruleLine(n: String, r: Int, c: Char): Boolean {
      var start = 0
      var end = n.length
      var l = r - 1
      while (l >= 0) { if (n[l] == '\n') { start = l + 1; break }; l-- }
      l = r
      while (l < n.length) { if (n[l] == '\n') { end = l; break }; l++ }
      var t = 0
      for (k in start until end) {
        val ch = n[k]
        if (ch == c) t++ else if (ch != ' ' && ch != '\t') return false
      }
      return t >= 3
    }

    /** `L`: `**` pairs outside fences */
    fun doubleStars(n: String) = pairs(n, '*')
    /** `Q`: `__` pairs outside fences */
    fun doubleUnderscores(n: String) = pairs(n, '_')

    private fun pairs(n: String, c: Char): Int {
      var r = 0
      outsideFences(n, c) { i ->
        if (i + 1 < n.length && n[i + 1] == c) { r++; 2 } else 1
      }
      return r
    }

    /** `$n`: runs of three asterisks outside fences */
    fun tripleStars(n: String): Int {
      var r = 0
      outsideFences(n, '*') { i ->
        if (i + 2 < n.length && n[i + 1] == '*' && n[i + 2] == '*') { r++; 3 } else 1
      }
      return r
    }

    /** `v`: single asterisks that open or close emphasis */
    fun singleStars(n: String): Int {
      var r = 0
      var fence = false
      var chain = false
      var s = 0
      // Once per text rather than once per asterisk
      val math = hasMath(n)
      while (s < n.length) {
        if (fenceAt(n, s)) { fence = !fence; s += 3; continue }
        if (fence) { s++; continue }
        if (n[s] != '*') {
          if (chain && !word(n[s])) chain = false
          s++
          continue
        }
        val t = n.js(s - 1)
        val a = n.js(s + 1)
        if (skipStar(n, s, t, a, math)) { s++; continue }
        // `_n`
        val both = word(t) && word(a)
        val after = a != null && !blank(a)
        val before = t != null && !blank(t)
        if (both && r % 2 == 0 && !chain) {
          // not counted
        } else if ((before && r % 2 == 1) || after) {
          r++; chain = both
        }
        s++
      }
      return r
    }

    /** `Sn` */
    fun skipStar(n: String, r: Int, e: Char?, i: Char?, math: Boolean): Boolean {
      if (e == '\\' || (math && inMath(n, r))) return true
      if (e != '*' && i == '*') return n.js(r + 2) != '*'
      return e == '*' || ((e == null || blank(e)) && (i == null || blank(i)))
    }

    /** `Pn`: underscores that open or close emphasis */
    fun singleUnderscores(n: String): Int {
      var r = 0
      val math = hasMath(n)
      outsideFences(n, '_') { o ->
        val s = n.js(o - 1)
        val t = n.js(o + 1)
        val skip = s == '\\' || s == '_' || t == '_' || (word(s) && word(t)) ||
          (math && inMath(n, o)) || inLinkURL(n, o) || inHTMLTag(n, o)
        if (!skip) r++
        1
      }
      return r
    }

    /** `En` / `yn`: an emphasis tail that needs no closing */
    fun closedEnough(n: String, tail: Int, at: Int, c: Char): Boolean {
      if (n.onlyMarkersFrom(tail)) return true
      if (n.indexOf('\n', tail) >= 0) {
        val line = n.substring(n.lastIndexOf('\n', at - 1) + 1, at)
        if (RP.bareListItem.matches(line)) return true
      }
      return ruleLine(n, at, c)
    }

    /** `Nn`: the first single `*` that opens emphasis */
    fun singleStarOpener(n: String): Int {
      val math = hasMath(n)
      outsideFences(n, '*') { at ->
        val before = n.js(at - 1)
        val after = n.js(at + 1)
        if (before != '*' && before != '\\' && after != '*' && after != null && !blank(after) &&
          !(word(before) && word(after)) && (!math || !inMath(n, at))) return at
        1
      }
      return -1
    }

    /** `x`: the first single `_` that opens emphasis */
    fun singleUnderscoreOpener(n: String): Int {
      val math = hasMath(n)
      outsideFences(n, '_') { at ->
        val before = n.js(at - 1)
        val after = n.js(at + 1)
        if (before != '_' && before != '\\' && after != '_' && !(word(before) && word(after)) &&
          (!math || !inMath(n, at)) && !inLinkURL(n, at)) return at
        1
      }
      return -1
    }
  }

  /** `un`: `a~b` is not a strikethrough opener */
  fun singleTilde(n: String): String {
    val matches = RP.tilde.findAll(n).iterator()
    if (!matches.hasNext()) return n
    val out = StringBuilder(n.length)
    var last = 0
    for (m in matches) {
      val g1 = m.groups[1]!!.range
      val o = g1.last + 1
      out.append(n, last, m.range.first)
      if (inCode(n, o)) out.append(m.value) else out.append(n, g1.first, o).append("\\~")
      last = m.range.last + 1
    }
    out.append(n, last, n.length)
    return out.toString()
  }

  /** `y`: `- >5` in a list item is not a quote */
  fun comparisonOperators(n: String): String {
    // Rust arrows and similar punctuation can't be the spaced comparison in a list item.
    if (!n.contains(" >")) return n
    val matches = RP.comparison.findAll(n).iterator()
    if (!matches.hasNext()) return n
    val out = StringBuilder(n.length)
    var last = 0
    for (m in matches) {
      out.append(n, last, m.range.first)
      if (inCode(n, m.range.first)) out.append(m.value)
      else out.append(m.groupValues[1]).append("\\>").append(m.groupValues[2])
      last = m.range.last + 1
    }
    out.append(n, last, n.length)
    return out.toString()
  }

  /** `rn`: a tag still being written is held back */
  fun htmlTags(n: String): String {
    val m = RP.htmlTail.find(n, n.lastIndexOf('>') + 1) ?: return n
    if (inCode(n, m.range.first)) return n
    return n.jsSub(0, m.range.first).jsTrimEnd()
  }

  /** `cn`: a lone `-` / `=` under a line must not turn it into a setext heading yet */
  fun setextHeadings(n: String): String {
    val r = n.lastIndexOf('\n')
    if (r < 0) return n
    var start = r + 1
    while (start < n.length && jsSpace(n[start])) start++
    val mark = n.js(start)
    if (mark != '-' && mark != '=') return n
    // A marker followed by whitespace is an item, not an unfinished underline.
    if (start != n.lastIndex && (start != n.lastIndex - 1 || n[start + 1] != mark)) return n
    for (i in n.lastIndexOf('\n', r - 1) + 1 until r) if (!jsSpace(n[i])) return n + '\u200B'
    return n
  }

  /** `B` (protocol mode): an unfinished link points at the incomplete-link href; an unfinished image is dropped */
  fun links(n: String): String {
    val e = n.lastIndexOf("](")
    if (e >= 0 && n.indexOf(')', e + 2) < 0 && !inCode(n, e)) linkURLTail(n, e)?.let { return it }
    // Count matching brackets once. Only an unmatched opener needs to check its code context.
    var closes = 0
    for (i in n.lastIndex downTo 0) when (n[i]) {
      ']' -> closes++
      '[' -> if (closes > 0) closes-- else if (!inCode(n, i)) {
        return if (i > 0 && n[i - 1] == '!') n.substring(0, i - 1) else n + "](${Remend.INCOMPLETE_LINK})"
      }
    }
    return n
  }

  /** `zn` */
  private fun linkURLTail(n: String, r: Int): String? {
    // `Y`: the `[` matching the `]` at r
    var depth = 1
    var o = -1
    var k = r - 1
    while (k >= 0) {
      if (n[k] == ']') depth++ else if (n[k] == '[') { depth--; if (depth == 0) { o = k; break } }
      k--
    }
    if (o == -1 || inCode(n, o)) return null
    val image = o > 0 && n[o - 1] == '!'
    val a = n.jsSub(0, if (image) o - 1 else o)
    if (image) return a
    return a + "[" + n.jsSub(o + 1, r) + "](${Remend.INCOMPLETE_LINK})"
  }

  /** `en` */
  fun boldItalic(n: String): String {
    val i = n.lastIndexOf("***")
    // The terminal match can only begin at the last full delimiter.
    if (i < 0 || n.indexOf('*', i + 3) >= 0 || n.onlyMarkersFrom(i + 3) ||
      inCode(n, i) || insideInlineCode(n, i) || ruleLine(n, i, '*')) return n
    if (tripleStars(n) % 2 != 1) return n
    return if (doubleStars(n) % 2 == 0 && singleStars(n) % 2 == 0) n else "$n***"
  }

  /** `q` */
  fun bold(n: String): String {
    val i = n.lastIndexOf("**")
    if (i < 0) return n
    val partial = n.indexOf('*', i + 2)
    if ((partial >= 0 && partial != n.lastIndex) || closedEnough(n, i + 2, i, '*') ||
      inCode(n, i) || insideInlineCode(n, i) || doubleStars(n) % 2 != 1) return n
    return if (partial >= 0) "$n*" else "$n**"
  }

  /** `J` */
  fun italicDoubleUnderscore(n: String): String {
    val i = n.lastIndexOf("__")
    if (i < 0) return n
    val partial = n.indexOf('_', i + 2)
    if (partial >= 0) {
      if (partial == n.lastIndex && partial > i + 2 && !inCode(n, i) && !insideInlineCode(n, i) &&
        doubleUnderscores(n) % 2 == 1) return "${n}_"
      return n
    }
    if (closedEnough(n, i + 2, i, '_') || inCode(n, i) || insideInlineCode(n, i)) return n
    return if (doubleUnderscores(n) % 2 == 1) "${n}__" else n
  }

  /** `V` */
  fun italicSingleAsterisk(n: String): String {
    val e = singleStarOpener(n)
    if (e < 0 || n.onlyMarkersFrom(e + 1) || inCode(n, e) || insideInlineCode(n, e)) return n
    return if (singleStars(n) % 2 == 1) "$n*" else n
  }

  /** `nn` */
  fun italicSingleUnderscore(n: String): String {
    val e = singleUnderscoreOpener(n)
    if (e < 0 || n.onlyMarkersFrom(e + 1) || inCode(n, e) || insideInlineCode(n, e)) return n
    if (singleUnderscores(n) % 2 != 1) return n
    // `Un`: `**bold _italic**` closes the italic inside the bold
    if (n.endsWith("**")) {
      val r = n.dropLast(2)
      if (doubleStars(r) % 2 == 1) {
        val b = r.indexOf("**")
        val o = singleUnderscoreOpener(r)
        if (b != -1 && o != -1 && b < o) return r + "_**"
      }
    }
    // `Rn`: before any trailing newlines
    var end = n.length
    while (end > 0 && n[end - 1] == '\n') end--
    return n.substring(0, end) + "_" + n.substring(end)
  }

  /** `on` */
  fun inlineCode(n: String): String {
    if (n.startsWith("```") && !n.contains('\n') && RP.oneLineFence.matches(n)) {
      return if (n.endsWith("``") && !n.endsWith("```")) "$n`" else n
    }
    val e = n.lastIndexOf('`')
    if (e < 0 || n.onlyMarkersFrom(e + 1)) return n
    return if (n.occurrences("```") % 2 == 0 && singleBackticks(n) % 2 == 1) "$n`" else n
  }

  /** `fn` */
  fun strikethrough(n: String): String {
    val s = n.lastIndexOf("~~")
    if (s < 0) return n
    val partial = n.indexOf('~', s + 2)
    if (partial < 0 && n.onlyMarkersFrom(s + 2)) return n
    if (partial >= 0 && (partial != n.lastIndex || partial == s + 2)) return n
    if (inCode(n, s) || insideInlineCode(n, s) || n.occurrences("~~") % 2 != 1) return n
    return if (partial < 0) "$n~~" else "$n~"
  }

  /** `tn`: an open `$$` block is closed */
  fun katex(n: String): String {
    // `Gn`: `$$` outside inline code
    var r = 0
    var code = false
    var i = 0
    while (i < n.length - 1) {
      if (n[i] == '`' && !partOfFence(n, i)) code = !code
      if (!code && n[i] == '$' && n[i + 1] == '$') { r++; i++ }
      i++
    }
    if (r % 2 != 1) return n
    // `Xn`
    if (n.last() == '$' && !n.endsWith("$$")) return "$n$"
    val open = n.indexOf("$$")
    if (open != -1 && n.indexOf('\n', open) != -1 && n.last() != '\n') return "$n\n$$"
    return "$n$$"
  }
}
