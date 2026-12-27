import AcpiraDesign
import AcpiraMarkdown
import AcpiraModels
import SwiftUI
#if canImport(UIKit)
import UIKit
#endif

// SharePreview.tsx ShareCard and shareCapture.ts on the phone: a reply as a watermarked picture. The card is drawn off
// screen and opens in the chat's Lightbox, whose share button hands it to the system (save, copy, send).

/// The watermark line's facts (turnActionHelpers.ts ShareMeta)
struct ShareMeta: Equatable {
  var title: String
  var agent: AgentId
  var agentName: String
  var model: String?
  var brand: String?
}

/// turnShareMeta: the session's title and the model that answered with its vendor. The peer's own id when it reported
/// one, else the prompt's selection, else the session's current model
func shareMeta(title: String, agent: AgentId, agentName: String, usage: TurnUsage?, settings: TurnSettings?,
               controls: SessionControls) -> ShareMeta {
  let control = controls.options.first { $0.category == "model" }
  let id = usage?.model ?? control.flatMap { settings?.config[$0.id] ?? $0.value }
  var meta = ShareMeta(title: title, agent: agent, agentName: agentName)
  if let id, let option = control.flatMap({ offeredOption($0.options, id) }) {
    // The family alone, as the statistics card names it; a Fusion pair keeps its whole name
    let parsed = ModelCatalog.parse(option.name)
    meta.model = parsed.lead == nil ? parsed.family : option.name
    meta.brand = VendorBrand.of(option.id, name: option.name, agent: agent)
  } else if let id {
    meta.model = id
    meta.brand = VendorBrand.of(id, agent: agent)
  }
  return meta
}

/// The option a reported id stands for: an exact match, else the only one differing by its `[…]` hint (Claude reports
/// `fable[1m]` for an offered `fable`), as the webview's offeredModel matches it
private func offeredOption(_ options: [SessionOption], _ id: String) -> SessionOption? {
  if let exact = options.first(where: { $0.id == id }) { return exact }
  let bare = { (s: String) -> Substring in s.hasSuffix("]") ? (s.lastIndex(of: "[").map { s[..<$0] } ?? Substring(s)) : Substring(s) }
  let same = options.filter { bare($0.id) == bare(id) }
  return same.count == 1 ? same[0] : nil
}

/// What a reply's picture holds: the image results that stay in view outside the process fold, then the reply's prose.
/// Videos and widgets are left out: neither draws off screen
struct ShareContent {
  var images: [ToolCallBlock]
  var reply: [TextBlock]
  var selection: AttributedString? = nil

  init(_ turn: AgentTurn) {
    let split = splitCodexBlocks(turn.blocks)
    images = split.process.compactMap { block in
      guard let call = block.toolCall, isImageResult(call), !toolImages(call).isEmpty,
            call.verbKey != "verb.showVideo", call.verbKey != "verb.showWidget" else { return nil }
      return call
    }
    reply = split.reply
    // A tail the split finds nothing in: the turn's plain text, as the copy action takes it
    if reply.isEmpty { reply = turn.blocks.compactMap { if case .text(let b) = $0 { b } else { nil } } }
  }

  init(selection: AttributedString) {
    images = []
    reply = []
    self.selection = selection
  }

  var isEmpty: Bool {
    selection == nil && images.isEmpty && !reply.contains { !$0.markdown.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
  }

  /// Only the images this screenshot actually renders, deduplicated in reading order.
  func mediaSources(session: String?) -> [MediaSource] {
    var out: [MediaSource] = []
    var seen: Set<MediaSource> = []
    func add(_ source: MediaSource?) {
      guard let source, seen.insert(source).inserted else { return }
      out.append(source)
    }
    for call in images {
      for image in toolImages(call) { add(.agentImage(blob: image.blob, uri: image.uri, session: session)) }
    }
    for block in reply {
      for image in MediaLoader.markdownImages(block.markdown) {
        add(.markdown(image.src, images: block.images, session: session))
      }
    }
    return out
  }

  /// Parsed reply blocks reused from `ReplyParses.shared`, avoiding fresh Markdown parsing during screenshot layout.
  func parsedReply() -> [(block: TextBlock, parsed: ParsedReply)] {
    reply.map { ($0, ReplyParses.shared($0.markdown)) }
  }

  /// True when any inline code chip can trigger a post-layout height adjustment (`Text.LayoutKey`).
  var needsLayoutSettle: Bool {
    guard selection == nil else { return false }
    let growth = WebType.text1.inlineGrowth(WebType.mono)
    guard growth.top + growth.bottom > 0 else { return false }
    return parsedReply().contains { _, parsed in
      if parsed.slices.isEmpty { return Self.hasChippedInline(parsed.blocks) }
      return parsed.slices.contains { Self.hasChippedInline($0.blocks) }
    }
  }

  /// Uncached fenced code blocks (language, source) and complex Mermaid sources to warm off the main thread.
  func asyncWork(scheme: ColorScheme) -> (code: [(text: String, language: String)], mermaid: [String]) {
    let theme = CodeTheme(scheme)
    var code: [(text: String, language: String)] = []
    var seenCode: Set<String> = []
    var mermaid: [String] = []
    var seenMermaid: Set<String> = []
    func scan(_ blocks: [MDBlock]) {
      for block in blocks {
        switch block {
        case .code(let lang, let text):
          if lang == "mermaid", text.utf8.count < StaticReplySlices.threshold {
            if MermaidBlock(source: text) == nil, seenMermaid.insert(text).inserted {
              mermaid.append(text)
            }
          } else if let language = fenceLanguage(lang), text.utf8.count <= SyntaxHighlighter.maxSourceBytes,
                    SyntaxHighlighter.shared.cached(text, language: language, theme: theme) == nil,
                    seenCode.insert("\(language)\u{0}\(text)").inserted {
            code.append((text, language))
          }
        case .list(_, _, let items):
          for item in items { scan(item) }
        case .quote(let inner), .alert(_, let inner):
          scan(inner)
        default:
          break
        }
      }
    }
    for (_, parsed) in parsedReply() {
      if parsed.slices.isEmpty { scan(parsed.blocks) }
      else { for slice in parsed.slices { scan(slice.blocks) } }
    }
    return (code, mermaid)
  }

  private static func hasChippedInline(_ blocks: [MDBlock]) -> Bool {
    for block in blocks {
      switch block {
      case .paragraph(let inlines), .heading(_, let inlines):
        if InlineRuns(inlines).contains(.code) { return true }
      case .list(_, _, let items):
        if items.contains(where: hasChippedInline) { return true }
      case .quote(let inner), .alert(_, let inner):
        if hasChippedInline(inner) { return true }
      case .table(_, let header, let rows):
        if header.contains(where: { InlineRuns($0).contains(.code) })
          || rows.contains(where: { $0.contains(where: { InlineRuns($0).contains(.code) }) }) { return true }
      default:
        break
      }
    }
    return false
  }
}

enum ShareTokens {
  // .acp-share-card: the frame a step under the page, the sheet the lightest tone, code sunk into the sheet
  static let frame = Swatch(Swatches.bg0.dark.mix(.black(1), 0.96), RGBA(hex: 0xffffff).mix(.black(1), 0.94)).color
  static let sheet = Swatch(Swatches.bg0.dark.mix(.white(1), 0.99), RGBA(hex: 0xffffff)).color
  static let sheetLine = Swatch(.white(0.07), Swatches.conversationLine.light).color
  static let code = Swatch(.black(0.1), .black(0.03)).color
  /// The light sheet's lift off the frame; the dark one takes a tone step only
  static let lift = Swatch(.black(0), .black(0.07)).color
  static let liftRadius: CGFloat = 10
  static let liftY: CGFloat = 8
  /// The vendor's colour in the frame's corner: its strength, and how far it reaches (80% of the card, gone at 60%)
  static let glow = 0.09
  static let glowReach: CGFloat = 0.48
  static let watermark = 0.85
  /// shareCapture.ts MAX_CANVAS_PIXELS and MAX_CANVAS_SIDE
  static let maxPixels: CGFloat = 16_000_000
  static let maxSide: CGFloat = 16_384

  /// Computes the final raster scale before allocating any bitmap so tall replies stay within pixel and texture limits.
  static func rasterScale(for size: CGSize, requested: CGFloat) -> CGFloat {
    guard size.width > 0, size.height > 0 else { return requested }
    let areaCap = (maxPixels / (size.width * size.height)).squareRoot()
    let sideCap = min(maxSide / size.width, maxSide / size.height)
    var scale = min(requested, areaCap, sideCap)
    // ImageRenderer rounds pixel bounds up; trim slightly when rounding would push past the pixel budget.
    if scale < requested {
      let pw = ceil(size.width * scale)
      let ph = ceil(size.height * scale)
      if pw * ph > maxPixels {
        scale *= (maxPixels / (pw * ph)).squareRoot() * 0.999
      }
    }
    return max(0.05, scale)
  }

  /// Exact inner table scrollport width inside a `ShareCard` of outer `width` points.
  static func tableViewport(for width: CGFloat) -> CGFloat {
    let frameInset = (Metrics.gap * 5 / 4 + Metrics.hairline) * 2
    let sheetInset = (Metrics.pad + Metrics.hairline) * 2
    return max(0, width - frameInset - sheetInset - Metrics.hairline * 2)
  }
}

/// The card in two layers: the reply on a raised sheet, the frame under it carrying one line that names the session on
/// the left and the model on the right
struct ShareCard: View {
  let meta: ShareMeta
  let content: ShareContent

  var body: some View {
    let tint = VendorBrand.color(meta.brand)
    VStack(spacing: 0) {
      VStack(alignment: .leading, spacing: Metrics.gap) {
        ForEach(content.images, id: \.id) { ImageResults(block: $0) }
        ForEach(Array(content.reply.enumerated()), id: \.offset) { _, block in
          let layout = ReplyParses.shared(block.markdown)
          Group {
            if layout.slices.isEmpty {
              Prose(blocks: layout.blocks, tone: .reply)
            } else {
              VStack(alignment: .leading, spacing: Metrics.gap) {
                ForEach(layout.slices.indices, id: \.self) { i in
                  Prose(slice: layout.slices[i], tone: .reply)
                }
              }
            }
          }
          .environment(\.markdownImages, block.images)
        }
        if let selection = content.selection {
          Text(selection)
            .textStyle(WebType.text1)
            .foregroundStyle(Palette.fg1)
        }
      }
      .environment(\.codeFill, ShareTokens.code)
      .environment(\.imageInFold, false)
      // The CSS borders take room; the strokes below do not
      .padding(Metrics.pad + Metrics.hairline)
      .frame(maxWidth: .infinity, alignment: .leading)
      .background(ShareTokens.sheet, in: RoundedRectangle(cornerRadius: Metrics.rMd))
      .overlay(RoundedRectangle(cornerRadius: Metrics.rMd).strokeBorder(ShareTokens.sheetLine))
      .shadow(color: ShareTokens.lift, radius: ShareTokens.liftRadius, y: ShareTokens.liftY)
      watermark(tint)
    }
    // The frame (.acp-share-card px/pt-share-frame, pb-gap-half): gap × 5/4 on the sides and top
    .padding(EdgeInsets(top: Metrics.gap * 5 / 4, leading: Metrics.gap * 5 / 4, bottom: Metrics.s1_5, trailing: Metrics.gap * 5 / 4))
    .padding(Metrics.hairline)
    .background {
      ShareTokens.frame
      if let tint {
        EllipticalGradient(colors: [tint.opacity(ShareTokens.glow), tint.opacity(0)], center: .bottomTrailing,
                           startRadiusFraction: 0, endRadiusFraction: ShareTokens.glowReach)
      }
    }
    .clipShape(RoundedRectangle(cornerRadius: Metrics.rLg))
    .overlay(RoundedRectangle(cornerRadius: Metrics.rLg).strokeBorder(Palette.conversationLine))
  }

  private func watermark(_ tint: Color?) -> some View {
    HStack(spacing: Metrics.gap) {
      HStack(spacing: Metrics.s1) {
        VendorMark(brand: "acpira", name: "Acpira", size: WebMetrics.icon).foregroundStyle(Palette.fg3)
        Text(web: "Acpira", paragraph: false).lineLimit(1)
      }
      Spacer(minLength: 0)
      HStack(spacing: Metrics.s1) {
        if let model = meta.model {
          VendorMark(brand: meta.brand, name: model, size: WebMetrics.icon, colored: true).foregroundStyle(tint ?? Palette.fg2)
        } else {
          VendorMark(brand: meta.agent, name: meta.agentName, size: WebMetrics.icon).foregroundStyle(Palette.fg3)
        }
        Text(web: meta.model ?? meta.agentName, paragraph: false).lineLimit(1).fixedSize()
      }
    }
    .textStyle(WebType.text4, weight: .medium)
    .foregroundStyle(Palette.fg2)
    .opacity(ShareTokens.watermark)
    // In by the sheet's corner radius (--spacing-share-mark-x): the ends land where its straight edges begin
    .padding(.horizontal, Metrics.rMd)
    .padding(.top, Metrics.pad)
    .padding(.bottom, Metrics.gap)
  }
}

#if canImport(UIKit)
enum ShareCapture {
  private struct CacheKey: Equatable {
    var meta: ShareMeta
    var imageCallIds: [String]
    var replyTexts: [String]
    var selection: AttributedString?
    var sources: [MediaSource]
    var imageTokens: [ObjectIdentifier?]
    var width: CGFloat
    var scheme: ColorScheme
    var scale: CGFloat
    var accent: String
  }

  private static var recent: [(key: CacheKey, image: DecodedImage)] = []
  private static let cacheLimit = 2

  /// Pre-warms exact image dependencies, uncached Shiki code highlights (off main actor), and non-flowchart Mermaid
  /// diagrams so `ImageRenderer` paints cleanly in a single budgeted pass.
  static func prepare(_ content: ShareContent, session: String?, scheme: ColorScheme, scale: CGFloat,
                      media: MediaLoader) async {
    let sources = content.mediaSources(session: session)
    let work = content.asyncWork(scheme: scheme)
    let theme = CodeTheme(scheme)
    let mermaidDark = scheme == .dark
    let mermaidScale = max(scale, 2)
    let pendingMermaid = work.mermaid.filter {
      MermaidRenderer.shared.cached($0, dark: mermaidDark, scale: mermaidScale) == nil
    }
    guard !sources.isEmpty || !work.code.isEmpty || !pendingMermaid.isEmpty else { return }

    async let imagesDone: Void = media.preload(sources)
    async let codeDone: Void = {
      guard !work.code.isEmpty else { return }
      let jobs = work.code
      await Task.detached(priority: .userInitiated) {
        for job in jobs {
          _ = SyntaxHighlighter.shared.tokenize(job.text, language: job.language, theme: theme)
        }
      }.value
    }()
    async let mermaidDone: Void = {
      for source in pendingMermaid {
        _ = try? await MermaidRenderer.shared.picture(source, dark: mermaidDark, scale: mermaidScale)
      }
    }()
    _ = await (imagesDone, codeDone, mermaidDone)
  }

  static func open(_ card: ShareCard, scale: CGFloat, media: MediaScope, accent: Color) async {
    guard let lightbox = media.lightbox else { return }
    // A hosted cell's environment can still hold the launch scheme (ios-ui.md).
    let window = UIApplication.shared.connectedScenes.compactMap { ($0 as? UIWindowScene)?.keyWindow }.first
    let scheme: ColorScheme = window?.traitCollection.userInterfaceStyle == .light ? .light : .dark
    await prepare(card.content, session: media.session, scheme: scheme, scale: scale, media: media.loader)
    let key = cacheKey(card, width: Metrics.contentW, scheme: scheme, scale: scale, media: media, accent: accent)
    let image: DecodedImage
    if let hit = recent.first(where: { $0.key == key })?.image {
      image = hit
    } else if let rendered = await render(card, width: Metrics.contentW, scheme: scheme, scale: scale,
                                          media: media, accent: accent) {
      remember(key, image: rendered)
      image = rendered
    } else {
      return
    }
    let title = card.meta.title
    lightbox.open(LightboxItem(image: image, name: title.isEmpty ? nil : title, framed: true))
  }

  /// The card as a picture `width` points wide, measured without allocating a bitmap and drawn once at the
  /// pixel- and texture-budgeted scale. Its images and async diagrams should be warmed via `prepare` first.
  static func render(_ card: ShareCard, width: CGFloat, scheme: ColorScheme, scale: CGFloat, media: MediaScope,
                     accent: Color) async -> DecodedImage? {
    let content = card
      .frame(width: width)
      .fixedSize(horizontal: false, vertical: true)
      .environment(\.colorScheme, scheme)
      .environment(\.displayScale, scale)
      .environment(\.tableViewport, ShareTokens.tableViewport(for: width))
      .environment(\.snapshot, true)
      .environment(\.motionEnabled, false)
      .environment(\.quietEntrance, true)
      .environment(\.agentAccent, accent)
      // No Lightbox: the picture's images take no taps
      .environment(\.media, MediaScope(session: media.session, loader: media.loader))
    let renderer = ImageRenderer(content: content)
    // The palette's dynamic colours resolve against the current trait collection, not the SwiftUI environment
    let traits = UITraitCollection(userInterfaceStyle: scheme == .dark ? .dark : .light)
    // Measure layout geometry without allocating a throwaway full-resolution bitmap.
    var measured = CGSize.zero
    traits.performAsCurrent {
      renderer.render { size, _ in measured = size }
    }
    if card.content.needsLayoutSettle {
      // Yield one run-loop turn if inline code chip growth wrote state during pass 1, then re-measure (still zero pixels).
      await Task.yield()
      var settled = CGSize.zero
      traits.performAsCurrent {
        renderer.render { size, _ in settled = size }
      }
      if settled.width > 0 && settled.height > 0 { measured = settled }
    }
    renderer.scale = ShareTokens.rasterScale(for: measured, requested: scale)
    var cgImage: CGImage?
    traits.performAsCurrent { cgImage = renderer.cgImage }
    return cgImage.map { DecodedImage(cgImage: $0) }
  }

  private static func cacheKey(_ card: ShareCard, width: CGFloat, scheme: ColorScheme, scale: CGFloat,
                               media: MediaScope, accent: Color) -> CacheKey {
    let sources = card.content.mediaSources(session: media.session)
    let tokens = sources.map { source in media.loader.peek(source).map { ObjectIdentifier($0.cgImage) } }
    return CacheKey(
      meta: card.meta,
      imageCallIds: card.content.images.map(\.id),
      replyTexts: card.content.reply.map(\.markdown),
      selection: card.content.selection,
      sources: sources,
      imageTokens: tokens,
      width: width,
      scheme: scheme,
      scale: scale,
      accent: accent.description
    )
  }

  private static func remember(_ key: CacheKey, image: DecodedImage) {
    recent.removeAll { $0.key == key }
    recent.append((key, image))
    if recent.count > cacheLimit { recent.removeFirst(recent.count - cacheLimit) }
  }
}
#endif
