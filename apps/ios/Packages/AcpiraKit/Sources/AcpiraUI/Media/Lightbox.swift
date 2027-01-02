import AcpiraDesign
import AcpiraModels
import SwiftUI
#if canImport(UIKit)
import UIKit
#endif

// chat/Lightbox.tsx on the phone: the picture over black, full screen. Pinch or a double tap zooms it, a zoomed picture
// pans, and a swipe down at rest closes it, as ✕ does; share hands it to the system share sheet (Save Image, Copy,
// AirDrop). A tap hides the bars. A sideways swipe turns to the session's previous or next image, as Photos does (the
// desktop shows one image at a time). The desktop's wheel zoom, backdrop click and right-click menu have no phone form.

/// The Lightbox's arithmetic, apart from UIKit so it is tested on the Mac
nonisolated enum LightboxGeometry {
  /// Lightbox.tsx MAX_SCALE: the least a picture zooms to; a larger one goes on to its own pixels
  static let minMaxZoom: CGFloat = 4
  /// How far a double tap zooms in (a second one zooms out)
  static let doubleTapZoom: CGFloat = 2.5
  /// How much the picture shrinks at a full pull
  static let pullShrink: CGFloat = 0.25
  /// A pull past this share of the screen's height closes on release, as does a downward flick faster than
  /// `closeSpeed` (points per second)
  static let closeShare: CGFloat = 0.15
  static let closeSpeed: CGFloat = 800
  /// How near an edge a zoomed picture counts as at it, so a sideways drag turns the page (points)
  static let edgeSlop: CGFloat = 0.5

  /// The picture fitted into the screen, aspect kept (enlarged when smaller, as Photos shows it). Clamped to the
  /// screen: a rounding error past its edge made the unzoomed picture scroll sideways and take the page swipe
  static func fit(_ size: CGSize, in bounds: CGSize) -> CGSize {
    guard size.width > 0, size.height > 0 else { return .zero }
    let scale = min(bounds.width / size.width, bounds.height / size.height)
    return CGSize(width: min(bounds.width, size.width * scale), height: min(bounds.height, size.height * scale))
  }

  /// The insets that centre content smaller than the screen (none along an axis it overflows)
  static func centering(_ content: CGSize, in bounds: CGSize) -> CGSize {
    CGSize(width: max(0, (bounds.width - content.width) / 2), height: max(0, (bounds.height - content.height) / 2))
  }

  /// Asymmetric stage insets at rest (`top`, `left`, `bottom`, `right`), relaxing smoothly to zero once zoomed content
  /// grows past the screen's own edges
  static func centering(_ content: CGSize, in bounds: CGSize, top: CGFloat, left: CGFloat, bottom: CGFloat,
                        right: CGFloat) -> (top: CGFloat, left: CGFloat, bottom: CGFloat, right: CGFloat) {
    let cx = (bounds.width + left - right) / 2
    let cy = (bounds.height + top - bottom) / 2
    return (
      top: max(0, cy - content.height / 2),
      left: max(0, cx - content.width / 2),
      bottom: max(0, bounds.height - cy - content.height / 2),
      right: max(0, bounds.width - cx - content.width / 2)
    )
  }

  /// The deepest zoom: `minMaxZoom`, or further while a screen pixel still meets a picture pixel
  static func maxZoom(pixels: CGSize, fitted: CGSize, screenScale: CGFloat) -> CGFloat {
    guard fitted.width > 0, screenScale > 0 else { return minMaxZoom }
    return max(minMaxZoom, pixels.width / (fitted.width * screenScale))
  }

  /// The area of the fitted picture a zoom to `scale` around `point` shows (UIScrollView.zoom(to:))
  static func zoomRect(around point: CGPoint, scale: CGFloat, in bounds: CGSize) -> CGRect {
    let size = CGSize(width: bounds.width / scale, height: bounds.height / scale)
    return CGRect(x: point.x - size.width / 2, y: point.y - size.height / 2, width: size.width, height: size.height)
  }

  /// How far a downward pull has gone, 0 at rest to 1 at half the screen's height
  static func pull(_ dy: CGFloat, height: CGFloat) -> CGFloat {
    guard height > 0 else { return 0 }
    return min(1, max(0, dy / (height / 2)))
  }

  /// Whether releasing a pull closes the Lightbox
  static func closes(dy: CGFloat, velocity: CGFloat, height: CGFloat) -> Bool {
    dy > height * closeShare || (dy > 0 && velocity > closeSpeed)
  }

  /// Continue along the release direction rather than steering a diagonal pull straight down
  static func departure(from move: CGPoint, velocity: CGPoint, height: CGFloat) -> CGPoint {
    let direction = velocity.y > 0 ? velocity : move
    guard direction.y > 0 else { return move }
    let remaining = max(0, height - move.y)
    return CGPoint(x: move.x + remaining * direction.x / direction.y, y: move.y + remaining)
  }
}

/// One page of the Lightbox: its pixels when already at hand (the tapped picture), else where to load them
struct LightboxPage: Equatable {
  var source: MediaSource?
  var name: String?
  var image: DecodedImage?
  var framed = false
}

extension LightboxItem {
  var tapped: LightboxPage { LightboxPage(source: source, name: name, image: image, framed: framed) }

  /// The tapped picture keeps the pixels and name its view gave it (a file row names its path).
  func pages(in view: SessionView) -> [LightboxPage] {
    MediaLoader.entries(in: view).map { $0.source == source ? tapped : LightboxPage(source: $0.source, name: $0.name) }
  }

  /// A picture outside the transcript (a rendered card or a photo not yet sent) stands alone.
  func gallery(in view: SessionView?) -> (pages: [LightboxPage], start: Int) {
    guard let source, let view else { return ([tapped], 0) }
    let pages = pages(in: view)
    guard let start = pages.firstIndex(where: { $0.source == source }) else { return ([tapped], 0) }
    return (pages, start)
  }
}

/// Read on open and on a swipe past an end, never in the cover's body: a streamed chunk must not reparse the chat.
struct LightboxThread {
  let model: AppModel?
  let session: String?
  var subagent: String?

  var view: SessionView? {
    guard let model, let session, var view = model.views[session] else { return nil }
    guard let subagent else { return heldPrompt(view, outgoing: model.outgoing[session] ?? []) }
    // The inspector has its own turns, but their blobs belong to the enclosing session.
    guard let child = model.subagentTranscript(session, subagent) else { return nil }
    view.turns = child.turns
    view.queued = nil
    view.earlier = nil
    return view
  }

  /// A new picture may have arrived while reading, or the previous one may be outside the phone's window. Keep
  /// the same source as the anchor as older turns land. As for a short chat, bound the work across image-free parts.
  func neighbour(of source: MediaSource, step: Int, item: LightboxItem) async -> (pages: [LightboxPage], index: Int)? {
    guard let model, var snapshot = view else { return nil }
    var remaining = AppModel.earlierFillLimit
    while !Task.isCancelled {
      let pages = item.pages(in: snapshot)
      guard let anchor = pages.firstIndex(where: { $0.source == source }) else { return nil }
      if pages.indices.contains(anchor + step) { return (pages, anchor + step) }
      guard step < 0, remaining > 0, let earlier = snapshot.earlier else { return nil }
      remaining -= 1
      model.loadEarlier(snapshot.id)
      guard let pending = model.loadingEarlier[snapshot.id] else { return nil }
      await pending.value
      guard let updated = view, updated.earlier != earlier else { return nil }
      snapshot = updated
    }
    return nil
  }
}

struct Lightbox: View {
  let item: LightboxItem
  let loader: MediaLoader
  let thread: LightboxThread
  var onClose: () -> Void
  @Environment(\.motionEnabled) private var motion
  /// Faded in once on screen, out before the cover goes
  @State private var shown = false
  /// System bars must not overlap the chat's bars through the transparent cover during its fade.
  @State private var chrome = false
  @State private var closing = false
  /// The swipe-down's progress, 0 at rest
  @State private var pull: CGFloat = 0
  @State private var bars = true
  @State private var sharing = false
  /// The tapped picture alone until the session's other images join it on appear
  @State private var pages: [LightboxPage]
  @State private var index = 0
  /// A swipe beyond the pages in hand, cancelled on a turn back into them.
  @State private var beyond: Int?
  /// The pixels of the page in view, nil while they load (no share button then)
  @State private var current: DecodedImage?
  /// Remember each choice across swipes, only for this presentation.
  @State private var originals: Set<MediaSource?> = []

  init(item: LightboxItem, loader: MediaLoader, thread: LightboxThread, onClose: @escaping () -> Void) {
    self.item = item
    self.loader = loader
    self.thread = thread
    self.onClose = onClose
    _pages = State(initialValue: [item.tapped])
    _current = State(initialValue: item.image)
  }

  var body: some View {
    let page = pages[min(index, pages.count - 1)]
    let name = page.name
    let position = pages.count > 1 ? "\(index + 1) / \(pages.count)" : nil
    NavigationStack {
      pager
        .overlay { if beyond != nil { ProgressView().allowsHitTesting(false) } }
        .ignoresSafeArea()
        #if canImport(UIKit)
        .overlay(alignment: .bottom) {
          if chrome, bars, pull == 0, current?.preview != nil, !originals.contains(page.source) {
            Button { originals.insert(page.source) } label: {
              Text(web: t("mobile.viewOriginal"))
            }
            .glassButtonStyle()
            .controlSize(.large)
            .padding(.bottom, Metrics.page)
          }
        }
        #endif
        .opacity(shown ? 1 : 0)
        .background { Color.black.opacity(shown ? 1 - pull : 0).ignoresSafeArea() }
        .navigationTitle(Text(web: [position, name].compactMap { $0 }.joined(separator: " · ")))
        .navigationBarTitleDisplayModeInline()
        .toolbar {
          ToolbarItem(placement: .cancellationAction) {
            CloseButton(action: close)
          }
          if let current {
            ToolbarItem(placement: .primaryAction) {
              if #available(iOS 26, macOS 26, *) {
                let image = Image(decorative: current.cgImage, scale: 1)
                ShareLink(item: image, preview: SharePreview(Text(web: name ?? t("common.image")), image: image)) { shareLabel }
              } else {
                Button { sharing = true } label: { shareLabel }
                  .barButtonBase()
              }
            }
          }
        }
        #if os(iOS)
        .toolbarVisibility(chrome && bars && pull == 0 ? .visible : .hidden, for: .navigationBar)
        .containerBackground(.clear, for: .navigation)
        #endif
    }
    #if os(iOS)
    // Present from the lightbox itself. On iOS 18 a toolbar ShareLink asked the chat's controller to present,
    // which UIKit refused because that controller was already presenting this full-screen cover.
    .sheet(isPresented: $sharing) {
      if let current {
        ShareSheet(image: UIImage(cgImage: current.cgImage)).presentationDetents([.medium, .large])
      }
    }
    #endif
    .environment(\.colorScheme, .dark)
    .presentationBackground(.clear)
    .allowsHitTesting(!closing)
    .task(id: beyond) {
      guard let step = beyond else { return }
      defer { if !Task.isCancelled { beyond = nil } }
      guard let source = pages[index].source, let next = await thread.neighbour(of: source, step: step, item: item),
            !Task.isCancelled, !closing, pages[index].source == source else { return }
      pages = next.pages
      index = next.index
      current = pages[index].image ?? pages[index].source.flatMap { loader.peek($0) }
    }
    .onAppear {
      guard !shown else { return }
      let gallery = item.gallery(in: thread.view)
      pages = gallery.pages
      index = gallery.start
      // Wait until black is opaque before exposing the preview's glass controls.
      withAnimation(motion ? Motion.open : nil) { shown = true } completion: {
        if !closing { chrome = true }
      }
    }
  }

  private var shareLabel: some View {
    Label { Text(web: t("mobile.share")) } icon: { Image(systemName: "square.and.arrow.up") }
      .labelStyle(.iconOnly)
  }

  @ViewBuilder private var pager: some View {
    #if canImport(UIKit)
    LightboxPager(pages: pages, index: index, loader: loader, originals: originals, onPage: { page, image in
      if page != index { beyond = nil }
      index = page
      current = image
    }, onEdge: { beyond = $0 }, onPull: { pull = $0 }, onClose: close, onTap: toggleBars)
    #else
    if let current {
      ZoomableImage(image: current, onPull: { pull = $0 }, onClose: close, onTap: toggleBars)
    } else if let source = item.source {
      ProgressView().task { current = try? await loader.image(source) }
    }
    #endif
  }

  private func toggleBars() {
    withAnimation(motion ? Motion.quick : nil) { bars.toggle() }
  }

  private func close() {
    guard !closing else { return }
    var quiet = Transaction()
    quiet.disablesAnimations = true
    // Hide the system bar before the background reveals the chat; the image alone fades away.
    withTransaction(quiet) {
      closing = true
      chrome = false
    }
    guard motion else { onClose(); return }
    withAnimation(Motion.close) { shown = false } completion: { onClose() }
  }
}

#if canImport(UIKit)
/// The pages side by side in a paging scroll view, `Metrics.page` apart as Photos keeps them. The page in view and its
/// neighbours are built, each a ZoomView, or a spinner while its pixels load. A sideways drag turns the page (a zoomed
/// picture pans to its edge first, `ZoomScrollView`); an upright drag is the page's own, its pull or a zoomed pan
struct LightboxPager: UIViewRepresentable {
  @AppStorage(Prefs.imageRendering) private var rendering = ImageRendering.linear
  let pages: [LightboxPage]
  let index: Int
  let loader: MediaLoader
  let originals: Set<MediaSource?>
  /// The page now in view and its pixels, nil while they load
  var onPage: (Int, DecodedImage?) -> Void
  var onEdge: (Int) -> Void
  var onPull: (CGFloat) -> Void
  var onClose: () -> Void
  var onTap: () -> Void

  func makeUIView(context: Context) -> PagerView {
    let view = PagerView(loader: loader)
    updateUIView(view, context: context)
    return view
  }

  func updateUIView(_ view: PagerView, context: Context) {
    view.onPage = onPage
    view.onEdge = onEdge
    view.onPull = onPull
    view.onClose = onClose
    view.onTap = onTap
    view.motion = context.environment.motionEnabled
    view.rendering = rendering
    view.show(pages, at: index, originals: originals)
  }
}

final class PagerView: UIView, UIScrollViewDelegate {
  var onPage: (Int, DecodedImage?) -> Void = { _, _ in }
  var onEdge: (Int) -> Void = { _ in }
  var onPull: (CGFloat) -> Void = { _ in }
  var onClose: () -> Void = {}
  var onTap: () -> Void = {}
  var motion = true {
    didSet { for case let zoom as ZoomView in slots.values { zoom.motion = motion } }
  }
  var rendering = ImageRendering.linear {
    didSet {
      guard rendering != oldValue else { return }
      for case let zoom as ZoomView in slots.values { zoom.rendering = rendering }
    }
  }
  private let loader: MediaLoader
  private let scroll = PagingScrollView()
  private(set) var pages: [LightboxPage] = []
  private(set) var index = 0
  private var originals: Set<MediaSource?> = []
  /// The built pages by index: a ZoomView, or a PagePlaceholder
  private var slots: [Int: UIView] = [:]
  /// Pixels a load brought for a built page, kept in case the cache lets them go
  private var held: [Int: DecodedImage] = [:]
  private var loads: [Int: Task<Void, Never>] = [:]
  private var failed: Set<Int> = []
  /// The size the pages were last arranged for; a new one (rotation) arranges them again
  private var arranged: CGSize = .zero
  /// Set while layout moves the offset itself, which is no page turn
  private var arranging = false
  private static let gap = Metrics.page

  init(loader: MediaLoader) {
    self.loader = loader
    super.init(frame: .zero)
    // The scroll view is a gap wider than the screen, so a page and its gap turn as one
    clipsToBounds = true
    scroll.isPagingEnabled = true
    scroll.showsHorizontalScrollIndicator = false
    scroll.showsVerticalScrollIndicator = false
    scroll.contentInsetAdjustmentBehavior = .never
    // The navigation bar takes this scroll view for its content and laid its edge effect, a grey band, over the black
    if #available(iOS 26, *) { scroll.topEdgeEffect.isHidden = true }
    scroll.delegate = self
    addSubview(scroll)
  }

  required init?(coder: NSCoder) { nil }

  /// Shows these pages from `index`; the same pages again change nothing, so the page the reader turned to stays
  func show(_ pages: [LightboxPage], at index: Int, originals: Set<MediaSource?> = []) {
    let changed = originals != self.originals
    self.originals = originals
    guard pages != self.pages else {
      if changed { updatePlayback() }
      return
    }
    // A neighbour can arrive during the spring back from the old end. Its remaining travel would leave the new
    // page partway off screen even after layout sets the new offset.
    scroll.stopScrollingAndZooming()
    loads.values.forEach { $0.cancel() }
    slots.values.forEach { $0.removeFromSuperview() }
    (loads, slots, held, failed) = ([:], [:], [:], [])
    self.pages = pages
    // Even a window with just one image can have neighbours outside it. A rendered share card has no source.
    scroll.alwaysBounceHorizontal = pages.first?.source != nil
    self.index = max(0, min(index, pages.count - 1))
    arranged = .zero
    setNeedsLayout()
  }

  override func layoutSubviews() {
    super.layoutSubviews()
    let size = bounds.size
    guard size.width > 0, size != arranged else { return }
    arranged = size
    let stride = size.width + Self.gap
    arranging = true
    scroll.frame = CGRect(x: 0, y: 0, width: stride, height: size.height)
    scroll.contentSize = CGSize(width: stride * CGFloat(pages.count), height: size.height)
    scroll.contentOffset = CGPoint(x: stride * CGFloat(index), y: 0)
    arranging = false
    for (i, slot) in slots { slot.frame = frame(of: i) }
    fill()
    // The card may have finished between the tap and the cover's first layout. Publish those
    // cached pixels to the share/original controls after the SwiftUI update.
    if pages.indices.contains(index), pages[index].image == nil, slots[index] is ZoomView {
      Task { [weak self] in self?.report() }
    }
  }

  func scrollViewDidScroll(_ scrollView: UIScrollView) {
    guard !arranging, arranged.width > 0, !pages.isEmpty else { return }
    let turned = Int((scroll.contentOffset.x / (bounds.width + Self.gap)).rounded())
    let i = max(0, min(pages.count - 1, turned))
    guard i != index else { return }
    index = i
    fill()
    report()
  }

  /// Only a deliberate drag past an end asks for more, never a layout pass or the bounce after a fling.
  func scrollViewDidEndDragging(_ scrollView: UIScrollView, willDecelerate decelerate: Bool) {
    let x = scrollView.contentOffset.x
    let end = scrollView.contentSize.width - scrollView.bounds.width
    if index == 0, x < -Self.gap { onEdge(-1) }
    if index == pages.count - 1, x > end + Self.gap { onEdge(1) }
  }

  private func report() {
    onPage(index, (slots[index] as? ZoomView)?.decoded)
  }

  private func frame(of i: Int) -> CGRect {
    CGRect(x: (bounds.width + Self.gap) * CGFloat(i), y: 0, width: bounds.width, height: bounds.height)
  }

  /// Builds the page in view and its neighbours and drops the rest, so a page turned back to starts unzoomed, as in
  /// Photos
  private func fill() {
    guard !pages.isEmpty, bounds.width > 0 else { return }
    let keep = max(0, index - 1)...min(pages.count - 1, index + 1)
    for (i, slot) in slots where !keep.contains(i) {
      slot.removeFromSuperview()
      slots[i] = nil
      held[i] = nil
    }
    for i in keep where slots[i] == nil {
      let slot = makeSlot(i)
      slot.frame = frame(of: i)
      scroll.addSubview(slot)
      slots[i] = slot
    }
    updatePlayback()
  }

  /// Neighbour pages keep their posters without running two more animation decoders.
  private func updatePlayback() {
    for case let (i, zoom as ZoomView) in slots {
      zoom.playback = i == index ? (originals.contains(pages[i].source) ? .original : .preview) : .paused
    }
  }

  private func makeSlot(_ i: Int) -> UIView {
    let page = pages[i]
    if let image = page.image ?? held[i] ?? page.source.flatMap({ loader.peek($0) }) {
      let zoom = ZoomView(decoded: image, framed: page.framed, playback: .paused)
      zoom.motion = motion
      zoom.rendering = rendering
      zoom.onPull = { [weak self] in self?.onPull($0) }
      zoom.onClose = { [weak self] in self?.onClose() }
      zoom.onTap = { [weak self] in self?.onTap() }
      return zoom
    }
    let lost = page.source == nil || failed.contains(i)
    if !lost { load(i) }
    let placeholder = PagePlaceholder(failed: lost, name: page.name)
    placeholder.onTap = { [weak self] in self?.onTap() }
    if lost, page.source != nil {
      placeholder.onRetry = { [weak self] in
        guard let self, failed.remove(i) != nil else { return }
        replaceSlot(i)
      }
    }
    return placeholder
  }

  private func load(_ i: Int) {
    guard loads[i] == nil, let source = pages[i].source else { return }
    loads[i] = Task { [weak self, loader] in
      let image = try? await loader.image(source)
      guard let self, !Task.isCancelled else { return }
      loads[i] = nil
      if let image { held[i] = image } else { failed.insert(i) }
      replaceSlot(i)
    }
  }

  private func replaceSlot(_ i: Int) {
    guard let slot = slots.removeValue(forKey: i) else { return }
    slot.removeFromSuperview()
    fill()
    if i == index { report() }
  }
}

/// Turns pages on a sideways drag only, leaving an upright one to the page: its pull, or panning a zoomed picture
private final class PagingScrollView: UIScrollView {
  override func gestureRecognizerShouldBegin(_ recognizer: UIGestureRecognizer) -> Bool {
    if recognizer === panGestureRecognizer {
      let velocity = panGestureRecognizer.velocity(in: self)
      if abs(velocity.y) > abs(velocity.x) { return false }
    }
    return super.gestureRecognizerShouldBegin(recognizer)
  }
}

/// A page's zooming scroll view. Its pan begins even when the picture cannot move, and then holds the drag from the
/// pager: a sideways drag toward an edge the picture already shows (always, unzoomed) is left to the pager instead
private final class ZoomScrollView: UIScrollView {
  override func gestureRecognizerShouldBegin(_ recognizer: UIGestureRecognizer) -> Bool {
    guard recognizer === panGestureRecognizer else { return super.gestureRecognizerShouldBegin(recognizer) }
    let velocity = panGestureRecognizer.velocity(in: self)
    if abs(velocity.x) > abs(velocity.y) {
      let least = -adjustedContentInset.left
      let most = max(least, contentSize.width + adjustedContentInset.right - bounds.width)
      // A finger moving right shows more of the left side
      if velocity.x > 0 ? contentOffset.x <= least + LightboxGeometry.edgeSlop : contentOffset.x >= most - LightboxGeometry.edgeSlop {
        return false
      }
    }
    return super.gestureRecognizerShouldBegin(recognizer)
  }
}

/// A tap on a loading page toggles the bars. Failed downloads offer a retry in place.
private final class PagePlaceholder: UIView {
  var onTap: () -> Void = {}
  var onRetry: (() -> Void)?
  private let mark: UIView

  init(failed: Bool, name: String?) {
    if failed {
      let retry = UIButton(configuration: .bordered())
      retry.setTitle(t("common.retry"), for: .normal)
      retry.tintColor = .white
      retry.accessibilityHint = t("attach.loadFailed", ["name": name ?? t("common.image")])
      mark = retry
    } else {
      let spinner = UIActivityIndicatorView(style: .medium)
      spinner.color = UIColor(Palette.fg3)
      spinner.startAnimating()
      mark = spinner
    }
    super.init(frame: .zero)
    addSubview(mark)
    if let retry = mark as? UIButton {
      retry.addAction(UIAction { [weak self] _ in self?.onRetry?() }, for: .primaryActionTriggered)
    } else {
      addGestureRecognizer(UITapGestureRecognizer(target: self, action: #selector(tapped)))
    }
  }

  required init?(coder: NSCoder) { nil }

  override func layoutSubviews() {
    super.layoutSubviews()
    mark.sizeToFit()
    mark.center = CGPoint(x: bounds.midX, y: bounds.midY)
  }

  @objc private func tapped() { onTap() }
}

/// The picture in a zooming scroll view: pinch, double tap and panning are UIScrollView's own, and a one-finger
/// downward pan at rest pulls the picture away (`onPull` 0…1), closing past the threshold
final class ZoomView: UIView, UIScrollViewDelegate, UIGestureRecognizerDelegate {
  var onPull: (CGFloat) -> Void = { _ in }
  var onClose: () -> Void = {}
  var onTap: () -> Void = {}
  var motion = true
  var rendering = ImageRendering.linear {
    didSet {
      // UIScrollView zooms this layer directly. Leave generated share cards at their normal smoothing.
      let filter: CALayerContentsFilter = !framed && rendering == .nearest ? .nearest : .linear
      picture.layer.magnificationFilter = filter
      picture.layer.minificationFilter = filter
    }
  }
  /// False when embedded inside a pushed file page: disables pull-to-dismiss while keeping zoom, pan and back-swipe
  var dismissible = true {
    didSet { pan.isEnabled = dismissible }
  }
  /// Explicit resting insets when embedded full-bleed inside a pushed file page (navigation bar, home indicator)
  var restingInsets: UIEdgeInsets = .zero {
    didSet {
      if restingInsets != oldValue {
        fitted = .zero
        setNeedsLayout()
      }
    }
  }
  let framed: Bool
  enum Playback { case paused, preview, original }
  var playback = Playback.original {
    didSet { if playback != oldValue { updatePlayback() } }
  }
  /// The pixels shown, for the share button
  private(set) var decoded: DecodedImage?
  private let player = StreamPlayer()
  private let scroll = ZoomScrollView()
  private let picture: UIImageView
  private let pan = UIPanGestureRecognizer()
  /// The size the picture was last fitted to; a new one (rotation) fits it again
  private var fitted: CGSize = .zero

  init(image: UIImage, framed: Bool = false) {
    self.framed = framed
    picture = UIImageView(image: image)
    super.init(frame: .zero)
    scroll.delegate = self
    scroll.showsVerticalScrollIndicator = false
    scroll.showsHorizontalScrollIndicator = false
    scroll.contentInsetAdjustmentBehavior = .never
    scroll.decelerationRate = .fast
    scroll.addSubview(picture)
    addSubview(scroll)
    let double = UITapGestureRecognizer(target: self, action: #selector(doubleTap(_:)))
    double.numberOfTapsRequired = 2
    let single = UITapGestureRecognizer(target: self, action: #selector(singleTap))
    single.require(toFail: double)
    pan.addTarget(self, action: #selector(pulled(_:)))
    pan.maximumNumberOfTouches = 1
    // The scroll view pans a zoomed picture; at rest the pull takes a downward drag first
    scroll.panGestureRecognizer.require(toFail: pan)
    // UIKit asks the touched view (the scroll view), not this one, whether a recognizer attached here may begin: the
    // pull's direction check runs only as its delegate. Without it a sideways drag pulled the picture aside
    pan.delegate = self
    [double, single, pan].forEach(addGestureRecognizer)
  }

  convenience init(decoded image: DecodedImage, framed: Bool = false, playback: Playback = .original) {
    // An animation plays in UIImageView itself; its frames are already on an even beat
    let picture = image.animated
      ? UIImage.animatedImage(with: image.frames.map { UIImage(cgImage: $0) }, duration: image.loopDuration)
      : nil
    let poster = playback == .original ? image.cgImage : image.preview ?? image.cgImage
    self.init(image: picture ?? UIImage(cgImage: poster), framed: framed)
    decoded = image
    self.playback = playback
  }

  required init?(coder: NSCoder) { nil }

  override func didMoveToWindow() {
    super.didMoveToWindow()
    updatePlayback()
  }

  private func updatePlayback() {
    guard let stream = decoded?.stream, window != nil, playback != .paused else { player.stop(); return }
    player.play(stream, preview: playback == .preview) { [weak self] in self?.picture.image = UIImage(cgImage: $0) }
  }

  private var stageInsets: UIEdgeInsets {
    if framed {
      let safe = window?.safeAreaInsets ?? safeAreaInsets
      return UIEdgeInsets(top: safe.top + Metrics.navBar + Metrics.gap,
                          left: safe.left + Metrics.pad,
                          bottom: max(safe.bottom, Metrics.pad) + Metrics.gap,
                          right: safe.right + Metrics.pad)
    }
    return restingInsets
  }

  override func safeAreaInsetsDidChange() {
    super.safeAreaInsetsDidChange()
    if framed {
      fitted = .zero
      setNeedsLayout()
    }
  }

  override func layoutSubviews() {
    super.layoutSubviews()
    // A transformed view's frame is undefined; changing it during a pull shifts the picture toward a corner.
    scroll.bounds.size = bounds.size
    scroll.center = CGPoint(x: bounds.midX, y: bounds.midY)
    let insets = stageInsets
    let stage = bounds.inset(by: insets).size
    guard bounds.size != fitted, stage.width > 0, stage.height > 0, let size = picture.image?.size else { return }
    fitted = bounds.size
    scroll.zoomScale = 1
    let fit = LightboxGeometry.fit(size, in: stage)
    picture.frame = CGRect(origin: .zero, size: fit)
    scroll.contentSize = fit
    scroll.maximumZoomScale = LightboxGeometry.maxZoom(
      pixels: CGSize(width: size.width * (picture.image?.scale ?? 1), height: size.height * (picture.image?.scale ?? 1)),
      fitted: fit, screenScale: traitCollection.displayScale)
    center()
    scroll.contentOffset = CGPoint(x: -scroll.contentInset.left, y: -scroll.contentInset.top)
  }

  func viewForZooming(in scrollView: UIScrollView) -> UIView? { picture }
  func scrollViewDidZoom(_ scrollView: UIScrollView) { center() }

  private func center() {
    let insets = stageInsets
    let c = LightboxGeometry.centering(scroll.contentSize, in: bounds.size, top: insets.top, left: insets.left,
                                       bottom: insets.bottom, right: insets.right)
    scroll.contentInset = UIEdgeInsets(top: c.top, left: c.left, bottom: c.bottom, right: c.right)
  }

  /// The pull only starts at rest and downward, so a zoomed picture pans and a sideways drag turns the page
  override func gestureRecognizerShouldBegin(_ recognizer: UIGestureRecognizer) -> Bool {
    guard recognizer === pan else { return super.gestureRecognizerShouldBegin(recognizer) }
    guard dismissible else { return false }
    let velocity = pan.velocity(in: self)
    return scroll.zoomScale <= scroll.minimumZoomScale && velocity.y > abs(velocity.x)
  }

  @objc private func singleTap() { onTap() }

  @objc private func doubleTap(_ recognizer: UITapGestureRecognizer) {
    if scroll.zoomScale > scroll.minimumZoomScale {
      scroll.setZoomScale(scroll.minimumZoomScale, animated: motion)
    } else {
      let scale = min(scroll.maximumZoomScale, LightboxGeometry.doubleTapZoom)
      scroll.zoom(to: LightboxGeometry.zoomRect(around: recognizer.location(in: picture), scale: scale, in: bounds.size),
                  animated: motion)
    }
  }

  @objc private func pulled(_ recognizer: UIPanGestureRecognizer) {
    let move = recognizer.translation(in: self)
    let progress = LightboxGeometry.pull(move.y, height: bounds.height)
    switch recognizer.state {
    case .began, .changed:
      let shrink = 1 - progress * LightboxGeometry.pullShrink
      scroll.transform = CGAffineTransform(translationX: move.x, y: move.y).scaledBy(x: shrink, y: shrink)
      onPull(progress)
    case .ended where LightboxGeometry.closes(dy: move.y, velocity: recognizer.velocity(in: self).y, height: bounds.height):
      // Keep the release direction while the Lightbox fades out.
      let target = LightboxGeometry.departure(from: move, velocity: recognizer.velocity(in: self), height: bounds.height)
      let away = CGAffineTransform(translationX: target.x, y: target.y).scaledBy(x: 1 - LightboxGeometry.pullShrink,
                                                                                y: 1 - LightboxGeometry.pullShrink)
      if motion { UIView.animate(withDuration: Motion.durClose) { self.scroll.transform = away } }
      onClose()
    case .ended, .cancelled, .failed:
      if motion {
        UIView.animate(springDuration: Motion.foldPhone, bounce: 0) { self.scroll.transform = .identity }
      } else {
        scroll.transform = .identity
      }
      onPull(0)
    default:
      break
    }
  }
}
#else
/// The Mac build (swift test) has no zooming scroll view: the picture fitted
struct ZoomableImage: View {
  let image: DecodedImage
  var onPull: (CGFloat) -> Void
  var onClose: () -> Void
  var onTap: () -> Void

  var body: some View {
    Picture(image: image).aspectRatio(contentMode: .fit).onTapGesture(perform: onTap)
  }
}
#endif
