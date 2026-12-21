import AcpiraDesign
import AVFoundation
import PDFKit
import SwiftUI
#if canImport(UIKit)
import AVKit
import QuickLook
import UIKit
#endif

// Inline viewers embedded directly inside FileScreen so images, videos, audio, PDFs and documents open in one page
// without pushing a placeholder sheet underneath a modal presentation.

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

/// Embeds QLPreviewController as a child controller inside a neutral host controller so office documents and RTF files
/// render directly inside FileScreen without pushing a modal sheet or taking over the navigation bar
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

  func makeUIViewController(context: Context) -> UIViewController {
    let host = UIViewController()
    host.view.backgroundColor = .clear
    let ql = QLPreviewController()
    ql.dataSource = context.coordinator
    context.coordinator.preview = ql
    host.addChild(ql)
    ql.view.frame = host.view.bounds
    ql.view.autoresizingMask = [.flexibleWidth, .flexibleHeight]
    host.view.addSubview(ql.view)
    ql.didMove(toParent: host)
    return host
  }

  func updateUIViewController(_ host: UIViewController, context: Context) {
    guard context.coordinator.url != url else { return }
    context.coordinator.url = url
    context.coordinator.preview?.reloadData()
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

struct QuickLookPage: View {
  let url: URL
  var body: some View { EmptyView() }
}
#endif
