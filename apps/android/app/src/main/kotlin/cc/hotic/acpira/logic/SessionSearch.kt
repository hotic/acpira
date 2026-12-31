package cc.hotic.acpira.logic

import cc.hotic.acpira.model.AgentTurn
import cc.hotic.acpira.model.SessionFindOptions
import cc.hotic.acpira.model.SteerBlock
import cc.hotic.acpira.model.ToolCallBlock
import cc.hotic.acpira.model.SessionSummary
import cc.hotic.acpira.model.SessionView
import cc.hotic.acpira.model.TextBlock
import cc.hotic.acpira.model.UserTurn

// The list's history search (apps/ios Logic/SessionSearch.swift, packages/ui chat/sessionSearch.ts): a session matches
// when it carries every term, in its title, agent or project here, or in its conversation, which the engine searches
// (`searchSessions`, session_search.rs) and answers with the text around the first match. The demo searches its own
// views the same way.

/** Results belong to the full request. Even with an unchanged query, choosing another source invalidates them. */
data class SessionQuery(val text: String, val find: SessionFindOptions, val advanced: Boolean) {
  val filtered = advanced && find != SessionFindOptions()
  val terms = when {
    find.regex == true -> emptyList()
    find.matchCase == true -> text.split(Regex("\\s+")).filter(String::isNotEmpty).distinct()
    else -> searchTerms(text)
  }
  val wireText = if (filtered) text else terms.joinToString(" ")
  val needsSearch = text.isNotEmpty() || find.source != null
  val results = needsSearch || find.folders != null || find.agent != null
  val exact = find.matchCase == true || find.regex == true
  val needsEngineMatch = exact || find.wholeWord == true || find.source != null

  fun accepts(session: SessionSummary): Boolean =
    find.folders?.contains(session.cwd) != false && (find.agent == null || session.agent == find.agent)
}

data class SessionHits(
  val request: SessionQuery,
  val snippets: Map<String, String>,
  val summaries: List<SessionSummary> = emptyList(),
  val literals: Map<String, String> = emptyMap(),
  val invalid: Boolean = false,
  val locations: Map<String, cc.hotic.acpira.model.SearchLocation> = emptyMap(),
)

/** The distinct lower-cased terms of a query */
fun searchTerms(query: String): List<String> =
  query.lowercase().split(Regex("\\s+")).filter { it.isNotEmpty() }.distinct()

object SessionSearch {
  /** Every term occurs in one of the row's own words: the title, the agent's name or the project's */
  fun matches(fields: List<String>, terms: List<String>): Boolean {
    val hay = fields.joinToString("\n").lowercase()
    return terms.all { hay.contains(it) }
  }

  /**
   * [text] split around every occurrence of the terms, longest first and case-insensitively; matches sit at the odd
   * indices (markParts)
   */
  fun parts(text: String, terms: List<String>, exact: Boolean = false): List<String> {
    val sorted = terms.filter { it.isNotEmpty() }.sortedByDescending { it.length }
    if (sorted.isEmpty()) return listOf(text)
    val out = ArrayList<String>()
    val plain = StringBuilder()
    var i = 0
    outer@ while (i < text.length) {
      for (term in sorted) {
        if (text.regionMatches(i, term, 0, term.length, ignoreCase = !exact)) {
          out += plain.toString()
          out += text.substring(i, i + term.length)
          plain.clear()
          i += term.length
          continue@outer
        }
      }
      plain.append(text[i])
      i++
    }
    out += plain.toString()
    return out
  }

  /** Only demo fixtures are searched here. Never execute a user-supplied regex in the client. */
  fun snippet(view: SessionView, request: SessionQuery, agent: String): String? {
    val source = request.find.source
    val messages = ArrayList<String>()
    for (turn in view.turns) {
      when (turn) {
        is UserTurn -> if (source == null || source == "user") messages += turn.text
        is AgentTurn -> for (block in turn.blocks) when (block) {
          is TextBlock -> if (source == null || source == "reply") messages += block.markdown
          is SteerBlock -> if (source == null || source == "user") messages += block.text
          is ToolCallBlock -> if (source == "tool") {
            val labels = listOfNotNull(block.target?.lineSequence()?.firstOrNull(), block.mcpServer) + block.locations.orEmpty().map { it.path }
            if (labels.isNotEmpty()) messages += labels.joinToString(" ")
          }
          else -> Unit
        }
      }
    }
    if (request.text.isEmpty()) return if (messages.isEmpty()) null else ""
    val flags = if (request.exact) emptySet() else setOf(RegexOption.IGNORE_CASE)
    val patterns = request.terms.map {
      val literal = Regex.escape(it)
      Regex(if (request.find.wholeWord == true) "\\b$literal\\b" else literal, flags)
    }
    if (source == null && patterns.all { it.containsMatchIn(view.title + "\n" + agent) }) return ""
    val all = messages.joinToString("\n")
    if (!patterns.all { it.containsMatchIn(all) }) return null
    for (message in messages) {
      val flat = message.lineSequence().filter(String::isNotEmpty).joinToString(" ")
      val first = patterns.mapNotNull { it.find(flat)?.range }.minByOrNull { it.first } ?: continue
      return excerpt(flat, first.first, first.last + 1)
    }
    return null
  }

  /** A short lead before the match and the rest of the line after it, as the engine cuts it (the row truncates the tail) */
  private fun excerpt(text: String, from: Int, to: Int): String {
    val start = maxOf(0, from - EXCERPT_LEAD)
    val end = minOf(text.length, start + EXCERPT_LENGTH)
    return (if (start > 0) "…" else "") + text.substring(start, maxOf(end, to)) + (if (end < text.length) "…" else "")
  }

  private const val EXCERPT_LEAD = 8
  private const val EXCERPT_LENGTH = 160
}
