#if os(iOS)
import AcpiraModels
import AcpiraSync
import Foundation
import SwiftUI
import Synchronization
import Testing
import UIKit
@testable import AcpiraUI

@MainActor @Suite(.serialized) struct SessionListScrollTests {
  private func findScrollView(in view: UIView) -> UIScrollView? {
    if let scroll = view as? UIScrollView { return scroll }
    for sub in view.subviews {
      if let found = findScrollView(in: sub) { return found }
    }
    return nil
  }

  private func visibleSearchField(in view: UIView) -> UIView? {
    if view is UISearchTextField, !view.isHidden, view.alpha > 0.01, view.bounds.height > 0 {
      var ancestor: UIView? = view.superview
      var hidden = false
      while let v = ancestor {
        if v.isHidden || v.alpha <= 0.01 { hidden = true; break }
        ancestor = v.superview
      }
      if !hidden { return view }
    }
    for sub in view.subviews {
      if let found = visibleSearchField(in: sub) { return found }
    }
    return nil
  }

  private func makeSummaries(count: Int) -> [SessionSummary] {
    (0..<count).map { i in
      let day = String(format: "%02d", max(1, 28 - i / 2))
      return try! JSONDecoder().decode(SessionSummary.self, from: Data("""
        {"id":"s-\(i)","title":"Session \(i)","agent":"claude","cwd":"/project-\(i % 4)","updatedAt":"2026-01-\(day)T12:00:00Z"}
        """.utf8))
    }
  }

  @MainActor @Observable final class Harness {
    var model: AppModel
    var pairing: PairingModel?
    var now = Date()
    var syncing = false

    init(model: AppModel, pairing: PairingModel?) {
      self.model = model
      self.pairing = pairing
    }
  }

  private struct HarnessView: View {
    let harness: Harness

    var body: some View {
      NavigationStack(path: Bindable(harness.model).path) {
        SessionListScreen()
          .navigationDestination(for: Route.self) { _ in EmptyView() }
      }
      .environment(harness.model)
      .environment(\.pairing, harness.pairing)
      .environment(\.now, harness.now)
      .environment(\.syncing, harness.syncing)
      .environment(\.motionEnabled, false)
    }
  }

  @Test func preservesScrollOffsetAcrossReconnectAndTransientOfflineCover() async throws {
    UserDefaults.standard.set(SessionListView.time.rawValue, forKey: Prefs.listView)
    defer { UserDefaults.standard.removeObject(forKey: Prefs.listView) }

    let service = ScriptedService([])
    let pairing = PairingModel(service: service, remembers: false)
    await pairing.load()
    try await Task.sleep(for: .milliseconds(50))

    let options = LaunchOptions(fixture: "showcase", theme: .dark, motion: false, locale: "en", screen: "list", demo: false)
    let firstWire = service.wires.withLock { $0[0] }
    let model1 = AppModel(link: EngineLink(transport: firstWire, language: "en"), options: options)
    model1.computer = service.computer.id
    model1.summaries = makeSummaries(count: 40)
    model1.synced = true

    let harness = Harness(model: model1, pairing: pairing)
    let host = UIHostingController(rootView: HarnessView(harness: harness))
    let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 402, height: 874))
    window.rootViewController = host
    window.makeKeyAndVisible()
    defer { window.isHidden = true; window.rootViewController = nil }

    host.view.layoutIfNeeded()
    try await Task.sleep(for: .milliseconds(300))

    let scroll = try #require(findScrollView(in: host.view))
    scroll.setContentOffset(CGPoint(x: 0, y: 600), animated: false)
    scroll.layoutIfNeeded()
    try await Task.sleep(for: .milliseconds(200))
    let baseline = scroll.contentOffset.y
    #expect(baseline > 500)

    // Simulate a transient offline failure covering the list, then recovering for the same computer.
    let failService = ScriptedService([.offline])
    let failPairing = PairingModel(service: failService, remembers: false)
    await failPairing.load()
    try await Task.sleep(for: .milliseconds(100))
    #expect(PairHeroList.hasList(failPairing, model1))
    #expect(PairHeroList.covers(failPairing, model1))

    harness.pairing = failPairing
    try await Task.sleep(for: .milliseconds(250))
    // While PairHeroList covers the list, the bottom search bar must stay hidden.
    #expect(visibleSearchField(in: host.view) == nil)

    // Reconnect with a resumed AppModel and fresh initState.
    let wire2 = ScriptedWire()
    let model2 = AppModel(link: EngineLink(transport: wire2, language: "en"), options: options)
    model2.computer = service.computer.id
    model2.resume(from: model1)
    harness.pairing = pairing
    harness.model = model2
    try await Task.sleep(for: .milliseconds(250))

    let afterRecovery = try #require(findScrollView(in: host.view)).contentOffset.y
    #expect(abs(afterRecovery - baseline) < 1, "expected scroll offset \(baseline) to survive covered cycle, got \(afterRecovery)")
    #expect(visibleSearchField(in: host.view) != nil)

    // Switching to a different computer drops `hasList` and resets the list to the top once its sessions arrive.
    let otherService = ScriptedService([], other: PairedComputer(id: "other", name: "Other"))
    let otherPairing = PairingModel(service: otherService, remembers: false)
    await otherPairing.load()
    otherPairing.select("other")
    try await Task.sleep(for: .milliseconds(100))
    #expect(!PairHeroList.hasList(otherPairing, model2))
    harness.pairing = otherPairing
    try await Task.sleep(for: .milliseconds(200))

    let model3 = AppModel(link: EngineLink(transport: ScriptedWire(), language: "en"), options: options)
    model3.computer = "other"
    model3.summaries = makeSummaries(count: 40)
    model3.synced = true
    harness.model = model3
    try await Task.sleep(for: .milliseconds(250))

    let otherScroll = try #require(findScrollView(in: host.view))
    #expect(otherScroll.contentOffset.y <= -otherScroll.adjustedContentInset.top + 1)
  }

  @Test func preservesScrollOffsetInProjectViewAcrossReconnect() async throws {
    UserDefaults.standard.set(SessionListView.project.rawValue, forKey: Prefs.listView)
    defer { UserDefaults.standard.removeObject(forKey: Prefs.listView) }

    let service = ScriptedService([])
    let pairing = PairingModel(service: service, remembers: false)
    await pairing.load()
    try await Task.sleep(for: .milliseconds(50))

    let options = LaunchOptions(fixture: "showcase", theme: .dark, motion: false, locale: "en", screen: "list", demo: false)
    let model1 = AppModel(link: EngineLink(transport: service.wires.withLock { $0[0] }, language: "en"), options: options)
    model1.computer = service.computer.id
    model1.summaries = makeSummaries(count: 40)
    model1.projectOrder = ["/project-0", "/project-1", "/project-2", "/project-3"]
    model1.openProjects = Set(model1.projectOrder)
    model1.synced = true

    let harness = Harness(model: model1, pairing: pairing)
    let host = UIHostingController(rootView: HarnessView(harness: harness))
    let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 402, height: 874))
    window.rootViewController = host
    window.makeKeyAndVisible()
    defer { window.isHidden = true; window.rootViewController = nil }

    host.view.layoutIfNeeded()
    try await Task.sleep(for: .milliseconds(300))

    let scroll = try #require(findScrollView(in: host.view))
    scroll.setContentOffset(CGPoint(x: 0, y: 400), animated: false)
    scroll.layoutIfNeeded()
    try await Task.sleep(for: .milliseconds(200))
    let baseline = scroll.contentOffset.y
    #expect(baseline > 300)

    let model2 = AppModel(link: EngineLink(transport: ScriptedWire(), language: "en"), options: options)
    model2.computer = service.computer.id
    model2.resume(from: model1)
    harness.model = model2
    try await Task.sleep(for: .milliseconds(200))

    model2.summaries = makeSummaries(count: 40)
    model2.projectOrder = ["/project-0", "/project-1", "/project-2", "/project-3"]
    model2.synced = true
    try await Task.sleep(for: .milliseconds(200))

    let afterInit = try #require(findScrollView(in: host.view)).contentOffset.y
    #expect(abs(afterInit - baseline) < 1, "expected project view scroll offset \(baseline), got \(afterInit)")
  }
}
#endif
