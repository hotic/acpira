#if os(iOS)
import AcpiraDesign
import AcpiraModels
import SwiftUI
import Testing
import UIKit
@testable import AcpiraUI

@MainActor @Suite(.serialized) struct FirstOutputTests {
  /// Sample the same line before and after new work: a new fold must neither push the words down
  /// nor restart their pacer from zero, even if the source only now supplies the commentary phase.
  @Test(arguments: ["tool", "phase", "thought"]) func firstWordsSurviveProcessHandoff(next: String) async throws {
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
    let prompt = try #require(view.collectionViewLayout.layoutAttributesForItem(at: IndexPath(item: 0, section: 0)))
    let strip = CGRect(x: Metrics.pad, y: prompt.frame.maxY + WebMetrics.msgGap, width: 190, height: 24)
    var text = TextBlock(markdown: "Checking the project.", streaming: true)
    host.rootView = page([.text(text)])
    let baseline = try await settledInk(in: strip, of: view)
    let before = try #require(baseline, "The live reply never painted a settled first line")

    #expect(view.numberOfItems(inSection: 0) == 2) // Prompt and prose; no empty process cell.
    if next == "tool" { capture(view, name: "01-prose") }
    let blocks: [AgentBlock]
    switch next {
    case "phase": text.phase = .commentary; blocks = [.text(text)]
    case "thought": blocks = [.text(text), .thought(ThoughtBlock(text: "Next step.", startedAt: 1))]
    default: blocks = [.text(text), .toolCall(ToolCallBlock(id: "read", kind: .read, verb: "Read", target: "README.md", status: .in_progress))]
    }
    host.rootView = page(blocks)
    for _ in 0..<8 {
      host.view.layoutIfNeeded()
      #expect(ink(in: strip, of: view) >= before / 2)
      try await Task.sleep(for: .milliseconds(16))
    }
    if next == "tool" { capture(view, name: "02-tool") }
  }

  private func capture(_ view: UIView, name: String) {
    let frame = CGRect(origin: .zero, size: CGSize(width: view.bounds.width, height: 200))
    let image = UIGraphicsImageRenderer(bounds: frame).image { ctx in
      UIColor.white.setFill(); ctx.fill(frame)
      view.layer.render(in: ctx.cgContext)
    }
    if let png = image.pngData() { Attachment.record(png, named: "\(name).png") }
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

  /// Sum ink in the opening line's band, excluding tools appended below it.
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
