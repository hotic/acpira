import AcpiraDesign
import AcpiraMarkdown
@testable import AcpiraUI
#if canImport(AppKit)
import AppKit
#endif
import Foundation
import SwiftUI
import Testing

/// Per laid-out line: its glyphs, the ones on a code chip, and the chip's width
private final class LineLog: @unchecked Sendable {
  var lines: [(glyphs: Int, chip: Int, chipWidth: CGFloat)] = []
}

@MainActor private struct LineRecorder: TextRenderer {
  let log: LineLog

  func draw(layout: Text.Layout, in ctx: inout GraphicsContext) {
    log.lines = layout.map { line in
      let chips = line.filter { $0[InlineCodeChip.self] != nil }
      return (line.reduce(0) { $0 + $1.count }, chips.reduce(0) { $0 + $1.count },
              chips.reduce(CGRect.null) { $0.union($1.typographicBounds.rect) }.width)
    }
    for line in layout { ctx.draw(line) }
  }
}

@MainActor struct InlineCodeWrapTests {
  private func lines(_ markdown: String, width: CGFloat) throws -> [(glyphs: Int, chip: Int, chipWidth: CGFloat)] {
    guard case .paragraph(let inlines) = Markdown.parse(markdown).first else { throw CancellationError() }
    let text = InlineBuilder(style: WebType.text1, ink: .white, strongInk: .white, accent: .blue).paragraph(inlines)
    let log = LineLog()
    let view = text.lineBox(WebType.text1).textRenderer(LineRecorder(log: log))
      .frame(width: width, alignment: .leading).fixedSize(horizontal: false, vertical: true)
    _ = try #require(ImageRenderer(content: view).cgImage)
    return log.lines
  }

  /// A code span wider than the line wraps inside itself: its leading pad never stays behind as an empty chip, alone
  /// on a line (a paragraph opening with the code) or after the text before it
  @Test(arguments: [
    "`apps/ios/Packages/AcpiraKit/Sources/AcpiraUI/Pairing/PairingModel.swift`：加了一行 `wiredAt = nil`，附注释。",
    "`PairingModelTests.swift`：新增一个测试 `aSwitchToAComputerThatDoesNotAnswerShowsOffline`，并让测试用的假服务支持第二台电脑。",
    "see `aSwitchToAComputerThatDoesNotAnswerShowsOfflineAtOnceWithoutRedials` for the case",
  ])
  func aLongCodeSpanLeavesNoEmptyChip(markdown: String) throws {
    let laid = try lines(markdown, width: 300)
    #expect(laid.count > 2)
    for line in laid where line.chip > 0 {
      #expect(line.chip > 1, "a line holds a chip of padding alone: \(laid)")
    }
  }

  /// The pads keep CSS's `.4em` on each side of the code (a mono glyph is `.6em`)
  @Test func aShortCodeSpanKeepsItsPadding() throws {
    let laid = try lines("run `abc` now", width: 300)
    let size = WebType.mono.size
    #expect(laid.count == 1)
    #expect(abs((laid.first?.chipWidth ?? 0) - size * (3 * 0.6 + 2 * 0.4)) < 0.5)
  }

  #if canImport(AppKit)
  /// `measureChipLines` must write through a live `Binding` (`$extra`), not a detached `State` copy whose `_location`
  /// is nil under the Xcode 27 `@State` macro, or every chipped line overflows the bottom of its paragraph.
  @Test func chippedParagraphExpandsItsLayoutHeightByMeasuredChipLines() throws {
    let markdown = "`worker-a` → `origin/main` (`1a2b3c4..5d6e7f8`，按 hunk 只提 `models.sh` 的 `alpha` 块与 `test_alpha.py`；对 `5d6e7f8` 独立干净检出复测 `test_alpha.py` + `test_beta.py` 全通过，工作区未提交的 `beta v2` 改动原样留着)："
    let width: CGFloat = 340
    let laid = try lines(markdown, width: width)
    let chipLines = laid.filter { $0.chip > 0 }.count
    let growth = WebType.text1.inlineGrowth(WebType.mono)
    let step = growth.top + growth.bottom
    #expect(chipLines >= 4)
    #expect(step > 0)

    guard case .paragraph(let inlines) = Markdown.parse(markdown).first else { throw CancellationError() }
    let view = InlineText(inlines: inlines, style: WebType.text1, ink: .white, strongInk: .white, accent: .blue)
      .frame(width: width, alignment: .leading)
    let host = NSHostingView(rootView: view)
    let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: width, height: 600),
                          styleMask: [], backing: .buffered, defer: false)
    window.contentView = host
    window.orderBack(nil)
    defer { window.orderOut(nil); window.contentView = nil }
    host.layoutSubtreeIfNeeded()
    RunLoop.main.run(until: Date().addingTimeInterval(0.1))
    host.layoutSubtreeIfNeeded()

    let expected = CGFloat(laid.count) * WebType.text1.lineHeight + CGFloat(chipLines) * step
    #expect(abs(host.fittingSize.height - expected) < 0.5,
            "expected \(expected) (\(laid.count) lines + \(chipLines)*\(step) chip growth), got \(host.fittingSize.height)")
  }
  #endif
}
