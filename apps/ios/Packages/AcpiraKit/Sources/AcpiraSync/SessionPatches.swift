import AcpiraModels

// Session patches (packages/shared/sessionPatch.ts). The engine sends a page only the changed tail of a session view
// (rust/crates/acpira-shared/src/session_patch.rs); the page keeps the view the patch was computed against and splices.
// Views are values here, so the webview's reference reuse (packages/shared/reuse.ts) has no counterpart: SwiftUI diffs
// turns by id and value.

private func applyTurnTail(currentTurns: [Turn], keep: Int, turns: [Turn], keepBlocks: Int?, blocks: [AgentBlock]?,
                           textAppend: String?, textStreaming: TextStreamingDelta?, textEndedAt: Int?) -> [Turn]? {
  guard keep >= 0, currentTurns.count >= keep else { return nil }
  let hasDelta = textAppend != nil || textStreaming != nil || textEndedAt != nil
  var tail = turns
  if let keepBlocks {
    guard keepBlocks >= 0, keep < currentTurns.count, case .agent(let base) = currentTurns[keep],
          case .agent(var head)? = tail.first, base.blocks.count >= keepBlocks else { return nil }
    head.blocks = Array(base.blocks.prefix(keepBlocks))
    if hasDelta {
      guard case .text(var text)? = head.blocks.last else { return nil }
      if let stamp = textEndedAt {
        // The wire stamp is a JavaScript safe integer and only fills a missing end time.
        guard text.endedAt == nil, (-9_007_199_254_740_991...9_007_199_254_740_991).contains(stamp) else { return nil }
        text.endedAt = Double(stamp)
      }
      if let suffix = textAppend { text.appendMarkdown(suffix) }
      switch textStreaming {
      case .streaming: text.streaming = true
      case .remove: text.streaming = nil
      case .sealed: text.streaming = false
      case nil: break
      }
      head.blocks[keepBlocks - 1] = .text(text)
    }
    if let blocks { head.blocks.append(contentsOf: blocks) }
    tail[0] = .agent(head)
  } else if hasDelta { return nil }
  return Array(currentTurns[..<keep]) + tail
}

/// The view a patch leads to, or nil when `current` is not the view it was computed against (another session, another
/// rev, another window, too few turns or blocks): the page then asks for the whole view (`resync`)
public func applySessionPatch(_ current: SessionView?, _ p: SessionPatch) -> SessionView? {
  guard let current, current.id == p.id, current.rev == p.base else { return nil }
  // A patch counts its indices inside the window the engine has on record for the page and never moves that window
  // (only a chunk or a whole view does). One for another window means a `sessionEarlier` went missing on the way: its
  // indices would splice into the wrong turns.
  guard p.view.earlier?.turns == current.earlier?.turns, p.view.earlier?.blocks == current.earlier?.blocks else { return nil }
  guard let turns = applyTurnTail(currentTurns: current.turns, keep: p.keep, turns: p.turns, keepBlocks: p.keepBlocks,
                                  blocks: p.blocks, textAppend: p.textAppend, textStreaming: p.textStreaming,
                                  textEndedAt: p.textEndedAt) else { return nil }
  var next = p.view
  // Same window start (checked above): keep the held `earlier`, whose round metadata only rides on full views and chunks.
  next.earlier = current.earlier
  next.turns = turns
  return next
}

/// The subagent transcript a patch leads to, or nil when `current` does not hold `base`: the caller then re-sends
/// `observeSubagent` to obtain a fresh whole snapshot
public func applySubagentPatch(_ current: SubagentTranscript?, _ p: SubagentPatch) -> SubagentTranscript? {
  guard let current, current.rev == p.base else { return nil }
  guard let turns = applyTurnTail(currentTurns: current.turns, keep: p.keep, turns: p.turns, keepBlocks: p.keepBlocks,
                                  blocks: p.blocks, textAppend: p.textAppend, textStreaming: p.textStreaming,
                                  textEndedAt: p.textEndedAt) else { return nil }
  return SubagentTranscript(rev: p.rev, running: p.running, turns: turns)
}

/// reuse.ts applySession: of two payloads of one session that raced, the newer rev wins; a view without a rev always
/// applies, so an unversioned source still updates
func newer(_ current: SessionView?, _ next: SessionView) -> SessionView {
  if let current, current.id == next.id, let c = current.rev, let n = next.rev, n <= c { return current }
  return next
}

// Windowed session views (packages/shared/sessionWindow.ts, rust/crates/acpira-shared/src/session_window.rs). The app
// says `window` in ready, so a view starts at its tail, `earlier` naming what is left out, and the thread asks for the
// part right ahead of what it holds (`loadEarlier`) as the reader nears its top. Patches need nothing new: the engine
// counts their indices inside the page's window.

/// The view with the chunk in front, or nil when the chunk was cut for another window or another session. The rev
/// stays: nothing in the session changed
public func applySessionEarlier(_ current: SessionView?, _ c: SessionEarlier) -> SessionView? {
  let at = current?.earlier ?? ViewEarlier(turns: 0, blocks: 0)
  guard let current, current.id == c.id, at.turns == c.from.turns, at.blocks == c.from.blocks else { return nil }
  var next = current
  if let blocks = c.blocks, !blocks.isEmpty {
    // They are the blocks the held view's first turn was cut by, so that turn is an agent turn
    guard case .agent(var first)? = next.turns.first else { return nil }
    first.blocks = blocks + first.blocks
    next.turns[0] = .agent(first)
  }
  next.turns = c.turns + next.turns
  next.earlier = c.earlier
  return next
}
