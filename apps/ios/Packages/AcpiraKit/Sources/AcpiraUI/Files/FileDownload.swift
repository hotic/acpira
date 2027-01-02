import AcpiraDesign
import AcpiraModels
import AVFoundation
import PDFKit
import QuickLook
import SwiftUI

// A file the page cannot show as text: a video, a picture, a sound, a document, a binary, or one over the text limit.
// The engine stages it into the session's blob store (`stageFile`) and the phone downloads it with its progress
// (VideoCache, resumable over a paired link). Directly viewable files (images, videos, audio, PDFs and office documents)
// render inline inside the file page so navigating back returns directly to the previous screen without an intermediate
// placeholder page. Unpreviewable binaries and oversized files stay on the download prompt and open via Quick Look.

/// What staging a file answered: its blob and size, or why not
enum StagedFile: Equatable {
  case staged(blob: String, size: Int)
  case failed(ProjectError)
}

/// The largest file the engine stages for the phone (limits.rs `MAX_STAGED_FILE_BYTES`, the link's blob limit), in MB
let stagedFileMaxMB = 64

struct FileDownload: View {
  let sessionId: String
  let path: String
  /// Why the page shows no text; nil for a file of a `Kind`, which downloads and renders inline as the page opens
  var reason: String?
  @Environment(AppModel.self) private var model
  /// The staged blob once the engine answered
  @State private var source: VideoSource?
  /// The file on the phone once it came over: opening it again needs no download
  @State private var file: URL?
  /// Modal Quick Look fallback used only for non-inlineable files (e.g. binaries or archives)
  @State private var preview: URL?
  @State private var phase: Phase
  @State private var activeTask: Task<Void, Never>?

  init(sessionId: String, path: String, reason: String? = nil) {
    self.sessionId = sessionId
    self.path = path
    self.reason = reason
    // Direct files start in loading on frame 1 so the download/open placeholder never flashes before `.task` runs
    _phase = State(initialValue: reason == nil ? .loading : .idle)
  }

  /// Directly openable file categories, told by the file name
  enum Kind: Equatable, Sendable { case video, image, audio, document }

  /// What renders inline inside FileScreen once downloaded
  private enum InlineContent {
    case image(DecodedImage)
    case pdf(PDFDocument)
    case video(URL)
    case audio(URL)
    case html(URL)
    case document(URL)
  }

  private enum Phase {
    case idle
    case loading
    case ready(InlineContent)
    case external(URL)
    case failed(message: String, stopped: Bool)
  }

  nonisolated static func isImage(_ path: String) -> Bool {
    switch (fileName(path) as NSString).pathExtension.lowercased() {
    case "png", "jpg", "jpeg", "gif", "webp", "avif", "bmp", "ico", "tif", "tiff", "heic", "heif": true
    default: false
    }
  }

  static func kind(_ path: String) -> Kind? {
    let name = fileName(path)
    if Attachment.isVideo(name: name) { return .video }
    if isImage(name) { return .image }
    // The desktop's lists (panel/files.tsx mediaKind) less what the phone cannot play. SVG is text, drawn by the page
    switch (name as NSString).pathExtension.lowercased() {
    case "mp3", "wav", "m4a", "aac", "flac", "aiff", "caf": return .audio
    // No .key: in a project that is a PEM key far more often than a Keynote deck
    case "pdf", "rtf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "pages", "numbers": return .document
    default: return nil
    }
  }

  /// Opened by the page straight away, without first asking for the text
  static func opensDirectly(_ path: String) -> Bool { kind(path) != nil }

  nonisolated static func isPDF(_ path: String) -> Bool { fileName(path).lowercased().hasSuffix(".pdf") }

  private var icon: LucideIcon {
    switch Self.kind(path) {
    case .video: .fileVideo
    case .image: .image
    case .audio: .fileMusic
    case .document: .fileText
    case nil: .file
    }
  }

  private var isReady: Bool {
    if case .ready = phase { return true }
    return false
  }

  var body: some View {
    Group {
      switch phase {
      case .ready(let content):
        inlineView(content)
      case .loading:
        loadingView
      case .idle, .external, .failed:
        promptView
      }
    }
    .quickLookPreview($preview)
    .toolbar {
      if isReady, let file {
        ToolbarItem(placement: .primaryAction) {
          ShareLink(item: file) {
            Label { Text(web: t("mobile.share")) } icon: { Image(systemName: "square.and.arrow.up") }
          }
          .labelStyle(.iconOnly)
          .barButtonBase()
        }
      }
    }
    .task(id: path) {
      if reason == nil { await load() }
    }
    .onDisappear {
      activeTask?.cancel()
      activeTask = nil
    }
  }

  @ViewBuilder
  private func inlineView(_ content: InlineContent) -> some View {
    switch content {
    case .image(let image):
      InlineImagePage(image: image)
    case .pdf(let document):
      PDFPage(document: document).ignoresSafeArea()
    case .video(let url):
      VideoPage(url: url)
    case .audio(let url):
      AudioPage(url: url).id(url)
    case .html(let url):
      HtmlPage(source: .file(url)).ignoresSafeArea(edges: .bottom)
    case .document(let url):
      QuickLookPage(url: url).ignoresSafeArea(edges: .bottom)
    }
  }

  private var loadingView: some View {
    let transfer = source.flatMap { VideoCache.shared.transfers[$0] }
    return VStack(spacing: Metrics.gap) {
      DownloadRing(fraction: transfer?.fraction)
      Text(web: transfer.flatMap(downloadLine) ?? " ", paragraph: false)
        .monospacedDigit()
    }
    .textStyle(WebType.text3)
    .foregroundStyle(Palette.fg3)
    .padding(Metrics.pad)
    .frame(maxWidth: .infinity, maxHeight: .infinity)
  }

  /// Shown for non-direct files (binaries, oversized files), unpreviewable fallbacks, or download errors
  private var promptView: some View {
    let (failure, stopped): (String?, Bool) = {
      if case let .failed(msg, wasStopped) = phase { return (msg, wasStopped) }
      return (nil, false)
    }()
    return VStack(spacing: Metrics.gap) {
      Icon(icon, size: Metrics.iconCtl)
      if let line = failure ?? reason {
        Text(web: line, paragraph: false).multilineTextAlignment(.center)
      }
      Button(file != nil ? t("common.open") : stopped ? t("mobile.download.resume") : t("mobile.download.open"), action: start)
        .buttonStyle(AcpButtonStyle(.primary))
        .padding(.top, Metrics.gapHalf)
    }
    .textStyle(WebType.text3)
    .foregroundStyle(Palette.fg3)
    .padding(Metrics.pad)
    .frame(maxWidth: .infinity, maxHeight: .infinity)
  }

  private func start() {
    if case .external(let url) = phase {
      preview = url
      return
    }
    guard activeTask == nil else { return }
    activeTask = Task {
      await load()
      activeTask = nil
    }
  }

  private func load() async {
    if let existing = file {
      await present(existing)
      return
    }
    phase = .loading
    // Staged again on every try: the file may have changed, and the engine answers an unchanged one from its index
    switch await model.stageFile(sessionId, path: path) {
    case .failed(let error):
      guard !Task.isCancelled else { return }
      phase = .failed(message: Self.message(error), stopped: false)
    case .staged(let blob, _):
      guard !Task.isCancelled else { return }
      let stagedSource = VideoSource.blob(session: sessionId, name: blob)
      source = stagedSource
      do {
        let cached = try await VideoCache.shared.file(stagedSource, loader: model.media)
        guard !Task.isCancelled else { return }
        let url = Self.named(cached, as: fileName(path))
        file = url
        await present(url)
      } catch {
        guard !Task.isCancelled else { return }
        phase = .failed(message: VideoCache.message(error), stopped: (error as? VideoCache.Failure) == .interrupted)
      }
    }
  }

  /// Prepares an inline viewer for directly openable types, HTML, and any file Quick Look can render inline; only
  /// unpreviewable binaries fall back to modal Quick Look
  private func present(_ url: URL) async {
    if let content = await Self.prepareInline(url: url, path: path) {
      guard !Task.isCancelled else { return }
      phase = .ready(content)
      return
    }
    guard !Task.isCancelled else { return }
    phase = .external(url)
    preview = url
  }

  private static func prepareInline(url: URL, path: String) async -> InlineContent? {
    if isHtmlPath(path) { return .html(url) }
    if let kind = Self.kind(path) {
      switch kind {
      case .image:
        let decoded = await Task.detached(priority: .userInitiated) { () -> DecodedImage? in
          guard let data = try? Data(contentsOf: url) else { return nil }
          return MediaLoader.decodeNow(data)
        }.value
        if let decoded { return .image(decoded) }
      case .video:
        if (try? await AVURLAsset(url: url).load(.isPlayable)) == true { return .video(url) }
      case .audio:
        if (try? await AVURLAsset(url: url).load(.isPlayable)) == true { return .audio(url) }
      case .document:
        if Self.isPDF(path), let doc = PDFDocument(url: url) { return .pdf(doc) }
        #if canImport(UIKit)
        if QLPreviewController.canPreview(url as NSURL) { return .document(url) }
        #endif
        return nil
      }
    }
    #if canImport(UIKit)
    if QLPreviewController.canPreview(url as NSURL) { return .document(url) }
    #endif
    return nil
  }

  private static func message(_ error: ProjectError) -> String {
    switch error {
    case .tooLarge: t("mobile.download.tooLarge", ["mb": stagedFileMaxMB])
    case .missing, .outside, .exists, .binary: t("mobile.download.unreadable")
    case .noProject: t("panel.error.other", ["error": "no project"])
    case .message(let text): text
    }
  }

  /// The downloaded blob under the file's own name, which Quick Look and ShareLink show as its title: a hard link (a
  /// copy where that fails) in a folder named by the blob, whose name is a hash of the bytes, so one link serves every
  /// later open
  nonisolated static func named(_ url: URL, as name: String) -> URL {
    let fm = FileManager.default
    let dir = fm.temporaryDirectory.appendingPathComponent("open", isDirectory: true)
      .appendingPathComponent(url.deletingPathExtension().lastPathComponent, isDirectory: true)
    let target = dir.appendingPathComponent(name)
    if fm.fileExists(atPath: target.path) { return target }
    do {
      try fm.createDirectory(at: dir, withIntermediateDirectories: true)
      do { try fm.linkItem(at: url, to: target) } catch { try fm.copyItem(at: url, to: target) }
      return target
    } catch {
      return url
    }
  }
}
