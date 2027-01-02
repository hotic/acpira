import AcpiraDesign
import AcpiraModels
import SwiftUI
#if canImport(UIKit)
import UIKit
#endif

// Shell.tsx's DockStack at phone width: every surface under the thread (question, alert, queue, composer) shares one
// --dock-gap rhythm, and the live to-do card (PlanBar) floats just above it, over the bottom of the thread.

/// The surfaces under the thread, top to bottom
struct Dock: View {
  /// The chat hands its dock `dockSession(_:)`, a copy without the streamed transcript
  let session: SessionView
  /// The session's turn count (`SessionView.turnCount`), which that copy does not keep; nil counts the given session's
  var turns: Int?
  /// Whether a compaction is running in the live session (`UsageBreakdown.compactingNow`), passed outside `dockSession`
  /// so streamed chunks still never rebuild the dock
  var compacting = false
  @Binding var draft: String
  @Binding var staged: [Attachment]
  /// A sent prompt being rewritten in the composer (PromptEdit.swift); nil while the composer writes a new one
  var edit: Binding<TurnEdit?> = .constant(nil)
  /// Hides the alert card for this many turns (the ✕ keeps the transcript row, drops the card)
  @State private var dismissedAlert: Int?
  @Environment(\.sessionActions) private var actions

  var body: some View {
    let watching = WatchDraft(session) != nil
    let question = watching ? nil : openQuestion(session)
    let alertTurn = watching ? nil : shortStop(session)
    let editing = watching ? nil : edit.wrappedValue
    let turnCount = turns ?? session.turnCount
    return VStack(spacing: Metrics.dockGap) {
      if let question {
        QuestionCard(block: question) { actions.answer(question.id, $0, $1) }
          // A new question starts on its first page
          .id(question.id)
      }
      if let alertTurn, dismissedAlert != turnCount {
        AlertCard(turn: alertTurn, onDismiss: { dismissedAlert = turnCount },
                  onRetry: actions.retry, onContinue: actions.carryOn,
                  onCompact: session.commands.contains { $0.name == "compact" } ? actions.compact : nil,
                  onNewSession: actions.newSession)
      }
      SessionNotice(session: session)
      // Queued prompts are faint bubbles at the end of the thread (ThreadContent.queue)
      // While a plan waits, a send revises it. While a sent prompt is being rewritten, the same composer (so focus
      // holds) edits it: its pickers act on the edit's own selections and send rewrites the turn
      if let editing { EditingBar(original: editing.original, onCancel: actions.cancelEdit) }
      let revising = editing == nil && pendingPlanReview(session.turns).flatMap(reviseOption) != nil
      let placeholder = revising ? t("composer.placeholder.revisePlan") : nil
      Composer(session: editing.map { editingView(session, $0) } ?? session, text: $draft, staged: $staged,
               onSend: editing == nil ? actions.send : actions.sendEdit, onStop: actions.stop,
               onSetMode: editing == nil ? actions.setMode : { edit.wrappedValue?.controls.modeId = $0 },
               onSetConfig: editing == nil ? actions.setConfig : { id, value in
                 guard let now = edit.wrappedValue else { return }
                 edit.wrappedValue?.controls = editTurnConfig(now.controls, live: session.controls, id: id, value: value,
                                                              shapes: session.modelShapes)
               },
               placeholder: placeholder,
               canFlyVoice: editing == nil && !revising,
               flightFrom: turnCount,
               compacting: compacting,
               focusKey: editing?.turnIndex)
      // Under the stand-in while the chat comes from the list or goes back to it (leaf observer avoids Dock rebuilds)
      .modifier(HandoffHidden(id: session.id))
      #if os(iOS)
      .background {
        BarHandoffProbe(session: session, placeholder: placeholder)
      }
      #endif
    }
    // The dock runs closer to the screen edges than the transcript (--page): a phone composer spans the width
    .padding(.horizontal, Metrics.pad)
  }
}

/// The dock's copy of a session: everything but the transcript, of which it keeps the newest turn with only what the
/// dock's surfaces read there (`openQuestion`, `pendingPlanReview`, `shortStop` and the alert card: open questions, plan
/// approvals, the stop and its error). A streamed chunk leaves the copy equal, so the dock, the composer and the bar's
/// stand-in are not rebuilt with every chunk, which took most of a streaming chat's main thread. `rev` and `updatedAt`
/// move with every push and nothing under the dock reads them. A dock surface reading more of the transcript must
/// keep it here
func dockSession(_ session: SessionView) -> SessionView {
  var view = session
  view.rev = nil
  view.updatedAt = ""
  view.turns = session.turns.last.map { [dockTurn($0)] } ?? []
  // Where the view starts moves as earlier parts land, which is nothing the dock shows
  view.earlier = nil
  return view
}

private func dockTurn(_ turn: Turn) -> Turn {
  guard case .agent(var agent) = turn else { return turn }
  agent.blocks = agent.blocks.filter { block in
    switch block {
    case .question(let q): q.outcome == nil
    case .permission(let p): p.planId != nil
    default: false
    }
  }
  // Timing and progress change while the turn streams; the dock reads none of them
  agent.observation = nil
  agent.usage = nil
  agent.startedAt = nil
  agent.respondedAt = nil
  agent.endedAt = nil
  agent.idleMs = nil
  agent.activity = nil
  agent.command = nil
  agent.retry = nil
  return .agent(agent)
}

/// The question waiting for an answer in the latest agent turn
func openQuestion(_ session: SessionView) -> QuestionBlock? {
  guard case .agent(let turn)? = session.turns.last else { return nil }
  for block in turn.blocks {
    if case .question(let q) = block, q.outcome == nil { return q }
  }
  return nil
}

/// isShortStop: the last turn ended short (an error, a refusal, a limit) and the session is otherwise usable
func shortStop(_ session: SessionView) -> AgentTurn? {
  guard !session.running, session.status == .ready, case .agent(let turn)? = session.turns.last,
        let stop = turn.stop, stop != .end_turn, stop != .cancelled else { return nil }
  return turn
}

/// What the end of the last turn plays (AppModel `present`): finished, failed for the short stops the alert card
/// reports, nothing for a turn that was stopped (its stop button already played)
func turnEndHaptic(_ session: SessionView) -> Haptic? {
  guard case .agent(let turn)? = session.turns.last, let stop = turn.stop else { return nil }
  return switch stop {
  case .end_turn: .finished
  case .max_tokens, .max_turn_requests, .refusal, .error: .failed
  case .cancelled, .unknown: nil
  }
}

// MARK: - Plan dock

/// dockPlan: open entries stay docked across turns; a finished list stays only while its own turn still runs.
/// A turn's list is its `plan` block (updated in place, so always the turn's newest plan), else its last completed
/// todo tool row: the built-in agent and OpenCode report the list only through their todo tool
func dockPlan(_ turns: [Turn], running: Bool) -> [PlanEntry]? {
  for (i, turn) in turns.enumerated().reversed() {
    guard case .agent(let agent) = turn else { continue }
    let plan = agent.blocks.reversed().lazy.compactMap { block -> [PlanEntry]? in
      if case .plan(let p) = block { p.entries } else { nil }
    }.first
    let todos = agent.blocks.reversed().lazy.compactMap { block -> [PlanEntry]? in
      if case .toolCall(let t) = block, t.verbKey == "verb.todo", t.status == .completed { t.todoEntries } else { nil }
    }.first
    guard let entries = plan ?? todos else { continue }
    // A list written while planning is part of the plan: the dock waits until that turn's plan is built
    if agent.blocks.contains(where: { if case .planDocument(let d) = $0 { d.status != "approved" && d.status != "executing" } else { false } }) { return nil }
    if entries.contains(where: { $0.status != .completed }) { return entries }
    return running && i == turns.count - 1 && !agent.hasEnded ? entries : nil
  }
  return nil
}

/// PlanBar's card: the to-do title (shimmering while the turn works) with the done count and a caret; folded it shows
/// the current entry only (or "all n done"), unfolded every entry, scrolling past seven rows. A session goal takes the
/// head row (GoalHead), so goal and to-dos share one card; with a goal and no list the card is the goal line alone.
/// As on the desktop the title leads with the list glyph and every entry with its status dot, and every row stays
/// mounted: folding collapses the rows around the current one rather than swapping one list for another, so the
/// current entry never moves and no outgoing list is left drawn over the head
struct PlanCard: View {
  let entries: [PlanEntry]?
  var live: Bool
  var goal: GoalDock?
  @State private var open = false
  @Environment(\.motionEnabled) private var motion
  @Environment(\.initialPopup) private var initialPopup
  @Environment(\.room) private var room

  var body: some View {
    let done = entries?.filter { $0.status == .completed }.count ?? 0
    let current: Int? = entries.flatMap(Self.current)
    // A single entry always shows itself, so there is nothing to fold: no summary, caret or toggle
    let foldable = (entries?.count ?? 0) > 1
    VStack(alignment: .leading, spacing: Metrics.planSectionGap) {
      if let goal {
        GoalHead(goal: goal.goal, actions: goal.actions, running: goal.running, onAction: goal.onAction,
                 onToggle: foldable ? { toggle() } : nil) {
          if let entries { count(done, entries.count, foldable: foldable) }
        }
      } else if let entries {
        head(done: done, total: entries.count, working: current != nil, foldable: foldable)
      }
      if let entries { list(entries, current: current, foldable: foldable) }
    }
    .padding(.horizontal, Metrics.pad)
    .padding(.vertical, Metrics.planPadY)
    .modifier(CardSurface())
    // The card rises from the dock, so folding moves its top edge; as one geometry group its rows move with that edge
    // instead of each leaf interpolating its own place on the page, where the text (drawn by its line renderer) ran
    // ahead of the icons and the card and the head slid over the first entry
    .geometryGroup()
    // `-popup todo`: the list open on launch (screenshots); `todo.demo` folds it open and shut twice (recordings)
    .onAppear { if initialPopup == "todo" { open = true } }
    .task {
      guard initialPopup == "todo.demo" else { return }
      for _ in 0..<2 {
        try? await Task.sleep(for: .seconds(1.2))
        toggle()
        try? await Task.sleep(for: .seconds(1.4))
        toggle()
      }
    }
  }

  /// The entry folded to: the one in progress, else the first still pending
  private static func current(_ entries: [PlanEntry]) -> Int? {
    entries.firstIndex { $0.status == .in_progress } ?? entries.firstIndex { $0.status == .pending }
  }

  /// The title row without a goal: the list glyph, the title (shimmering while the turn works), the count and caret
  private func head(done: Int, total: Int, working: Bool, foldable: Bool) -> some View {
    Button(action: toggle) {
      Row(dense: true) {
        Icon(.listTodo, size: WebMetrics.icon, strokeWidth: 1.5)
      } content: {
        RowLabel(t("plan.todoTitle"), shimmer: live && working)
      } trailing: {
        count(done, total, foldable: foldable)
      }
    }
    .buttonStyle(.plain)
    .allowsHitTesting(foldable)
    .accessibilityAddTraits(.isHeader)
  }

  /// Every entry, those away from the current one collapsed while folded; "all n done" in their place once all are
  private func list(_ entries: [PlanEntry], current: Int?, foldable: Bool) -> some View {
    ScrollView(.vertical) {
      VStack(alignment: .leading, spacing: 0) {
        Row(dense: true, leadTop: true) {
          PlanDot(status: .completed)
        } content: {
          Text(web: t("plan.completed", ["n": entries.count])).foregroundStyle(Palette.fg2)
        }
        .environment(\.rowDenseHeight, WebType.text2.lineHeight)
        .padding(.vertical, Metrics.planEntryPadY)
        .modifier(PlanFold(shown: foldable && !open && current == nil))
        ForEach(Array(entries.enumerated()), id: \.offset) { i, entry in
          PlanEntries(entries: [entry], docked: true)
            .modifier(PlanFold(shown: open || !foldable || i == current))
        }
      }
    }
    .scrollDisabled(!open)
    .scrollIndicators(.hidden)
    .frame(maxHeight: room.height(Metrics.planMax))
    .fixedSize(horizontal: false, vertical: true)
  }

  private func toggle() {
    withAnimation(motion ? (open ? Motion.close : Motion.open) : nil) { open.toggle() }
  }

  /// The done count and the caret that folds the list
  @ViewBuilder private func count(_ done: Int, _ total: Int, foldable: Bool) -> some View {
    Text(web: "\(done)/\(total)")
    if foldable {
      Icon(.chevronDown, size: Metrics.icon)
        .rotationEffect(.degrees(open ? 180 : 0))
    }
  }
}

/// One row of the docked list, collapsed to nothing while folded away (ui/Collapsible): its height runs to zero under
/// a clip and it fades, so the rows above and below close in around the one that stays
private struct PlanFold: ViewModifier {
  var shown: Bool
  func body(content: Content) -> some View {
    FoldLayout(progress: shown ? 1 : 0) {
      // TextRenderer's ink and the row's icons must follow one placement, not animate independently under the clip.
      content.geometryGroup()
    }
    .clipped()
    .opacity(shown ? 1 : 0)
    .accessibilityHidden(!shown)
  }
}

/// The session goal as the floating card's head reads it: the controls are the advertised ones its status allows
struct GoalDock {
  var goal: SessionGoal
  var actions: [GoalAction]
  var running: Bool
  var onAction: (GoalAction) -> Void
}

/// The plan card floating over the bottom of the thread, `--dock-gap` above the dock; the session goal heads it
struct PlanDock: View {
  /// `dockPlan` of the session's turns
  let entries: [PlanEntry]?
  let running: Bool
  /// The session's goal
  let goal: SessionGoal?
  let goalActions: [GoalAction]?
  @Environment(\.sessionActions) private var actions

  var body: some View {
    if entries != nil || goal != nil {
      // px-page like the dock under it, so on the phone the dock's edges (--pad)
      PlanCard(entries: entries, live: running, goal: goal.map {
        GoalDock(goal: $0, actions: goalHeadActions($0, advertised: goalActions), running: running,
                 onAction: { actions.goal($0, nil) })
      })
      .padding(.horizontal, Metrics.pad)
      .padding(.bottom, Metrics.dockGap)
    }
  }
}

// MARK: - Queue

/// A queued prompt as the phone shows it: the sent prompt's bubble (UserMessageCard), right-aligned after the running
/// turn and faint until it goes, so it reads as a message on its way rather than a control. Several follow in send order.
/// Queue.tsx's send / edit / remove buttons read as a desktop toolbar on a phone, so a tap opens a system menu instead:
/// send now (or steer, when the agent takes it mid-turn), edit and remove, under the line saying when it goes
struct QueueBubble: View {
  let item: QueuedPrompt
  var steer: Bool
  var onSend: () -> Void
  var onEdit: () -> Void
  var onRemove: () -> Void

  /// The lines a long queued prompt shows before it ends in an ellipsis
  private static let lines = 3

  var body: some View {
    Menu {
      Section {
        Button(action: onSend) {
          Label(t(steer ? "queue.steer" : "queue.sendNow"), systemImage: steer ? "arrow.triangle.merge" : "arrow.up")
        }
        Button(action: onEdit) { Label(t("queue.edit"), systemImage: "pencil") }
        Button(role: .destructive, action: onRemove) { Label(t("queue.remove"), systemImage: "trash") }
      } header: {
        Text(t(item.sending == true ? "queue.sending" : "queue.title"))
      }
    } label: {
      bubble
    }
    .menuStyle(.button)
    .buttonStyle(.plain)
    .disabled(item.sending == true)
    .padding(.leading, Metrics.bubbleInset)
    .frame(maxWidth: .infinity, alignment: .trailing)
    .accessibilityLabel(Text(web: item.text.isEmpty ? t("export.label.attachments") : item.text))
    .accessibilityHint(Text(web: t("queue.title")))
  }

  /// Laid out as UserMessageCard lays the sent turn (attachments and text inside the same bubble), so it lands in place
  private var bubble: some View {
    let shown = item.text.trimmingCharacters(in: .whitespacesAndNewlines)
    let attachments = item.attachments ?? []
    let hasAttachments = attachments.contains { if case .unknown = $0 { false } else { true } }
    let hasText = !shown.isEmpty
    let shape = RoundedRectangle(cornerRadius: Metrics.rBubble)
    return Group {
      if hasAttachments || hasText {
        VStack(alignment: .leading, spacing: Metrics.s2) {
          if hasAttachments {
            TurnAttachments(attachments: attachments)
              .environment(\.inMessageBubble, true)
          }
          if hasText {
            Text(web: shown)
              .textStyle(WebType.text1)
              .foregroundStyle(Palette.fgStrong)
              .lineLimit(Self.lines)
              .truncationMode(.tail)
              .fixedSize(horizontal: false, vertical: true)
          }
        }
        .padding(.leading, hasText ? Metrics.s3 + Metrics.s0_5 : Metrics.s3)
        .padding(.trailing, hasText ? Metrics.s3 + Metrics.s0_5 : Metrics.s3)
        .padding(.top, hasAttachments ? Metrics.s3 : Metrics.s2_5)
        .padding(.bottom, hasText ? Metrics.s2_5 : Metrics.s3)
        .background(shape.fill(Palette.bg0).overlay(shape.fill(Palette.bubbleBg)))
        .contentShape(shape)
        .opacity(Metrics.queuedBubble)
      }
    }
  }
}

/// The system pasteboard where there is one (the macOS test build has no UIKit)
enum UIPasteboardBridge {
  static func copy(_ text: String) {
    #if canImport(UIKit)
    UIPasteboard.general.string = text
    #endif
  }
}
