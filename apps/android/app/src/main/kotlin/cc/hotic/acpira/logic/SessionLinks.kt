package cc.hotic.acpira.logic

import cc.hotic.acpira.i18n.t
import cc.hotic.acpira.model.Draft
import cc.hotic.acpira.model.SessionSummary
import cc.hotic.acpira.model.ToolCallBlock

// apps/ios Logic/SessionLinks.swift (shared/sessionLinks.ts): `acpira://session/<id>` and the shells' clickable forms
// (`vscode://hotic.acpira/session/<id>` …) name a session; the TypeScript, the Rust and Swift mirrors and this one agree
// on every case of test/fixtures/session-links.json.

object SessionLinks {
  const val PREFIX = "acpira://session/"
  const val MAX_EXCERPT_CHARS = 200
  private val schemed = Regex("([A-Za-z][A-Za-z0-9+.\\-]*)://(.*)", RegexOption.DOT_MATCHES_ALL)
  private val range = Regex("(\\d*)-(\\d*)")
  private val whitespace = Regex("\\s+")
  private val reserved = setOf("index", "prefs", "categories", "trash")

  data class Locator(
    val turn: Long? = null,
    val to: Long? = null,
    val text: String? = null,
    val end: String? = null,
  )

  data class Parsed(val id: String, val locator: Locator = Locator())

  /** A session id names files under the store root: ASCII letters, digits, `_` and `-` only */
  fun isSessionId(id: String): Boolean =
    id.isNotEmpty() && id !in reserved && id.all { it in 'a'..'z' || it in 'A'..'Z' || it in '0'..'9' || it == '_' || it == '-' }

  fun link(id: String, locator: Locator? = null): String {
    if (locator == null) return PREFIX + id
    val parts = mutableListOf<String>()
    val turn = locator.turn?.takeIf { it in 1L..0xFFFF_FFFFL }
    if (turn != null) {
      val rawTo = locator.to?.takeIf { it in 1L..0xFFFF_FFFFL }
      parts += if (rawTo != null) {
        val lo = minOf(turn, rawTo)
        val hi = maxOf(turn, rawTo)
        if (hi > lo) "turn=$lo-$hi" else "turn=$lo"
      } else "turn=$turn"
    }
    val text = cleanExcerpt(locator.text)
    if (text != null) {
      parts += "t64=${encodeB64Url(text)}"
      val end = cleanExcerpt(locator.end)
      if (end != null) parts += "e64=${encodeB64Url(end)}"
    }
    return if (parts.isEmpty()) PREFIX + id else "$PREFIX$id?${parts.joinToString("&")}"
  }

  private fun cleanExcerpt(raw: String?): String? {
    if (raw == null) return null
    val collapsed = raw.trim().replace(whitespace, " ")
    if (collapsed.isEmpty()) return null
    val cpCount = collapsed.codePointCount(0, collapsed.length)
    val capped = if (cpCount > MAX_EXCERPT_CHARS) {
      collapsed.substring(0, collapsed.offsetByCodePoints(0, MAX_EXCERPT_CHARS))
    } else collapsed
    return capped.trim().ifEmpty { null }
  }

  private const val B64URL_ALPHABET = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_"

  private fun encodeB64Url(value: String): String {
    val bytes = value.toByteArray(Charsets.UTF_8)
    val sb = StringBuilder(((bytes.size + 2) / 3) * 4)
    var i = 0
    while (i < bytes.size) {
      val b0 = bytes[i].toInt() and 0xFF
      val b1 = if (i + 1 < bytes.size) bytes[i + 1].toInt() and 0xFF else 0
      val b2 = if (i + 2 < bytes.size) bytes[i + 2].toInt() and 0xFF else 0
      sb.append(B64URL_ALPHABET[b0 ushr 2])
      sb.append(B64URL_ALPHABET[((b0 and 0x03) shl 4) or (b1 ushr 4)])
      if (i + 1 < bytes.size) sb.append(B64URL_ALPHABET[((b1 and 0x0F) shl 2) or (b2 ushr 6)])
      if (i + 2 < bytes.size) sb.append(B64URL_ALPHABET[b2 and 0x3F])
      i += 3
    }
    return sb.toString()
  }

  private fun b64UrlVal(c: Char): Int = when (c) {
    in 'A'..'Z' -> c.code - 'A'.code
    in 'a'..'z' -> c.code - 'a'.code + 26
    in '0'..'9' -> c.code - '0'.code + 52
    '-' -> 62
    '_' -> 63
    else -> -1
  }

  private fun decodeB64Url(raw: String): String? {
    if (raw.isEmpty() || raw.length % 4 == 1) return null
    val out = ByteArray((raw.length * 3) / 4)
    var len = 0
    var i = 0
    while (i < raw.length) {
      val rem = raw.length - i
      val a = b64UrlVal(raw[i])
      val b = b64UrlVal(raw[i + 1])
      if (a < 0 || b < 0) return null
      if (rem == 2) {
        if ((b and 0x0F) != 0) return null
        out[len++] = ((a shl 2) or (b ushr 4)).toByte()
        break
      }
      val c = b64UrlVal(raw[i + 2])
      if (c < 0) return null
      if (rem == 3) {
        if ((c and 0x03) != 0) return null
        out[len++] = ((a shl 2) or (b ushr 4)).toByte()
        out[len++] = (((b and 0x0F) shl 4) or (c ushr 2)).toByte()
        break
      }
      val d = b64UrlVal(raw[i + 3])
      if (d < 0) return null
      out[len++] = ((a shl 2) or (b ushr 4)).toByte()
      out[len++] = (((b and 0x0F) shl 4) or (c ushr 2)).toByte()
      out[len++] = (((c and 0x03) shl 6) or d).toByte()
      i += 4
    }
    return try {
      Charsets.UTF_8.newDecoder()
        .onMalformedInput(java.nio.charset.CodingErrorAction.REPORT)
        .onUnmappableCharacter(java.nio.charset.CodingErrorAction.REPORT)
        .decode(java.nio.ByteBuffer.wrap(out, 0, len))
        .toString()
    } catch (_: Exception) {
      null
    }
  }

  private fun hexVal(b: Int): Int = when (b) {
    in 0x30..0x39 -> b - 0x30
    in 0x41..0x46 -> b - 0x41 + 10
    in 0x61..0x66 -> b - 0x61 + 10
    else -> -1
  }

  private fun decodeQueryValue(raw: String): String? {
    val bytes = raw.toByteArray(Charsets.UTF_8)
    val out = ByteArray(bytes.size)
    var len = 0
    var i = 0
    while (i < bytes.size) {
      when (val b = bytes[i].toInt() and 0xFF) {
        0x2B -> { out[len++] = 0x20; i++ }
        0x25 -> {
          if (i + 2 >= bytes.size) return null
          val hi = hexVal(bytes[i + 1].toInt() and 0xFF)
          val lo = hexVal(bytes[i + 2].toInt() and 0xFF)
          if (hi < 0 || lo < 0) return null
          out[len++] = ((hi shl 4) or lo).toByte()
          i += 3
        }
        else -> { out[len++] = bytes[i]; i++ }
      }
    }
    return try {
      Charsets.UTF_8.newDecoder()
        .onMalformedInput(java.nio.charset.CodingErrorAction.REPORT)
        .onUnmappableCharacter(java.nio.charset.CodingErrorAction.REPORT)
        .decode(java.nio.ByteBuffer.wrap(out, 0, len))
        .toString()
    } catch (_: Exception) {
      null
    }
  }

  private fun parsePositiveU32(raw: String): Long? {
    if (raw.isEmpty() || !raw.all { it in '0'..'9' }) return null
    val n = raw.toLongOrNull() ?: return null
    return if (n in 1L..0xFFFF_FFFFL) n else null
  }

  private fun parseTurnParam(raw: String): Pair<Long, Long?>? {
    val dash = raw.indexOf('-')
    if (dash < 0) {
      val turn = parsePositiveU32(raw) ?: return null
      return turn to null
    }
    val a = parsePositiveU32(raw.substring(0, dash)) ?: return null
    val b = parsePositiveU32(raw.substring(dash + 1)) ?: return null
    val lo = minOf(a, b)
    val hi = maxOf(a, b)
    return lo to (if (hi > lo) hi else null)
  }

  private fun parseQuery(query: String): Locator {
    var turnRaw: String? = null
    var t64Raw: String? = null
    var textRaw: String? = null
    var e64Raw: String? = null
    var endRaw: String? = null
    for (part in query.split('&')) {
      if (part.isEmpty()) continue
      val eq = part.indexOf('=')
      val key = if (eq < 0) part else part.substring(0, eq)
      val value = if (eq < 0) "" else part.substring(eq + 1)
      when (key) {
        "turn" -> if (turnRaw == null) turnRaw = value
        "t64" -> if (t64Raw == null) t64Raw = value
        "text" -> if (textRaw == null) textRaw = value
        "e64" -> if (e64Raw == null) e64Raw = value
        "end" -> if (endRaw == null) endRaw = value
      }
    }
    val parsedTurn = turnRaw?.let(::parseTurnParam)
    val text = t64Raw?.let(::decodeB64Url)?.let(::cleanExcerpt)
      ?: textRaw?.let(::decodeQueryValue)?.let(::cleanExcerpt)
    val end = if (text != null) {
      e64Raw?.let(::decodeB64Url)?.let(::cleanExcerpt)
        ?: endRaw?.let(::decodeQueryValue)?.let(::cleanExcerpt)
    } else null
    return Locator(turn = parsedTurn?.first, to = parsedTurn?.second, text = text, end = end)
  }

  /** Surrounding `<…>` or backticks are what models and chat clients wrap links in */
  private fun unwrap(input: String): String {
    val s = input.trim()
    if (s.length >= 2 && ((s.startsWith("<") && s.endsWith(">")) || (s.startsWith("`") && s.endsWith("`")))) {
      return s.substring(1, s.length - 1).trim()
    }
    return s
  }

  /** Parse a session link into its session id and optional turn / excerpt locator; bare ids return null */
  fun parse(href: String): Parsed? {
    val unwrapped = unwrap(href)
    val hash = unwrapped.indexOf('#')
    val beforeHash = if (hash >= 0) unwrapped.substring(0, hash) else unwrapped
    val q = beforeHash.indexOf('?')
    var s = if (q >= 0) beforeHash.substring(0, q) else beforeHash
    val query = if (q >= 0) beforeHash.substring(q + 1) else null
    if (s.endsWith("/")) s = s.dropLast(1)
    val m = schemed.matchEntire(s) ?: return null
    val scheme = m.groupValues[1].lowercase()
    val rest = m.groupValues[2]
    val slash = rest.indexOf('/')
    val authority = if (slash >= 0) rest.substring(0, slash) else rest
    val path = if (slash >= 0) rest.substring(slash) else ""
    val id = if (scheme == "acpira" && authority.lowercase() == "session") {
      path.drop(1).takeIf(::isSessionId) ?: return null
    } else {
      // `/session/` sits in the path, and "acpira" anywhere before it (scheme, authority or an earlier path segment)
      val at = path.lastIndexOf("/session/")
      if (at < 0) return null
      val candidate = path.substring(at + "/session/".length)
      val before = "$scheme://$authority${path.substring(0, at)}".lowercase()
      candidate.takeIf { isSessionId(it) && before.contains("acpira") } ?: return null
    }
    return Parsed(id, query?.let(::parseQuery) ?: Locator())
  }

  /** Only a paste of links becomes chips. Keep the complete locator in the draft, not in its name. */
  fun pasted(value: String, title: (String) -> String): List<Draft.File>? {
    if ("://" !in value) return null
    val files = linkedMapOf<String, Draft.File>()
    for (part in value.trim().split(whitespace)) {
      val parsed = parse(part) ?: return null
      val uri = link(parsed.id, parsed.locator)
      files.getOrPut(uri) { Draft.File(uri, title(parsed.id)) }
    }
    return files.values.toList()
  }

  fun chipLabel(name: String, locator: Locator): String =
    locator.turn?.let { "$name (#$it${locator.to?.let { end -> "-$end" }.orEmpty()})" } ?: name

  /** The session a link points at; query, fragment and one trailing slash are ignored, and bare ids are no links */
  fun idOfLink(href: String): String? = parse(href)?.id

  /** A session reference as a tool or the composer takes it: a link, else a bare id */
  fun ref(input: String): String? {
    val s = unwrap(input)
    return idOfLink(s) ?: s.takeIf(::isSessionId)
  }

  /** Session tools carry a canonical link followed by a turn range or search query */
  fun splitTarget(target: String?): Pair<String?, String?> {
    val text = target.orEmpty().trim()
    val space = text.indexOf(' ')
    val head = if (space >= 0) text.substring(0, space) else text
    val id = idOfLink(head)
    val rest = (if (id == null) text else if (space >= 0) text.substring(space + 1) else "").trim()
    return id to rest.ifEmpty { null }
  }

  fun isTool(block: ToolCallBlock): Boolean = block.verbKey == "verb.readSession" || block.verbKey == "verb.searchSessions"

  /** Local ids win over native aliases; an unknown session keeps its id rather than its URI */
  fun title(id: String, summaries: List<SessionSummary>): String {
    val session = summaries.firstOrNull { it.id == id } ?: summaries.firstOrNull { it.acpSessionId == id } ?: return id
    return session.title.ifEmpty { t("session.fallbackTitle") }
  }

  /** folding.ts sessionReadLabel without allocating a long list of turns */
  fun readLabel(turns: String?): String {
    val match = range.matchEntire(turns.orEmpty()) ?: return t("tool.sessionOutline")
    val (a, b) = match.destructured
    if (a.isEmpty() && b.isEmpty()) return t("tool.sessionOutline")
    val from = if (a.isEmpty()) 1 else a.toIntOrNull() ?: return t("tool.sessionOutline")
    if (b.isEmpty()) return t("tool.sessionTurnsFrom", "n" to from)
    val end = b.toIntOrNull() ?: return t("tool.sessionOutline")
    val lo = minOf(from, end)
    val hi = maxOf(from, end)
    val label = if (hi - lo < READ_LIST_MAX) (lo..hi).joinToString(t("turns.nameSep")) else "$lo–$hi"
    return t("tool.sessionTurns", "range" to label)
  }

  /** Up to this many turns read are named one by one; more read as a range */
  private const val READ_LIST_MAX = 5
}
