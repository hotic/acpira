import AcpiraDesign
import AcpiraMarkdown
import AcpiraModels
import Foundation
import SwiftUI
import Testing
#if canImport(UIKit)
import UIKit
#endif
@testable import AcpiraUI

// A long settled reply cut into thread rows (ReplyPieces.swift): the rows draw every block once and in order, and stacked
// they stand exactly as tall as the one row they replace.
@MainActor @Suite struct ReplyPiecesTests {
  /// A reply in two texts long enough for several rows: a heading, CJK paragraphs, short and long lists (one numbered
  /// from 3, with a nested list), a table and code
  static let blocks: [AgentBlock] = {
    let paragraphs = (0..<24).map { "Paragraph \($0): " + String(repeating: "长回复里的一段文字，", count: 12) }
    let items = (0..<10).map { "3. **Item \($0)**: " + String(repeating: "列表里很长的一项，", count: 14) }.joined(separator: "\n")
    let first = (["## Findings"] + paragraphs[..<12] + ["- one\n- two\n- three", "| a | b |\n| - | - |\n| 1 | 2 |"])
      .joined(separator: "\n\n")
    let second = (Array(paragraphs[12...]) + [items + "\n   - nested\n   - again", "## Next", "```\ncode\n```"])
      .joined(separator: "\n\n")
    return [.text(TextBlock(markdown: first)), .text(TextBlock(markdown: second))]
  }()

  /// The blocks a row's segments draw, the runs of one list joined back into that list
  static func joined(_ segments: [ReplySegment]) -> [MDBlock] {
    var out: [MDBlock] = []
    var open: (list: MDBlock, items: [[MDBlock]])?
    func close() { if let run = open, case let .list(ordered, start, _) = run.list { out.append(.list(ordered: ordered, start: start, items: run.items)) }; open = nil }
    for segment in segments {
      switch segment {
      case .source(let slice):
        close()
        out += slice.blocks
      case let .block(block, _, _):
        close()
        out.append(block)
      case let .items(list, _, _, items):
        if open?.list != list { close(); open = (list, []) }
        open?.items += items
      }
    }
    close()
    return out
  }

  static func session(running: Bool = false) -> SessionView {
    var view = SessionView(id: "s", agent: "claude", title: "", cwd: "", status: .ready)
    view.turns = [.user(UserTurn(text: "ask")), .agent(AgentTurn(blocks: blocks, stop: running ? nil : .end_turn))]
    view.running = running
    return view
  }

  static func cuts(_ rows: [ThreadItem]) -> [ReplyCut] {
    rows.compactMap { row in if case let .agent(_, _, _, _, _, _, _, _, cut, _) = row.kind { cut } else { nil } }
  }

  @Test func aSplitGraphemeExtendsBothThePendingAndVisibleTail() {
    for sequence in ["👩🏽‍💻", "👨‍👩‍👧‍👦", "e\u{301}", "🇨🇦"] {
      let prefix = "before "
      let scalars = sequence.unicodeScalars.map(String.init)
      for visible in [false, true] {
        var text = prefix + scalars[0]
        var pacer = StreamPacer(text: text, streaming: !visible)
        for scalar in scalars.dropFirst() {
          text += scalar
          pacer.receive(text, streaming: true, now: 1)
          #expect(pacer.skipEpoch == 0 && pacer.target == Array(text))
          #expect(pacer.visible == (visible ? text : ""))
        }
        pacer.receive(text + "!", streaming: false, now: 2)
        pacer.tick(now: 10, dt: 8)
        #expect(pacer.visible == prefix + sequence + "!")
      }
    }
  }

  @Test func frozenPlainRowsRetractOnRewritesAndLateMarkdown() {
    let store = LiveReplySplits()
    let original = String(repeating: "a_b字👩🏽‍💻", count: 4000)
    let bytes = original.utf8.count
    _ = store.prepare(turnIndex: 0, textIndex: 0, fullMarkdown: original)
    let frozen = store.tryFreeze(turnIndex: 0, textIndex: 0, expectedCommittedUTF8: 0, tailMarkdown: original,
                                 settledTailUTF8: bytes, images: nil)
    #expect(frozen > 0)
    let grown = store.prepare(turnIndex: 0, textIndex: 0, fullMarkdown: original + "more")
    #expect(grown.state.frozen.count > 5 && original.prefix(frozen) + grown.tail == original + "more")
    let mid = original.index(original.startIndex, offsetBy: 300)
    var rewrite = original
    rewrite.replaceSubrange(mid...mid, with: "X")
    let changed = store.prepare(turnIndex: 0, textIndex: 0, fullMarkdown: rewrite)
    #expect(changed.state.frozen.isEmpty && changed.tail == rewrite)
    _ = store.tryFreeze(turnIndex: 0, textIndex: 0, expectedCommittedUTF8: 0, tailMarkdown: rewrite,
                        settledTailUTF8: bytes, images: nil)
    let formatted = store.prepare(turnIndex: 0, textIndex: 0, fullMarkdown: rewrite + "\n---")
    #expect(formatted.state.frozen.isEmpty && formatted.tail == rewrite + "\n---")
  }

  @Test func divergentAppendsCannotReuseEachOthersFrozenRows() {
    var base = TextBlock(markdown: "")
    base.appendMarkdown("seed")
    var left = base, right = base
    left.appendMarkdown(String(repeating: "L", count: 10000))
    right.appendMarkdown(String(repeating: "R", count: 10000))
    let splits = LiveReplySplits()
    func prepare(_ text: TextBlock) -> LiveReplySplits.TurnState {
      splits.prepare(turnIndex: 0, textIndex: 0, fullMarkdown: text.markdown,
                     version: text.markdownVersion, parent: text.appendParent).state
    }
    _ = prepare(base)
    _ = prepare(left)
    let frozen = splits.tryFreeze(turnIndex: 0, textIndex: 0, expectedCommittedUTF8: 0, tailMarkdown: left.markdown,
                                  settledTailUTF8: left.markdown.utf8.count, images: nil)
    #expect(frozen > 0)
    #expect(prepare(right).frozen.isEmpty)
    let stale = splits.tryFreeze(turnIndex: 0, textIndex: 0, expectedCommittedUTF8: 0, tailMarkdown: left.markdown,
                                 settledTailUTF8: left.markdown.utf8.count, images: nil)
    #expect(stale == 0)
  }

  @Test func plainGrammarSpansIncomingSnapshotBoundaries() {
    let base = String(repeating: "abc", count: 2000)
    for token in ["**", "`", "~", "#", "<", ">", "|", "$", "\\", "&", "@", "\r", "\0",
                  "](", "]:", "[^", "][", "://", "WwW.", "---", "===", "\n\n", "  \n",
                  "\n + ", "\n123. ", "\n42) ", "\n-", "\n=", "_!"] {
      var scan = OversizedPlain()
      var value = base
      for c in token { value.append(c); _ = scan.accepts(value) }
      let accepted = scan.accepts(value)
      #expect(!accepted, "accepted \(token)")
    }
    var scan = OversizedPlain()
    let pending = scan.accepts(base + "_")
    #expect(!pending)
    let completed = scan.accepts(base + "_N\n中文👨‍👩‍👧‍👦")
    #expect(completed)
  }

  @Test func oversizedPlainLeavesIncompleteLinksToRemend() {
    let prefix = String(repeating: "a", count: 4_500)
    let markdown = prefix + " [docs"
    var scanner = OversizedPlain()
    let acceptedPrefix = scanner.accepts(prefix)
    let acceptedLink = scanner.accepts(markdown)
    #expect(acceptedPrefix && !acceptedLink)
    let parse = StreamParse()
    _ = parse(prefix)
    let repaired = Markdown.parse(Remend.repair(markdown))
    #expect(repaired != Markdown.parse(markdown))
    #expect(parse(markdown) == repaired)
  }

  @Test func aLateIncompleteLinkRepairsOnlyTheTailOfAFrozenParagraph() throws {
    let text = String(repeating: "a", count: 60_000), splits = LiveReplySplits()
    _ = splits.prepare(turnIndex: 0, textIndex: 0, fullMarkdown: text)
    #expect(splits.tryFreeze(turnIndex: 0, textIndex: 0, expectedCommittedUTF8: 0,
                            tailMarkdown: text, settledTailUTF8: text.utf8.count, images: nil) > 0)
    let incomplete = text + " [docs"
    let repaired = splits.prepare(turnIndex: 0, textIndex: 0, fullMarkdown: incomplete)
    #expect(!repaired.state.plain && repaired.state.frozenPlain && repaired.tail.utf8.count < 4096)
    let tail = try #require(StreamParse()(repaired.tail).first)
    guard case .paragraph(let inlines) = tail, case .link(let url, [.text("docs")])? = inlines.last else {
      Issue.record("Expected a repaired link in the live tail")
      return
    }
    #expect(url == Remend.incompleteLink)
    let formatted = splits.prepare(turnIndex: 0, textIndex: 0, fullMarkdown: incomplete + "]\n---")
    #expect(formatted.state.frozen.isEmpty && formatted.tail == incomplete + "]\n---")
  }

  @Test func staticSlicesReassembleExactSourceAndKeepSmallFencesTogether() {
    let paragraph = "paragraph 👨‍👩‍👧‍👦\r\n\r\n"
    let fence = "```swift\nlet x = 1\n\nprint(x)\n```\n\n"
    let source = String(repeating: paragraph + fence, count: 1800)
    let layout = ReplyParses.shared(source)
    #expect(layout.blocks.isEmpty && layout.slices.count > 4)
    #expect(Data(layout.slices.map(\.text).joined().utf8) == Data(source.utf8))
    #expect(layout.slices.allSatisfy { $0.text.components(separatedBy: "```").count % 2 == 1 })
    let emoji = String(repeating: "👩🏽‍💻", count: 5000)
    #expect(StaticReplySlices.split(emoji).allSatisfy { $0.allSatisfy { $0 == "👩🏽‍💻" } })
  }

  private static func codeText(_ blocks: [MDBlock], lang: String = "js") -> String {
    blocks.map { block in
      guard case .code(let actual, let text) = block else {
        Issue.record("Expected code, got \(block)")
        return ""
      }
      #expect(actual == lang)
      return text
    }.joined()
  }

  @Test(arguments: [64 * 1024, 256 * 1024, 1024 * 1024])
  func aGrowingSingleLineFenceFreezesBoundedRows(bytes: Int) throws {
    let body = String(repeating: "a", count: bytes)
    let opener = "```js\n"
    let source = opener + body
    let parse = StreamParse()
    _ = parse(opener)
    let blocks = parse(source)
    #expect(blocks.allSatisfy { replyWeight($0) <= 4096 })
    #expect(Data(Self.codeText(blocks).utf8) == Data(body.utf8))

    let splits = LiveReplySplits()
    let initial = splits.prepare(turnIndex: 0, textIndex: 0, fullMarkdown: source)
    #expect(splits.tryFreeze(turnIndex: 0, textIndex: 0, expectedCommittedUTF8: 0, tailMarkdown: initial.tail,
                            settledTailUTF8: source.utf8.count, images: nil) > 0)
    let midLine = splits.prepare(turnIndex: 0, textIndex: 0, fullMarkdown: source)
    #expect(midLine.tail.utf8.count <= 4096)
    let frozen = Self.joined(midLine.state.frozen.flatMap(\.segments))
    #expect(frozen.allSatisfy { replyWeight($0) <= 4096 })
    let closing = "\n```\n\n## Outside"
    let closed = splits.prepare(turnIndex: 0, textIndex: 0, fullMarkdown: source + closing)
    let continuation = try #require(closed.state.fence)
    #expect(continuation.midLine)
    let tail = StreamParse()(closed.tail, continuing: continuation)
    #expect(closed.state.frozen == midLine.state.frozen)
    #expect(tail.last == .heading(level: 2, [.text("Outside")]))
    #expect(Data(Self.codeText(frozen + Array(tail.dropLast())).utf8) == Data(body.utf8))
  }

  @Test func aMidLineFenceCutKeepsGraphemesIndentAndThePendingBreak() throws {
    let fullGrapheme = "👩🏽‍💻"
    let source = "  ~~~js\r\n  " + String(repeating: "a", count: 4090) + fullGrapheme
      + "  ~~~" + String(repeating: fullGrapheme, count: 500)
    let parse = StreamParse()
    let first = parse(source)
    let expected = Self.codeText(Markdown.parse(source))
    #expect(first.count > 1 && Self.codeText(first) == expected)
    #expect(first.flatMap { Array(Self.codeText([$0])) } == Array(expected))
    let close = source + "\r\n  second line\r\n    ~~~\r\n  ~~~\r\n\r\n# After"
    let whole = Markdown.parse(close)
    let streamed = parse(close)
    #expect(streamed.last == whole.last)
    #expect(Data(Self.codeText(Array(streamed.dropLast())).utf8) == Data(Self.codeText([whole[0]]).utf8))
    #expect(Self.codeText(Array(streamed.dropLast())).hasSuffix("\nsecond line\n  ~~~"))
    #expect(parse("# Rewrite") == [.heading(level: 1, [.text("Rewrite")])])
  }

  @Test func aCloserShapeAtAMidLineCutIsLiteralCode() {
    let body = "  " + String(repeating: "a", count: 4094) + "  ~~~"
    let source = "  ~~~js\r\n" + body
    let parse = StreamParse()
    let first = parse(source)
    #expect(first.count == 2)
    #expect(first.last == .code(lang: "js", text: "  ~~~"))
    let closer = "\r\n  ~~~"
    #expect(Self.codeText(parse(source + closer)) == String(body.dropFirst(2)))
    #expect(Self.codeText(parse(source + closer + "\r\n")) == String(body.dropFirst(2)))
  }

  @Test(arguments: ["[docs](https://example.com/path)", "![alt text](<path to image.png>)",
                    "[docs and examples][ref label]", "<https://example.com/path>",
                    "https://example.com/path", "``one ` two``"])
  func staticCutKeepsInlineConstructIntact(atomic: String) {
    let source = String(repeating: "a", count: 44 * 1024) + " " + atomic + " "
      + String(repeating: "z", count: 20 * 1024 - atomic.utf8.count / 2)
    let pages = StaticReplySlice.layout(source)
    #expect(pages.count > 1)
    #expect(pages.contains { $0.text.contains(atomic) })
    #expect(Data(pages.map(\.text).joined().utf8) == Data(source.utf8))
    func nonText(_ blocks: [MDBlock]) -> [MDInline] {
      blocks.flatMap { block -> [MDInline] in
        guard case .paragraph(let inlines) = block else { return [] }
        return inlines.filter { if case .text = $0 { false } else { true } }
      }
    }
    #expect(nonText(pages.flatMap(\.blocks)) == nonText(Markdown.parse(source)))
  }

  @Test func largeTablePagesKeepTheWholeTablesHeaderAlignmentAndRows() throws {
    let header = "| a | b |\n| :- | -: |\n"
    let source = "# Intro\n\n" + header + (1...3000).map { "| \($0) | `cell \($0)` |\n" }.joined() + "\n## After"
    let pages = ReplyParses.shared(source).slices
    #expect(pages.count > 3)
    #expect(Data(pages.map(\.text).joined().utf8) == Data(source.utf8))
    let original = Markdown.parse(source)
    let blocks = pages.flatMap(\.blocks)
    #expect(blocks.first == original.first && blocks.last == original.last)
    guard case .table(let align, let header, let rows) = original[1] else { Issue.record("Expected a table"); return }
    var pagedRows: [[[MDInline]]] = []
    for block in blocks.dropFirst().dropLast() {
      guard case .table(let pageAlign, let pageHeader, let pageRows) = block else {
        Issue.record("A table page became prose"); return
      }
      #expect(pageAlign == align && pageHeader == header)
      pagedRows += pageRows
    }
    #expect(pagedRows.count == 3000 && pagedRows == rows)
  }

  @Test func orderedListKeepsNumberingWhenTheFirstPageStartsWithAHeading() throws {
    let source = "# Intro\n\n" + String(repeating: "1. checkpoint item\n", count: 4500)
    let pages = ReplyParses.shared(source).slices
    #expect(pages.count > 3)
    let blocks = pages.flatMap(\.blocks)
    #expect(blocks.first == .heading(level: 1, [.text("Intro")]))
    var next = 1
    for block in blocks.dropFirst() {
      guard case .list(true, let start, let items) = block else { Issue.record("Expected ordered items"); return }
      #expect(start == next)
      next += items.count
    }
    #expect(next == 4501)
  }

  @Test func oversizedMermaidFenceIsOneCompleteDiagram() {
    let body = "flowchart TD\n" + (1...9000).map { "A\($0)-->A\($0 + 1)" }.joined(separator: "\n")
    let source = "Above.\n\n```mermaid\n" + body + "\n```\n\nBelow."
    let pages = ReplyParses.shared(source).slices
    #expect(pages.count == 3)
    #expect(pages.flatMap(\.blocks) == Markdown.parse(source))
  }

  @Test(arguments: [false, true])
  func everyOversizedFencePageCopiesTheWholeFence(singleLine: Bool) throws {
    let body = singleLine ? "  " + String(repeating: "👩🏽‍💻  abc", count: 6_000)
      : String(repeating: "  first line\r\n    second line\r\n\r\n", count: 4_000)
    let markdown = "  ```js\r\n" + body + "\r\n  ```"
    let text = TextBlock(markdown: markdown)
    let expected = Self.codeText(Markdown.parse(markdown))
    let expectedUTF8 = Data(expected.utf8)
    let parsed = ReplyParses.shared(markdown)
    let shared = try #require(parsed.slices.first?.fenceCopySource)
    for lazy in [false, true] {
      let segments = replySlices([text], parsed: [parsed], cut: .whole, lazy: lazy).flatMap(\.segments)
      try #require(segments.count > 4)
      for segment in segments {
        let (block, copy): (MDBlock, FenceCopySource?) = switch segment {
        case .source(let page): (try #require(page.blocks.first), page.fenceCopySource)
        case .block(let block, _, let copy): (block, copy)
        case .items: throw CocoaError(.coderInvalidValue)
        }
        #expect(copy === shared)
        #expect(replyWeight(block) <= 26 * 1024)
        #expect(Data(QuoteText.forAction(block, copy).utf8) == expectedUTF8)
      }
      #expect(Data(Self.codeText(Self.joined(segments)).utf8) == expectedUTF8)
    }
  }

  @Test func oversizedFenceHistoryRowsContainOnlyVerbatimCode() {
    let line = "## inside\n\nconst answer = '⛄️';\n\nA paragraph inside the fence.\n"
    let body = String(repeating: line, count: 110 * 1024 / line.utf8.count + 1) + "final line"
    let source = "```js\n" + body + "\n```"
    let rows = ReplyPieces.sliceText(TextBlock(markdown: source))
    #expect(rows.count > 4)
    let blocks = Self.joined(rows.flatMap(\.segments))
    #expect(blocks.count >= rows.count)
    #expect(Data(Self.codeText(blocks).utf8) == Data(body.utf8))
  }

  @Test func fenceContextDoesNotConsumeProseOrMistakeAShorterRunForTheCloser() throws {
    let body = "```\r\n~~~\r\n" + String(repeating: "  ## inside\r\n\r\n  const n = 1;\r\n", count: 3_000) + "last value"
    let source = "Before.\r\n\r\n  ````js title\r\n" + body + "\r\n`````\r\n\r\n## After"
    let layout = ReplyParses.shared(source)
    #expect(Data(layout.slices.map(\.text).joined().utf8) == Data(source.utf8))
    let blocks = layout.slices.flatMap(\.blocks)
    let original = Markdown.parse(source)
    try #require(original.count == 3 && blocks.count > 4)
    #expect(blocks.first == original.first)
    #expect(blocks.last == original.last)
    #expect([MDBlock.code(lang: "js", text: Self.codeText(Array(blocks.dropFirst().dropLast())))] == [original[1]])
  }

  @Test func aGrowingFenceKeepsCompletedCodeChunksAndClosesInStreamParse() throws {
    let line = "## inside\n\nconst doc = '[docs';\n"
    let body = String(repeating: line, count: 64 * 1024 / line.utf8.count + 1) + "last"
    let source = "```js\n" + body
    let parse = StreamParse()
    let first = parse(source)
    #expect(first.count > 12)
    #expect(Self.codeText(first) == body)
    let grown = parse(source + " line")
    #expect(grown.dropLast() == first.dropLast())
    let end = " line\n```\n\n## Outside"
    let closed = parse(source + end)
    try #require(closed.count > 2)
    #expect(closed.last == .heading(level: 2, [.text("Outside")]))
    #expect(Self.codeText(Array(closed.dropLast())) == body + " line")
    #expect(parse("## Rewritten") == [.heading(level: 2, [.text("Rewritten")])])
  }

  @Test func aGrowingFenceFreezesIntoRowsAndCarriesItsContextUntilTheClose() throws {
    let line = "## inside\n\nconst doc = '字';\n"
    let body = String(repeating: line, count: 64 * 1024 / line.utf8.count + 1)
    let opener = "~~~js\n", original = opener + body + "last"
    let splits = LiveReplySplits()
    let initial = splits.prepare(turnIndex: 0, textIndex: 0, fullMarkdown: original)
    let faded = original.utf8.count - 900
    let dropped = splits.tryFreeze(turnIndex: 0, textIndex: 0, expectedCommittedUTF8: initial.state.committedUTF8,
                                   tailMarkdown: initial.tail, settledTailUTF8: faded, images: nil)
    let next = splits.prepare(turnIndex: 0, textIndex: 0, fullMarkdown: original)
    #expect(dropped > 0 && next.state.frozen.count > 12)
    #expect(next.state.committedUTF8 <= faded && next.tail.utf8.count < 6 * 1024)
    let fence = try #require(next.state.fence)
    let frozen = Self.joined(next.state.frozen.flatMap(\.segments))
    #expect(Self.codeText(frozen) + Self.codeText(StreamParse()(next.tail, continuing: fence)) == body + "last")

    let closing = splits.prepare(turnIndex: 0, textIndex: 0, fullMarkdown: original + " line\n~~~~\n\n## Outside")
    #expect(closing.state.frozen == next.state.frozen)
    let closed = StreamParse()(closing.tail, continuing: fence)
    #expect(closed.last == .heading(level: 2, [.text("Outside")]))
    #expect(Self.codeText(frozen + Array(closed.dropLast())) == body + "last line")
    #expect(splits.tryFreeze(turnIndex: 0, textIndex: 0, expectedCommittedUTF8: closing.state.committedUTF8,
                            tailMarkdown: closing.tail, settledTailUTF8: closing.tail.utf8.count, images: nil) > 0)
    let done = splits.prepare(turnIndex: 0, textIndex: 0, fullMarkdown: original + " line\n~~~~\n\n## Outside")
    #expect(done.state.fence == nil && done.tail == "\n## Outside")
    #expect(Self.codeText(Self.joined(done.state.frozen.flatMap(\.segments))) == body + "last line")

    let rewritten = splits.prepare(turnIndex: 0, textIndex: 0, fullMarkdown: "# Revised")
    #expect(rewritten.state.frozen.isEmpty && rewritten.state.fence == nil && rewritten.tail == "# Revised")
  }

  @Test func virtualHistoryRowsRenderEveryNumberedItemInOrder() {
    let lines = (1...2000).map { "history row \($0) with a link to https://example.com" }
    let markdown = lines.map { "1. \($0)" }.joined(separator: "\n\n")
    let texts = [TextBlock(markdown: markdown)]
    let turn = AgentTurn(blocks: texts.map(AgentBlock.text), stop: .end_turn)
    let rows = ReplyPieces.rows(turn, subagents: []) ?? []
    #expect(rows.count > 4 && rows.dropFirst().allSatisfy(\.inList))
    var seen = 0
    for (i, row) in rows.enumerated() {
      let end = i + 1 < rows.count ? rows[i + 1].start : Int.max
      let segments = replySlices(texts, .piece(row.start..<end)).flatMap(\.segments)
      for block in Self.joined(segments) {
        guard case .list(true, let start, let items) = block else { Issue.record("Lost list structure"); return }
        #expect(start == seen + 1)
        for item in items {
          guard case .paragraph(let runs)? = item.first, case .link(let url, _)? = runs.last else {
            Issue.record("Lost link in history item"); return
          }
          #expect(url == "https://example.com")
          #expect(Markdown.plain(runs) == lines[seen])
          seen += 1
        }
      }
    }
    #expect(seen == lines.count)
  }

  @Test func aLongSettledReplyIsCutIntoRowsThatDrawEachBlockOnce() {
    let rows = threadItems(Self.session(), wholeTurns: [])
    let cuts = Self.cuts(rows)
    #expect(cuts.count > 2)
    let texts = replyTexts(AgentTurn(blocks: Self.blocks, stop: .end_turn), subagents: [])
    let units = texts.reduce(0) { $0 + ReplyParses.shared($1.markdown).units.count }
    // The runs tile the reply: none empty, each where the one before ended
    var next = 0
    for cut in cuts {
      let run = cut.range(count: units)
      #expect(run.lowerBound == next && !run.isEmpty)
      next = run.upperBound
    }
    #expect(next == units)
    // Joined back, text by text, the rows' segments are the parsed texts; the long list was cut between its items
    for (i, text) in texts.enumerated() {
      let segments = cuts.flatMap { cut in replySlices(texts, cut).filter { $0.id == i }.flatMap(\.segments) }
      #expect(Self.joined(segments) == ReplyParses.shared(text.markdown).blocks)
    }
    let runs = cuts.flatMap { replySlices(texts, $0).flatMap(\.segments) }.compactMap { segment -> Int? in
      if case let .items(_, _, start, _) = segment { start } else { nil }
    }
    #expect(runs.count > 1 && runs.first == 3)
    // Only the turn's own row draws what stands before the reply, only the last one what follows it
    #expect(cuts.first?.opens == true && cuts.dropFirst().allSatisfy { !$0.opens })
    #expect(cuts.last?.closes == true && cuts.dropLast().allSatisfy { !$0.closes })
    #expect(Set(rows.map(\.id)).count == rows.count && rows.contains { $0.id == "a1" })
  }

  @Test func runningSeenRunningAndStackedTurnsKeepOneRow() {
    #expect(Self.cuts(threadItems(Self.session())) == [.whole])
    #expect(Self.cuts(threadItems(Self.session(), wholeTurns: [1])) == [.whole])
    #expect(Self.cuts(threadItems(Self.session(running: true), wholeTurns: [])) == [.whole])
  }

  @Test func aThreadKeepsWholeOnlyTheTurnItSawRunning() {
    let live = LiveTurns()
    #expect(live.note(Self.session()).isEmpty)
    // A prompt just sent stands after the settled reply: that reply stays cut
    var sent = Self.session()
    sent.turns.append(.user(UserTurn(text: "more")))
    sent.running = true
    #expect(live.note(sent).isEmpty)
    #expect(live.note(Self.session(running: true)) == [1])
  }

  @Test func liveReplyCachesFollowTheWindowAndSession() {
    let splits = LiveReplySplits()
    let text = String(repeating: "x", count: 5_000)
    let key = TurnRowsKey(turn: AgentTurn(blocks: []), subagents: [], scope: "s:1", last: false,
                          settings: nil, retry: false, actions: true, compacting: false, gap: 0,
                          preOpen: [], exchange: 0, whole: nil, revision: nil)
    var session = Self.session(running: true)
    session.turns += session.turns
    #expect(splits.note(session) == [3])
    for i in [0, 1, 3] {
      _ = splits.prepare(turnIndex: i, textIndex: 0, fullMarkdown: text)
      #expect(splits.tryFreeze(turnIndex: i, textIndex: 0, expectedCommittedUTF8: 0,
                              tailMarkdown: text, settledTailUTF8: text.utf8.count, images: nil) > 0)
      splits.keep([], at: i, for: key)
    }
    session.earlier = ViewEarlier(turns: 1, blocks: 0)
    session.turns = Array(session.turns[1..<3])
    session.running = false
    #expect(splits.note(session).isEmpty)
    #expect(splits.pendingAnchorRemap == nil)
    for i in [0, 3] {
      #expect(splits.rows(at: i, for: key) == nil)
      #expect(splits.prepare(turnIndex: i, textIndex: 0, fullMarkdown: text).state.frozen.isEmpty)
    }
    #expect(splits.rows(at: 1, for: key) != nil)
    #expect(!splits.prepare(turnIndex: 1, textIndex: 0, fullMarkdown: text).state.frozen.isEmpty)

    session.id = "other"
    _ = splits.note(session)
    #expect(splits.rows(at: 1, for: key) == nil)
    #expect(splits.prepare(turnIndex: 1, textIndex: 0, fullMarkdown: text).state.frozen.isEmpty)
    #expect(splits.tryFreeze(turnIndex: 1, textIndex: 0, expectedCommittedUTF8: 0, tailMarkdown: text,
                            settledTailUTF8: text.utf8.count, images: nil, scope: "s:1") == 0)
  }

  @Test func newThoughtAfterSteeredReplyReplacesTheOldLiveTail() throws {
    let blocks = try JSONDecoder().decode([AgentBlock].self, from: Data(#"""
      [{"type":"tool_call","id":"t1","kind":"read","verb":"Read","status":"completed"},
       {"type":"steer","id":"s1","text":"Check the docs too."},
       {"type":"text","markdown":"Checked the docs."},
       {"type":"thought","text":"Checking one more detail.","streaming":true}]
      """#.utf8))
    let splits = LiveReplySplits()
    var session = Self.session(running: true)
    session.turns[1] = .agent(AgentTurn(blocks: Array(blocks.dropLast())))
    func rows() -> [ThreadItem] { threadItems(session, wholeTurns: splits.note(session), liveSplits: splits) }
    #expect(rows().last?.id == "a1.live")

    session.turns[1] = .agent(AgentTurn(blocks: blocks))
    #expect(rows().map(\.id) == ["u0", "a1"])
    let live = splitCodexBlocks(blocks, live: true)
    #expect(live.process == blocks && live.reply.isEmpty)

    // Settling the turn restores the reply outside the closed fold, even in a list that saw it run.
    session.running = false
    session.turns[1] = .agent(AgentTurn(blocks: blocks, stop: .end_turn))
    guard case let .liveTail(tail) = rows().last?.kind else { Issue.record("expected the settled reply"); return }
    #expect(tail.tailMarkdown == "Checked the docs.")
  }

  @Test func runningTurnPromotesSettledBlocksAndTablesAndKeepsHeadStable() {
    let splits = LiveReplySplits()
    let md1 = "## Summary\n\n" + String(repeating: "第一段长文字，用来超过单行切分预算。", count: 14) + "\n\n"
    let table = "| A | B |\n| - | - |\n| 1 | 2 |\n| 3 | 4 |\n\n"
    let tail = "正在流式输出的最后一段文字"
    let full = md1 + table + tail

    var session = SessionView(id: "s", agent: "claude", title: "", cwd: "", status: .ready)
    let tool = try! JSONDecoder().decode(AgentBlock.self, from: Data(#"""
      {"type":"tool_call","id":"t1","kind":"read","verb":"Read","status":"completed","target":"a.swift"}
      """#.utf8))
    session.turns = [.user(UserTurn(text: "ask")),
                     .agent(AgentTurn(blocks: [tool, .text(TextBlock(markdown: full, streaming: true))], stop: nil))]
    session.running = true
    _ = splits.note(session)

    let before = threadItems(session, wholeTurns: splits.note(session), liveSplits: splits)
    #expect(before.map(\.id) == ["u0", "a1", "a1.live"])
    // Head row strips reply text so it stays equal across subsequent streaming chunks
    let headBefore = before[1]

    // Freeze everything settled before `tail`
    let settledUTF8 = (md1 + table).utf8.count
    let dropped = splits.tryFreeze(turnIndex: 1, textIndex: 0, expectedCommittedUTF8: 0,
                                   tailMarkdown: full, settledTailUTF8: settledUTF8, images: nil)
    #expect(dropped == (md1 + table).count)

    // Append more characters to the live tail and check that head and frozen rows stay completely equal
    let full2 = full + "继续追加的字"
    session.turns[1] = .agent(AgentTurn(blocks: [tool, .text(TextBlock(markdown: full2, streaming: true))], stop: nil))
    let after = threadItems(session, wholeTurns: splits.note(session), liveSplits: splits)
    #expect(after.count > before.count)
    #expect(after[1] == headBefore)
    #expect(after.last?.id == "a1.live")
    if case let .liveTail(payload) = after.last?.kind {
      #expect(payload.tailMarkdown == tail + "继续追加的字")
      #expect(payload.blockIdOffset >= 2)
      #expect(payload.settledTurn == nil)
    } else {
      Issue.record("expected liveTail row")
    }
    // Frozen rows keep exact equality on the next chunk too
    let frozenRows = after.filter { if case .replyPiece = $0.kind { true } else { false } }
    #expect(frozenRows.count >= 2) // Paragraphs + table separated into frozen rows
    session.turns[1] = .agent(AgentTurn(blocks: [tool, .text(TextBlock(markdown: full2 + "再加几个字", streaming: true))], stop: nil))
    let after2 = threadItems(session, wholeTurns: splits.note(session), liveSplits: splits)
    let frozenRows2 = after2.filter { if case .replyPiece = $0.kind { true } else { false } }
    #expect(frozenRows == frozenRows2)
  }

  @Test func runningOrderedListPreservesNumberingAcrossFrozenRows() {
    let splits = LiveReplySplits()
    // Markdown allows every item to start with `1.`; frozen pieces and live tail must still continue numbering
    let items = (0..<8).map { "1. 第\($0 + 1)项：" + String(repeating: "列表项内容很长，需要拆成多行。", count: 8) }
    let full = items.joined(separator: "\n")
    let settledUTF8 = items.prefix(6).joined(separator: "\n").utf8.count + 1
    var session = SessionView(id: "s", agent: "claude", title: "", cwd: "", status: .ready)
    session.turns = [.agent(AgentTurn(blocks: [.text(TextBlock(markdown: full, streaming: true))], stop: nil))]
    session.running = true
    _ = splits.note(session)
    _ = threadItems(session, wholeTurns: splits.note(session), liveSplits: splits)

    let dropped = splits.tryFreeze(turnIndex: 0, textIndex: 0, expectedCommittedUTF8: 0,
                                   tailMarkdown: full, settledTailUTF8: settledUTF8, images: nil)
    #expect(dropped > 0)
    let rows = threadItems(session, wholeTurns: splits.note(session), liveSplits: splits)
    let frozenStarts = rows.compactMap { row -> Int? in
      guard case let .replyPiece(segments, _, _, _) = row.kind,
            case let .items(_, true, start, _)? = segments.first else { return nil }
      return start
    }
    #expect(frozenStarts.first == 1 && frozenStarts.count >= 2)
    if case let .liveTail(payload) = rows.last?.kind {
      #expect((payload.firstListStart ?? 0) > 1)
      #expect(rows.last?.top == Metrics.s2)
    } else {
      Issue.record("expected liveTail")
    }
  }
}

#if canImport(UIKit)
@MainActor @Suite struct ReplyPiecesUIKitTests {
  /// A thread keeps a settled turn's rows between pushes (`LiveReplySplits.rows`): what it hands back must follow every
  /// change to what those rows are made of
  @Test func keptRowsFollowTheTurnAndItsPlace() {
    let splits = LiveReplySplits()
    let first = threadItems(ReplyPiecesTests.session(), wholeTurns: [], liveSplits: splits)
    #expect(first == threadItems(ReplyPiecesTests.session(), wholeTurns: []))
    #expect(threadItems(ReplyPiecesTests.session(), wholeTurns: [], liveSplits: splits) == first)
    // The reply rewritten
    var edited = ReplyPiecesTests.session()
    edited.turns[1] = .agent(AgentTurn(blocks: [.text(TextBlock(markdown: "short"))], stop: .end_turn))
    #expect(threadItems(edited, wholeTurns: [], liveSplits: splits) == threadItems(edited, wholeTurns: []))
    // A prompt after it: no longer the session's last turn
    var longer = ReplyPiecesTests.session()
    longer.turns.append(.user(UserTurn(text: "more")))
    #expect(threadItems(longer, wholeTurns: [], liveSplits: splits) == threadItems(longer, wholeTurns: []))
    // Kept in one row
    #expect(threadItems(ReplyPiecesTests.session(), wholeTurns: [1], liveSplits: splits) == threadItems(ReplyPiecesTests.session(), wholeTurns: [1]))
  }

  @Test(arguments: [320.0, 402.0])
  func cutRowsStackAsTallAsTheWholeTurn(width: Double) {
    func height(_ rows: [ThreadItem]) -> CGFloat {
      let stack = VStack(alignment: .leading, spacing: 0) { ForEach(rows, id: \.id) { ThreadItemView(item: $0) } }
      let host = UIHostingController(rootView: stack.environment(\.motionEnabled, false))
      return host.sizeThatFits(in: CGSize(width: width, height: .greatestFiniteMagnitude)).height
    }
    let whole = height(threadItems(ReplyPiecesTests.session()))
    let cut = height(threadItems(ReplyPiecesTests.session(), wholeTurns: []))
    #expect(whole > 400)
    #expect(abs(whole - cut) < 0.5, "whole \(whole), cut \(cut)")
  }

  @Test(arguments: [320.0, 402.0])
  func liveSplitRowsStackAsTallAsWholeTurn(width: Double) {
    let splits = LiveReplySplits()
    var session = ReplyPiecesTests.session(running: true)
    let text0: String = if case let .text(b) = ReplyPiecesTests.blocks[0] { b.markdown } else { "" }
    let text1: String = if case let .text(b) = ReplyPiecesTests.blocks[1] { b.markdown } else { "" }
    session.turns[1] = .agent(AgentTurn(blocks: [.text(TextBlock(markdown: text0)),
                                                 .text(TextBlock(markdown: text1, streaming: true))], stop: nil))
    _ = splits.note(session)
    _ = threadItems(session, wholeTurns: splits.note(session), liveSplits: splits)
    // Freeze half of the second text
    let half = text1.utf8.count / 2
    _ = splits.tryFreeze(turnIndex: 1, textIndex: 1, expectedCommittedUTF8: 0,
                         tailMarkdown: text1, settledTailUTF8: half, images: nil)
    // Now settle the turn so both whole and live-split render static text at the same final content
    session.running = false
    session.turns[1] = .agent(AgentTurn(blocks: [.text(TextBlock(markdown: text0, streaming: false)),
                                                 .text(TextBlock(markdown: text1, streaming: false))], stop: .end_turn))

    func height(_ rows: [ThreadItem]) -> CGFloat {
      let stack = VStack(alignment: .leading, spacing: 0) { ForEach(rows, id: \.id) { ThreadItemView(item: $0) } }
      let host = UIHostingController(rootView: stack.environment(\.motionEnabled, false))
      return host.sizeThatFits(in: CGSize(width: width, height: .greatestFiniteMagnitude)).height
    }
    let whole = height(threadItems(session))
    let split = height(threadItems(session, wholeTurns: splits.note(session), liveSplits: splits))
    #expect(whole > 400)
    #expect(abs(whole - split) < 1.0, "whole \(whole), split \(split)")
  }
}
#endif
