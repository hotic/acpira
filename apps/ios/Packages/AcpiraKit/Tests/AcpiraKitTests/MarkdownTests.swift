import AcpiraMarkdown
import Testing

// The markdown subset the transcript renders, including half-streamed input
struct MarkdownTests {
  @Test func failedOpenersLeaveInnerLinksAndLaterClosersIntact() {
    let literal = String(repeating: "[<word *open ~open _open ", count: 500)
    let source = literal + "[inner](https://example.com)"
    #expect(Markdown.parse(source) == [.paragraph([.text(literal), .link(url: "https://example.com", [.text("inner")])])])
    #expect(Markdown.parse("hello world www. https://") == [.paragraph([.text("hello world www. https://")])])
  }

  @Test func blocks() {
    let doc = Markdown.parse("""
    ## 改动总结

    **核心变更**：`parseArgs` 新增 `dryRun` 字段

    - `--dry-run` 只置位
    - 详见 [文档](https://example.com/docs)

    > 注意：互斥

    | 参数 | 旧行为 |
    | --- | --- |
    | `--dry-run` | 报错 |

    1. 删除了
    2. README

    ```ts
    const x = 1
    ```
    """)
    #expect(doc.count == 7)
    #expect(doc[0] == .heading(level: 2, [.text("改动总结")]))
    #expect(doc[1] == .paragraph([.strong([.text("核心变更")]), .text("："), .code("parseArgs"), .text(" 新增 "), .code("dryRun"), .text(" 字段")]))
    guard case .list(false, _, let items) = doc[2] else { Issue.record("not a list"); return }
    #expect(items.count == 2)
    #expect(items[1] == [.paragraph([.text("详见 "), .link(url: "https://example.com/docs", [.text("文档")])])])
    guard case .table(_, let header, let rows) = doc[4] else { Issue.record("not a table"); return }
    #expect(header.count == 2 && rows.count == 1)
    #expect(doc[5] == .list(ordered: true, start: 1, items: [[.paragraph([.text("删除了")])], [.paragraph([.text("README")])]]))
    #expect(doc[6] == .code(lang: "ts", text: "const x = 1"))
  }

  /// `<br>` is a line break, and a paragraph of nothing but breaks adds no block: a model stuck on the tag filled one
  /// reply with thousands of them, which the stream must also drop
  @Test func htmlBreaks() {
    #expect(Markdown.parse("a<br>b<BR/>c <br />\nd") == [.paragraph([.text("a"), .lineBreak, .text("b"), .lineBreak, .text("c "), .lineBreak, .text("d")])])
    let runaway = "完成。\n\n" + Array(repeating: "<br>", count: 500).joined(separator: "\n\n") + "\n\n<b>不是换行</b>"
    #expect(Markdown.parse(runaway) == [.paragraph([.text("完成。")]), .paragraph([.text("<b>不是换行</b>")])])
    var stream = MarkdownStream()
    _ = stream.parse(String(runaway.prefix(400)))
    #expect(stream.parse(runaway) == Markdown.parse(runaway))
  }

  @Test func streamingSafety() {
    // An unclosed fence runs to the end; unclosed delimiters stay literal
    #expect(Markdown.parse("```\nlet a") == [.code(lang: nil, text: "let a")])
    #expect(Markdown.parse("**half") == [.paragraph([.text("**half")])])
    #expect(Markdown.parse("`open") == [.paragraph([.text("`open")])])
  }

  @Test func dollarsStayText() {
    #expect(Markdown.parse("价格 $5 和 $10") == [.paragraph([.text("价格 $5 和 $10")])])
    #expect(Markdown.parse("$$\nx^2\n$$") == [.math("x^2")])
  }

  @Test func texDisplayDelimiters() {
    let tex = #"\operatorname{softmax}\left(\frac{QK^\top}{\sqrt{d_k}}\right)V"#
    #expect(Markdown.parse("前言\n\\[\n\(tex)\n\\]\n结尾") == [.paragraph([.text("前言")]), .math(tex), .paragraph([.text("结尾")])])
    #expect(Markdown.parse("\\[x_t\\]") == [.math("x_t")])
    #expect(Markdown.parse("```\n\\[x_t\\]\n```") == [.code(lang: nil, text: "\\[x_t\\]")])
    #expect(Markdown.parse("\\[\n\n结尾").last == .paragraph([.text("结尾")]))
  }

  @Test func nestedList() {
    let doc = Markdown.parse("- a\n  - b\n- c")
    #expect(doc == [.list(ordered: false, start: 1, items: [
      [.paragraph([.text("a")]), .list(ordered: false, start: 1, items: [[.paragraph([.text("b")])]])],
      [.paragraph([.text("c")])],
    ])])
  }

  /// The streamed parse keeps settled blocks and parses the tail again: at every length of a growing text, and after a
  /// rewrite, it equals a whole parse. The documents put block ends where the deciding line comes late (a paragraph a
  /// table interrupts only once its delimiter row arrives, or no longer once that row grows into text, a list a blank
  /// line does not end, an unclosed fence)
  @Test func streamMatchesWholeParse() {
    let docs = [
      "开头\n\\[\n\\frac{a}{b}\n\\]\n结尾\n\n\\[x^2\\]",
      "## 标题\n\n段落一，`code` 和 **粗体**。\n第二行\n| a | b |\n|---|---|\n| 1 | 2 |\n\n结尾段落",
      "- 一\n- 二\n\n- 三，空行后仍是同一个列表\n  续行\n\n1. 新列表\n2. 第二项\n\n---\n\n> 引用\n惰性续行\n\n收尾",
      "前言\n\n```rust\nfn a() {}\n\nfn b() {}\n```\n\n$$\nx^2\n$$\n\n- a\n  - b\n- c\n\n| x |\n|:-:|\n| y |",
      "开头一段，没有空行\n- 列表打断段落\n3. 有序从三开始不打断\n# 标题打断\n正文",
      // A delimiter row that stops being one as its line grows: the table it made goes back into the paragraph
      "段落\n| a |\n|---|之后变成文字\n\n尾",
    ]
    for doc in docs {
      var stream = MarkdownStream()
      let chars = Array(doc)
      for end in 1...chars.count {
        let text = Remend.repair(String(chars[..<end]))
        let streamed = stream.parse(text)
        let whole = Markdown.parse(text)
        if streamed != whole { Issue.record("diverged at \(end) of \(doc.prefix(12))"); break }
      }
      // A rewrite, not an extension: the shared lines are reused only where equal
      let rewritten = String(doc.reversed())
      #expect(stream.parse(rewritten) == Markdown.parse(rewritten))
      #expect(stream.parse(doc) == Markdown.parse(doc))
    }
  }

  @Test func githubAlerts() {
    #expect(Markdown.parse("> [!NOTE]\n> Helpful note.") == [
      .alert(.note, [.paragraph([.text("Helpful note.")])]),
    ])
    #expect(Markdown.parse("> [!tip] Summary:\n>\n> 1. NUMA `taskset`") == [
      .alert(.tip, [
        .paragraph([.text("Summary:")]),
        .list(ordered: true, start: 1, items: [[.paragraph([.text("NUMA "), .code("taskset")])]]),
      ]),
    ])
    #expect(Markdown.parse("> [!IMPORTANT]\n>\n> Key point") == [
      .alert(.important, [.paragraph([.text("Key point")])]),
    ])
    #expect(Markdown.parse("> [!WARNING]\n> Watch out") == [
      .alert(.warning, [.paragraph([.text("Watch out")])]),
    ])
    #expect(Markdown.parse("> [!CAUTION]") == [.alert(.caution, [])])
    // Non-alert quotes and adjacent-text markers stay regular quotes
    #expect(Markdown.parse("> [!UNKNOWN]\n> Body") == [
      .quote([.paragraph([.text("[!UNKNOWN] Body")])]),
    ])
    #expect(Markdown.parse("> [!TIP]adjacent") == [
      .quote([.paragraph([.text("[!TIP]adjacent")])]),
    ])
    #expect(Markdown.parse("> [!TIP]`code`") == [
      .quote([.paragraph([.text("[!TIP]"), .code("code")])]),
    ])
  }

  @Test func htmlImages() {
    #expect(Markdown.parse(#"<img src="docs/assets/logo.svg" alt="Beryl" width="96">"#) == [
      .paragraph([.image(url: "docs/assets/logo.svg", alt: "Beryl")]),
    ])
    #expect(Markdown.parse("<IMG alt='A &amp; B' src='logo.svg' />") == [
      .paragraph([.image(url: "logo.svg", alt: "A & B")]),
    ])
    // Missing src or unclosed tag stays literal text
    #expect(Markdown.parse(#"<img alt="no src">"#) == [
      .paragraph([.text(#"<img alt="no src">"#)]),
    ])
    #expect(Markdown.parse(#"<img src="unclosed.svg""#) == [
      .paragraph([.text(#"<img src="unclosed.svg""#)]),
    ])
  }
}
