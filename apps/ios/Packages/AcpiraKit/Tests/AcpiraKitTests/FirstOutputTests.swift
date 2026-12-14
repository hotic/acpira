#if os(iOS)
import AcpiraDesign
import AcpiraModels
import SwiftUI
import Testing
import UIKit
@testable import AcpiraUI

@MainActor @Suite(.serialized) struct FirstOutputTests {
  /// A late phase / thought moves still-streaming prose out of the live reply cell. Sample the actual
  /// glyphs below the working head: a re-mounted pacer used to draw zero ink there for several frames.
  @Test(arguments: [true, false]) func firstWordsSurviveProcessHandoff(latePhase: Bool) async throws {
    let control = TranscriptControl(), splits = LiveReplySplits()
    var session = SessionView(id: UUID().uuidString, agent: "codex", title: "", cwd: "", status: .ready)
    session.running = true
    func page(_ blocks: [AgentBlock]) -> TranscriptCollection {
      session.turns = [.user(UserTurn(text: "Hello")), .agent(AgentTurn(blocks: blocks))]
      let rows = threadItems(session, wholeTurns: splits.note(session), liveSplits: splits)
      return TranscriptCollection(items: rows, control: control, liveSplits: splits, motion: true) { $0.motionEnabled = true }
    }
    let host = UIHostingController(rootView: page([]))
    host.safeAreaRegions = []
    let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 402, height: 874))
    window.overrideUserInterfaceStyle = .light
    window.rootViewController = host
    window.makeKeyAndVisible()
    defer { window.isHidden = true; window.rootViewController = nil }
    host.view.layoutIfNeeded()
    let view = try #require(control.view)
    view.layoutIfNeeded()
    let head = try #require(view.collectionViewLayout.layoutAttributesForItem(at: IndexPath(item: 1, section: 0)))
    let strip = CGRect(x: 0, y: head.frame.maxY, width: view.bounds.width, height: 34)
    var text = TextBlock(markdown: "Checking the project.", streaming: true)
    host.rootView = page([.text(text)])
    let baseline = try await settledInk(in: strip, of: view)
    let before = try #require(baseline, "The live reply never painted a settled first line")

    if latePhase { text.phase = .commentary }
    let thought = AgentBlock.thought(ThoughtBlock(text: "Next step.", startedAt: 1))
    host.rootView = page(latePhase ? [.text(text)] : [.text(text), thought])
    for _ in 0..<8 {
      host.view.layoutIfNeeded()
      #expect(ink(in: strip, of: view) >= before / 2)
      try await Task.sleep(for: .milliseconds(16))
    }
  }

  /// Await actual glyphs before the handoff. A busy simulator can spend the old fixed sleep laying out
  /// the new cell, before the pacing task has drawn anything. Keep the frame-by-frame assertions after the handoff.
  private func settledInk(in strip: CGRect, of view: UIView) async throws -> Int? {
    let deadline = ContinuousClock.now + .seconds(15)
    var last = 0
    var changed = ContinuousClock.now
    while ContinuousClock.now < deadline {
      let current = ink(in: strip, of: view)
      let now = ContinuousClock.now
      if current != last {
        last = current
        changed = now
      } else if current > 0, now - changed >= .seconds(Motion.streamChar) {
        return current
      }
      try await Task.sleep(for: .milliseconds(80))
    }
    return nil
  }

  /// Sum the ink in the first line's band; it includes both reply and process insets but excludes the head.
  private func ink(in strip: CGRect, of view: UIView) -> Int {
    view.layoutIfNeeded()
    let width = Int(strip.width), height = Int(strip.height)
    var pixels = [UInt8](repeating: 255, count: width * height * 4)
    return pixels.withUnsafeMutableBytes { bytes in
      let context = CGContext(data: bytes.baseAddress, width: width, height: height, bitsPerComponent: 8,
                              bytesPerRow: width * 4, space: CGColorSpaceCreateDeviceRGB(),
                              bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue)!
      context.translateBy(x: -strip.minX, y: -strip.minY)
      view.layer.render(in: context)
      return stride(from: 0, to: bytes.count, by: 4).reduce(0) { $0 + (255 - Int(bytes[$1])) }
    }
  }
}
#endif
