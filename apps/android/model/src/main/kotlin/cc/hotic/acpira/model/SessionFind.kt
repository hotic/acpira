package cc.hotic.acpira.model

import kotlinx.serialization.Serializable

/** protocol.ts SessionFindOptions. Absent choices leave that dimension unrestricted. */
@Serializable
data class SessionFindOptions(
  val session: String? = null,
  val folders: List<String>? = null,
  val agent: String? = null,
  val source: String? = null,
  val matchCase: Boolean? = null,
  val wholeWord: Boolean? = null,
  val regex: Boolean? = null,
  val inChat: Boolean? = null,
)

@Serializable
data class SearchLocation(val turn: Long, val text: String, val source: String)

/** A regex result carries literal text to highlight; the pattern runs on the engine only. */
@Serializable
data class SessionMatch(
  val id: String,
  val snippet: String = "",
  val summary: SessionSummary? = null,
  val matched: String? = null,
  val scattered: Boolean? = null,
  val location: SearchLocation? = null,
)
