import AcpiraDesign
import AcpiraModels
import SwiftUI

// The review on the phone (panel/FileTree.tsx's changes, panel/FileViewer.tsx), read-only: the files the session
// changed with their counts, and one file as it is now with the removed lines put back and the added ones tinted, a
// change navigator in the bar. A file link in a reply opens the same page at its line.

/// The files the session's edits left changed
struct ChangesScreen: View {
  let sessionId: String
  @Environment(AppModel.self) private var model
  @State private var files: [ProjectChange]?

  var body: some View {
    List {
      if let files {
        if files.isEmpty {
          Text(web: t("mobile.changes.none"), paragraph: false).foregroundStyle(Palette.fg3)
        } else {
          Section {
            ForEach(files, id: \.path) { change in
              NavigationLink(value: Route.file(session: sessionId, path: change.path, line: nil)) {
                ChangeRow(change: change)
              }
            }
          } header: {
            let add = files.reduce(0) { $0 + $1.add }, del = files.reduce(0) { $0 + $1.del }
            HStack(spacing: Metrics.s1_5) {
              Text(verbatim: t("panel.fileCount", ["n": files.count]))
              DiffCounts(add: add, del: del)
            }
          }
        }
      } else {
        ProgressView().frame(maxWidth: .infinity)
      }
    }
    .formPage()
    .navigationTitle(t("panel.changes"))
    .navigationBarTitleDisplayModeInline()
    .task { files = await model.changes(sessionId) }
    .refreshable { files = await model.changes(sessionId) }
  }
}

/// One changed file: its name, the folder under it, the counts at the end; a deleted file is struck through
struct ChangeRow: View {
  let change: ProjectChange
  var body: some View {
    HStack(spacing: Metrics.gap) {
      VStack(alignment: .leading, spacing: Metrics.s0_5) {
        Text(verbatim: fileName(change.path)).lineLimit(1).truncationMode(.middle)
          .strikethrough(change.gone == true)
        let dir = folderOf(change.path)
        if !dir.isEmpty {
          Text(verbatim: dir).lineLimit(1).truncationMode(.head).textStyle(TypeScale.text2).foregroundStyle(Palette.fg3)
        }
      }
      Spacer(minLength: 0)
      DiffCounts(add: change.add, del: change.del)
    }
  }
}

/// `+12 −3` in the diff colours, as the tool rows' DiffStat
struct DiffCounts: View {
  let add: Int
  let del: Int
  var body: some View {
    HStack(spacing: Metrics.s1) {
      if add > 0 { Text(verbatim: "+\(add)").foregroundStyle(Palette.ok) }
      if del > 0 { Text(verbatim: "−\(del)").foregroundStyle(Palette.danger.opacity(0.8)) }
    }
    .textStyle(TypeScale.text2)
    .monospacedDigit()
  }
}

/// The last preview choice, carried to the next Markdown file opened (FileViewer.tsx previewMarkdown). Rendered
/// first: on a phone the source is the slower way to read a document
@MainActor private var previewMarkdown = true

/// One project file, read-only, its changes marked; opens at `line` or else at the first change. Markdown, SVG and
/// HTML files open rendered unless a link named their line, with a bar toggle back to the marked source; oversized HTML
/// files download and render inline directly without a prompt. Media and documents (`FileDownload.Kind`) download and
/// render inline directly inside the page; binaries and other oversized files offer their download instead
struct FileScreen: View {
  let sessionId: String
  let path: String
  var line: Int?
  @Environment(AppModel.self) private var model
  @Environment(\.colorScheme) private var scheme
  @State private var content: FileContent?
  @State private var tokens: [[CodeToken]?]?
  /// The change the navigator last went to
  @State private var at: Int?
  @State private var preview: Bool

  init(sessionId: String, path: String, line: Int? = nil) {
    self.sessionId = sessionId
    self.path = path
    self.line = line
    // A linked line can only be placed in the source
    // An SVG or HTML file opens rendered, whatever Markdown was last left in
    _preview = State(initialValue: line == nil && (isSvgPath(path) || isHtmlPath(path) || isMarkdownPath(path) && previewMarkdown))
  }

  var body: some View {
    Group {
      switch content {
      case _ where FileDownload.opensDirectly(path):
        FileDownload(sessionId: sessionId, path: path)
      case .failed(.tooLarge)? where isHtmlPath(path):
        FileDownload(sessionId: sessionId, path: path)
      case .failed(let error)? where error == .binary || error == .tooLarge:
        FileDownload(sessionId: sessionId, path: path, reason: message(error))
      case .lines(let lines)? where preview:
        if isSvgPath(path) { SvgPreview(text: currentText(lines)) }
        else if isHtmlPath(path) { HtmlPage(source: .text(currentText(lines))).ignoresSafeArea(edges: .bottom) }
        else { markdownPreview(lines) }
      case .lines(let lines)?:
        rows(lines)
      case .failed(let error)?:
        Text(web: message(error), paragraph: false).foregroundStyle(Palette.fg3)
          .frame(maxWidth: .infinity, maxHeight: .infinity)
      case nil:
        ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity)
      }
    }
    .background(Palette.bg0)
    .navigationTitle(fileName(path))
    .navigationBarTitleDisplayModeInline()
    .task {
      guard !FileDownload.opensDirectly(path) else { return }
      content = await model.file(sessionId, path: path)
    }
    .toolbar {
      let svg = isSvgPath(path), html = isHtmlPath(path)
      if svg || html || isMarkdownPath(path), case .lines? = content {
        ToolbarItem(placement: .primaryAction) {
          Button {
            preview.toggle()
            if !svg && !html { previewMarkdown = preview }
          } label: {
            Image(systemName: (svg ? "photo" : html ? "safari" : "book") + (preview ? ".fill" : ""))
          }
          .barButtonBase()
          .accessibilityLabel(Text(web: t(svg ? "panel.imagePreview" : html ? "mobile.attach.preview" : "panel.markdownPreview")))
          .accessibilityAddTraits(preview ? .isSelected : [])
        }
      }
    }
    // Coloured again when the scheme changes or when switching from preview to source
    .task(id: Highlight(content: content, theme: CodeTheme(scheme), preview: preview)) {
      guard !preview, case .lines(let lines)? = content, codeLanguage(path) != nil else { return }
      let theme = CodeTheme(scheme), path = path
      tokens = await Task.detached(priority: .utility) { SyntaxHighlighter.shared.diff(lines, path: path, theme: theme) }.value
    }
  }

  private struct Highlight: Equatable {
    var content: FileContent?
    var theme: CodeTheme
    var preview: Bool
  }

  private func rows(_ lines: [DiffLine]) -> some View {
    let starts = changeStarts(lines)
    let mono = WebType.mono
    let ch = mono.size * 0.602
    let digits = CGFloat(String(lines.compactMap { $0.newLine ?? $0.oldLine }.max() ?? 1).count)
    return ScrollViewReader { proxy in
      ScrollView(.vertical) {
        LazyVStack(alignment: .leading, spacing: 0) {
          ForEach(lines.indices, id: \.self) { i in
            let row = lines[i]
            HStack(alignment: .firstTextBaseline, spacing: 0) {
              Text(web: (row.kind == .del ? nil : row.newLine).map(String.init) ?? "", size: mono.size)
                .foregroundStyle(Palette.fg3)
                .monospacedDigit()
                .frame(width: (digits + 1) * ch, alignment: .trailing)
              Text(web: row.kind == .add ? "+" : row.kind == .del ? "−" : " ", size: mono.size)
                .foregroundStyle(row.kind == .add ? Palette.ok : row.kind == .del ? Palette.danger : Palette.fg3)
                .frame(width: 2 * ch)
              // Soft wrap: a phone column cannot scroll sideways inside a page that scrolls down
              Group {
                if let runs = tokens?[safe: i] ?? nil, !row.code.isEmpty { Text(codeRuns(runs, size: mono.size)) }
                else { Text(web: row.code.isEmpty ? "\u{200b}" : row.code, size: mono.size) }
              }
              .foregroundStyle(Palette.fg1)
              .frame(maxWidth: .infinity, alignment: .leading)
              .padding(.trailing, Metrics.pad)
            }
            .textStyle(WebType.codeOutput)
            .frame(minHeight: WebMetrics.codeOutputLine)
            .background(Rectangle().fill(row.kind == .add ? Palette.diffAdd : row.kind == .del ? Palette.diffDel : .clear))
            .id(i)
          }
        }
        .padding(.vertical, Metrics.gapHalf)
        .textSelection(.enabled)
      }
      .onAppear {
        // A linked line, else the first change, comes into view
        let target = line.flatMap { n in lines.firstIndex { $0.newLine == n } } ?? starts.first
        if let target { proxy.scrollTo(target, anchor: .center) }
      }
      .toolbar {
        if starts.count > 0 {
          ToolbarItemGroup(placement: .primaryAction) {
            Button { go(-1, starts, proxy) } label: { Image(systemName: "chevron.up") }
              .barButtonBase()
              .accessibilityLabel(Text(web: t("panel.prevChange")))
            Button { go(1, starts, proxy) } label: { Image(systemName: "chevron.down") }
              .barButtonBase()
              .accessibilityLabel(Text(web: t("panel.nextChange")))
          }
        }
      }
    }
  }

  /// The file as it is now, rendered the way a reply is; its file links and relative images resolve from the file's folder
  private func markdownPreview(_ lines: [DiffLine]) -> some View {
    ScrollView(.vertical) {
      Prose(markdown: markdownPreviewText(currentText(lines), dark: scheme == .dark))
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(Metrics.pad)
    }
    .modifier(MediaLayer(session: sessionId, loader: model.media))
    .environment(\.documentPath, path)
    .environment(\.openURL, OpenURLAction { url in
      guard let link = FileLinks.decode(url) else { return model.openLink(url) || WebPage.open(url) ? .handled : .systemAction }
      Task { await open(link) }
      return .handled
    })
  }

  /// FileViewer's link from a preview (ToolPanel.tsx openMarkdownLink): a relative path from the file's folder, or from
  /// the project's root when nothing is there
  private func open(_ link: FileLink) async {
    var target = link.path
    if let near = joinPath(folderOf(path), link.path), near != link.path {
      if case .failed(.missing) = await model.file(sessionId, path: near) {} else { target = near }
    }
    model.path.append(.file(session: sessionId, path: target, line: link.line))
  }

  /// The previous or next change, wrapping around
  private func go(_ step: Int, _ starts: [Int], _ proxy: ScrollViewProxy) {
    let current = at.flatMap { starts.firstIndex(of: $0) } ?? (step > 0 ? -1 : 0)
    let next = starts[(current + step + starts.count) % starts.count]
    at = next
    withAnimation(.easeOut(duration: Motion.durOpen)) { proxy.scrollTo(next, anchor: .center) }
  }

  private func message(_ error: ProjectError) -> String {
    switch error {
    case .missing: t("panel.error.missing")
    case .binary: t("panel.error.binary")
    case .tooLarge: t("panel.error.tooLarge")
    case .outside: t("panel.error.outside")
    case .noProject: t("panel.error.other", ["error": "no project"])
    // Only a file tree edit hears it, which a phone never sends
    case .exists: t("panel.error.other", ["error": "exists"])
    case .message(let text): t("panel.error.other", ["error": text])
    }
  }
}

/// The file as it is now: its rows without the removed lines put back
nonisolated func currentText(_ lines: [DiffLine]) -> String {
  lines.filter { $0.kind != .del }.map(\.code).joined(separator: "\n")
}

/// Where each run of changed lines starts
nonisolated func changeStarts(_ lines: [DiffLine]) -> [Int] {
  lines.indices.filter { i in lines[i].kind != .ctx && (i == 0 || lines[i - 1].kind == .ctx) }
}

/// Files the page can show rendered as well as as source (FileViewer.tsx isMarkdown)
nonisolated func isMarkdownPath(_ path: String) -> Bool {
  let name = fileName(path)
  guard let dot = name.lastIndex(of: ".") else { return false }
  return ["md", "markdown", "mdx"].contains(name[name.index(after: dot)...].lowercased())
}

nonisolated func isSvgPath(_ path: String) -> Bool { fileName(path).lowercased().hasSuffix(".svg") }

nonisolated func isHtmlPath(_ path: String) -> Bool {
  let name = fileName(path)
  guard let dot = name.lastIndex(of: ".") else { return false }
  return ["html", "htm"].contains(name[name.index(after: dot)...].lowercased())
}

/// FileViewer.tsx previewText: YAML front matter (a plan's or a skill's header) would render as a rule and a setext
/// heading, so it shows as a YAML block. Also normalizes `<picture>` (selecting the active theme's `<source>`) and
/// strips plain `<p>` / `<div>` / `<center>` alignment wrappers around standalone `<img>` tags outside code blocks.
nonisolated func markdownPreviewText(_ text: String, dark: Bool = false) -> String {
  let body: String
  if let m = text.prefixMatch(of: /---\r?\n([\s\S]*?)\r?\n---[ \t]*(?:\r?\n|$)/) {
    body = "```yaml\n\(m.1)\n```\n\n" + text[m.range.upperBound...]
  } else {
    body = text
  }
  return normalizeDocumentHtmlImages(body, dark: dark)
}

private enum DocumentHtmlPatterns {
  nonisolated(unsafe) static let picture = /(?is)<picture\b[^>]*>([\s\S]*?)<\/picture>/
  nonisolated(unsafe) static let tag = /(?is)<(source|img)\b([^>]*)>/
  nonisolated(unsafe) static let attr = /([a-zA-Z_:][\w:.-]*)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'=<>`]+))/
  nonisolated(unsafe) static let scheme = /^\(\s*prefers-color-scheme\s*:\s*(light|dark)\s*\)$/
  nonisolated(unsafe) static let wrapper = /(?is)<(p|div|center)(?:\s+[^>]*)?>\s*(<img\b[^>]*>)\s*<\/\1>/
  nonisolated(unsafe) static let fence = /^ {0,3}(`{3,}|~{3,})/
}

private nonisolated func normalizeDocumentHtmlImages(_ text: String, dark: Bool) -> String {
  guard text.contains("<") else { return text }
  // Split out fenced code blocks so HTML examples inside code fences stay untouched.
  let lines = text.split(separator: "\n", omittingEmptySubsequences: false).map(String.init)
  var out: [String] = []
  var prose: [String] = []
  var fenceChar: Character?
  var fenceLen = 0
  func flushProse() {
    guard !prose.isEmpty else { return }
    out.append(normalizeProseHtml(prose.joined(separator: "\n"), dark: dark))
    prose.removeAll(keepingCapacity: true)
  }
  for line in lines {
    if let fc = fenceChar {
      out.append(line)
      let trimmed = line.drop(while: { $0 == " " })
      if line.prefix(while: { $0 == " " }).count <= 3,
         trimmed.prefix(while: { $0 == fc }).count >= fenceLen,
         trimmed.drop(while: { $0 == fc }).allSatisfy({ $0 == " " || $0 == "\t" || $0 == "\r" }) {
        fenceChar = nil
      }
    } else if let m = line.firstMatch(of: DocumentHtmlPatterns.fence) {
      let marker = String(m.1)
      if marker.first == "`", line[m.range.upperBound...].contains("`") {
        prose.append(line)
      } else {
        flushProse()
        fenceChar = marker.first
        fenceLen = marker.count
        out.append(line)
      }
    } else {
      prose.append(line)
    }
  }
  flushProse()
  return out.joined(separator: "\n")
}

private nonisolated func normalizeProseHtml(_ text: String, dark: Bool) -> String {
  guard text.contains("<") else { return text }
  // Preserve inline code spans verbatim while rewriting HTML image wrappers around them.
  let chars = Array(text)
  var result = ""
  var chunkStart = 0
  var i = 0
  func flushChunk(_ end: Int) {
    guard end > chunkStart else { return }
    result += rewriteHtmlImages(String(chars[chunkStart..<end]), dark: dark)
  }
  while i < chars.count {
    if chars[i] == "`" {
      var width = 0
      while i + width < chars.count && chars[i + width] == "`" { width += 1 }
      var j = i + width
      var found = -1
      while j < chars.count {
        if chars[j] == "`" {
          var w = 0
          while j + w < chars.count && chars[j + w] == "`" { w += 1 }
          if w == width { found = j + w; break }
          j += w
        } else {
          j += 1
        }
      }
      if found > 0 {
        flushChunk(i)
        result += String(chars[i..<found])
        i = found
        chunkStart = i
        continue
      }
      i += width
    } else {
      i += 1
    }
  }
  flushChunk(chars.count)
  return result
}

private nonisolated func rewriteHtmlImages(_ text: String, dark: Bool) -> String {
  var s = text
  if s.localizedCaseInsensitiveContains("<picture") {
    var rebuilt = ""
    var cursor = s.startIndex
    for match in s.matches(of: DocumentHtmlPatterns.picture) {
      rebuilt += s[cursor..<match.range.lowerBound]
      if let img = collapsePicture(String(match.1), dark: dark) {
        rebuilt += img
      } else {
        rebuilt += s[match.range]
      }
      cursor = match.range.upperBound
    }
    rebuilt += s[cursor...]
    s = rebuilt
  }
  for _ in 0..<3 {
    let next = s.replacing(DocumentHtmlPatterns.wrapper) { match in String(match.2) }
    if next == s { break }
    s = next
  }
  return s
}

private nonisolated func collapsePicture(_ inner: String, dark: Bool) -> String? {
  var chosenSrc: String?
  var fallbackSrc: String?
  var alt = ""
  for m in inner.matches(of: DocumentHtmlPatterns.tag) {
    let tag = m.1.lowercased()
    var attrs: [String: String] = [:]
    for a in String(m.2).matches(of: DocumentHtmlPatterns.attr) {
      let val = a.2 ?? a.3 ?? a.4 ?? ""
      attrs[a.1.lowercased()] = String(val)
    }
    if tag == "source", chosenSrc == nil {
      let media = attrs["media"]?.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() ?? ""
      if let sm = media.firstMatch(of: DocumentHtmlPatterns.scheme) {
        if (sm.1 == "dark") != dark { continue }
      } else if !media.isEmpty {
        continue
      }
      if let srcset = attrs["srcset"],
         let first = srcset.split(separator: ",").first?.trimmingCharacters(in: .whitespacesAndNewlines).split(whereSeparator: \.isWhitespace).first {
        chosenSrc = String(first)
      }
    } else if tag == "img" {
      if let src = attrs["src"], !src.isEmpty { fallbackSrc = src }
      if let a = attrs["alt"] { alt = a }
    }
  }
  guard let src = chosenSrc ?? fallbackSrc else { return nil }
  let escSrc = src.replacingOccurrences(of: "\"", with: "&quot;")
  let escAlt = alt.replacingOccurrences(of: "\"", with: "&quot;")
  return "<img src=\"\(escSrc)\" alt=\"\(escAlt)\">"
}

/// `target` from the folder `dir`, `.` and `..` resolved; nil for an absolute target or one that climbs out of the root
nonisolated func joinPath(_ dir: String, _ target: String) -> String? {
  if target.hasPrefix("/") || target.hasPrefix("\\") || target.wholeMatch(of: /[A-Za-z]:[\\\/].*/) != nil { return nil }
  var parts = dir.split(whereSeparator: { $0 == "/" || $0 == "\\" }).map(String.init)
  for part in target.split(whereSeparator: { $0 == "/" || $0 == "\\" }) {
    if part == "." { continue }
    if part == ".." {
      guard !parts.isEmpty else { return nil }
      parts.removeLast()
    } else {
      parts.append(String(part))
    }
  }
  let joined = parts.joined(separator: "/")
  return dir.hasPrefix("/") ? "/" + joined : joined
}

nonisolated func fileName(_ path: String) -> String { path.split(whereSeparator: { $0 == "/" || $0 == "\\" }).last.map(String.init) ?? path }

nonisolated func folderOf(_ path: String) -> String {
  guard let cut = path.lastIndex(where: { $0 == "/" || $0 == "\\" }) else { return "" }
  return String(path[..<cut])
}
