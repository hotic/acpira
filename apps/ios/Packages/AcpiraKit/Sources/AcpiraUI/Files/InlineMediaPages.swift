import AcpiraDesign
import AVFoundation
import PDFKit
import SwiftUI
#if canImport(UIKit)
import AVKit
import QuickLook
import UIKit
import WebKit
#endif

// Inline viewers embedded directly inside FileScreen so images, videos, audio, PDFs, HTML pages and documents open
// in one page without pushing a placeholder sheet underneath a modal presentation.

/// What an inline HTML preview loads: source text (within the text limit) or a downloaded local file
nonisolated enum HtmlSource: Equatable, Sendable {
  case text(String)
  case file(URL)
}

/// How the inline HTML viewer handles a navigation action (pure logic, tested on macOS)
nonisolated enum HtmlNavDecision: Equatable, Sendable {
  case allow
  case openInBrowser(URL)
  case cancel
}

nonisolated enum HtmlNavigationPolicy {
  /// Synthetic RFC 2606 origin used as baseURL for text-loaded HTML so localStorage/history work in non-persistent memory
  static let localOriginHost = "acpira-local.invalid"
  static let localBaseURL = URL(string: "https://\(localOriginHost)/")!

  /// Drops query and fragment and resolves symlinks on file URLs so `/var` vs `/private/var` compare equal
  static func normalizedDocumentURL(_ url: URL) -> URL {
    if url.isFileURL {
      var components = URLComponents(url: url.resolvingSymlinksInPath().standardizedFileURL, resolvingAgainstBaseURL: false)
      components?.query = nil
      components?.fragment = nil
      return components?.url ?? url.resolvingSymlinksInPath().standardizedFileURL
    }
    var components = URLComponents(url: url, resolvingAgainstBaseURL: false)
    components?.query = nil
    components?.fragment = nil
    return components?.url ?? url
  }

  /// Decides whether the inline HTML web view should allow, hand to the in-app browser, or block a navigation
  static func decide(
    url: URL?,
    isMainFrame: Bool,
    isLinkActivated: Bool,
    started: Bool,
    allowedFileURL: URL?
  ) -> HtmlNavDecision {
    guard let url else { return .cancel }
    let scheme = url.scheme?.lowercased() ?? ""
    if scheme == "acpira" { return .cancel }
    let normalized = normalizedDocumentURL(url)
    let isLocalHost = url.host?.lowercased() == localOriginHost
    let isSameDocument: Bool = if let allowedFileURL {
      url.isFileURL && normalized == allowedFileURL
    } else {
      normalized.absoluteString == "about:blank" || normalized == localBaseURL
    }
    if isMainFrame {
      if !started {
        return isSameDocument ? .allow : .cancel
      }
      if isSameDocument { return .allow }
      if isLinkActivated, !isLocalHost, ["http", "https"].contains(scheme) { return .openInBrowser(url) }
      return .cancel
    }
    if url.isFileURL {
      return isSameDocument ? .allow : .cancel
    }
    if isLocalHost { return .cancel }
    return ["http", "https", "about", "data", "blob"].contains(scheme) ? .allow : .cancel
  }
}

/// Formats a media duration in seconds as `m:ss` or `h:mm:ss`
nonisolated func formatMediaTime(_ seconds: Double) -> String {
  guard seconds.isFinite, seconds >= 0 else { return "0:00" }
  let total = Int(seconds.rounded(.down))
  let h = total / 3600
  let m = (total % 3600) / 60
  let s = total % 60
  if h > 0 { return String(format: "%d:%02d:%02d", h, m, s) }
  return String(format: "%d:%02d", m, s)
}

#if canImport(UIKit)
/// A zoomable, pannable image embedded directly in the file page (reuses Lightbox's ZoomView without pull-to-dismiss,
/// leaving edge swipes to the navigation bar's back gesture). Reads the navigation bar's safe area outside
/// `ignoresSafeArea` so resting images sit clear of chrome while zoomed images travel edge-to-edge underneath it.
struct InlineImagePage: View {
  let image: DecodedImage
  @State private var safe = EdgeInsets()

  var body: some View {
    Color.clear
      .onGeometryChange(for: EdgeInsets.self) { $0.safeAreaInsets } action: { safe = $0 }
      .overlay {
        InlineZoomView(
          image: image,
          insets: UIEdgeInsets(
            top: safe.top,
            left: safe.leading,
            bottom: safe.bottom,
            right: safe.trailing
          )
        )
        .ignoresSafeArea()
      }
  }
}

private struct InlineZoomView: UIViewRepresentable {
  @AppStorage(Prefs.imageRendering) private var rendering = ImageRendering.linear
  let image: DecodedImage
  let insets: UIEdgeInsets

  func makeUIView(context: Context) -> ZoomView {
    let view = ZoomView(decoded: image)
    view.dismissible = false
    view.restingInsets = insets
    view.motion = context.environment.motionEnabled
    return view
  }

  func updateUIView(_ view: ZoomView, context: Context) {
    view.restingInsets = insets
    view.motion = context.environment.motionEnabled
    view.rendering = rendering
  }
}

/// A PDF's pages down one column at the page's width, pinch to zoom; the page's own background shows around them
struct PDFPage: UIViewRepresentable {
  let document: PDFDocument

  func makeUIView(context: Context) -> PDFView {
    let view = PDFView()
    view.displayMode = .singlePageContinuous
    view.displayDirection = .vertical
    view.backgroundColor = .clear
    view.document = document
    // After the document: the fit is worked out from its pages
    view.autoScales = true
    return view
  }

  func updateUIView(_ view: PDFView, context: Context) {
    if view.document !== document { view.document = document }
  }
}

/// A preview can be rebuilt when the phone reconnects. Only the local playback controls start a clip.
struct VideoPage: UIViewControllerRepresentable {
  let url: URL

  final class Coordinator {
    var url: URL?
  }

  func makeCoordinator() -> Coordinator { Coordinator() }

  func makeUIViewController(context: Context) -> AVPlayerViewController {
    try? AVAudioSession.sharedInstance().setCategory(.playback)
    let controller = AVPlayerViewController()
    controller.view.backgroundColor = .clear
    controller.allowsPictureInPicturePlayback = true
    controller.player = AVPlayer(url: url)
    context.coordinator.url = url
    return controller
  }

  func updateUIViewController(_ controller: AVPlayerViewController, context: Context) {
    guard context.coordinator.url != url else { return }
    context.coordinator.url = url
    controller.player?.pause()
    controller.player = AVPlayer(url: url)
  }

  static func dismantleUIViewController(_ controller: AVPlayerViewController, coordinator: Coordinator) {
    controller.player?.pause()
    controller.player = nil
    coordinator.url = nil
  }
}

/// A compact inline audio player using AVPlayer: play/pause, scrubbing slider, and elapsed/total time
struct AudioPage: View {
  let url: URL
  @Environment(\.scenePhase) private var phase
  @State private var player: AVPlayer?
  @State private var playing = false
  @State private var current: Double = 0
  @State private var duration: Double = 0
  @State private var scrubbing = false
  @State private var timeToken: Any?
  @State private var endToken: NSObjectProtocol?

  var body: some View {
    VStack(spacing: Metrics.page) {
      Icon(.fileMusic, size: Metrics.ctl)
        .foregroundStyle(Palette.fg3)

      VStack(spacing: Metrics.s2) {
        Slider(
          value: Binding(
            get: { duration > 0 ? min(current, duration) : 0 },
            set: { current = $0 }
          ),
          in: 0...max(duration, 1),
          onEditingChanged: { editing in
            scrubbing = editing
            if !editing {
              player?.seek(to: CMTime(seconds: current, preferredTimescale: 600))
            }
          }
        )
        .disabled(duration <= 0)
        .tint(Palette.fg1)

        HStack {
          Text(web: formatMediaTime(current), paragraph: false)
          Spacer(minLength: 0)
          Text(web: formatMediaTime(duration), paragraph: false)
        }
        .textStyle(WebType.text3)
        .foregroundStyle(Palette.fg3)
        .monospacedDigit()
      }
      .frame(maxWidth: Metrics.contentW)

      Button(action: toggle) {
        Icon(playing ? .pause : .play, size: Metrics.iconCtl)
          .frame(width: Metrics.ctl)
      }
      .buttonStyle(AcpButtonStyle(.primary, fixed: true))
      .accessibilityLabel(Text(web: t(playing ? "common.stop" : "common.open")))
    }
    .padding(Metrics.page)
    .frame(maxWidth: .infinity, maxHeight: .infinity)
    .onAppear { setup() }
    .onChange(of: phase) { _, phase in
      // Audio-only playback can outlive the foreground even while the file page stays mounted.
      if phase == .background { pause() }
    }
    .onDisappear { teardown() }
  }

  private func setup() {
    guard player == nil else { return }
    let item = AVPlayerItem(url: url)
    let av = AVPlayer(playerItem: item)
    player = av

    Task {
      if let length = try? await item.asset.load(.duration) {
        let secs = CMTimeGetSeconds(length)
        if secs.isFinite, secs > 0 { duration = secs }
      }
    }

    let interval = CMTime(seconds: 0.25, preferredTimescale: 600)
    timeToken = av.addPeriodicTimeObserver(forInterval: interval, queue: .main) { time in
      let secs = CMTimeGetSeconds(time)
      Task { @MainActor in
        if !scrubbing, secs.isFinite, secs >= 0 { current = secs }
      }
    }

    endToken = NotificationCenter.default.addObserver(forName: .AVPlayerItemDidPlayToEndTime, object: item, queue: .main) { _ in
      Task { @MainActor in
        playing = false
        current = 0
        player?.seek(to: .zero)
      }
    }
  }

  private func pause() {
    player?.pause()
    playing = false
  }

  private func toggle() {
    guard let player else { return }
    if playing {
      pause()
    } else {
      try? AVAudioSession.sharedInstance().setCategory(.playback)
      if duration > 0, current >= duration - 0.1 {
        player.seek(to: .zero)
        current = 0
      }
      player.play()
      playing = true
    }
  }

  private func teardown() {
    if let token = timeToken { player?.removeTimeObserver(token) }
    timeToken = nil
    if let token = endToken { NotificationCenter.default.removeObserver(token) }
    endToken = nil
    pause()
    player = nil
  }
}

/// Renders an HTML page inline inside FileScreen with a persistent navigation bar and interactive edge-swipe back.
/// Local files are loaded with read access confined to their single-file folder and external links open in WebPage.
struct HtmlPage: UIViewControllerRepresentable {
  let source: HtmlSource

  func makeUIViewController(context: Context) -> HtmlViewController {
    let controller = HtmlViewController()
    controller.load(source)
    return controller
  }

  func updateUIViewController(_ controller: HtmlViewController, context: Context) {
    controller.load(source)
  }

  static func dismantleUIViewController(_ controller: HtmlViewController, coordinator: ()) {
    controller.teardown()
  }
}

final class HtmlViewController: UIViewController, WKNavigationDelegate, WKUIDelegate {
  private let webView: WKWebView
  private var loadedSource: HtmlSource?
  private var allowedFileURL: URL?
  private var started = false

  init() {
    let config = WKWebViewConfiguration()
    config.websiteDataStore = .nonPersistent()
    config.allowsInlineMediaPlayback = true
    config.defaultWebpagePreferences.allowsContentJavaScript = true
    webView = WKWebView(frame: .zero, configuration: config)
    super.init(nibName: nil, bundle: nil)
    webView.allowsBackForwardNavigationGestures = false
    webView.backgroundColor = UIColor(Palette.bg0)
    webView.underPageBackgroundColor = UIColor(Palette.bg0)
    webView.navigationDelegate = self
    webView.uiDelegate = self
    #if DEBUG
    webView.isInspectable = true
    #endif
  }

  required init?(coder: NSCoder) { nil }

  override func loadView() {
    let container = UIView()
    container.backgroundColor = UIColor(Palette.bg0)
    webView.frame = container.bounds
    webView.autoresizingMask = [.flexibleWidth, .flexibleHeight]
    container.addSubview(webView)
    view = container
  }

  override func didMove(toParent parent: UIViewController?) {
    super.didMove(toParent: parent)
    bindPopGesture()
  }

  override func viewDidAppear(_ animated: Bool) {
    super.viewDidAppear(animated)
    bindPopGesture()
  }

  /// Ensures edge-swipe back wins over wide horizontally scrollable HTML content
  private func bindPopGesture() {
    guard let pop = navigationController?.interactivePopGestureRecognizer else { return }
    webView.scrollView.panGestureRecognizer.require(toFail: pop)
  }

  func load(_ source: HtmlSource) {
    guard loadedSource != source else { return }
    loadedSource = source
    started = false
    switch source {
    case .text(let html):
      allowedFileURL = nil
      webView.loadHTMLString(html, baseURL: HtmlNavigationPolicy.localBaseURL)
    case .file(let url):
      allowedFileURL = HtmlNavigationPolicy.normalizedDocumentURL(url)
      webView.loadFileURL(url, allowingReadAccessTo: url.deletingLastPathComponent())
    }
  }

  func teardown() {
    webView.navigationDelegate = nil
    webView.uiDelegate = nil
    webView.stopLoading()
    webView.loadHTMLString("", baseURL: nil)
  }

  func webView(_ webView: WKWebView, decidePolicyFor action: WKNavigationAction) async -> WKNavigationActionPolicy {
    let isMain = action.targetFrame?.isMainFrame ?? true
    let decision = HtmlNavigationPolicy.decide(
      url: action.request.url,
      isMainFrame: isMain,
      isLinkActivated: action.navigationType == .linkActivated,
      started: started,
      allowedFileURL: allowedFileURL
    )
    switch decision {
    case .allow:
      if isMain { started = true }
      return .allow
    case .openInBrowser(let url):
      WebPage.open(url)
      return .cancel
    case .cancel:
      return .cancel
    }
  }

  func webView(
    _ webView: WKWebView,
    createWebViewWith configuration: WKWebViewConfiguration,
    for navigationAction: WKNavigationAction,
    windowFeatures: WKWindowFeatures
  ) -> WKWebView? {
    if let url = navigationAction.request.url, url.isWebPage,
       url.host?.lowercased() != HtmlNavigationPolicy.localOriginHost {
      WebPage.open(url)
    }
    return nil
  }
}

/// Embeds QLPreviewController as a child controller inside a neutral host controller so office documents, RTF and
/// large previewable files render directly inside FileScreen without pushing a modal sheet or taking over the
/// navigation bar. A transparent leading-edge strip keeps edge swipes inside the app process so the navigation
/// controller's interactive pop gesture still works over Quick Look's out-of-process remote view.
struct QuickLookPage: UIViewControllerRepresentable {
  let url: URL

  final class Coordinator: NSObject, QLPreviewControllerDataSource {
    var url: URL
    weak var preview: QLPreviewController?

    init(url: URL) { self.url = url }

    func numberOfPreviewItems(in controller: QLPreviewController) -> Int { 1 }
    func previewController(_ controller: QLPreviewController, previewItemAt index: Int) -> any QLPreviewItem {
      url as NSURL
    }
  }

  func makeCoordinator() -> Coordinator { Coordinator(url: url) }

  func makeUIViewController(context: Context) -> QuickLookHostController {
    let host = QuickLookHostController()
    let ql = QLPreviewController()
    ql.dataSource = context.coordinator
    context.coordinator.preview = ql
    host.embed(ql)
    return host
  }

  func updateUIViewController(_ host: QuickLookHostController, context: Context) {
    guard context.coordinator.url != url else { return }
    context.coordinator.url = url
    context.coordinator.preview?.reloadData()
  }
}

final class QuickLookHostController: UIViewController {
  private weak var preview: QLPreviewController?
  private let edgeStrip = UIView()

  override func loadView() {
    let container = UIView()
    container.backgroundColor = .clear
    // A non-zero alpha keeps BackBoard's cross-process hit-testing in the app process instead of piercing through to
    // Quick Look's remote CALayerHost, so the navigation bar's edge-swipe back gesture receives touches along the edge.
    edgeStrip.backgroundColor = UIColor.black.withAlphaComponent(0.01)
    edgeStrip.translatesAutoresizingMaskIntoConstraints = false
    container.addSubview(edgeStrip)
    NSLayoutConstraint.activate([
      edgeStrip.leadingAnchor.constraint(equalTo: container.leadingAnchor),
      edgeStrip.topAnchor.constraint(equalTo: container.topAnchor),
      edgeStrip.bottomAnchor.constraint(equalTo: container.bottomAnchor),
      edgeStrip.widthAnchor.constraint(equalToConstant: Metrics.pad),
    ])
    view = container
  }

  func embed(_ ql: QLPreviewController) {
    preview = ql
    addChild(ql)
    ql.view.frame = view.bounds
    ql.view.autoresizingMask = [.flexibleWidth, .flexibleHeight]
    view.insertSubview(ql.view, belowSubview: edgeStrip)
    ql.didMove(toParent: self)
  }

  override func viewDidLayoutSubviews() {
    super.viewDidLayoutSubviews()
    view.bringSubviewToFront(edgeStrip)
  }

  override func didMove(toParent parent: UIViewController?) {
    super.didMove(toParent: parent)
    bindPopGesture()
  }

  override func viewDidAppear(_ animated: Bool) {
    super.viewDidAppear(animated)
    bindPopGesture()
  }

  private func bindPopGesture() {
    guard let pop = navigationController?.interactivePopGestureRecognizer, let root = preview?.view else { return }
    func attach(_ view: UIView) {
      if let scroll = view as? UIScrollView {
        scroll.panGestureRecognizer.require(toFail: pop)
      }
      for sub in view.subviews { attach(sub) }
    }
    attach(root)
  }
}
#else
struct InlineImagePage: View {
  let image: DecodedImage
  var body: some View {
    Picture(image: image).aspectRatio(contentMode: .fit)
  }
}

struct PDFPage: View {
  let document: PDFDocument
  var body: some View { EmptyView() }
}

struct VideoPage: View {
  let url: URL
  var body: some View { EmptyView() }
}

struct AudioPage: View {
  let url: URL
  var body: some View { EmptyView() }
}

struct HtmlPage: View {
  let source: HtmlSource
  var body: some View { EmptyView() }
}

struct QuickLookPage: View {
  let url: URL
  var body: some View { EmptyView() }
}
#endif
