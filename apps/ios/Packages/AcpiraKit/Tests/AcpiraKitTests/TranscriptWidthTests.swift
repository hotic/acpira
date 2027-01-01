#if os(iOS)
import AcpiraDesign
import AcpiraModels
import SwiftUI
import Testing
import UIKit
@testable import AcpiraUI

@MainActor @Suite(.serialized) struct TranscriptWidthTests {
  enum Scenario: String, CaseIterable {
    case subagentReturn, sessionSearch, commandReceipt, permission, flatPermission
    case searchHit, fetchHit, subagentTitle, noticeWithoutDetails, attachment, codeAndTable
    case login, loginWithCopy, longLogin, rigidColumnChild
    case imageOnlyBubble, quoteOnlyBubble, attachmentTextBubble
  }

  @Test(arguments: Scenario.allCases, [320.0, 402.0, 471.0, 768.0])
  func externalTextDoesNotWidenTheTranscript(scenario: Scenario, width: Double) async throws {
    let long = String(repeating: "long-external-name-", count: 12)
    let content: AnyView
    switch scenario {
    case .subagentReturn:
      content = AnyView(SubagentReturns(reports: [SubagentReport(name: long, agent: "claude", asks: false, line: "Completed")]))
    case .sessionSearch:
      let block: ToolCallBlock = try decode([
        "id": "search", "kind": "search", "verb": "Search sessions", "status": "completed", "verbKey": "verb.searchSessions",
        "target": "acpira://session/example \(long)",
      ])
      content = AnyView(ToolCallView(block: block))
    case .commandReceipt:
      let turn: AgentTurn = try decode([
        "blocks": [], "stop": "end_turn", "command": ["name": "model", "options": [["name": "Model", "value": long]]],
      ])
      content = AnyView(AgentMessage(turn: turn, running: false))
    case .permission, .flatPermission:
      let block: PermissionBlock = try decode([
        "id": "permission", "title": long,
        "options": [["id": "allow", "kind": "allow_once", "label": long],
                    ["id": "other", "kind": scenario == .flatPermission ? "allow_once" : "reject_once", "label": long]],
      ])
      content = AnyView(PermissionCard(block: block))
    case .searchHit, .fetchHit:
      content = AnyView(ResultList(items: ["https://\(String(repeating: "very-long-host.", count: 12))com/path"],
                                   kind: scenario == .searchHit ? .search : .fetch))
    case .subagentTitle:
      let node: SubagentSummary = try decode([
        "id": "child", "title": long, "state": "completed", "announcedAt": 1,
      ])
      content = AnyView(SubagentRow(node: node))
    case .noticeWithoutDetails:
      let block: NoticeBlock = try decode(["id": "notice", "severity": "warning", "title": long])
      content = AnyView(NoticeRow(block: block))
    case .login, .loginWithCopy, .longLogin:
      var session: SessionView = try decode([
        "id": "login", "agent": "external", "status": "auth_required",
        "authMethods": [["id": "browser", "name": scenario == .longLogin ? long : "用 Factory 账号登录（浏览器）"],
                        ["id": "key", "name": "用 FACTORY_API_KEY"]],
      ])
      if scenario == .loginWithCopy { session.error = "Authentication required" }
      // Measure the actual card before the column's containment, so clipping cannot pass for reflow.
      content = AnyView(SessionNotice(session: session))
    case .rigidColumnChild:
      // An inset with an uncooperative child must not change the width proposed to the thread.
      content = AnyView(Color.clear.safeAreaInset(edge: .bottom) {
        Text(verbatim: long).fixedSize().readableWidth()
      })
    case .attachment:
      content = AnyView(TurnAttachments(attachments: [.file(uri: "file:///tmp/\(long).txt", name: long)]))
    case .imageOnlyBubble:
      content = AnyView(UserMessageCard(turn: UserTurn(text: "", attachments: [.image(blob: nil, mimeType: "image/png", name: "photo.png")])))
    case .quoteOnlyBubble:
      content = AnyView(UserMessageCard(turn: UserTurn(text: "", attachments: [.quote(text: long, comment: "看看这里")])))
    case .attachmentTextBubble:
      content = AnyView(UserMessageCard(turn: UserTurn(
        text: "请结合附件修改这个样式 \(long)",
        attachments: [.quote(text: "selected", comment: "comment"), .file(uri: "file:///tmp/\(long).txt", name: long)])))
    case .codeAndTable:
      content = AnyView(Prose(markdown: "```\n\(long)\n```\n\n| Column |\n| --- |\n| `\(long)` |"))
    }
    let host = UIHostingController(rootView: content.environment(\.motionEnabled, false))
    host.safeAreaRegions = []
    let window = UIWindow(frame: CGRect(x: 0, y: 0, width: width, height: 874))
    window.rootViewController = host
    window.makeKeyAndVisible()
    defer { window.isHidden = true; window.rootViewController = nil }
    host.view.layoutIfNeeded()
    try await Task.sleep(for: .milliseconds(100))
    let measured = host.sizeThatFits(in: CGSize(width: width, height: UIView.layoutFittingExpandedSize.height))
    #expect(measured.width <= width + 0.5, "\(scenario): \(measured.width) exceeds \(width)")
  }

  // The old grid measured six single lines, then wrapped the last two rows during placement.
  // The horizontal scroll view centred the taller table, cutting off both the header and the last line.
  @Test func tableHeightIncludesWrappedRows() throws {
    let table = Prose(markdown: """
      | 验证项目 | 结果 |
      | --- | --- |
      | 文字淡入中途 | ✅ 像素差 0 |
      | 文字淡入完成 | ✅ 像素差 0 |
      | 向上滚动阅读历史 | ✅ 像素差 0 |
      | 阅读历史时继续输出 | ✅ 像素差 0 |
      | 滚动位置、内容高度 | ✅ 完全一致 |
      """)
    func height(at width: CGFloat) throws -> CGFloat {
      let room = LayoutRoom(size: CGSize(width: width + 2 * (Metrics.threadInset + Metrics.pad), height: 874))
      let host = UIHostingController(rootView: table.environment(\.room, room).fixedSize(horizontal: false, vertical: true))
      host.safeAreaRegions = []
      let window = UIWindow(frame: CGRect(x: 0, y: 0, width: width, height: room.size.height))
      window.rootViewController = host
      window.isHidden = false
      defer { window.isHidden = true; window.rootViewController = nil }
      host.view.layoutIfNeeded()
      func scroller(in view: UIView) -> UIScrollView? {
        if let scroll = view as? UIScrollView { return scroll }
        for child in view.subviews { if let scroll = scroller(in: child) { return scroll } }
        return nil
      }
      let scroll = try #require(scroller(in: host.view))
      #expect(scroll.contentSize.height <= scroll.bounds.height + 0.5)
      return scroll.bounds.height
    }
    let wide = try height(at: 356)
    let narrow = try height(at: 310)
    #expect(abs(narrow - wide - 2 * WebType.text2.lineHeight) <= 0.5)
  }

  @Test func userBubbleWrapsAttachmentOnlyPrompts() throws {
    func measure(_ view: some View, width: CGFloat = 402) -> CGSize {
      let host = UIHostingController(rootView: view.environment(\.motionEnabled, false))
      host.safeAreaRegions = []
      let window = UIWindow(frame: CGRect(x: 0, y: 0, width: width, height: 874))
      window.rootViewController = host
      window.makeKeyAndVisible()
      defer { window.isHidden = true; window.rootViewController = nil }
      host.view.layoutIfNeeded()
      return host.sizeThatFits(in: CGSize(width: width, height: UIView.layoutFittingExpandedSize.height))
    }

    let imageOnly = measure(UserMessageCard(turn: UserTurn(text: "", attachments: [
      .image(blob: nil, mimeType: "image/png", name: "shot.png"),
    ])))
    #expect(abs(imageOnly.height - (Metrics.thumb + Metrics.s3 * 2)) <= 0.5)

    let quoteOnly = measure(UserMessageCard(turn: UserTurn(text: "", attachments: [
      .quote(text: "quoted reply", comment: "请按这个改"),
    ])))
    #expect(abs(quoteOnly.height - (WebMetrics.ctlSm + Metrics.s3 * 2)) <= 0.5)

    let unknownOnly = measure(UserMessageCard(turn: UserTurn(text: "", attachments: [.unknown])))
    #expect(unknownOnly.height <= 0.5)

    let queuedImage = measure(QueueBubble(
      item: QueuedPrompt(id: "q1", text: "", attachments: [.image(blob: nil, mimeType: "image/png", name: "shot.png")]),
      steer: false, onSend: {}, onEdit: {}, onRemove: {}))
    #expect(abs(queuedImage.height - (Metrics.thumb + Metrics.s3 * 2)) <= 0.5)
  }

  private func decode<T: Decodable>(_ object: [String: Any]) throws -> T {
    try JSONDecoder().decode(T.self, from: JSONSerialization.data(withJSONObject: object))
  }
}
#endif
