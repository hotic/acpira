package cc.hotic.acpira.store

import cc.hotic.acpira.i18n.t
import cc.hotic.acpira.model.AgentTurn
import cc.hotic.acpira.model.DiffLine
import cc.hotic.acpira.model.FullDiffSource
import cc.hotic.acpira.model.HostMsg
import cc.hotic.acpira.model.ProjectBase
import cc.hotic.acpira.model.ProjectChange
import cc.hotic.acpira.model.ProjectError
import cc.hotic.acpira.model.ProjectHunk
import cc.hotic.acpira.model.SessionView
import cc.hotic.acpira.model.ToolCallBlock
import cc.hotic.acpira.model.ToolContent
import cc.hotic.acpira.model.WebviewMsg
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.withTimeoutOrNull

/** A file as the file page shows it: its lines with the session's changes put in place, or why it cannot be shown */
sealed interface FileContent {
  data class Lines(val lines: List<DiffLine>) : FileContent
  data class Failed(val error: ProjectError) : FileContent
}

/**
 * The engine's project reads the file pages ask for and await (apps/ios Store/AppModel+Files.swift, panel/api.ts): a
 * session's changed files and a project file with its changes. Each request carries a seq the answer echoes; an
 * answer that never comes ends as null after a while. The demo answers from the fixture's own diffs
 */
class FileReads(private val model: AppModel) {
  private val asking = HashMap<Int, CompletableDeferred<HostMsg?>>()
  private var seq = 0

  /** Posts the request [make] builds around a fresh seq and waits for the answer that echoes it */
  private suspend fun ask(make: (Int) -> WebviewMsg): HostMsg? {
    if (!model.live) return null
    val n = ++seq
    val answer = CompletableDeferred<HostMsg?>()
    asking[n] = answer
    if (!model.post(make(n))) { asking.remove(n); return null }
    return withTimeoutOrNull(ASK_TIMEOUT_MS) { answer.await() }.also { asking.remove(n) }
  }

  /** The answers this store asked for; false for anything else */
  fun receive(message: HostMsg): Boolean {
    val n = when (message) {
      is HostMsg.ProjectFile -> message.seq
      is HostMsg.SessionChanges -> message.seq
      is HostMsg.DiffSource -> message.seq
      else -> return false
    }
    asking.remove(n)?.complete(message)
    return true
  }

  /**
   * The whole files behind one diff of a tool call ([nth] among the call's diffs), for a view that left them out; null
   * when the engine no longer has the call. [subagentId]: the subagent transcript the diff was shown in
   */
  suspend fun diffSource(sessionId: String, toolCallId: String, nth: Int, subagentId: String? = null): FullDiffSource? =
    (ask { WebviewMsg.DiffSource(sessionId, toolCallId, nth, it, subagentId) } as? HostMsg.DiffSource)?.source

  /** The files the session's edits left changed, in the order it first edited them; null: no answer */
  suspend fun changes(sessionId: String): List<ProjectChange>? {
    if (!model.live) return demoChanges(model.views[sessionId])
    return (ask { WebviewMsg.SessionChanges(sessionId, it) } as? HostMsg.SessionChanges)?.files
  }

  /** A project file's raw text without diff hunks (used to load document-relative SVGs) */
  suspend fun text(sessionId: String, path: String): String? {
    if (!model.live) return null
    return (ask { WebviewMsg.ProjectFile(sessionId, path, it, base = null) } as? HostMsg.ProjectFile)?.text
  }

  /** A project file as it is now, with what the session changed in it marked */
  suspend fun file(sessionId: String, path: String): FileContent {
    if (!model.live) {
      val lines = demoLines(model.views[sessionId], path)
      return if (lines.isEmpty()) FileContent.Failed(ProjectError.Missing) else FileContent.Lines(lines)
    }
    val answer = ask { WebviewMsg.ProjectFile(sessionId, path, it, ProjectBase.session) } as? HostMsg.ProjectFile
    return when {
      answer?.text != null -> FileContent.Lines(fileLines(answer.text!!, answer.hunks.orEmpty()))
      answer?.error != null -> FileContent.Failed(answer.error!!)
      else -> FileContent.Failed(ProjectError.Message(t("mobile.engineNeeded")))
    }
  }

  companion object {
    private const val ASK_TIMEOUT_MS = 20_000L

    /** The fixture's edits by file, as the engine counts them */
    fun demoChanges(view: SessionView?): List<ProjectChange> {
      val counts = LinkedHashMap<String, Pair<Int, Int>>()
      for ((path, lines) in diffs(view)) {
        val (a, d) = counts[path] ?: (0 to 0)
        counts[path] = (a + lines.count { it.kind == DiffLine.Kind.add }) to (d + lines.count { it.kind == DiffLine.Kind.del })
      }
      return counts.map { (path, c) -> ProjectChange(path, c.first, c.second) }
    }

    /** The fixture has no project to read: the file page shows its diffs of that file, one after the other, no hunk heads */
    fun demoLines(view: SessionView?, path: String): List<DiffLine> =
      diffs(view).filter { it.first == path }.flatMap { it.second }.filter { it.kind != DiffLine.Kind.hunk }

    private fun diffs(view: SessionView?): List<Pair<String, List<DiffLine>>> =
      view?.turns.orEmpty().filterIsInstance<AgentTurn>().flatMap { turn ->
        turn.blocks.filterIsInstance<ToolCallBlock>().flatMap { call ->
          call.allContents.mapNotNull { content ->
            // A fixture's diff may carry no source; its edit row names the file
            val diff = content as? ToolContent.Diff ?: return@mapNotNull null
            val path = diff.source?.path ?: call.target ?: return@mapNotNull null
            path to diff.lines
          }
        }
      }
  }
}

/**
 * FileViewer.tsx viewRows: the file as it is now, the removed lines put back where they stood, as diff lines (each text
 * starting with its sign, as the wire's do)
 */
fun fileLines(text: String, hunks: List<ProjectHunk>): List<DiffLine> {
  var lines = text.split("\n")
  if (lines.lastOrNull() == "") lines = lines.dropLast(1)
  lines = lines.map { it.removeSuffix("\r") }
  val starts = HashMap<Int, ProjectHunk>()
  for (h in hunks) starts.putIfAbsent(h.at, h)
  val rows = ArrayList<DiffLine>()
  var inside = 0
  var old = 0
  fun putBack(hunk: ProjectHunk) {
    for (d in hunk.del.orEmpty()) {
      old += 1
      rows += DiffLine(DiffLine.Kind.del, "-$d", oldLine = old)
    }
  }
  lines.forEachIndexed { i, line ->
    val n = i + 1
    starts[n]?.let { putBack(it); inside = it.add }
    if (inside > 0) {
      inside -= 1
      rows += DiffLine(DiffLine.Kind.add, "+$line", newLine = n)
    } else {
      old += 1
      rows += DiffLine(DiffLine.Kind.ctx, " $line", oldLine = old, newLine = n)
    }
  }
  // Lines removed at the end stood one past the last line
  starts[lines.size + 1]?.let(::putBack)
  return rows
}

/** Where each run of changed lines starts */
fun changeStarts(lines: List<DiffLine>): List<Int> =
  lines.indices.filter { i -> lines[i].kind != DiffLine.Kind.ctx && (i == 0 || lines[i - 1].kind == DiffLine.Kind.ctx) }

/** Files the page can show rendered as well as as source (FileViewer.tsx isMarkdown) */
fun isMarkdownPath(path: String): Boolean = fileName(path).substringAfterLast('.', "").lowercase() in setOf("md", "markdown", "mdx")

fun isSvgPath(path: String): Boolean = fileName(path).endsWith(".svg", ignoreCase = true)

fun isHtmlPath(path: String): Boolean = fileName(path).substringAfterLast('.', "").lowercase() in setOf("html", "htm")

private val RASTER_IMAGE_EXT = setOf("png", "jpg", "jpeg", "gif", "webp", "avif", "bmp", "ico", "tif", "tiff", "heic", "heif")

fun isRasterImagePath(path: String): Boolean = fileName(path).substringAfterLast('.', "").lowercase() in RASTER_IMAGE_EXT

private val SVG_ROOT_TAG = Regex("""<(?:[a-zA-Z_][\w-]*:)?svg[\s>/]""", RegexOption.IGNORE_CASE)

/** Whether [text] holds an SVG root element (matching desktop `files.tsx svgDataUrl` and iOS `SvgRenderer.swift`). */
fun looksLikeSvg(text: String): Boolean = SVG_ROOT_TAG.containsMatchIn(text)

/** Decodes raw bytes as UTF-8 SVG text when they hold an SVG document (rejects NUL-bearing binary data). */
fun svgTextFromBytes(data: ByteArray): String? {
  if (data.isEmpty() || data.size > 2 * 1024 * 1024) return null
  val probe = minOf(data.size, 8192)
  for (i in 0 until probe) if (data[i].toInt() == 0) return null
  val text = data.decodeToString()
  return if (looksLikeSvg(text)) text else null
}

/** Resolves a Markdown resource reference relative to [document] without escaping the project root. */
fun documentResourcePath(document: String, reference: String): String? {
  val cut = reference.indexOfFirst { it == '?' || it == '#' }
  val raw = if (cut >= 0) reference.substring(0, cut) else reference
  if (raw.isEmpty()) return null
  val path = runCatching { java.net.URLDecoder.decode(raw.replace("+", "%2B"), "UTF-8") }.getOrNull() ?: return null
  if (path.isEmpty() || path.startsWith("//")) return null
  for (ch in path) if (ch == ':' || ch == '\\' || ch.code <= 0x1f) return null
  if (document.startsWith("/")) {
    if (path.startsWith("/")) return null
    val rel = joinRelative("", path) ?: return null
    val dir = folderOf(document)
    return if (dir.isEmpty()) "/$rel" else "$dir/$rel"
  }
  val base = if (path.startsWith("/")) "" else folderOf(document)
  return joinRelative(base, path)
}

private fun joinRelative(dir: String, target: String): String? {
  val parts = ArrayList<String>()
  for (part in "$dir/$target".split('/', '\\')) {
    if (part.isEmpty() || part == ".") continue
    if (part == "..") {
      if (parts.isEmpty()) return null
      parts.removeAt(parts.size - 1)
    } else {
      parts += part
    }
  }
  return if (parts.isEmpty()) null else parts.joinToString("/")
}

private val frontMatter = Regex("""^---\r?\n([\s\S]*?)\r?\n---[ \t]*(?:\r?\n|$)""")
private val docFence = Regex("""^ {0,3}(`{3,}|~{3,})""")
private val docPicture = Regex("""<picture\b[^>]*>([\s\S]*?)</picture>""", RegexOption.IGNORE_CASE)
private val docMediaTag = Regex("""<(source|img)\b([^>]*)>""", RegexOption.IGNORE_CASE)
private val docAttr = Regex("""([a-zA-Z_:][\w:.-]*)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'=<>`]+))""")
private val docScheme = Regex("""^\(\s*prefers-color-scheme\s*:\s*(light|dark)\s*\)$""", RegexOption.IGNORE_CASE)
private val docWrapper = Regex("""<(p|div|center)(?:\s+[^>]*)?>\s*(<img\b[^>]*>)\s*</\1>""", RegexOption.IGNORE_CASE)

/**
 * FileViewer.tsx previewText: YAML front matter (a plan's or a skill's header) would render as a rule and a setext
 * heading, so it shows as a YAML block. Also normalizes `<picture>` (selecting the active theme's `<source>`) and
 * unwraps plain `<p>` / `<div>` / `<center>` wrappers around standalone `<img>` tags outside code blocks.
 */
fun markdownPreviewText(text: String, dark: Boolean = false): String {
  val m = frontMatter.find(text)
  val body = if (m != null) "```yaml\n${m.groupValues[1]}\n```\n\n" + text.substring(m.range.last + 1) else text
  return normalizeDocumentHtmlImages(body, dark)
}

private fun normalizeDocumentHtmlImages(text: String, dark: Boolean): String {
  if ('<' !in text) return text
  val lines = text.split('\n')
  val out = ArrayList<String>(lines.size)
  val prose = ArrayList<String>()
  var fenceChar: Char? = null
  var fenceLen = 0
  fun flushProse() {
    if (prose.isEmpty()) return
    out += normalizeProseHtml(prose.joinToString("\n"), dark)
    prose.clear()
  }
  for (line in lines) {
    val fc = fenceChar
    if (fc != null) {
      out += line
      val lead = line.indexOfFirst { it != ' ' }.let { if (it < 0) line.length else it }
      if (lead <= 3) {
        var n = 0
        while (lead + n < line.length && line[lead + n] == fc) n++
        if (n >= fenceLen && line.substring(lead + n).all { it == ' ' || it == '\t' || it == '\r' }) fenceChar = null
      }
    } else {
      val m = docFence.find(line)
      if (m != null) {
        val marker = m.groupValues[1]
        if (marker[0] == '`' && '`' in line.substring(m.range.last + 1)) {
          prose += line
        } else {
          flushProse()
          fenceChar = marker[0]
          fenceLen = marker.length
          out += line
        }
      } else {
        prose += line
      }
    }
  }
  flushProse()
  return out.joinToString("\n")
}

private fun normalizeProseHtml(text: String, dark: Boolean): String {
  if ('<' !in text) return text
  val out = StringBuilder(text.length)
  var chunkStart = 0
  var i = 0
  fun flush(end: Int) {
    if (end > chunkStart) out.append(rewriteHtmlImages(text.substring(chunkStart, end), dark))
  }
  while (i < text.length) {
    if (text[i] == '`') {
      var width = 0
      while (i + width < text.length && text[i + width] == '`') width++
      var j = i + width
      var found = -1
      while (j < text.length) {
        if (text[j] == '`') {
          var w = 0
          while (j + w < text.length && text[j + w] == '`') w++
          if (w == width) { found = j + w; break }
          j += w
        } else {
          j++
        }
      }
      if (found > 0) {
        flush(i)
        out.append(text, i, found)
        i = found
        chunkStart = i
        continue
      }
      i += width
    } else {
      i++
    }
  }
  flush(text.length)
  return out.toString()
}

private fun rewriteHtmlImages(text: String, dark: Boolean): String {
  var s = text
  if (s.contains("<picture", ignoreCase = true)) {
    s = docPicture.replace(s) { m -> collapsePicture(m.groupValues[1], dark) ?: m.value }
  }
  repeat(3) {
    val next = docWrapper.replace(s) { m -> m.groupValues[2] }
    if (next == s) return s
    s = next
  }
  return s
}

private fun collapsePicture(inner: String, dark: Boolean): String? {
  var chosenSrc: String? = null
  var fallbackSrc: String? = null
  var alt = ""
  for (m in docMediaTag.findAll(inner)) {
    val tag = m.groupValues[1].lowercase()
    val attrs = HashMap<String, String>()
    for (a in docAttr.findAll(m.groupValues[2])) {
      val v = a.groupValues[2].ifEmpty { a.groupValues[3].ifEmpty { a.groupValues[4] } }
      attrs[a.groupValues[1].lowercase()] = v
    }
    if (tag == "source" && chosenSrc == null) {
      val media = attrs["media"]?.trim().orEmpty()
      val sm = docScheme.matchEntire(media)
      if (sm != null) {
        if (sm.groupValues[1].equals("dark", ignoreCase = true) != dark) continue
      } else if (media.isNotEmpty()) {
        continue
      }
      val srcset = attrs["srcset"] ?: continue
      val first = srcset.substringBefore(',').trim().split(Regex("\\s+")).firstOrNull()
      if (!first.isNullOrEmpty()) chosenSrc = first
    } else if (tag == "img") {
      attrs["src"]?.takeIf { it.isNotEmpty() }?.let { fallbackSrc = it }
      attrs["alt"]?.let { alt = it }
    }
  }
  val src = chosenSrc ?: fallbackSrc ?: return null
  val escSrc = src.replace("\"", "&quot;")
  val escAlt = alt.replace("\"", "&quot;")
  return "<img src=\"$escSrc\" alt=\"$escAlt\">"
}

private val drivePath = Regex("""[A-Za-z]:[\\/].*""")

/** [target] from the folder [dir], `.` and `..` resolved; null for an absolute target or one that climbs out of the root */
fun joinPath(dir: String, target: String): String? {
  if (target.startsWith("/") || target.startsWith("\\") || drivePath.matches(target)) return null
  val parts = dir.split('/', '\\').filter { it.isNotEmpty() }.toMutableList()
  for (part in target.split('/', '\\').filter { it.isNotEmpty() }) {
    when (part) {
      "." -> {}
      ".." -> { if (parts.isEmpty()) return null; parts.removeAt(parts.size - 1) }
      else -> parts += part
    }
  }
  val joined = parts.joinToString("/")
  return if (dir.startsWith("/")) "/$joined" else joined
}

fun fileName(path: String): String = path.split('/', '\\').lastOrNull { it.isNotEmpty() } ?: path

fun folderOf(path: String): String {
  val cut = path.indexOfLast { it == '/' || it == '\\' }
  return if (cut < 0) "" else path.substring(0, cut)
}
