package cc.hotic.acpira.sync

import cc.hotic.acpira.model.AgentTurn
import cc.hotic.acpira.model.HostMsg
import cc.hotic.acpira.model.SessionEarlier
import cc.hotic.acpira.model.SessionPatch
import cc.hotic.acpira.model.SessionState
import cc.hotic.acpira.model.SessionSummary
import cc.hotic.acpira.model.SessionView
import cc.hotic.acpira.model.SubagentPatch
import cc.hotic.acpira.model.SubagentTranscript
import cc.hotic.acpira.model.TextBlock
import cc.hotic.acpira.model.TextStreamingDelta
import cc.hotic.acpira.model.Turn
import cc.hotic.acpira.model.ViewEarlier

// Session patches (packages/shared/sessionPatch.ts) and the views the page keeps (packages/ui/sessionViews.ts). The
// engine sends a page only the changed tail of a session view (rust/crates/acpira-shared/src/session_patch.rs); the page
// keeps the view the patch was computed against and splices. Views are immutable values here, so the webview's
// reference reuse (packages/shared/reuse.ts) has no counterpart: Compose skips turns that compare equal. Same rules as
// apps/ios AcpiraSync/SessionPatches.swift and SessionViews.swift.
//
// The page says `window` in ready (packages/shared/sessionWindow.ts), so a view starts at the session's tail and the
// part ahead of it comes in chunks the page asks for. Patches need nothing for that: the engine counts their indices
// inside the window the page holds.

private fun applyTurnTail(
  currentTurns: List<Turn>,
  keep: Int,
  turns: List<Turn>,
  keepBlocks: Int?,
  blocks: List<cc.hotic.acpira.model.AgentBlock>?,
  textAppend: String?,
  textStreaming: TextStreamingDelta?,
  textEndedAt: Long?,
  malformedDelta: Boolean,
): List<Turn>? {
  if (malformedDelta || keep < 0 || currentTurns.size < keep) return null
  val hasTextDelta = textAppend != null || textStreaming != null || textEndedAt != null
  val prefix = currentTurns.subList(0, keep)
  if (keepBlocks == null) {
    if (hasTextDelta) return null
    return prefix + turns
  }
  val base = currentTurns.getOrNull(keep) as? AgentTurn ?: return null
  val head = turns.firstOrNull() as? AgentTurn ?: return null
  if (keepBlocks < 0 || base.blocks.size < keepBlocks) return null
  val kept = base.blocks.subList(0, keepBlocks)
  val extra = blocks.orEmpty()
  val nextBlocks = if (hasTextDelta) {
    val prev = kept.lastOrNull() as? TextBlock ?: return null
    val stamp = textEndedAt
    if (stamp != null && (prev.endedAt != null || stamp !in -MAX_SAFE_INTEGER..MAX_SAFE_INTEGER)) return null
    val next = prev.copy(
      markdown = textAppend?.let { prev.markdown + it } ?: prev.markdown,
      streaming = if (textStreaming != null) textStreaming.streaming else prev.streaming,
      endedAt = stamp?.toDouble() ?: prev.endedAt,
    )
    buildList(keepBlocks + extra.size) {
      addAll(kept.subList(0, keepBlocks - 1))
      add(next)
      addAll(extra)
    }
  } else kept + extra
  return buildList(prefix.size + turns.size) {
    addAll(prefix)
    add(head.copy(blocks = nextBlocks))
    addAll(turns.subList(1, turns.size))
  }
}

/**
 * The view a patch leads to, or null when [current] is not the view it was computed against (another session, another
 * rev or window, invalid turns or blocks): the page then asks for the whole view (`resync`).
 */
fun applySessionPatch(current: SessionView?, p: SessionPatch): SessionView? {
  if (current == null || current.id != p.id || current.rev != p.base) return null
  // Loading history changes patch indices without changing rev. Absent is distinct from explicit zero offsets.
  if (current.earlier?.turns != p.view.earlier?.turns || current.earlier?.blocks != p.view.earlier?.blocks) return null
  val turns = applyTurnTail(current.turns, p.keep, p.turns, p.keepBlocks, p.blocks, p.textAppend, p.textStreaming, p.textEndedAt, p.malformedDelta)
    ?: return null
  // Same window start (checked above): keep the held `earlier`, whose round metadata only rides on full views and chunks.
  return p.view.copy(turns = turns, earlier = current.earlier)
}

/**
 * The subagent transcript a patch leads to, or null when [current] does not hold [p.base]: the caller then re-sends
 * `observeSubagent` to obtain a fresh whole snapshot.
 */
fun applySubagentPatch(current: SubagentTranscript?, p: SubagentPatch): SubagentTranscript? {
  if (current == null || current.rev != p.base) return null
  val turns = applyTurnTail(current.turns, p.keep, p.turns, p.keepBlocks, p.blocks, p.textAppend, p.textStreaming, p.textEndedAt, p.malformedDelta)
    ?: return null
  return SubagentTranscript(rev = p.rev, running = p.running, turns = turns)
}

private const val MAX_SAFE_INTEGER = (1L shl 53) - 1

/**
 * sessionWindow.ts applySessionEarlier: the view with the chunk in front, or null when the chunk was cut for another
 * window (a whole view landed since the page asked): the page drops it and asks again if it still wants more. The rev
 * stays, nothing in the session changed
 */
fun applySessionEarlier(current: SessionView?, c: SessionEarlier): SessionView? {
  if (current == null || current.id != c.id) return null
  val at = current.earlier ?: ViewEarlier()
  if (at.turns != c.from.turns || at.blocks != c.from.blocks) return null
  var held = current.turns
  val blocks = c.blocks
  if (!blocks.isNullOrEmpty()) {
    // The blocks belong to the turn the window was cut inside, which only an agent turn can be
    val first = held.firstOrNull() as? AgentTurn ?: return null
    held = listOf(first.copy(blocks = blocks + first.blocks)) + held.subList(1, held.size)
  }
  return current.copy(turns = c.turns + held, earlier = c.earlier)
}

/**
 * reuse.ts applySession: of two payloads of one session that raced, the newer rev wins; a view without a rev always
 * applies, so an unversioned source still updates
 */
internal fun newer(current: SessionView?, next: SessionView): SessionView {
  if (current != null && current.id == next.id) {
    val c = current.rev
    val n = next.rev
    if (c != null && n != null && n <= c) return current
  }
  return next
}

/**
 * Sessions whose last view the page keeps after switching away (sessionViews.ts VIEW_CACHE_ENTRIES). At least the
 * engine's SENT_VIEWS_MAX: it only patches against views it sent within its own bound
 */
const val VIEW_CACHE_ENTRIES = 12

/** What a session push does to the page */
sealed interface SessionPush {
  data class Show(val view: SessionView) : SessionPush
  /** Older than the view on screen, or a late patch of the session just left: nothing changes on screen */
  data object Stale : SessionPush
  /** The page does not hold the view the patch was computed against: ask for the whole view (`resync`) */
  data object Unknown : SessionPush
}

/**
 * What the page shows plus the last view of each recent session. A whole view (init, `session`) is always taken: the
 * engine sends one only when the page holds nothing it can patch, and revs are not comparable across epochs
 */
class SessionViews {
  private val views = HashMap<String, SessionView>()
  /** Least recently shown first; the view on screen is in here too */
  private val order = ArrayList<String>()
  /** The session just switched away from optimistically, until the engine's reply for the target lands */
  private var leaving: String? = null
  /** The kept session `select` put on screen, until the engine's first reply for it lands */
  var catchingUp: String? = null
    private set
  var current: SessionView? = null
    private set

  /** `init`: the engine starts its record of what the page holds over, so the page does too */
  fun reset(active: SessionView?): SessionView? {
    views.clear(); order.clear(); leaving = null; catchingUp = null; current = null
    return active?.let { show(it) }
  }

  /** Stop showing the current session without throwing away the engine's patch base. */
  fun leave() {
    leaving = current?.id ?: leaving
    current = null
    catchingUp = null
  }

  /** Optimistically switch to a kept, settled session on a tap. */
  fun select(id: String, summary: SessionSummary? = null): SessionView? {
    current?.let { if (it.id == id) return it }
    leave()
    // A rapid switch back wants the next patch even if this session cannot be previewed.
    if (id == leaving) leaving = null
    val kept = views[id] ?: return null
    // A partial or stale reply is only a patch base: previewing it would pin the shorter tail first.
    val state = summary?.state
    if (kept.running || state == SessionState.working || state == SessionState.waiting ||
      state == SessionState.unread || summary?.unread == true
    ) return null
    catchingUp = id
    current = kept
    return kept
  }

  /** A whole view, taken whatever its rev. A reply already in flight can still land after leaving. */
  fun whole(next: SessionView): SessionView? {
    if (isLeaving(next.id)) {
      remember(next)
      return null
    }
    leaving = null
    catchingUp = null
    return show(next)
  }

  /**
   * Drop kept views the engine evicted from its sent views: it can no longer patch them, so holding them only costs
   * memory (packages/ui/sessionViews.ts `evict`). The view on screen stays
   */
  fun evict(ids: List<String>?) {
    for (id in ids.orEmpty()) {
      if (id == current?.id) continue
      drop(id)
      if (id == leaving) leaving = null
    }
  }

  fun patch(p: SessionPatch): SessionPush {
    if (p.malformedDelta) return malformed(p.id)
    // A late patch of the session the reader just left keeps its kept copy current without flipping the screen back
    if (isLeaving(p.id)) {
      val base = views[p.id]
      val updated = applySessionPatch(base, p)
      if (base != null && updated != null) views[p.id] = newer(base, updated) else drop(p.id)
      return SessionPush.Stale
    }
    leaving = null
    if (p.id == catchingUp) catchingUp = null
    val onScreen = current?.takeIf { it.id == p.id }
    applySessionPatch(onScreen ?: views[p.id], p)?.let { return SessionPush.Show(show(newer(onScreen, it))) }
    val rev = onScreen?.rev
    if (rev != null && rev >= (p.view.rev ?: 0L)) return SessionPush.Stale
    drop(p.id)
    return SessionPush.Unknown
  }

  internal fun malformed(id: String?): SessionPush {
    if (id != null && isLeaving(id)) {
      // Resync would fetch the newly selected session; invalidate the off-screen base instead.
      drop(id)
      return SessionPush.Stale
    }
    return SessionPush.Unknown
  }

  /**
   * A chunk of the part ahead of a view (`sessionEarlier`), put in front of it wherever the page holds it: on screen, or
   * kept from a session shown before. One that does not fit the held window is dropped. It is no new showing of the
   * session, so the cache order stays
   */
  fun earlier(c: SessionEarlier): SessionPush {
    val onScreen = current?.takeIf { it.id == c.id }
    val next = applySessionEarlier(onScreen ?: views[c.id], c) ?: return SessionPush.Stale
    if (c.id in views) views[c.id] = next
    if (onScreen == null) return SessionPush.Stale
    current = next
    return SessionPush.Show(next)
  }

  /** Ids kept, least recently shown first */
  val kept: List<String> get() = order.toList()

  private fun isLeaving(id: String) = id == leaving && current?.id != id

  private fun show(view: SessionView): SessionView {
    remember(view)
    current = view
    return view
  }

  private fun remember(view: SessionView) {
    order.remove(view.id)
    order.add(view.id)
    views[view.id] = view
    while (order.size > VIEW_CACHE_ENTRIES) views.remove(order.removeAt(0))
  }

  private fun drop(id: String) {
    views.remove(id)
    order.remove(id)
  }
}

/**
 * The page's handling of session pushes (packages/ui/App.tsx `init`, `session`, `noSession`, `sessionPatch`, and
 * `sessionEarlier`): the view to show, and a `resync` asked once for a patch that does not fit, until a whole view lands
 */
class SessionFeed {
  sealed interface Outcome {
    /** Show this view (null: no session) */
    data class Show(val view: SessionView?) : Outcome
    data object Unchanged : Outcome
    /** Post `resync`: the engine sends the whole view again */
    data object Resync : Outcome
  }

  val views = SessionViews()
  private var resyncAsked = false

  fun receive(message: HostMsg): Outcome = when (message) {
    is HostMsg.Init -> {
      resyncAsked = false
      Outcome.Show(views.reset(message.state.active))
    }
    is HostMsg.Session -> {
      val shown = views.whole(message.session)
      views.evict(message.evicted)
      if (shown == null) Outcome.Unchanged else {
        resyncAsked = false
        Outcome.Show(shown)
      }
    }
    HostMsg.NoSession -> {
      leave()
      Outcome.Show(null)
    }
    is HostMsg.Patch -> outcome(views.patch(message.patch).also { views.evict(message.evicted) })
    is HostMsg.Earlier -> outcome(views.earlier(message.chunk))
    is HostMsg.MalformedSessionUpdate -> outcome(views.malformed(message.id))
    else -> Outcome.Unchanged
  }

  private fun outcome(push: SessionPush): Outcome = when (push) {
    is SessionPush.Show -> Outcome.Show(push.view)
    SessionPush.Stale -> Outcome.Unchanged
    SessionPush.Unknown -> if (resyncAsked) Outcome.Unchanged else {
      resyncAsked = true
      Outcome.Resync
    }
  }

  fun leave() {
    views.leave()
    resyncAsked = false
  }

  /** A tap on a session: its kept view at once, or null to wait for the engine's */
  fun select(id: String, summary: SessionSummary? = null): SessionView? {
    if (views.current?.id != id) resyncAsked = false
    return views.select(id, summary)
  }
}
