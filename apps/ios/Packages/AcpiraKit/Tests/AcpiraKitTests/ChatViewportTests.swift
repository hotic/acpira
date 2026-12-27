#if os(iOS)
import AcpiraDesign
import AcpiraFixtures
import AcpiraModels
import SwiftUI
import Testing
import UIKit
@testable import AcpiraUI

/// A card can fit in isolation yet push the entire navigation detail past both edges through a safe-area inset.
/// Read the native frames in the mounted page, not the size of a SwiftUI frame wrapped around it. Code and table
/// scrollers may pan internally; the transcript itself and the composer's resting frame must stay on their edges.
@MainActor @Suite(.serialized) struct ChatViewportTests {
  nonisolated private static let login = "two-login-methods"
  nonisolated static let scenarios = Fixtures.sessionNames + [login]

  @Test(arguments: scenarios, [320.0, 471.0])
  func pageEdges(fixture: String, width: Double) async throws {
    var session = try #require(Fixtures.session(fixture == Self.login ? "login" : fixture))
    if fixture == Self.login {
      // External labels are verbatim in every locale. A plan and two sign-in methods coexist on a restored session.
      session.agent = "external"
      session.error = nil
      session.authMethods = try JSONDecoder().decode([AuthMethodInfo].self, from: Data(#"[{"id":"browser","name":"用 Factory 账号登录（浏览器）"},{"id":"key","name":"用 FACTORY_API_KEY"}]"#.utf8))
      session.turns = try #require(Fixtures.session("queued")).turns
    }
    let model = AppModel(blank: .current([]))
    model.views[session.id] = session
    let page = NavigationStack { ChatScreen(id: session.id) }
      .environment(model)
      .environment(\.motionEnabled, false)
    let host = UIHostingController(rootView: page)
    host.safeAreaRegions = []
    let window = UIWindow(frame: CGRect(x: 0, y: 0, width: width, height: 874))
    window.rootViewController = host
    window.isHidden = false
    defer { window.isHidden = true; window.rootViewController = nil }
    host.view.layoutIfNeeded()
    await Task.yield()
    host.view.layoutIfNeeded()

    let thread = try #require(first(TranscriptCollectionView.self, in: host.view, children: \.subviews))
    let composer = try #require(first(BarHandoffController.self, in: host, children: \.children))
    let viewport = host.view.bounds
    #expect(abs(viewport.width - width) <= 0.5)
    checkEdges(thread, within: host.view, expected: viewport, name: "transcript")
    #expect(thread.contentSize.width <= viewport.width + 0.5, "The transcript itself scrolls horizontally: \(thread.contentSize)")
    let margin = max(0, (width - Metrics.contentW) / 2) + Metrics.pad
    checkEdges(composer.view, within: host.view, expected: viewport.insetBy(dx: margin, dy: 0), name: "composer")
  }

  @Test func turnLinkReleasesBottomFollowOnTheCurrentChat() async throws {
    let session = try #require(Fixtures.session("showcase"))
    let model = AppModel(blank: .current([]))
    model.views[session.id] = session
    model.path = [.chat(session.id)]
    let page = NavigationStack { ChatScreen(id: session.id) }.environment(model).environment(\.motionEnabled, false)
    let host = UIHostingController(rootView: page)
    let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 390, height: 640))
    window.rootViewController = host
    window.isHidden = false
    defer { window.isHidden = true; window.rootViewController = nil }
    host.view.layoutIfNeeded()
    let thread = try #require(first(TranscriptCollectionView.self, in: host.view, children: \.subviews))
    let prompt = try #require(thread.readerIndexPath?("u0"))
    #expect(!thread.indexPathsForVisibleItems.contains(prompt))
    let url = try #require(URL(string: "acpira://session/\(session.id)?turn=1"))
    #expect(model.openLink(url))
    for _ in 0..<100 where model.linkedTurn != nil {
      try await Task.sleep(for: .milliseconds(10))
      host.view.layoutIfNeeded()
    }
    #expect(model.linkedTurn == nil)
    #expect(thread.indexPathsForVisibleItems.contains(prompt))
    #expect(!thread.maintainsBottomAnchor)
  }

  private func checkEdges(_ view: UIView, within page: UIView, expected: CGRect, name: String) {
    let actual = view.convert(view.bounds, to: page)
    #expect(abs(actual.minX - expected.minX) <= 0.5 && abs(actual.maxX - expected.maxX) <= 0.5,
            "\(name) edges \(actual.minX)...\(actual.maxX), expected \(expected.minX)...\(expected.maxX)")
  }

  private func first<Node, Match>(_ type: Match.Type, in node: Node, children: KeyPath<Node, [Node]>) -> Match? {
    if let match = node as? Match { return match }
    for child in node[keyPath: children] {
      if let found = first(type, in: child, children: children) { return found }
    }
    return nil
  }
}
#endif
