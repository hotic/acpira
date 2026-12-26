import AcpiraDesign
import AcpiraModels
import SwiftUI

// chat/subagents/SubagentInspector.tsx as a pushed page: one delegated child's transcript, read-only. The delegated
// task is the child's prompt, so it heads the page as a user card; the child's turns follow with the main thread's
// views. Nothing here steers the session: no composer, no prompt, edit, retry or fork. The child's own approval and
// question cards answer through the parent session, and a running child the agent lets stop has "Request stop" in the
// bar's menu. The page follows exactly one child: it observes once the parent's view is here and stops on disappear
// (SubagentFeed).

struct SubagentInspector: View {
  let session: String
  let id: String
  @Environment(AppModel.self) private var model

  var body: some View {
    Group {
      if let root = model.views[session], let node = root.subagents?.first(where: { $0.id == id }) {
        page(root, node)
      } else {
        // The parent's view still on its way (a page opened from launch), or the child gone with an edit
        Palette.bg0.ignoresSafeArea()
      }
    }
    // Observed once the parent's view is here, as the web observes only the active session's child: an observe the
    // engine reads before it shows the session has no transcript to answer with, and is not answered later. A parent
    // carried over a reconnect counts once the new wire shows it
    .task(id: model.shown(session)) {
      if model.shown(session) { model.observeSubagent(session, id) }
    }
    .onDisappear { model.unobserveSubagent(session, id) }
  }

  private func page(_ root: SessionView, _ node: SubagentSummary) -> some View {
    let agent = node.harness?.agent ?? root.agent
    let transcript = model.subagentTranscript(session, id)
    let cancelable = node.state == .running && node.controls.cancel
    return InspectorThread(view: childView(root, node, transcript), node: node, loaded: transcript != nil)
      .safeAreaInset(edge: .bottom, spacing: 0) {
        // The child's open question: the parent's dock does not show it on the phone, so its card sits here
        if let question = node.question {
          QuestionCard(block: question) { model.answer(session, question: question.id, answers: $0, skipped: $1) }
            .id(question.id)
            .padding(.horizontal, Metrics.pad)
            .readableWidth()
            .padding(.bottom, Metrics.s2)
        }
      }
      .topFade()
      .background(Palette.bg0)
      .navigationTitle(subagentTitle(node))
      .navigationSubtitleIfAvailable(statusLabel(node))
      .navigationBarTitleDisplayModeInline()
      .backWithoutTitle()
      .toolbar {
        if cancelable {
          ToolbarItem(placement: .primaryAction) {
            Menu {
              Button(role: .destructive) { model.cancelSubagent(session, id) } label: {
                Label(t(node.cancelRequested == true ? "subagents.cancelling" : "subagents.cancel"), systemImage: "stop.circle")
              }
              .disabled(node.cancelRequested == true)
            } label: {
              Image(systemName: "ellipsis")
            }
            .barButtonBase()
            .accessibilityLabel(Text(web: t("session.more")))
          }
        }
      }
      .environment(\.subagentTranscript, true)
      // A diff's whole files are asked for in the child's own transcript
      .environment(\.diffSource, model.live ? { [model, session, id] in await model.diffSource(session, $0, subagentId: id) } : nil)
      .environment(\.agentAccent, Palette.accent(for: agent))
      .environment(\.chatAgent, model.agent(agent))
      // Only the child's cards act, through the parent session; everything else is left at its no-op default
      .environment(\.sessionActions, SessionActions(
        permission: { model.choosePermission(session, block: $0, option: $1) },
        answer: { model.answer(session, question: $0, answers: $1, skipped: $2) },
        toast: { model.show($0, icon: $1) }))
      .modifier(MediaLayer(session: root.id, loader: model.media, subagent: id))
  }

  /// The child as a session the transcript views can draw: the task as its opening prompt (unless the turns carry it), then its turns
  private func childView(_ root: SessionView, _ node: SubagentSummary, _ transcript: SubagentTranscript?) -> SessionView {
    // A summoned round's transcript is its whole thread, each round led by its task: no second copy on top (and none
    // above a later round's earlier rounds before the push lands). A Claude run resumed by SendMessage (a session node
    // with a sidechain id) reads the same way
    let taskInTurns: Bool
    let resumed = node.visibility == .session && node.peer.sidechainId != nil
    if node.harness != nil || resumed {
      if let first = transcript?.turns.first, case .user = first { taskInTurns = true } else { taskInTurns = transcript == nil && (node.harness.map { $0.round > 1 } ?? true) }
    } else {
      taskInTurns = false
    }
    let task = taskInTurns ? [] : node.task.map { [Turn.user(UserTurn(text: $0))] } ?? []
    return SessionView(id: "subagent:\(node.id)", agent: node.harness?.agent ?? root.agent, title: subagentTitle(node),
                       cwd: root.cwd, turns: task + (receiptOnly(node) ? [] : transcript?.turns ?? []),
                       running: !receiptOnly(node) && transcript?.running == true)
  }
}

/// The child's rows in order: the transcript turns followed by the inspector's loading row, receipt/nested result, and
/// disconnected note. Long results slice into regular `.replyPiece` cells so large outputs virtualize without nesting
/// a lazy stack inside a collection cell.
@MainActor
func inspectorItems(view: SessionView, node: SubagentSummary, loaded: Bool,
                    wholeTurns: Set<Int>? = nil, liveSplits: LiveReplySplits? = nil,
                    hidden: Set<StepKind> = []) -> [ThreadItem] {
  var items = threadItems(view, wholeTurns: wholeTurns, liveSplits: liveSplits, hidden: hidden)
  let receipt = receiptOnly(node)
  let empty = !view.turns.contains { if case .agent = $0 { true } else { false } }
  let loading = !receipt && (!loaded || (empty && node.state == .running))
  // The result the parent received: all a receipt node has, a nested child's closing word, and what is left of a
  // settled child with no process of its own (a summoned round that never started)
  let result = receipt || node.visibility == .nested || (loaded && empty && node.state != .running) ? node.result : nil
  let exchange = items.last?.exchange ?? 0

  if loading {
    items.append(ThreadItem(id: ThreadItem.subagentLoadingID, kind: .subagentLoading,
                            exchange: exchange, top: items.isEmpty ? 0 : WebMetrics.msgGap))
  }
  if let result {
    let slices = ReplyPieces.sliceText(TextBlock(markdown: result))
    items.append(ThreadItem(id: ThreadItem.subagentResultHeaderID, kind: .subagentResultHeader,
                            exchange: exchange, top: items.isEmpty ? 0 : WebMetrics.msgGap))
    for piece in slices {
      items.append(ThreadItem(
        id: "sr.\(piece.id)",
        kind: .replyPiece(segments: piece.segments, images: piece.images, turnIndex: -1, canTapActions: false),
        exchange: exchange,
        top: piece.id == 0 ? Metrics.s1 : (piece.inList ? Metrics.s2 : Metrics.gap)))
    }
  }
  if node.state == .disconnected {
    items.append(ThreadItem(id: ThreadItem.subagentDisconnectedID, kind: .subagentDisconnected,
                            exchange: exchange, top: items.isEmpty ? 0 : WebMetrics.msgGap))
  }
  return items
}

/// The child's thread: the main thread's views and its stick-to-bottom following (ChatScreen's `Thread`), with what
/// the inspector adds around the turns: the loading row, a receipt node's result, a nested child's result,
/// the note on a child whose outcome never arrived. On iOS the rows sit in `TranscriptCollection` (`UICollectionView`):
/// SwiftUI's `ScrollView` + `ThreadContent` (`LazyVStack` above a non-lazy last exchange) misplaces earlier rounds'
/// children on top of the final exchange when a multi-round transcript lands asynchronously.
private struct InspectorThread: View {
  let view: SessionView
  let node: SubagentSummary
  /// The first push arrived (receipt nodes never get one: their task and result are all there is)
  var loaded: Bool
  #if os(iOS)
  @Environment(\.motionEnabled) private var motion
  @Environment(\.processPrefs) private var processPrefs
  @State private var gate = QuietGate()
  @State private var control = TranscriptControl()
  @State private var liveSplits = LiveReplySplits()
  #else
  @State private var position = ScrollPosition(edge: .bottom)
  @State private var follow = true
  /// `follow` for the folds (`threadFollowing`): a process fold's window and automatic close hold while the reader is away
  @State private var following = ObservedFlag(true)
  @State private var dragging = false
  /// Rows mounting while the reader scrolls skip their entrance (`ScrollGesture`)
  @State private var gesture = ScrollGesture()
  @State private var offset = ScrollOffset()
  #endif

  var body: some View {
    #if os(iOS)
    let quiet = gate.isQuiet(session: view, catchingUp: !loaded, liveStream: loaded)
    let control = control
    let view = view
    let splits = liveSplits
    // Subscribe only to frozen-row promotions, matching ChatScreen's `Thread`
    let _ = splits.revision
    let whole = splits.note(view)
    let items = inspectorItems(view: view, node: node, loaded: loaded, wholeTurns: whole, liveSplits: splits,
                               hidden: processPrefs.hidden)
    GeometryReader { proxy in
      TranscriptViewport(safe: proxy.frame(in: .global), control: control)
    }
    .background {
      TranscriptCollection(items: items, control: control, liveSplits: splits, motion: motion) { values in
        values.applyThread(view, quiet: quiet)
        values.holdScroll = control.holdScroll
        values.scrollGesture = control.gesture
        values.threadFollowing = control.following
        values.foldMemory = control.folds
        values.turnReveal = control.reveal
        values.liveReplySplits = splits
      }
      .ignoresSafeArea(.container, edges: .vertical)
    }
    .id(view.id)
    #else
    let receipt = receiptOnly(node)
    let empty = !view.turns.contains { if case .agent = $0 { true } else { false } }
    let loading = !receipt && (!loaded || (empty && node.state == .running))
    // The result the parent received: all a receipt node has, a nested child's closing word, and what is left of a
    // settled child with no process of its own (a summoned round that never started)
    let result = receipt || node.visibility == .nested || (loaded && empty && node.state != .running) ? node.result : nil
    ScrollView(.vertical) {
      VStack(alignment: .leading, spacing: 0) {
        ThreadContent(session: view, catchingUp: !loaded, liveStream: loaded)
          .environment(\.holdScroll, hold)
          .environment(\.scrollGesture, gesture)
          .environment(\.threadFollowing, following)
        if loading || result != nil || node.state == .disconnected {
          VStack(alignment: .leading, spacing: WebMetrics.msgGap) {
            if loading {
              // Led by the Orb and labelled like a working turn's head, which takes its place once the turns arrive
              Row { Orb() } content: { RowLabel(t("subagents.loading"), shimmer: true) }
            }
            if let result { ResultSection(markdown: result) }
            if node.state == .disconnected {
              Row { LeadIcon(.unplug) } content: {
                Text(web: t("subagents.disconnectedNote")).foregroundStyle(Palette.fg3)
                  .fixedSize(horizontal: false, vertical: true)
              }
            }
          }
          .textStyle(WebType.text2)
          .padding(.horizontal, Metrics.s1 + Metrics.pad)
          .padding(.bottom, WebMetrics.msgGap)
          // Below every fold of the thread: moved as one piece while one opens (`ThreadItemView`)
          .geometryGroup()
        }
      }
      // The result lines up with the transcript in a wide window
      .readableWidth()
    }
    .scrollIndicators(.hidden)
    .scrollPosition($position)
    .defaultScrollAnchor(.bottom, for: .initialOffset)
    .defaultScrollAnchor(.top, for: .alignment)
    .onScrollPhaseChange { _, phase, context in
      let wasDragging = dragging
      dragging = phase == .interacting || phase == .tracking || phase == .decelerating
      gesture.active = dragging
      // Release immediately, even when streamed growth already changed atBottom before the gesture (Thread).
      if dragging {
        follow = false
      } else if wasDragging, phase == .idle {
        let g = context.geometry
        follow = g.gapBelow <= Metrics.s2
      }
    }
    // Stick to the bottom while the child streams, as the main thread does; dragging away releases the follow
    .onScrollGeometryChange(for: CGFloat.self) { $0.contentSize.height } action: { old, new in
      guard view.running, follow, !dragging, new > old else { return }
      position.scrollTo(edge: .bottom)
    }
    .onScrollGeometryChange(for: CGFloat.self) { $0.contentOffset.y + $0.contentInsets.top } action: { _, y in offset.y = y }
    .onChange(of: follow) { _, now in following.value = now }
    #endif
  }

  #if !os(iOS)
  /// A fold about to move keeps the tapped row in place unless the thread follows a streaming child (`TranscriptControl.hold`)
  private var hold: HoldScroll {
    let pinned = view.running && follow
    let position = $position, offset = offset
    return HoldScroll {
      guard !pinned else { return }
      position.wrappedValue.scrollTo(y: offset.y)
    }
  }
  #endif
}

#if !os(iOS)
/// The result the parent received, under a caption, as prose
private struct ResultSection: View {
  let markdown: String

  var body: some View {
    VStack(alignment: .leading, spacing: Metrics.s1) {
      Text(web: t("subagents.result")).textStyle(WebType.text3).foregroundStyle(Palette.fg3)
      StreamProse(block: TextBlock(markdown: markdown))
    }
  }
}
#endif
