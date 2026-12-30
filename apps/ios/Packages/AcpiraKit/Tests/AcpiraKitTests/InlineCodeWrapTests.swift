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

#if os(iOS)
@MainActor struct InlineCodeWrapIOSTests {
  /// CoreText settled chipped paragraphs must match the line-growth contract, never emit an empty leading-pad
  /// chip even at extreme widths, and handle emoji clusters and trailing explicit line breaks safely.
  @Test(arguments: [
    "`apps/ios/Packages/AcpiraKit/Sources/AcpiraUI/Pairing/PairingModel.swift`：加了一行 `wiredAt = nil`，附注释。",
    "`PairingModelTests.swift`：新增一个测试 `aSwitchToAComputerThatDoesNotAnswerShowsOffline`，并让测试用的假服务支持第二台电脑。",
    "see `aSwitchToAComputerThatDoesNotAnswerShowsOfflineAtOnceWithoutRedials` for the case",
  ])
  func coreTextChippedParagraphLeavesNoEmptyChipAndMatchesGrowth(markdown: String) throws {
    guard case .paragraph(let inlines) = Markdown.parse(markdown).first else { throw CancellationError() }
    let view = ChippedParagraphUIView()
    view.apply(inlines: inlines, style: WebType.text1, mono: WebType.mono, ink: .white, strongInk: .white,
               accent: .blue, weight: .regular, expand: true)
    let growth = WebType.text1.inlineGrowth(WebType.mono)
    let step = growth.top + growth.bottom
    let layout = view.measureLayout(for: 300)
    #expect(layout.lines.count > 2)
    #expect(layout.chipLines > 0)
    let expected = CGFloat(layout.lines.count) * WebType.text1.lineHeight + CGFloat(layout.chipLines) * step
    #expect(abs(layout.totalHeight - expected) < 0.5)
    for chip in layout.chips {
      #expect(chip.hasVisibleGlyph, "empty pad-only chip rect=\(chip.rect)")
    }
    // Narrow 12 pt probe must still advance without emitting a lone leading or trailing pad chip.
    let narrow = view.measureLayout(for: 12)
    #expect(!narrow.lines.isEmpty)
    for chip in narrow.chips {
      #expect(chip.hasVisibleGlyph, "narrow empty pad-only chip rect=\(chip.rect)")
    }
  }

  @Test func coreTextChippedParagraphKeepsTrailingPadAttachedAtNarrowWidth() {
    let view = ChippedParagraphUIView()
    view.apply(inlines: [.code("abcdef")], style: WebType.text1, mono: WebType.mono, ink: .white,
               strongInk: .white, accent: .blue, weight: .regular, expand: true)
    let narrow = view.measureLayout(for: 12)
    #expect(!narrow.lines.isEmpty)
    for chip in narrow.chips {
      #expect(chip.hasVisibleGlyph, "trailing pad stranded as empty chip rect=\(chip.rect)")
    }
  }

  @Test func coreTextChippedParagraphHandlesExplicitLineBreaksAndEmoji() {
    let inlines: [MDInline] = [.text("A"), .lineBreak, .lineBreak, .code("ok"), .text(" 👩🏽‍💻"), .lineBreak]
    let view = ChippedParagraphUIView()
    view.apply(inlines: inlines, style: WebType.text1, mono: WebType.mono, ink: .white, strongInk: .white,
               accent: .blue, weight: .regular, expand: true)
    let growth = WebType.text1.inlineGrowth(WebType.mono)
    let layout = view.measureLayout(for: 300)
    // "A\n", "\n", "`ok` 👩🏽‍💻\n", plus trailing empty line after the final "\n".
    let expected = 4 * WebType.text1.lineHeight + growth.top + growth.bottom
    #expect(abs(layout.totalHeight - expected) < 0.5, "got \(layout.totalHeight), expected \(expected)")
  }

  @Test(arguments: [
    "abc אבג ",
    "prefix \u{1E900} ",
    "math \u{1EE00} ",
  ])
  func bidiChippedParagraphFallsBackToLegacyRenderer(prefix: String) async throws {
    let inlines: [MDInline] = [.text(prefix), .code("src/main.swift"), .text(" xyz")]
    #expect(ChippedParagraphView.hasBidi(inlines))
    let view = InlineText(inlines: inlines, style: WebType.text1, ink: .white, strongInk: .white, accent: .blue)
      .environment(\.deferSelectionSurface, true)
      .frame(width: 240, alignment: .leading)
    let host = UIHostingController(rootView: view)
    host.safeAreaRegions = []
    let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 320, height: 200))
    window.rootViewController = host
    window.makeKeyAndVisible()
    defer { window.isHidden = true; window.rootViewController = nil }
    host.view.layoutIfNeeded()
    try await Task.sleep(for: .milliseconds(80))
    func hasChipView(_ v: UIView) -> Bool {
      if v is ChippedParagraphUIView { return true }
      return v.subviews.contains(where: hasChipView)
    }
    #expect(!hasChipView(host.view))
  }

  /// Hosted idle chipped paragraphs mount `ChippedParagraphUIView` directly without an extra `TranscriptLinkOverlay`,
  /// match legacy height within 1 pt, hit both file-code and web links, ignore trailing whitespace, and keep presented
  /// `regions` intact when `measureLayout` probes another width.
  @Test func hostedChippedParagraphHitsLinksAndResistsProbePollution() async throws {
    let inlines: [MDInline] = [
      .text("中文前缀 "), .code("src/main.swift:12"), .text(" 和 "),
      .link(url: "https://example.com", [.text("示例链接")]), .text(" 后续收尾文字，保证换行并留出行尾空白。"),
    ]
    let width: CGFloat = 240
    let live = InlineText(inlines: inlines, style: WebType.text1, ink: .white, strongInk: .white, accent: .blue)
      .environment(\.deferSelectionSurface, true)
      .frame(width: width, alignment: .leading)
    let legacy = InlineText(inlines: inlines, style: WebType.text1, ink: .white, strongInk: .white, accent: .blue)
      .environment(\.deferSelectionSurface, true)
      .environment(\.snapshot, true)
      .frame(width: width, alignment: .leading)

    let liveHost = UIHostingController(rootView: live)
    let legacyHost = UIHostingController(rootView: legacy)
    liveHost.safeAreaRegions = []
    legacyHost.safeAreaRegions = []
    let liveWindow = UIWindow(frame: CGRect(x: 0, y: 0, width: 320, height: 400))
    liveWindow.rootViewController = liveHost
    liveWindow.makeKeyAndVisible()
    let legacyWindow = UIWindow(frame: CGRect(x: 0, y: 0, width: 320, height: 400))
    legacyWindow.rootViewController = legacyHost
    legacyWindow.isHidden = false
    defer {
      liveWindow.isHidden = true; liveWindow.rootViewController = nil
      legacyWindow.isHidden = true; legacyWindow.rootViewController = nil
    }
    liveHost.view.layoutIfNeeded()
    legacyHost.view.layoutIfNeeded()
    try await Task.sleep(for: .milliseconds(150))
    liveHost.view.layoutIfNeeded()
    legacyHost.view.layoutIfNeeded()

    func allLinkViews(in v: UIView) -> [TranscriptLinkView] {
      var out: [TranscriptLinkView] = []
      if let lv = v as? TranscriptLinkView { out.append(lv) }
      for sub in v.subviews { out += allLinkViews(in: sub) }
      return out
    }
    let linkViews = allLinkViews(in: liveHost.view)
    #expect(linkViews.count == 1)
    let linkView = try #require(linkViews.first)
    if #available(iOS 26, *) {
      let chipView = try #require(linkView as? ChippedParagraphUIView)
      let beforeRegions = chipView.regions.map(\.bounds)
      // Probing a wider width (as `ReadingTableLayout` does) must not clobber presented hit regions.
      _ = chipView.measureLayout(for: 600)
      #expect(chipView.regions.map(\.bounds) == beforeRegions)
    } else {
      #expect(!(linkView is ChippedParagraphUIView))
    }
    #expect(linkView.regions.contains { $0.link.label == "src/main.swift:12" && $0.link.tapURL == nil })
    #expect(linkView.regions.contains { $0.link.url.absoluteString == "https://example.com" && $0.link.tapURL != nil })
    // Trailing whitespace past the last line's glyphs does not hit any link.
    #expect(linkView.region(at: CGPoint(x: width - 2, y: linkView.bounds.height - 4)) == nil)

    let liveSize = liveHost.sizeThatFits(in: CGSize(width: width, height: UIView.layoutFittingExpandedSize.height))
    let legacySize = legacyHost.sizeThatFits(in: CGSize(width: width, height: UIView.layoutFittingExpandedSize.height))
    #expect(abs(liveSize.height - legacySize.height) < 1.0, "live=\(liveSize.height) legacy=\(legacySize.height)")
  }
}
#endif
