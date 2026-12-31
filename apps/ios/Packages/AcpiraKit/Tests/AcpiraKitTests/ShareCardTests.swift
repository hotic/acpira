import AcpiraDesign
import AcpiraModels
@testable import AcpiraUI
import Foundation
import SwiftUI
import Testing
#if canImport(UIKit)
import UIKit
#endif

@MainActor struct ShareCardLogicTests {
  @Test func rasterScaleRespectsPixelAndSideBudgets() {
    // Ordinary card keeps full requested scale
    #expect(ShareTokens.rasterScale(for: CGSize(width: 720, height: 1200), requested: 3) == 3)
    // Tall card scales down so rounded pixel dimensions stay within 16M pixels and 16,384 px per side
    for size in [CGSize(width: 720, height: 4_000), CGSize(width: 720, height: 25_000), CGSize(width: 720, height: 100_000)] {
      let s = ShareTokens.rasterScale(for: size, requested: 3)
      let pw = ceil(size.width * s)
      let ph = ceil(size.height * s)
      #expect(pw * ph <= ShareTokens.maxPixels)
      #expect(pw <= ShareTokens.maxSide)
      #expect(ph <= ShareTokens.maxSide)
    }
  }

  @Test func mediaSourcesIncludesOnlyReplyAndKeptImages() throws {
    let json = #"""
    {
      "role": "agent",
      "blocks": [
        {"type":"tool_call","id":"folded-read","kind":"read","verb":"Read","status":"completed",
         "contents":[{"type":"image","blob":"folded.png","mimeType":"image/png"}]},
        {"type":"tool_call","id":"kept-gen","kind":"other","verb":"Generate","verbKey":"verb.imagegen","status":"completed",
         "contents":[{"type":"image","blob":"kept.png","mimeType":"image/png"}]},
        {"type":"steer","id":"steer-1","text":"look","attachments":[{"kind":"image","blob":"steer.png","mimeType":"image/png"}]},
        {"type":"text","markdown":"Here is ![chart](chart.png) and again ![dup](chart.png)","phase":"final",
         "images":[{"uri":"chart.png","blob":"chart-blob.png","mimeType":"image/png"}]}
      ]
    }
    """#
    let turn = try JSONDecoder().decode(AgentTurn.self, from: Data(json.utf8))
    let content = ShareContent(turn)
    let sources = content.mediaSources(session: "s1")
    #expect(sources == [
      .blob(session: "s1", name: "kept.png"),
      .blob(session: "s1", name: "chart-blob.png"),
    ])
  }

  @Test func preloadRunsConcurrentlyAndSkipsCachedImmutableBlobs() async {
    // 1x1 transparent PNG
    let png = Data(base64Encoded: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==")!
    let tracker = FetchTracker()
    let loader = MediaLoader(fetch: { _, name in
      await tracker.enter(name)
      try? await Task.sleep(for: .milliseconds(50))
      await tracker.leave()
      return png
    })
    let sources: [MediaSource] = [
      .blob(session: "s1", name: "a.png"),
      .blob(session: "s1", name: "b.png"),
      .blob(session: "s1", name: "c.png"),
      .blob(session: "s1", name: "a.png"),
    ]
    await loader.preload(sources)
    #expect(await tracker.count == 3)
    #expect(await tracker.maxInFlight >= 2)
    // Second preload hits cache immediately without re-fetching immutable blobs
    await loader.preload(sources)
    #expect(await tracker.count == 3)
  }
}

private actor FetchTracker {
  private(set) var count = 0
  private var inFlight = 0
  private(set) var maxInFlight = 0

  func enter(_ name: String) {
    count += 1
    inFlight += 1
    if inFlight > maxInFlight { maxInFlight = inFlight }
  }

  func leave() {
    inFlight -= 1
  }
}

#if canImport(UIKit)
@Suite(.serialized) @MainActor struct ShareCardTests {
  private let meta = ShareMeta(title: "Benchmark", agent: "claude", agentName: "Claude", model: "Claude", brand: "anthropic")

  private func turn(_ markdown: String) -> AgentTurn {
    AgentTurn(blocks: [.text(TextBlock(markdown: markdown))])
  }

  private func measureMs(_ work: () async -> DecodedImage?) async -> (ms: Double, image: DecodedImage?) {
    let clock = ContinuousClock()
    var result: DecodedImage?
    let elapsed = await clock.measure { result = await work() }
    let ms = Double(elapsed.components.seconds) * 1000.0 + Double(elapsed.components.attoseconds) / 1e15
    return (ms, result)
  }

  @Test func optimizedRenderLatencyAndParity() async throws {
    let media = MediaScope(session: "bench", loader: .demo)
    let shortCard = ShareCard(meta: meta, content: ShareContent(turn("Done. Updated the parser and verified all tests.")))
    let richMd = """
    Updated `apps/ios/Packages/AcpiraKit/Sources/AcpiraUI/Transcript/ShareCard.swift` and `InlineText.swift` (`measureChipLines`, `ChippedInlineParagraph`, `ProseTable`, `CodeSurface`) so that `ShareCapture.render` avoids redundant rasterization:

    | Stage | Before | Target |
    | --- | --- | --- |
    | Measure | Full 3x bitmap | Zero-pixel layout |
    | Settle | 300ms sleep | Deterministic |
    | Draw | 2 full passes | 1 budgeted pass |

    ```swift
    func renderCard(width: CGFloat, scale: CGFloat) -> CGImage? {
      let clamped = min(scale, 3.0)
      return makeImage(width: width, scale: clamped)
    }
    ```
    """
    let richCard = ShareCard(meta: meta, content: ShareContent(turn(richMd)))
    let medMd = (1...40).map { "Paragraph \($0): checking `shareCapture` latency and wrapping behavior on replies." }.joined(separator: "\n\n")
    let medCard = ShareCard(meta: meta, content: ShareContent(turn(medMd)))
    let longMd = (1...100).map { "Line \($0): checking `shareCapture` latency and wrapping behavior on long replies." }.joined(separator: "\n\n")
    let longCard = ShareCard(meta: meta, content: ShareContent(turn(longMd)))
    let chippedMd = "`worker-a` → `origin/main` (`1a2b3c4..5d6e7f8`，按 hunk 只提 `models.sh` 的 `alpha` 块与 `test_alpha.py`；对 `5d6e7f8` 独立干净检出复测 `test_alpha.py` + `test_beta.py` 全通过，工作区未提交的 `beta v2` 改动原样留着)："
    let chippedCard = ShareCard(meta: meta, content: ShareContent(turn(chippedMd)))

    let benchOut = ProcessInfo.processInfo.environment["ACPIRA_SHARE_BENCH_OUT"]
    let collectBench = benchOut.map { !$0.isEmpty } ?? false

    // Pre-warm syntax/images via prepare, then verify parity and pixel budgets (skip extra warm/med renders unless benchmarking)
    let (shortColdMs, shortImg) = await measureMs {
      await ShareCapture.prepare(shortCard.content, session: media.session, scheme: .dark, scale: 3, media: media.loader)
      return await ShareCapture.render(shortCard, width: Metrics.contentW, scheme: .dark, scale: 3, media: media, accent: Palette.brand)
    }
    let (richMs, richImg) = await measureMs {
      await ShareCapture.prepare(richCard.content, session: media.session, scheme: .dark, scale: 3, media: media.loader)
      return await ShareCapture.render(richCard, width: Metrics.contentW, scheme: .dark, scale: 3, media: media, accent: Palette.brand)
    }
    let (longMs, longImg) = await measureMs {
      await ShareCapture.render(longCard, width: Metrics.contentW, scheme: .dark, scale: 3, media: media, accent: Palette.brand)
    }
    let chipImg = try #require(await ShareCapture.render(chippedCard, width: 340, scheme: .dark, scale: 2, media: media, accent: Palette.brand))

    let shortCg = try #require(shortImg?.cgImage)
    let richCg = try #require(richImg?.cgImage)
    let longCg = try #require(longImg?.cgImage)

    // Parity with baseline heights (short=390@3x, rich=1692@3x, chip=586@2x -> 293pt) and strict budget enforcement
    #expect(shortCg.width == 2160 && shortCg.height == 390)
    #expect(richCg.width == 2160 && richCg.height == 1692)
    #expect(abs(Double(chipImg.cgImage.height) / 2.0 - 293.0) < 1.0)
    #expect(longCg.width * longCg.height <= Int(ShareTokens.maxPixels))
    #expect(max(longCg.width, longCg.height) <= Int(ShareTokens.maxSide))

    if collectBench, let out = benchOut {
      let (shortWarmMs, _) = await measureMs {
        await ShareCapture.render(shortCard, width: Metrics.contentW, scheme: .dark, scale: 3, media: media, accent: Palette.brand)
      }
      let (richWarmMs, _) = await measureMs {
        await ShareCapture.render(richCard, width: Metrics.contentW, scheme: .dark, scale: 3, media: media, accent: Palette.brand)
      }
      let (medMs, medImg) = await measureMs {
        await ShareCapture.render(medCard, width: Metrics.contentW, scheme: .dark, scale: 3, media: media, accent: Palette.brand)
      }
      let medCg = try #require(medImg?.cgImage)
      let report = """
      SHARE_AFTER short_cold=\(String(format: "%.1f", shortColdMs))ms short_warm=\(String(format: "%.1f", shortWarmMs))ms (\(shortCg.width)x\(shortCg.height))
      SHARE_AFTER rich_cold=\(String(format: "%.1f", richMs))ms rich_warm=\(String(format: "%.1f", richWarmMs))ms (\(richCg.width)x\(richCg.height))
      SHARE_AFTER med=\(String(format: "%.1f", medMs))ms (\(medCg.width)x\(medCg.height))
      SHARE_AFTER long=\(String(format: "%.1f", longMs))ms (\(longCg.width)x\(longCg.height), px=\(longCg.width * longCg.height))
      SHARE_AFTER chipH=\(Double(chipImg.cgImage.height) / 2.0)
      """
      try report.write(toFile: out, atomically: true, encoding: .utf8)
    }
  }
}
#endif
