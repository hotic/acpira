#if os(iOS)
import AcpiraModels
import SwiftUI
import Testing
import UIKit
@testable import AcpiraUI

@MainActor @Suite(.serialized) struct TranscriptInitialPositionTests {
  /// Production layout initial pre-positioning: an empty initial snapshot must not consume the one-shot initial bottom
  /// positioning, a long thread landing next opens at its tail without leaving the reader at top, and once the reader
  /// scrolls into history a width change preserves their history anchor rather than jumping back to the bottom.
  @Test func productionLayoutEmptyToLongAndHistoryPreservation() async throws {
    let control = TranscriptControl()
    control.updateViewport(CGRect(x: 0, y: 100, width: 402, height: 600), animated: false)
    let host = UIHostingController(rootView: TranscriptCollection(items: [], control: control, motion: false) { _ in })
    host.safeAreaRegions = []
    let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 402, height: 874))
    window.rootViewController = host
    window.makeKeyAndVisible()
    defer { window.isHidden = true; window.rootViewController = nil }
    host.view.layoutIfNeeded()
    try await Task.sleep(for: .milliseconds(80))
    let view = try #require(control.view)
    #expect(view.allowEstimatedInitialBottom)

    let items = (0..<28).map { index in
      ThreadItem(id: "u\(index)", kind: .user(UserTurn(text: "Prompt \(index): " + String(repeating: "history text ", count: 14)),
                                              index: index, editable: false, goal: false), exchange: index)
    }
    host.rootView = TranscriptCollection(items: items, control: control, motion: false) { _ in }
    host.view.layoutIfNeeded()
    try await Task.sleep(for: .milliseconds(200))
    view.layoutIfNeeded()
    #expect(view.maintainsBottomAnchor)
    #expect(view.distanceToEnd <= 2)
    #expect(view.visibleCells.contains { view.indexPath(for: $0)?.item == items.count - 1 })

    // Scroll into history and trigger a width change: must stay in history instead of re-running initial bottom jump.
    view.maintainsBottomAnchor = false
    view.contentOffset.y = 0
    view.layoutIfNeeded()
    let distanceBefore = view.distanceToEnd
    #expect(distanceBefore > 500)
    window.frame = CGRect(x: 0, y: 0, width: 390, height: 874)
    host.view.layoutIfNeeded()
    try await Task.sleep(for: .milliseconds(120))
    view.layoutIfNeeded()
    #expect(!view.maintainsBottomAnchor)
    #expect(view.distanceToEnd > 400)
  }

  /// Production layout short thread with `earlier != nil` still requests earlier history once real layout measures short.
  @Test func productionLayoutShortThreadStillFillsEarlier() async throws {
    let control = TranscriptControl()
    var fills = 0
    let items = [
      ThreadItem(id: ThreadItem.earlierID, kind: .earlier(loading: false), exchange: 0),
      ThreadItem(id: "u1", kind: .user(UserTurn(text: "Short prompt"), index: 1, editable: false, goal: false), exchange: 1),
    ]
    let host = UIHostingController(rootView: TranscriptCollection(items: items, control: control, motion: false,
                                                                  earlier: ViewEarlier(turns: 1, blocks: 0),
                                                                  fillEarlier: { fills += 1 }) { _ in })
    host.safeAreaRegions = []
    let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 402, height: 874))
    window.rootViewController = host
    window.makeKeyAndVisible()
    defer { window.isHidden = true; window.rootViewController = nil }
    host.view.layoutIfNeeded()
    try await Task.sleep(for: .milliseconds(250))
    let view = try #require(control.view)
    view.layoutIfNeeded()
    #expect(view.contentSize.height < view.room)
    #expect(fills > 0)
  }
}
#endif
