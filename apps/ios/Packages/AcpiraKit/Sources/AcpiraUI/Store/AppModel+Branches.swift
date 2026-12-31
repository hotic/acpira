import AcpiraDesign
import AcpiraModels
import Foundation
#if canImport(UIKit)
import UIKit
#endif

extension SessionLinks {
  /// shared/sessionLinks.ts roundOfTurn. A trimmed window from an old engine has no reliable round offset.
  static func replyLink(_ view: SessionView, at index: Int) -> String {
    link(view.id, locator: Locator(turn: rounds(view)[safe: index - view.turnBase]))
  }

  /// A negative index asks for the previous history window, including any missing start of this round.
  static func linkedIndex(_ view: SessionView, round: Int) -> Int? {
    if view.turnBase > 0, round <= (view.earlier?.rounds ?? Int.max) { return -1 }
    let numbers = rounds(view)
    if (view.earlier?.blocks ?? 0) > 0, numbers.first == round { return -1 }
    return numbers.firstIndex(of: round).map { view.turnBase + $0 }
  }

  private static func rounds(_ view: SessionView) -> [Int] {
    guard view.turnBase == 0 || view.earlier?.rounds != nil else { return [] }
    var round = view.earlier?.rounds ?? 0
    var afterUser = view.earlier?.afterUser == true
    return view.turns.map { turn in
      switch turn {
      case .user(let user):
        if user.auto != true || round == 0 { round += 1 }
        afterUser = true
      case .agent:
        if !afterUser || round == 0 { round += 1 }
        afterUser = false
      }
      return round
    }
  }
}

extension AppModel {
  func settledReply(_ id: String, _ index: Int) -> AgentTurn? {
    guard let view = views[id], !(view.running && index == view.turnCount - 1),
          case .agent(let reply)? = view.turns[safe: index - view.turnBase] else { return nil }
    return reply
  }

  func branchQuote(_ id: String, index: Int, agent: AgentId, text: String) {
    guard supportsForkBranch, settledReply(id, index) != nil, !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return }
    fork(id, through: index, agent: agent, branch: true) { [weak self] child in
      // A fork has no request id. Only the confirmed child may receive the selection.
      guard let self, let origin = self.views[child]?.forkedFrom, origin.sessionId == id, origin.turnIndex == index else { return }
      self.quote(child, text)
      self.path.append(.chat(child))
    }
  }

  func handoffParent(_ id: String, _ index: Int) -> String? {
    guard let item = summary(id), let reply = settledReply(id, index), let stop = reply.stop,
          stop != .error, stop != .cancelled, index > (views[id]?.forkedFrom?.turnIndex ?? -1) else { return nil }
    // Detach clears the summary's links even if the copied transcript still has a fork boundary.
    let direct = item.sideChatOf ?? (item.branchOf != nil ? views[id]?.forkedFrom?.sessionId : nil)
    return [direct, item.branchOf].compactMap { $0 }.first { $0 != id && summary($0) != nil }
  }

  func directHandoff(_ id: String, _ index: Int) -> Bool {
    guard live, current, settings?.sideHandoffMode == "send", let child = summary(id),
          let target = handoffParent(id, index), let parent = summary(target) else { return false }
    // The host can deliver directly only within one engine. A local-run SSH folder still uses the local engine.
    if child.remoteRun != true { return parent.remoteRun != true && views[id]?.remoteAuth == nil }
    guard parent.remoteRun == true, child.remoteSideChat == true, parent.remoteSideChat == true,
          let alias = RemoteFolder.parse(child.cwd)?.alias else { return false }
    return alias == RemoteFolder.parse(parent.cwd)?.alias && views[id]?.remoteAuth?.sideChat != false
  }

  func handoff(_ id: String, index: Int, text: String, direct: Bool) {
    guard let view = views[id], let parent = handoffParent(id, index),
          !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return }
    if direct && directHandoff(id, index) {
      guard pendingHandoff == nil else { return }
      let request = UUID().uuidString
      pendingHandoff = (request, id, parent)
      post(.sideChat(sessionId: parent, requestId: request, op: SideHandoff(id: id, turnIndex: index, text: text)))
      Task { [weak self] in
        try? await Task.sleep(for: EngineLink.askTimeout)
        self?.handoffAnswered(request, error: t("panel.error.timeout"))
      }
      return
    }
    let source = t("sideChat.from")
    let title = view.title.trimmingCharacters(in: .whitespacesAndNewlines)
    let context = TextContext(sourceId: "acpira.sideChat", sourceName: source, uri: SessionLinks.replyLink(view, at: index))
    let blob = Data(text.utf8).base64EncodedString()
    let draft = draft(for: parent)
    if !draft.staged.contains(where: {
      guard case let .text(data, _, origin) = $0 else { return false }
      return data == blob && origin?.sourceId == context.sourceId && origin?.uri == context.uri
    }) {
      draft.staged.append(.text(blob: blob, name: title.isEmpty ? source : title, context: context))
    }
    returnToParent(parent)
  }

  func handoffAnswered(_ request: String, error: String?) {
    guard let pending = pendingHandoff, pending.request == request else { return }
    pendingHandoff = nil
    if let error { show(error, icon: .triangleAlert); return }
    if path.last == .chat(pending.child) { returnToParent(pending.parent) }
    show(t("sideChat.sent"))
  }

  private func returnToParent(_ parent: String) {
    if let at = path.lastIndex(of: .chat(parent)) { path.removeSubrange((at + 1)...) }
    else { path.append(.chat(parent)) }
  }
}

#if canImport(UIKit)
extension AppModel {
  /// Shared by the collection's whole-block menu and UIKit's range-selection menu.
  func branchMenu(_ id: String, index: Int, text: String, dismiss: @escaping () -> Void) -> [UIMenuElement] {
    guard let view = views[id], settledReply(id, index) != nil, !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return [] }
    var items: [UIMenuElement] = []
    let session = summary(id)
    if supportsForkBranch, session?.sideChatOf.flatMap({ summary($0) }) == nil, session?.branchOf.flatMap({ summary($0) }) == nil {
      let targets = forkTargets(agents, current: view.agent).filter { $0.available != false }
      let label = t("quote.sideChat")
      let icon = UIImage(systemName: "arrow.turn.down.right")
      let choices = targets.map { agent in
        UIAction(title: targets.count == 1 ? label : agent.name, image: targets.count == 1 ? icon : nil) { [weak self] _ in
          dismiss()
          self?.branchQuote(id, index: index, agent: agent.id, text: text)
        }
      }
      if choices.count > 1 { items.append(UIMenu(title: label, image: icon, children: choices)) }
      else { items.append(contentsOf: choices) }
    }
    if handoffParent(id, index) != nil {
      let direct = directHandoff(id, index)
      let label = t(direct ? "sideChat.excerpt" : "sideChat.excerptToComposer")
      items.append(UIAction(title: label, image: UIImage(systemName: "arrow.turn.up.left")) { [weak self] _ in
        dismiss()
        self?.handoff(id, index: index, text: text, direct: direct)
      })
    }
    return items
  }
}
#endif
