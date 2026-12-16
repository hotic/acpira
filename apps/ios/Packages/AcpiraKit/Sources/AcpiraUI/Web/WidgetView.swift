import AcpiraDesign
import SwiftUI
#if canImport(UIKit)
import UIKit
import WebKit
#endif

// An HTML widget an agent showed with `show_widget` (AgentWidget.tsx): the page runs in a web view of its own, with no
// network, no storage that outlives it and no way to navigate, sized to the height the page reports. The page loads
// once the row nears the screen; a theme switch is applied by script, so the widget keeps its state.

/// Filters and rate-limits `acpira.sendPrompt` messages arriving from a widget web view (AgentWidget.tsx)
struct WidgetPromptGate {
  private var lastAt: ContinuousClock.Instant?

  mutating func accept(_ raw: String, now: ContinuousClock.Instant = .now) -> String? {
    guard raw.utf16.count <= WidgetDoc.promptMax else { return nil }
    let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !trimmed.isEmpty else { return nil }
    if let lastAt, now - lastAt < WidgetDoc.promptGap { return nil }
    lastAt = now
    return trimmed
  }
}

extension EnvironmentValues {
  /// The thread's session can take a message now (`status` ready or starting, Shell.tsx `canSend`); false in an
  /// inspector or a session that is not up, where widgets stay one-way
  @Entry var widgetCanSend = false
}

/// Layout feedback reported by the widget's bootstrap: whether it needed desktop-width scaling, whether scaling is
/// currently applied, and whether opening it full screen would give it more room (wide or horizontally scrollable)
struct WidgetFitState: Equatable {
  var wide = false
  var scaled = false
  var expandable = false
}

/// Remembers measured widget layouts and recent raw HTML across cell reuse and session switches (AgentWidget.tsx)
@MainActor private enum WidgetLayoutMemory {
  struct Layout {
    var height: CGFloat
    var fit: WidgetFitState
  }

  private static let layoutCap = 128
  private static let htmlCap = 24
  private static var layoutOrder: [String] = []
  private static var layouts: [String: Layout] = [:]
  private static var htmlOrder: [String] = []
  private static var htmlByKey: [String: String] = [:]

  static func layout(_ key: String?) -> Layout? {
    guard let key, !key.isEmpty else { return nil }
    return layouts[key]
  }

  static func setLayout(_ key: String?, height: CGFloat, fit: WidgetFitState) {
    guard let key, !key.isEmpty, height > 0 else { return }
    if layouts[key] == nil {
      if layoutOrder.count >= layoutCap, let oldest = layoutOrder.first {
        layoutOrder.removeFirst()
        layouts.removeValue(forKey: oldest)
      }
      layoutOrder.append(key)
    }
    layouts[key] = Layout(height: height, fit: fit)
  }

  static func html(_ key: String?) -> String? {
    guard let key, !key.isEmpty else { return nil }
    return htmlByKey[key]
  }

  static func setHtml(_ key: String?, _ text: String) {
    guard let key, !key.isEmpty else { return }
    if htmlByKey[key] == nil {
      if htmlOrder.count >= htmlCap, let oldest = htmlOrder.first {
        htmlOrder.removeFirst()
        htmlByKey.removeValue(forKey: oldest)
      }
      htmlOrder.append(key)
    }
    htmlByKey[key] = text
  }
}

/// The widget of a completed show_widget row: its HTML read through `load` (the session's blob store)
struct WidgetBlock: View {
  var title: String? = nil
  var cacheKey: String? = nil
  /// The blob's HTML; the caller knows where blobs come from (a development engine's HTTP, a paired computer's wire)
  let load: () async throws -> String
  @Environment(\.colorScheme) private var scheme
  @Environment(\.widgetCanSend) private var canSend
  @Environment(\.sessionActions) private var actions
  /// The page as built, in the scheme it first loaded in
  @State private var page: String?
  @State private var failed = false
  /// The page's own height; the room held until it reports one, so the row does not open from nothing
  @State private var height: CGFloat
  @State private var fit: WidgetFitState
  @State private var fitEnabled = true
  @State private var expanded = false

  init(title: String? = nil, cacheKey: String? = nil, load: @escaping () async throws -> String) {
    self.title = title
    self.cacheKey = cacheKey
    self.load = load
    let remembered = WidgetLayoutMemory.layout(cacheKey)
    _height = State(initialValue: remembered?.height ?? Metrics.widgetPlaceholder)
    _fit = State(initialValue: remembered?.fit ?? WidgetFitState())
  }

  private var showControls: Bool { fit.expandable || height > Metrics.widgetMax }

  private var heightBinding: Binding<CGFloat> {
    Binding(
      get: { height },
      set: { next in
        height = next
        WidgetLayoutMemory.setLayout(cacheKey, height: next, fit: fit)
      }
    )
  }

  private var fitBinding: Binding<WidgetFitState> {
    Binding(
      get: { fit },
      set: { next in
        fit = next
        if WidgetLayoutMemory.layout(cacheKey) != nil {
          WidgetLayoutMemory.setLayout(cacheKey, height: height, fit: next)
        }
      }
    )
  }

  var body: some View {
    let builtPage = page ?? WidgetLayoutMemory.html(cacheKey).map { WidgetDoc.build($0, dark: scheme == .dark) }
    Group {
      #if canImport(UIKit)
      if let builtPage {
        VStack(alignment: .trailing, spacing: Metrics.s1) {
          if showControls {
            WidgetControls(fit: fit, fitEnabled: $fitEnabled, onExpand: { expanded = true })
          }
          // Capped like the desktop's frame: a taller page scrolls inside itself
          WidgetWebView(html: builtPage, dark: scheme == .dark, height: heightBinding, scrolls: height > Metrics.widgetMax,
                        fit: fitEnabled, fitState: fitBinding,
                        onPrompt: canSend ? { Haptics.play(.send); actions.send($0, []) } : nil)
            .frame(height: min(height, Metrics.widgetMax))
        }
        .modifier(WidgetExpandCover(open: $expanded) {
          WidgetFullscreenSheet(title: title, html: builtPage, dark: scheme == .dark, initialFit: fitEnabled,
                                onPrompt: canSend ? { Haptics.play(.send); actions.send($0, []); expanded = false } : nil,
                                onClose: { expanded = false })
        })
      } else if failed {
        Text(web: t("widget.failed"), paragraph: false).textStyle(TypeScale.text2).foregroundStyle(Palette.fg3)
          .frame(maxWidth: .infinity, alignment: .leading)
      } else {
        RoundedRectangle(cornerRadius: Metrics.rMd).fill(Palette.chip).frame(height: height)
      }
      #else
      EmptyView()
      #endif
    }
    .task {
      guard page == nil else { return }
      if let cached = WidgetLayoutMemory.html(cacheKey) {
        page = WidgetDoc.build(cached, dark: scheme == .dark)
        return
      }
      // The blob is written while the row completes, so the first read can miss it (AgentWidget.tsx fetchText)
      for attempt in 0..<5 {
        if let text = try? await load() {
          WidgetLayoutMemory.setHtml(cacheKey, text)
          page = WidgetDoc.build(text, dark: scheme == .dark)
          return
        }
        try? await Task.sleep(for: .milliseconds(250 * (attempt + 1)))
        if Task.isCancelled { return }
      }
      failed = true
    }
  }
}

#if canImport(UIKit)
/// Quiet inline controls shown only when a widget had to be scaled, scrolls wide, or exceeds the inline height cap
private struct WidgetControls: View {
  let fit: WidgetFitState
  @Binding var fitEnabled: Bool
  let onExpand: () -> Void

  var body: some View {
    HStack(spacing: Metrics.s1) {
      if fit.wide {
        Button {
          fitEnabled.toggle()
        } label: {
          Text(fit.scaled ? t("widget.actualSize") : t("widget.fit"))
            .textStyle(TypeScale.text3)
            .foregroundStyle(Palette.fg2)
            .padding(.horizontal, Metrics.s2)
            .padding(.vertical, Metrics.s1)
            .background(Palette.chip, in: RoundedRectangle(cornerRadius: Metrics.rSm))
        }
        .buttonStyle(.plain)
      }
      Button(action: onExpand) {
        Icon(.maximize2, size: Metrics.chevron)
          .foregroundStyle(Palette.fg2)
          .padding(.horizontal, Metrics.s1_5)
          .padding(.vertical, Metrics.s1)
          .background(Palette.chip, in: RoundedRectangle(cornerRadius: Metrics.rSm))
      }
      .buttonStyle(.plain)
      .accessibilityLabel(t("widget.expand"))
    }
  }
}

/// Raises the fullscreen widget viewer: fullScreenCover on iOS, sheet when `swift test` builds for macOS
private struct WidgetExpandCover<ContentView: View>: ViewModifier {
  @Binding var open: Bool
  @ViewBuilder var viewer: () -> ContentView

  func body(content: Content) -> some View {
    #if os(iOS)
    content.fullScreenCover(isPresented: $open, content: viewer)
    #else
    content.sheet(isPresented: $open, content: viewer)
    #endif
  }
}

/// Full-screen widget viewer: scrollable, pinch-zoomable, landscape-friendly, with the same 1:1 / Fit toggle
private struct WidgetFullscreenSheet: View {
  var title: String?
  let html: String
  let dark: Bool
  @State private var fitEnabled: Bool
  @State private var fit = WidgetFitState()
  @State private var height: CGFloat = Metrics.widgetPlaceholder
  var onPrompt: ((String) -> Void)?
  let onClose: () -> Void

  init(title: String?, html: String, dark: Bool, initialFit: Bool, onPrompt: ((String) -> Void)?, onClose: @escaping () -> Void) {
    self.title = title
    self.html = html
    self.dark = dark
    _fitEnabled = State(initialValue: initialFit)
    self.onPrompt = onPrompt
    self.onClose = onClose
  }

  var body: some View {
    VStack(spacing: 0) {
      HStack(spacing: Metrics.s2) {
        if let title, !title.isEmpty {
          Text(title)
            .textStyle(TypeScale.text2)
            .foregroundStyle(Palette.fg1)
            .lineLimit(1)
            .truncationMode(.tail)
        }
        Spacer(minLength: Metrics.s2)
        if fit.wide {
          Button {
            fitEnabled.toggle()
          } label: {
            Text(fit.scaled ? t("widget.actualSize") : t("widget.fit"))
              .textStyle(TypeScale.text3)
              .foregroundStyle(Palette.fg1)
              .padding(.horizontal, Metrics.s2_5)
              .padding(.vertical, Metrics.s1_5)
              .background(Palette.chip, in: RoundedRectangle(cornerRadius: Metrics.rSm))
          }
          .buttonStyle(.plain)
        }
        Button(action: onClose) {
          Icon(.minimize2, size: Metrics.iconCtl)
            .foregroundStyle(Palette.fg1)
            .frame(width: Metrics.ctlSm, height: Metrics.ctlSm)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel(t("common.close"))
      }
      .padding(.horizontal, Metrics.pad)
      .frame(minHeight: Metrics.barCtl)

      Divider().overlay(Palette.line)

      WidgetWebView(html: html, dark: dark, height: $height, scrolls: true, fit: fitEnabled, zoomable: true,
                    fitState: $fit, onPrompt: onPrompt)
        .padding(.horizontal, Metrics.s2)
        .padding(.top, Metrics.s2)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
    .background(Palette.bg0.ignoresSafeArea())
  }
}

/// The web view: Tailwind and the bootstrap as user scripts, the height through a message handler, every navigation but
/// the first load refused
struct WidgetWebView: UIViewRepresentable {
  let html: String
  var dark: Bool
  @Binding var height: CGFloat
  var scrolls = false
  var fit = true
  var zoomable = false
  var fitState: Binding<WidgetFitState>? = nil
  var onPrompt: ((String) -> Void)?

  func makeCoordinator() -> Coordinator { Coordinator(height: $height, fitState: fitState) }

  func makeUIView(context: Context) -> WKWebView {
    let config = WKWebViewConfiguration()
    config.websiteDataStore = .nonPersistent()
    config.allowsInlineMediaPlayback = true
    let scripts = config.userContentController
    // At the document's end: the build appends its stylesheet to `document.head`, which does not exist at its start
    if let tailwind = WebRuntime.script("tailwind") {
      scripts.addUserScript(WKUserScript(source: tailwind, injectionTime: .atDocumentEnd, forMainFrameOnly: true))
    }
    scripts.addUserScript(WKUserScript(source: WidgetDoc.bootstrap(token: context.coordinator.token),
                                       injectionTime: .atDocumentStart, forMainFrameOnly: true))
    scripts.add(context.coordinator, name: "acpiraWidget")
    let web = WKWebView(frame: .zero, configuration: config)
    web.navigationDelegate = context.coordinator
    web.isOpaque = false
    web.backgroundColor = .clear
    web.scrollView.backgroundColor = .clear
    // Inline in the transcript the widget is as tall as its page; fullscreen owns scrolling and pinch zoom
    web.scrollView.isScrollEnabled = scrolls || zoomable
    web.scrollView.bouncesZoom = zoomable
    web.scrollView.contentInsetAdjustmentBehavior = .never
    #if DEBUG
    web.isInspectable = true
    #endif
    context.coordinator.loaded = html
    context.coordinator.dark = dark
    context.coordinator.fit = fit
    context.coordinator.onPrompt = onPrompt
    web.loadHTMLString(html, baseURL: nil)
    return web
  }

  func updateUIView(_ web: WKWebView, context: Context) {
    web.scrollView.isScrollEnabled = scrolls || zoomable
    context.coordinator.onPrompt = onPrompt
    context.coordinator.fitState = fitState
    if context.coordinator.dark != dark {
      context.coordinator.dark = dark
      web.evaluateJavaScript(WidgetDoc.theme(dark: dark))
    }
    if context.coordinator.fit != fit {
      context.coordinator.fit = fit
      web.evaluateJavaScript(WidgetDoc.fit(enabled: fit))
    }
    guard context.coordinator.loaded != html else { return }
    context.coordinator.loaded = html
    context.coordinator.started = false
    web.loadHTMLString(html, baseURL: nil)
  }

  static func dismantleUIView(_ web: WKWebView, coordinator: Coordinator) {
    web.configuration.userContentController.removeScriptMessageHandler(forName: "acpiraWidget")
  }

  final class Coordinator: NSObject, WKNavigationDelegate, WKScriptMessageHandler {
    let token = UUID().uuidString
    var height: Binding<CGFloat>
    var fitState: Binding<WidgetFitState>?
    var onPrompt: ((String) -> Void)?
    var loaded: String?
    /// The theme the page should show; applied again once it loads, in case the switch came first
    var dark = false
    /// Whether desktop-width fit scaling is allowed; applied again on load if toggled before load finished
    var fit = true
    /// The document's own load went through; anything after it is the page trying to leave
    var started = false
    private var gate = WidgetPromptGate()

    init(height: Binding<CGFloat>, fitState: Binding<WidgetFitState>? = nil) {
      self.height = height
      self.fitState = fitState
    }

    func userContentController(_ controller: WKUserContentController, didReceive message: WKScriptMessage) {
      receive(message.body)
    }

    /// Processes a widget script message body after verifying the per-view token
    func receive(_ rawBody: Any, now: ContinuousClock.Instant = .now) {
      guard let body = rawBody as? [String: Any], body["token"] as? String == token else { return }
      if let raw = body["prompt"] as? String {
        guard let onPrompt, let text = gate.accept(raw, now: now) else { return }
        onPrompt(text)
        return
      }
      if let wide = body["wide"] as? Bool {
        let next = WidgetFitState(
          wide: wide,
          scaled: (body["scaled"] as? Bool) ?? false,
          expandable: (body["expandable"] as? Bool) ?? wide
        )
        if fitState?.wrappedValue != next { fitState?.wrappedValue = next }
      }
      if let h = body["height"] as? Double, h > 0 {
        height.wrappedValue = CGFloat(h)
      }
    }

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
      webView.evaluateJavaScript(WidgetDoc.theme(dark: dark))
      if !fit { webView.evaluateJavaScript(WidgetDoc.fit(enabled: false)) }
    }

    func webView(_ webView: WKWebView, decidePolicyFor action: WKNavigationAction) async -> WKNavigationActionPolicy {
      // The initial about:blank load of the string, then nothing: links, forms and scripts stay on the page
      if !started, action.navigationType == .other, action.request.url?.absoluteString == "about:blank" {
        started = true
        return .allow
      }
      // An in-page anchor moves within the page
      if action.navigationType == .linkActivated, action.request.url?.fragment != nil,
         action.request.url?.absoluteString.hasPrefix("about:blank#") == true { return .allow }
      return .cancel
    }
  }
}
#endif
