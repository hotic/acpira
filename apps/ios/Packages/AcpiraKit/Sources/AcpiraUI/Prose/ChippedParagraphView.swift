#if os(iOS)
import AcpiraDesign
import AcpiraMarkdown
import CoreText
import SwiftUI
import UIKit

/// Settled inline-code paragraph drawn in a single CoreText pass on iOS. Chips, link hit regions,
/// and exact paragraph height come from one `CTTypesetter` layout, avoiding SwiftUI's `TextRenderer`
/// TextKit 2 path, `Text.LayoutKey` preference measurement, and second height write during scrolling.
struct ChippedParagraphView: UIViewRepresentable {
  let inlines: [MDInline]
  let style: TextStyle
  let ink: Color
  let strongInk: Color
  let accent: Color
  var weight: FontWeight = .regular
  var expand: Bool = true

  /// Returns true when any inline run holds RTL or bidirectional control characters so those paragraphs
  /// keep SwiftUI's native BiDi line alignment and link geometry instead of LTR CoreText offsets.
  static func hasBidi(_ inlines: [MDInline]) -> Bool {
    for inline in inlines {
      switch inline {
      case .text(let s), .code(let s):
        if containsBidiScalar(s) { return true }
      case .image(_, let alt):
        if containsBidiScalar(alt) { return true }
      case .strong(let c), .emphasis(let c), .strike(let c), .link(_, let c):
        if hasBidi(c) { return true }
      case .lineBreak:
        break
      }
    }
    return false
  }

  private static func containsBidiScalar(_ string: String) -> Bool {
    if string.utf8.allSatisfy({ $0 < 0x80 }) { return false }
    return string.unicodeScalars.contains { scalar in
      switch scalar.value {
      // All Unicode RTL/AL scripts (BMP + supplementary planes, including Adlam U+1E900 and Arabic Math U+1EE00)
      // plus explicit BiDi directional controls and isolates.
      case 0x0590...0x08FF, 0x200E...0x200F, 0x202A...0x202E, 0x2066...0x2069,
           0xFB1D...0xFDFF, 0xFE70...0xFEFF, 0x10800...0x10FFF, 0x1E800...0x1EFFF:
        true
      default:
        false
      }
    }
  }

  func makeUIView(context: Context) -> ChippedParagraphUIView {
    let view = ChippedParagraphUIView()
    view.backgroundColor = .clear
    view.isOpaque = false
    view.contentMode = .redraw
    view.setContentHuggingPriority(.defaultLow, for: .horizontal)
    view.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
    return view
  }

  func updateUIView(_ view: ChippedParagraphUIView, context: Context) {
    view.apply(inlines: inlines, style: style, mono: WebType.mono, ink: ink, strongInk: strongInk,
               accent: accent, weight: weight, expand: expand)
  }

  func sizeThatFits(_ proposal: ProposedViewSize, uiView: ChippedParagraphUIView, context: Context) -> CGSize? {
    var maxW = proposal.width ?? .greatestFiniteMagnitude
    if !maxW.isFinite { maxW = .greatestFiniteMagnitude }
    // Measurement never mutates `regions`: `ReadingTableLayout` probes with `cap` before placing at final width.
    let layout = uiView.measureLayout(for: max(1, maxW))
    let width: CGFloat
    if expand && maxW.isFinite && maxW < .greatestFiniteMagnitude / 2 {
      width = maxW
    } else {
      width = min(maxW, ceil(layout.maxLineWidth))
    }
    return CGSize(width: width, height: layout.totalHeight)
  }
}

final class ChippedParagraphUIView: TranscriptLinkView {
  private struct RenderSpec: Equatable {
    var inlines: [MDInline]
    var style: TextStyle
    var mono: TextStyle
    var weight: FontWeight
    var userInterfaceStyle: UIUserInterfaceStyle
    var accessibilityContrast: UIAccessibilityContrast
    var ink: UIColor
    var strongInk: UIColor
    var accent: UIColor
    var codeInk: UIColor
  }

  private var currentSpec: RenderSpec?
  private var rawInk = Color.white
  private var rawStrongInk = Color.white
  private var rawAccent = Color.blue
  private var expand = true
  private var attributed = NSAttributedString()
  private var plainText = ""
  private var typesetter: CTTypesetter?
  /// Two-slot width cache so table width probing (`cap`) and final column placement both hit without thrashing.
  private var primaryCache: (width: CGFloat, layout: ChipLayout)?
  private var probeCache: (width: CGFloat, layout: ChipLayout)?
  private var presentedWidth: CGFloat = -1

  override init(frame: CGRect) {
    super.init(frame: frame)
    isAccessibilityElement = true
    registerForTraitChanges([UITraitUserInterfaceStyle.self, UITraitAccessibilityContrast.self]) { (view: ChippedParagraphUIView, _) in
      view.rebuildForTraits()
    }
  }

  required init?(coder: NSCoder) { nil }

  func apply(inlines: [MDInline], style: TextStyle, mono: TextStyle, ink: Color, strongInk: Color,
             accent: Color, weight: FontWeight, expand: Bool) {
    self.expand = expand
    rawInk = ink
    rawStrongInk = strongInk
    rawAccent = accent
    let spec = makeSpec(inlines: inlines, style: style, mono: mono, ink: ink, strongInk: strongInk,
                        accent: accent, weight: weight)
    guard spec != currentSpec else { return }
    let metricsChanged = currentSpec?.style != spec.style || currentSpec?.mono != spec.mono
      || currentSpec?.weight != spec.weight || currentSpec?.inlines != spec.inlines
    currentSpec = spec
    rebuild(spec: spec, invalidateSize: metricsChanged)
  }

  private func makeSpec(inlines: [MDInline], style: TextStyle, mono: TextStyle, ink: Color,
                        strongInk: Color, accent: Color, weight: FontWeight) -> RenderSpec {
    RenderSpec(
      inlines: inlines,
      style: style,
      mono: mono,
      weight: weight,
      userInterfaceStyle: traitCollection.userInterfaceStyle,
      accessibilityContrast: traitCollection.accessibilityContrast,
      ink: UIColor(ink).resolvedColor(with: traitCollection),
      strongInk: UIColor(strongInk).resolvedColor(with: traitCollection),
      accent: UIColor(accent).resolvedColor(with: traitCollection),
      codeInk: UIColor(Palette.fg1).resolvedColor(with: traitCollection)
    )
  }

  private func rebuildForTraits() {
    guard let prev = currentSpec else { return }
    let next = makeSpec(inlines: prev.inlines, style: prev.style, mono: prev.mono, ink: rawInk,
                        strongInk: rawStrongInk, accent: rawAccent, weight: prev.weight)
    guard next != prev else { return }
    currentSpec = next
    rebuild(spec: next, invalidateSize: false)
  }

  private func rebuild(spec: RenderSpec, invalidateSize: Bool) {
    attributed = ChippedAttributed.make(inlines: spec.inlines, style: spec.style, mono: spec.mono,
                                        weight: spec.weight, ink: spec.ink, strongInk: spec.strongInk,
                                        accent: spec.accent, codeInk: spec.codeInk)
    plainText = ChippedAttributed.plain(spec.inlines)
    typesetter = attributed.length == 0 ? nil : CTTypesetterCreateWithAttributedString(attributed)
    primaryCache = nil
    probeCache = nil
    presentedWidth = -1
    accessibilityLabel = plainText
    if bounds.width > 1 {
      applyPresentedLayout(width: bounds.width)
    } else {
      regions = []
      isUserInteractionEnabled = false
    }
    if invalidateSize { invalidateIntrinsicContentSize() }
    setNeedsDisplay()
  }

  /// Pure measurement query that never mutates hit-test `regions` or `isUserInteractionEnabled`.
  func measureLayout(for width: CGFloat) -> ChipLayout {
    if let hit = primaryCache, abs(hit.width - width) < 0.01 { return hit.layout }
    if let hit = probeCache, abs(hit.width - width) < 0.01 { return hit.layout }
    let style = currentSpec?.style ?? WebType.text1
    let mono = currentSpec?.mono ?? WebType.mono
    let built = ChipLayout.make(attributed: attributed, typesetter: typesetter, width: width,
                                style: style, mono: mono)
    probeCache = primaryCache
    primaryCache = (width, built)
    return built
  }

  /// Publishes hit regions strictly for the view's laid-out bounds width.
  @discardableResult
  private func applyPresentedLayout(width: CGFloat) -> ChipLayout {
    let layout = measureLayout(for: width)
    if abs(presentedWidth - width) >= 0.01 {
      presentedWidth = width
      regions = layout.regions
      isUserInteractionEnabled = !regions.isEmpty
    }
    return layout
  }

  override var intrinsicContentSize: CGSize {
    let width = bounds.width > 1 ? bounds.width : 320
    let layout = measureLayout(for: width)
    return CGSize(width: expand ? UIView.noIntrinsicMetric : ceil(layout.maxLineWidth), height: layout.totalHeight)
  }

  override func layoutSubviews() {
    super.layoutSubviews()
    if bounds.width > 1 {
      applyPresentedLayout(width: bounds.width)
    } else {
      presentedWidth = -1
      regions = []
      isUserInteractionEnabled = false
    }
  }

  override func draw(_ rect: CGRect) {
    guard let ctx = UIGraphicsGetCurrentContext(), bounds.width > 1 else { return }
    let layout = applyPresentedLayout(width: bounds.width)
    let fill = UIColor(Palette.hover).resolvedColor(with: traitCollection)
    fill.setFill()
    for chip in layout.chips {
      UIBezierPath(roundedRect: chip.rect, cornerRadius: Metrics.rSm).fill()
    }
    for strike in layout.strikes {
      strike.color.setStroke()
      let path = UIBezierPath()
      path.move(to: CGPoint(x: strike.rect.minX, y: strike.rect.midY))
      path.addLine(to: CGPoint(x: strike.rect.maxX, y: strike.rect.midY))
      path.lineWidth = 1
      path.stroke()
    }
    ctx.saveGState()
    ctx.textMatrix = .identity
    ctx.translateBy(x: 0, y: bounds.height)
    ctx.scaleBy(x: 1, y: -1)
    for line in layout.lines {
      ctx.textPosition = CGPoint(x: 0, y: bounds.height - line.baselineY)
      CTLineDraw(line.line, ctx)
    }
    ctx.restoreGState()
  }
}

struct ChipLayout {
  struct Line {
    var line: CTLine
    var baselineY: CGFloat
    var hasChip: Bool
  }

  struct ChipBox {
    var rect: CGRect
    var hasVisibleGlyph: Bool
  }

  struct Strike {
    var rect: CGRect
    var color: UIColor
  }

  var lines: [Line]
  var chips: [ChipBox]
  var strikes: [Strike]
  var regions: [TranscriptLinkView.Region]
  var totalHeight: CGFloat
  var maxLineWidth: CGFloat
  var chipLines: Int

  static func make(attributed: NSAttributedString, typesetter: CTTypesetter?, width: CGFloat,
                   style: TextStyle, mono: TextStyle) -> ChipLayout {
    guard let typesetter, attributed.length > 0 else {
      return ChipLayout(lines: [], chips: [], strikes: [], regions: [],
                        totalHeight: style.lineHeight, maxLineWidth: 0, chipLines: 0)
    }
    let growth = style.inlineGrowth(mono)
    let outsetY = (mono.size * 0.1).rounded(.up)
    let nsString = attributed.string as NSString
    let length = attributed.length
    var start = 0
    var y: CGFloat = 0
    var lines: [Line] = []
    var chips: [ChipBox] = []
    var strikes: [Strike] = []
    var regions: [TranscriptLinkView.Region] = []
    var maxLineWidth: CGFloat = 0
    var chipLines = 0
    let bodyFont = style.mono
      ? MonoFont.ctFont(size: style.size, weight: .regular)
      : InterFont.ctFont(size: style.size, weight: .regular)
    let xHeight = CTFontGetXHeight(bodyFont)

    while start < length {
      var count = CTTypesetterSuggestLineBreak(typesetter, start, Double(width))
      if count <= 0 {
        count = max(1, nsString.rangeOfComposedCharacterSequence(at: start).length)
      }
      // On very narrow widths a leading U+2007 pad alone can fit without the first code glyph. Keep the leading
      // pad attached to the first grapheme cluster so no line renders an empty chip.
      if count == 1, start + 1 < length,
         attributed.attribute(.acpiraPad, at: start, effectiveRange: nil) != nil,
         attributed.attribute(.acpiraChip, at: start + 1, effectiveRange: nil) != nil,
         (start == 0 || attributed.attribute(.acpiraChip, at: start - 1, effectiveRange: nil) == nil) {
        let cluster = nsString.rangeOfComposedCharacterSequence(at: start + 1)
        count = 1 + max(1, cluster.length)
      }
      if start + count > length { count = length - start }
      // Keep a trailing U+2007 pad attached to its preceding code glyph instead of stranding an empty chip on the next line.
      let after = start + count
      if after < length,
         attributed.attribute(.acpiraPad, at: after, effectiveRange: nil) != nil,
         after > start,
         attributed.attribute(.acpiraChip, at: after - 1, effectiveRange: nil) != nil,
         (after + 1 == length || attributed.attribute(.acpiraChip, at: after + 1, effectiveRange: nil) == nil) {
        count += 1
      }
      let line = CTTypesetterCreateLine(typesetter, CFRange(location: start, length: count))
      let runs = (CTLineGetGlyphRuns(line) as? [CTRun]) ?? []
      let chipped = runs.contains { runHas($0, .acpiraChip) }
      let lineH = style.lineHeight + (chipped ? growth.top + growth.bottom : 0)
      let baselineY = y + style.baselineDepth + (chipped ? growth.top : 0)
      var ascent: CGFloat = 0
      var descent: CGFloat = 0
      var leading: CGFloat = 0
      let lineWidth = CGFloat(CTLineGetTypographicBounds(line, &ascent, &descent, &leading))
      maxLineWidth = max(maxLineWidth, lineWidth)

      var chip: ChipBox?
      var linkBox: (rect: CGRect, link: InlineLink)?
      func flushChip() {
        if let box = chip {
          chips.append(ChipBox(rect: box.rect.insetBy(dx: 0, dy: -outsetY), hasVisibleGlyph: box.hasVisibleGlyph))
        }
        chip = nil
      }
      func flushLink() {
        if let box = linkBox, box.rect.width > 0 {
          regions.append((CGRect(x: box.rect.minX, y: y, width: box.rect.width, height: lineH), box.link))
        }
        linkBox = nil
      }

      for run in runs {
        let range = CTRunGetStringRange(run)
        let x0 = CGFloat(CTLineGetOffsetForStringIndex(line, range.location, nil))
        let x1 = CGFloat(CTLineGetOffsetForStringIndex(line, range.location + range.length, nil))
        var runAscent: CGFloat = 0
        var runDescent: CGFloat = 0
        _ = CTRunGetTypographicBounds(run, CFRange(location: 0, length: 0), &runAscent, &runDescent, nil)
        let left = min(x0, x1)
        let right = max(x0, x1)
        let runRect = CGRect(x: left, y: baselineY - runAscent, width: max(0, right - left), height: runAscent + runDescent)
        if runHas(run, .acpiraChip) {
          let visible = !runHas(run, .acpiraPad) && range.length > 0
          if let prev = chip {
            chip = ChipBox(rect: prev.rect.union(runRect), hasVisibleGlyph: prev.hasVisibleGlyph || visible)
          } else {
            chip = ChipBox(rect: runRect, hasVisibleGlyph: visible)
          }
        } else {
          flushChip()
        }
        if let link = runLink(run) {
          // Only merge visually adjacent runs of the same link occurrence so non-contiguous RTL fragments keep separate hits.
          if let box = linkBox, box.link == link,
             abs(runRect.minX - box.rect.maxX) <= 1 || abs(box.rect.minX - runRect.maxX) <= 1 {
            linkBox = (box.rect.union(runRect), link)
          } else {
            flushLink()
            linkBox = (runRect, link)
          }
        } else {
          flushLink()
        }
        if runHas(run, .acpiraStrike), right > left {
          let strikeY = baselineY - xHeight * 0.35
          let color = runColor(run) ?? .label
          strikes.append(Strike(rect: CGRect(x: left, y: strikeY - 0.5, width: right - left, height: 1), color: color))
        }
      }
      flushChip()
      flushLink()
      if chipped { chipLines += 1 }
      lines.append(Line(line: line, baselineY: baselineY, hasChip: chipped))
      y += lineH
      start += count
    }
    // Preserve SwiftUI Text's empty trailing line when a paragraph ends with an explicit hard line break.
    if length > 0, nsString.character(at: length - 1) == 0x0A {
      y += style.lineHeight
    }
    return ChipLayout(lines: lines, chips: chips, strikes: strikes, regions: regions,
                      totalHeight: y, maxLineWidth: maxLineWidth, chipLines: chipLines)
  }
}

private extension NSAttributedString.Key {
  static let acpiraChip = NSAttributedString.Key("acpira.chip")
  static let acpiraPad = NSAttributedString.Key("acpira.pad")
  static let acpiraLink = NSAttributedString.Key("acpira.link")
  static let acpiraStrike = NSAttributedString.Key("acpira.strike")
}

private final class InlineLinkBox: NSObject {
  let link: InlineLink
  init(_ link: InlineLink) { self.link = link }
}

private func runHas(_ run: CTRun, _ key: NSAttributedString.Key) -> Bool {
  let attrs = CTRunGetAttributes(run) as NSDictionary
  return attrs[key] != nil
}

private func runLink(_ run: CTRun) -> InlineLink? {
  let attrs = CTRunGetAttributes(run) as NSDictionary
  return (attrs[NSAttributedString.Key.acpiraLink] as? InlineLinkBox)?.link
}

private func runColor(_ run: CTRun) -> UIColor? {
  let attrs = CTRunGetAttributes(run) as NSDictionary
  return attrs[NSAttributedString.Key.foregroundColor] as? UIColor
}

private enum ChippedAttributed {
  struct Marks {
    var weight: FontWeight
    var italic = false
    var strike = false
    var strong = false
  }

  struct Colors {
    var ink: UIColor
    var strong: UIColor
    var accent: UIColor
    var code: UIColor
  }

  static func plain(_ inlines: [MDInline]) -> String {
    Markdown.plain(inlines)
  }

  static func make(inlines: [MDInline], style: TextStyle, mono: TextStyle, weight: FontWeight,
                   ink: UIColor, strongInk: UIColor, accent: UIColor, codeInk: UIColor) -> NSAttributedString {
    let out = NSMutableAttributedString()
    let colors = Colors(ink: ink, strong: strongInk, accent: accent, code: codeInk)
    append(inlines, marks: Marks(weight: weight), parent: IndexPath(), style: style, mono: mono,
           colors: colors, to: out)
    if hasBreakable(inlines) {
      let font = InterFont.ctFont(size: style.size, weight: .regular, italic: false)
      out.append(NSAttributedString(string: CJKWidth.paragraphEnd, attributes: [
        .font: font,
        .foregroundColor: colors.ink,
      ]))
    }
    return out
  }

  private static func append(_ inlines: [MDInline], marks: Marks, parent: IndexPath, style: TextStyle,
                             mono: TextStyle, colors: Colors, to out: NSMutableAttributedString) {
    for i in inlines.indices {
      let cur = inlines[i]
      // Restore Chrome's break opportunity between adjacent breakable CJK runs across inline style boundaries.
      if i > 0, !isCode(cur), !isCode(inlines[i - 1]),
         let prev = lastScalar(of: inlines[i - 1]), CJKWidth.breakable(prev),
         let next = firstScalar(of: cur), CJKWidth.breakable(next) {
        out.append(NSAttributedString(string: "\u{200B}", attributes: [
          .font: InterFont.ctFont(size: style.size, weight: .regular),
          .foregroundColor: colors.ink,
        ]))
      }
      switch cur {
      case .text(let s):
        appendText(s, marks: marks, style: style, color: marks.strong ? colors.strong : colors.ink, to: out)
      case .lineBreak:
        out.append(NSAttributedString(string: "\n", attributes: fontAttrs(marks, style: style, color: colors.ink)))
      case .code(let s):
        let prev = i > 0 ? lastChar(of: inlines[i - 1]) : nil
        let next = i + 1 < inlines.count ? firstChar(of: inlines[i + 1]) : nil
        appendCode(s, index: parent.appending(i), after: prev, before: next, style: style, mono: mono,
                   colors: colors, to: out)
      case .strong(let children):
        var m = marks; m.weight = .semibold; m.strong = true
        append(children, marks: m, parent: parent.appending(i), style: style, mono: mono, colors: colors, to: out)
      case .emphasis(let children):
        var m = marks; m.italic = true
        append(children, marks: m, parent: parent.appending(i), style: style, mono: mono, colors: colors, to: out)
      case .strike(let children):
        var m = marks; m.strike = true
        append(children, marks: m, parent: parent.appending(i), style: style, mono: mono, colors: colors, to: out)
      case .image(_, let alt):
        appendText(alt, marks: marks, style: style, color: marks.strong ? colors.strong : colors.ink, to: out)
      case .link(let url, let children):
        appendLink(url, children: children, index: parent.appending(i), marks: marks, style: style,
                   colors: colors, to: out)
      }
    }
  }

  private static func fontAttrs(_ marks: Marks, style: TextStyle, color: UIColor) -> [NSAttributedString.Key: Any] {
    var attrs: [NSAttributedString.Key: Any] = [
      .font: InterFont.ctFont(size: style.size, weight: marks.weight, italic: marks.italic),
      .foregroundColor: color,
    ]
    if marks.strike { attrs[.acpiraStrike] = true }
    return attrs
  }

  /// Appends `string` with Chrome's CJK break opportunities and 0.02em CJK widening matching `CJKWidth.attributed`.
  private static func appendShaped(_ string: String, size: CGFloat, baseTracking: CGFloat,
                                   baseAttrs: [NSAttributedString.Key: Any], to out: NSMutableAttributedString) {
    guard !string.isEmpty else { return }
    if string.utf8.allSatisfy({ $0 < 0x80 }) {
      var attrs = baseAttrs
      if baseTracking != 0 { attrs[.kern] = baseTracking }
      out.append(NSAttributedString(string: string, attributes: attrs))
      return
    }
    let shaped = CJKWidth.breakOpportunities(string)
    let scalars = shaped.unicodeScalars
    var chunk = String.UnicodeScalarView()
    var inKern = false
    func flush() {
      guard !chunk.isEmpty else { return }
      var attrs = baseAttrs
      if inKern {
        attrs[.kern] = size * CJKWidth.extra
      } else if baseTracking != 0 {
        attrs[.kern] = baseTracking
      }
      out.append(NSAttributedString(string: String(chunk), attributes: attrs))
      chunk.removeAll(keepingCapacity: true)
    }
    var idx = scalars.startIndex
    while idx < scalars.endIndex {
      let scalar = scalars[idx]
      let nextIdx = scalars.index(after: idx)
      let wide = CJKWidth.widened(scalar)
      // Bridge ZWSP into the kern run only when both sides are widened, matching `CJKWidth.widen`.
      let bridge = scalar == "\u{200B}" && inKern && nextIdx < scalars.endIndex && CJKWidth.widened(scalars[nextIdx])
      let nextKern = wide || bridge
      if nextKern != inKern {
        flush()
        inKern = nextKern
      }
      chunk.append(scalar)
      idx = nextIdx
    }
    flush()
  }

  private static func appendText(_ string: String, marks: Marks, style: TextStyle, color: UIColor,
                                 to out: NSMutableAttributedString) {
    appendShaped(string, size: style.size, baseTracking: 0,
                 baseAttrs: fontAttrs(marks, style: style, color: color), to: out)
  }

  private static func appendCode(_ raw: String, index: IndexPath, after previous: Character?, before next: Character?,
                                 style: TextStyle, mono: TextStyle, colors: Colors, to out: NSMutableAttributedString) {
    let lead = previous.map { !$0.isWhitespace && opens($0) } ?? true ? "" : "\u{200B}"
    let trail = next.map { !$0.isWhitespace && !$0.isPunctuation && !$0.isSymbol } ?? false ? "\u{200B}" : ""
    let breakFont = InterFont.ctFont(size: style.size, weight: .regular)
    if !lead.isEmpty {
      out.append(NSAttributedString(string: lead, attributes: [
        .font: breakFont,
        .foregroundColor: colors.ink,
      ]))
    }
    let padFont = MonoFont.ctFont(size: mono.size * 0.4 / 0.6, weight: .regular)
    let padAttrs: [NSAttributedString.Key: Any] = [
      .font: padFont,
      .foregroundColor: colors.code,
      .acpiraChip: true,
      .acpiraPad: true,
    ]
    out.append(NSAttributedString(string: InlineBuilder.codePad, attributes: padAttrs))

    let codeFont = MonoFont.ctFont(size: mono.size, weight: .regular)
    var base: [NSAttributedString.Key: Any] = [
      .font: codeFont,
      .foregroundColor: colors.code,
      .acpiraChip: true,
    ]
    if let target = fileTarget(raw) {
      base[.acpiraLink] = InlineLinkBox(InlineLink(url: target, label: raw, index: index, isCode: true))
    }
    let body = raw.contains("/") ? raw.replacingOccurrences(of: "/", with: "/\u{2060}") : raw
    appendShaped(body, size: mono.size, baseTracking: mono.tracking, baseAttrs: base, to: out)

    out.append(NSAttributedString(string: InlineBuilder.codePad, attributes: padAttrs))
    if !trail.isEmpty {
      out.append(NSAttributedString(string: trail, attributes: [
        .font: breakFont,
        .foregroundColor: colors.ink,
      ]))
    }
  }

  private static func appendLink(_ url: String, children: [MDInline], index: IndexPath, marks: Marks,
                                 style: TextStyle, colors: Colors, to out: NSMutableAttributedString) {
    let label = Markdown.plain(children)
    var attrs: [NSAttributedString.Key: Any] = [
      .font: InterFont.ctFont(size: style.size, weight: marks.weight, italic: marks.italic),
      .foregroundColor: colors.accent,
      .underlineStyle: NSUnderlineStyle.single.rawValue,
    ]
    if marks.strike { attrs[.acpiraStrike] = true }
    if let destination = fileTarget(url) ?? URL(string: url) {
      attrs[.acpiraLink] = InlineLinkBox(InlineLink(url: destination, label: label, index: index, isCode: false))
    }
    appendShaped(label, size: style.size, baseTracking: 0, baseAttrs: attrs, to: out)
  }

  private static func fileTarget(_ text: String) -> URL? {
    guard SessionLinks.id(ofLink: text) == nil, let file = FileLinks.parse(text) else { return nil }
    return FileLinks.url(file)
  }

  private static func isCode(_ inline: MDInline) -> Bool {
    if case .code = inline { true } else { false }
  }

  private static func hasBreakable(_ inlines: [MDInline]) -> Bool {
    inlines.contains { inline in
      switch inline {
      case .text(let s), .code(let s): CJKWidth.needsParagraphEnd(s)
      case .image(_, let alt): CJKWidth.needsParagraphEnd(alt)
      case .strong(let c), .emphasis(let c), .strike(let c), .link(_, let c): hasBreakable(c)
      case .lineBreak: false
      }
    }
  }

  private static func firstScalar(of inline: MDInline) -> Unicode.Scalar? {
    switch inline {
    case .text(let s), .code(let s): s.unicodeScalars.first
    case .strong(let c), .emphasis(let c), .strike(let c), .link(_, let c): c.lazy.compactMap(firstScalar).first
    case .image(_, let alt): alt.unicodeScalars.first
    case .lineBreak: "\n"
    }
  }

  private static func lastScalar(of inline: MDInline) -> Unicode.Scalar? {
    switch inline {
    case .text(let s), .code(let s): s.unicodeScalars.last
    case .strong(let c), .emphasis(let c), .strike(let c), .link(_, let c): c.reversed().lazy.compactMap(lastScalar).first
    case .image(_, let alt): alt.unicodeScalars.last
    case .lineBreak: "\n"
    }
  }

  private static func firstChar(of inline: MDInline) -> Character? {
    switch inline {
    case .text(let s), .code(let s): s.first
    case .strong(let c), .emphasis(let c), .strike(let c), .link(_, let c): c.lazy.compactMap(firstChar).first
    case .image(_, let alt): alt.first
    case .lineBreak: "\n"
    }
  }

  private static func lastChar(of inline: MDInline) -> Character? {
    switch inline {
    case .text(let s), .code(let s): s.last
    case .strong(let c), .emphasis(let c), .strike(let c), .link(_, let c): c.reversed().lazy.compactMap(lastChar).first
    case .image(_, let alt): alt.last
    case .lineBreak: "\n"
    }
  }

  private static func opens(_ c: Character) -> Bool {
    c.unicodeScalars.first.map { [.openPunctuation, .initialPunctuation].contains($0.properties.generalCategory) } ?? false
  }
}
#endif
