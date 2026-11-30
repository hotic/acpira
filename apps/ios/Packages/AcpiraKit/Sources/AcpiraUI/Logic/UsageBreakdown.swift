import AcpiraModels
import Foundation

// usageBreakdown.ts: the context ring's fill and the auto-compact threshold, read only from what the agent reported
// (the retained transcript cannot measure a context whose compacted part stays inside the agent).

enum UsageBreakdown {
  /// The fill of a snapshot that predates a finished compaction: a tiny sliver, dimmed, until the agent's next report
  static let staleFill = 0.02

  static func fill(_ usage: Usage) -> Double {
    if usage.compactedFrom != nil { return staleFill }
    return usage.size > 0 ? min(1, Double(usage.used) / Double(usage.size)) : 0
  }

  static func overBudget(_ used: Int, compactAt: Int?) -> Bool {
    guard let compactAt, compactAt > 0 else { return false }
    return used >= compactAt
  }

  /// Whether a compaction is under way in the running turn (`usageBreakdown.ts` `compactingNow`): a `/compact` reply
  /// that has not settled (including before its first chunk or while a follow-up `pending_prompt` sits below it), or an
  /// agent's own mid-turn `in_progress` compaction block.
  static func compactingNow(_ turns: [Turn], running: Bool) -> Bool {
    guard running else { return false }
    var i = turns.count - 1
    while i >= 0 {
      guard case .user(let user) = turns[i] else { break }
      if i == turns.count - 1, isCompactPrompt(user) { return true }
      i -= 1
    }
    guard i >= 0, case .agent(let turn) = turns[i], turn.stop == nil else { return false }
    let prev: UserTurn? = i > 0 ? { if case .user(let u) = turns[i - 1] { u } else { nil } }() : nil
    let shown = isCompactTurn(turn, prompt: prev) ? compactionForDisplay(turn, running: true) : turn
    return shown.blocks.contains { if case .compaction(let c) = $0 { c.status == .in_progress } else { false } }
  }

  /// The ring's card: what it says beside the bar, the threshold's tone and the words that explain it
  struct Panel: Equatable {
    enum Tone: Equatable { case ok, pending, limited, unsupported }
    var tone: Tone
    /// The threshold's status for the card's last line: why there is no auto-compact, or when it runs
    var note: String?
  }

  /// UsagePanel's status: unsupported without `/compact`, window-limited when the threshold reaches the window, pending
  /// once the reported figure passes it (after this turn while one runs, else before the next message)
  static func panel(_ usage: Usage, compactAt: Int?, canCompact: Bool, running: Bool) -> Panel {
    let stale = usage.compactedFrom != nil
    let over = !stale && overBudget(usage.used, compactAt: compactAt)
    if !canCompact { return Panel(tone: .unsupported, note: t("usage.unsupported")) }
    if let compactAt, compactAt >= usage.size { return Panel(tone: .limited, note: t("usage.budgetExceedsWindow")) }
    if over { return Panel(tone: .pending, note: t(running ? "usage.pendingAfterTurn" : "usage.pendingBeforeSend")) }
    return Panel(tone: .ok, note: nil)
  }
}
