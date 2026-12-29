import AcpiraDesign
import AcpiraFixtures
import AcpiraModels
import CoreTransferable
import ImageIO
import QuickLook
import SwiftUI
import UniformTypeIdentifiers
#if canImport(PhotosUI)
import PhotosUI
#endif
#if canImport(UIKit)
import UIKit
#endif

// MARK: - Attach

/// The system pickers behind `+`, shown for `source`: photos and files go through the system pickers and wait in the
/// strip above the field; the camera opens where the device has one, else a toast says there is none. Hosted by a
/// view that stays put (the composer, not its `+`, which moves between the bar and the card)
struct AttachPickers: ViewModifier {
  @Binding var staged: [Attachment]
  @Binding var source: AttachSource?
  #if canImport(PhotosUI)
  @State private var picked: [PhotosPickerItem] = []
  @State private var originals: [PhotosPickerItem] = []
  #endif
  @Environment(\.sessionActions) private var actions
  @Environment(\.composerBare) private var bare

  private static var cameraAvailable: Bool {
    #if canImport(UIKit)
    UIImagePickerController.isSourceTypeAvailable(.camera)
    #else
    false
    #endif
  }

  private func shown(_ s: AttachSource) -> Binding<Bool> {
    Binding(get: { source == s && (s != .camera || Self.cameraAvailable) }, set: { if !$0, source == s { source = nil } })
  }

  #if canImport(PhotosUI)
  /// A Photos video: staged at once under its compressed copy's path, named after the original once it has loaded
  private func stageVideo(_ item: PhotosPickerItem) {
    let folder = AttachmentFile.folder.appendingPathComponent(UUID().uuidString, isDirectory: true)
    let uri = folder.appendingPathComponent("video.mp4").absoluteString
    staged.append(.file(uri: uri, name: "video.mp4"))
    let staged = $staged, toast = actions.toast
    VideoJobs.shared.start(uri: uri, load: {
      guard let movie = try await item.loadTransferable(type: PickedMovie.self) else { throw VideoCompressor.Failure.unreadable }
      let name = movie.url.deletingPathExtension().lastPathComponent + ".mp4"
      await MainActor.run {
        if let at = staged.wrappedValue.firstIndex(where: { if case .file(uri, _) = $0 { true } else { false } }) {
          staged.wrappedValue[at] = .file(uri: uri, name: name)
        }
      }
      return movie.url
    }, budget: VideoCompressor.maxBytes, unstage: {
      staged.wrappedValue.removeAll { if case .file(uri, _) = $0 { true } else { false } }
    }, failed: { failure in
      switch failure {
      case .tooBig: toast(t("mobile.video.tooBig", ["mb": VideoCompressor.maxBytes >> 20]), .fileVideo)
      case .unreadable: toast(t("mobile.video.failed"), .fileVideo)
      }
    })
  }
  #endif

  func body(content: Content) -> some View {
    if bare {
      content
    } else {
      content
        #if canImport(PhotosUI)
        // `.current` keeps the original encoding: a video is compressed here anyway (VideoCompressor), and asking for
        // `.compatible` would have Photos transcode it once more first
        .photosPicker(isPresented: shown(.photos), selection: $picked, maxSelectionCount: 4,
                      matching: .any(of: [.images, .videos]), preferredItemEncoding: .current)
        .onChange(of: picked) { _, items in
          guard !items.isEmpty else { return }
          picked = []
          // Videos take their pill at once and fill it as they compress; photos arrive as they load
          for item in items where item.supportedContentTypes.contains(where: { $0.conforms(to: .movie) }) {
            stageVideo(item)
          }
          Task {
            for item in items where !item.supportedContentTypes.contains(where: { $0.conforms(to: .movie) }) {
              let data = try? await item.loadTransferable(type: Data.self)
              await AttachmentImage.stage(data, in: $staged, actions: actions)
            }
          }
        }
        // Dismissal can clear `source` before the result arrives. Keep the two selections separate.
        .photosPicker(isPresented: shown(.originals), selection: $originals, maxSelectionCount: 4,
                      matching: .images, preferredItemEncoding: .current)
        .onChange(of: originals) { _, items in
          guard !items.isEmpty else { return }
          originals = []
          Task {
            for item in items {
              guard let photo = try? await item.loadTransferable(type: PickedOriginal.self) else {
                actions.toast(t("attach.loadFailed", ["name": t("common.image")]), .image)
                continue
              }
              if let attachment = photo.attachment { staged.append(attachment) }
              else { actions.toast(AttachmentFile.tooBig, .image) }
            }
          }
        }
        #endif
        .fileImporter(isPresented: shown(.files), allowedContentTypes: [.item], allowsMultipleSelection: true) { result in
          guard case .success(let urls) = result else { return }
          staged += urls.compactMap(AttachmentFile.copy)
        }
        #if canImport(UIKit)
        .fullScreenCover(isPresented: shown(.camera)) {
          CameraPicker { data in
            Task { await AttachmentImage.stage(data, in: $staged, actions: actions) }
          }
          .ignoresSafeArea()
        }
        #endif
        .onChange(of: source) { _, now in
          guard now == .camera, !Self.cameraAvailable else { return }
          source = nil
          actions.toast(t("mobile.camera.unavailable"), .camera)
        }
    }
  }
}

/// Where an attachment comes from
enum AttachSource: Equatable { case photos, originals, camera, files }

/// A picked file is readable only while the picker's grant lasts, so it is copied into the app's temporary folder at
/// once; the send reads the copy and hands its bytes to the engine (AppModel.drafts)
enum AttachmentFile {
  /// The base64 a message may carry: the paired link's frame limit (`MAX_FRAME`, 64 MiB) less room for the envelope
  nonisolated static let messageBytes = 60 << 20
  static var tooBig: String { t("attach.tooBigFile", ["name": t("export.label.attachments"), "mb": (messageBytes / 4 * 3) >> 20]) }
  nonisolated static var folder: URL { FileManager.default.temporaryDirectory.appendingPathComponent("attachments", isDirectory: true) }

  /// A picked file's copy, as opposed to a path on the computer
  static func isCopy(_ url: URL) -> Bool { url.isFileURL && url.standardizedFileURL.path.hasPrefix(folder.standardizedFileURL.path + "/") }

  nonisolated static func copy(_ url: URL) -> Attachment? {
    let scoped = url.startAccessingSecurityScopedResource()
    defer { if scoped { url.stopAccessingSecurityScopedResource() } }
    let folder = folder.appendingPathComponent(UUID().uuidString, isDirectory: true)
    let copy = folder.appendingPathComponent(url.lastPathComponent)
    do {
      try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
      try FileManager.default.copyItem(at: url, to: copy)
    } catch {
      return nil
    }
    return .file(uri: copy.absoluteString, name: url.lastPathComponent)
  }
}

/// What a tap on an attached file opens, wherever its pill is (the composer's strip, the whole-screen editor, a sent
/// prompt): the phone's own copy of a picked file in Quick Look, a file on the computer in the chat's file page at its
/// line. Nil when neither applies: a copy already cleaned up, or a session that does not exist yet (the new-session
/// screen's draft has no project file reads)
struct FileOpener {
  var model: AppModel?
  var session: String?
  /// Runs before the file page is pushed: a screen covering the chat (the whole-screen editor) gets out of its way
  var leave: (() -> Void)? = nil
  var preview: (URL) -> Void

  func open(uri: String, line: Int? = nil) -> (() -> Void)? {
    guard let url = URL(string: uri) else { return nil }
    if let model, SessionLinks.parse(uri) != nil { return { leave?(); _ = model.openLink(url) } }
    guard url.isFileURL else { return nil }
    if AttachmentFile.isCopy(url) {
      return FileManager.default.fileExists(atPath: url.path) ? { preview(url) } : nil
    }
    // Asked from row bodies: reading `views` there would observe every streamed chunk of every session
    guard let model, let session, model.holdsView(session) else { return nil }
    return { [leave] in
      leave?()
      model.path.append(.file(session: session, path: url.path, line: line))
    }
  }
}

/// The attachments picked for the next prompt: image tiles and file pills, each with its ✕. A tile opens its picture in
/// the Lightbox and a pill its file (FileOpener), as a sent prompt's do
struct StagedAttachments: View {
  @Binding var items: [Attachment]
  var tileSide = Metrics.thumb
  /// Runs before a file opens in the chat's file page (FileOpener `leave`)
  var onNavigate: (() -> Void)? = nil
  @State private var preview: URL?
  @Environment(\.media) private var media
  @Environment(AppModel.self) private var model: AppModel?

  var body: some View {
    let opener = FileOpener(model: model, session: media.session, leave: onNavigate) { preview = $0 }
    ScrollView(.horizontal) {
      HStack(spacing: Metrics.s2) {
        // Quotes from the transcript lead as one annotations chip; its ✕ drops them all
        if items.contains(where: Self.quote) {
          QuoteChip(items: $items)
            .overlay(alignment: .topTrailing) {
              RemoveBadge(label: t("quote.removeAll")) { items.removeAll(where: Self.quote) }
            }
        }
        ForEach(Array(items.enumerated()), id: \.offset) { i, item in
          if !Self.quote(item) {
            switch item {
            case .image(let blob, _, let name):
              AttachmentThumbnail(blob: blob, name: name, side: tileSide)
                .overlay(alignment: .topTrailing) {
                  RemoveBadge(label: t("common.remove")) { remove(item, at: i) }
                }
            // A pill is lower than the badge, which covered the end of its name: its ✕ sits inside it, after the name
            case .file(let uri, let name):
              let progress = VideoJobs.shared.progress[uri]
              // A video is a tile like a photo's from the moment it is picked: while it compresses, its first frame
              // (once Photos has handed it over) waits under a spinner. One view throughout, so the frame stays put
              // when the copy is ready
              let video = progress != nil ? URL(string: uri).map(VideoSource.local)
                : VideoSource.of(uri: uri, name: name, session: media.session, loader: media.loader)
              if let link = SessionLinks.parse(uri) {
                AttachmentPill(name: SessionLinks.chipLabel(name, link.locator), icon: .messageSquareText, onOpen: opener.open(uri: uri)) {
                  remove(item, at: i)
                }
              } else if let video {
                VideoAttachmentTile(source: video, name: name, side: tileSide, progress: progress, still: VideoJobs.shared.stills[uri]) {
                  preview = $0
                }
                .overlay(alignment: .topTrailing) {
                  RemoveBadge(label: t("common.remove")) {
                    VideoJobs.shared.cancel(uri)
                    remove(item, at: i)
                  }
                }
              } else {
                AttachmentPill(name: name, icon: Attachment.isVideo(name: name) ? .fileVideo : .fileText,
                               onOpen: opener.open(uri: uri)) {
                  remove(item, at: i)
                }
              }
            case .text(let blob, let name, let context):
              TextAttachmentChip(blob: blob, name: name, isHandoff: context?.sourceId == "acpira.sideChat") {
                remove(item, at: i)
              }
            // Only a sent prompt taken in for editing brings a selection back
            case .selection(let uri, let name, let start, let end, _):
              AttachmentPill(name: "\(name) \(start == end ? "L\(start)" : "L\(start)-\(end)")", icon: .textSelect,
                             onOpen: opener.open(uri: uri, line: start)) {
                remove(item, at: i)
              }
            default:
              EmptyView()
            }
          }
        }
      }
      .padding(.top, Metrics.s1_5)
      .padding(.trailing, Metrics.s1_5)
      .padding(.horizontal, Metrics.s1)
    }
    .scrollIndicators(.hidden)
    .quickLookPreview($preview)
  }

  private static func quote(_ item: Attachment) -> Bool { if case .quote = item { true } else { false } }

  /// Drops the attachment a ✕ was drawn for. `i` is its place in that render, and the list can change before the tap
  /// lands (a second quick tap, a failed video unstaging itself), so a stale place falls back to the attachment itself
  /// instead of trapping or taking a neighbour
  private func remove(_ item: Attachment, at i: Int) {
    if items.indices.contains(i), items[i] == item { items.remove(at: i) }
    else if let at = items.firstIndex(of: item) { items.remove(at: at) }
  }
}

/// A staged chip's ✕, riding its top-right corner
struct RemoveBadge: View {
  let label: String
  var action: () -> Void
  var body: some View {
    Button(action: action) {
      Icon(.x, size: Metrics.chevron, strokeWidth: 2)
        .foregroundStyle(Palette.btn1Fg)
        .frame(width: Metrics.lead, height: Metrics.lead)
        .background(Circle().fill(Palette.btn1Bg))
    }
    .buttonStyle(.plain)
    .offset(x: Metrics.s1_5, y: -Metrics.s1_5)
    .accessibilityLabel(Text(web: label))
  }
}

/// Read while Photos grants access. Original files the engine cannot embed travel through the file picker path.
nonisolated struct PickedOriginal: Transferable {
  /// Nil only when even a file attachment would exceed the paired message budget.
  let attachment: Attachment?

  static var transferRepresentation: some TransferRepresentation {
    FileRepresentation(importedContentType: .image) { try PickedOriginal($0.file) }
  }

  init(_ url: URL) throws {
    guard let size = try url.resourceValues(forKeys: [.fileSizeKey]).fileSize, size > 0 else { throw CocoaError(.fileReadCorruptFile) }
    guard size <= AttachmentFile.messageBytes / 4 * 3 else { attachment = nil; return }
    if size <= AttachmentImage.maxBytes, let source = CGImageSourceCreateWithURL(url as CFURL, nil),
       let type = CGImageSourceGetType(source), let mime = UTType(type as String)?.preferredMIMEType, MediaLoader.blobExtensions[mime] != nil {
      let data = try Data(contentsOf: url)
      guard data.count == size else { throw CocoaError(.fileReadCorruptFile) }
      attachment = .image(blob: data.base64EncodedString(), mimeType: mime, name: url.lastPathComponent)
    } else {
      guard let copy = AttachmentFile.copy(url) else { throw CocoaError(.fileReadUnknown) }
      attachment = copy
    }
  }
}

enum AttachmentImage {
  nonisolated static let maxBytes = 10 << 20 // packages/shared/attachments.ts MAX_IMAGE_BYTES

  static func stage(_ data: Data?, in staged: Binding<[Attachment]>, actions: SessionActions) async {
    guard let data, let jpeg = await compressed(data) else {
      actions.toast(t("attach.loadFailed", ["name": t("common.image")]), .image)
      return
    }
    guard jpeg.count <= maxBytes else {
      actions.toast(t("attach.tooBigImage", ["name": t("common.image"), "mb": maxBytes >> 20]), .image)
      return
    }
    staged.wrappedValue.append(.image(blob: jpeg.base64EncodedString(), mimeType: "image/jpeg", name: nil))
  }

  /// ImageIO works in pixels, independent of screen scale. Keep the old 3× photo detail and allow scrolling
  /// screenshots a 1024 px short edge, bounded by the agent image reader's 8000 px limit.
  @concurrent nonisolated static func compressed(_ data: Data) async -> Data? {
    guard let source = CGImageSourceCreateWithData(data as CFData, nil),
          let info = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any],
          let w = info[kCGImagePropertyPixelWidth] as? Int, let h = info[kCGImagePropertyPixelHeight] as? Int,
          w > 0, h > 0 else { return nil }
    let long = max(w, h), short = min(w, h)
    let side = min(long, 8000, max(3072, Int((1024 * Double(long) / Double(short)).rounded())))
    let out = NSMutableData()
    guard let frame = CGImageSourceCreateThumbnailAtIndex(source, 0, MediaLoader.thumbnail(side) as CFDictionary),
          let jpeg = CGImageDestinationCreateWithData(out, UTType.jpeg.identifier as CFString, 1, nil) else { return nil }
    CGImageDestinationAddImage(jpeg, frame, [kCGImageDestinationLossyCompressionQuality: 0.8] as CFDictionary)
    return CGImageDestinationFinalize(jpeg) ? out as Data : nil
  }
}

#if canImport(UIKit)
/// The system camera, handing back the photo's JPEG
struct CameraPicker: UIViewControllerRepresentable {
  var onPick: (Data) -> Void
  @Environment(\.dismiss) private var dismiss

  func makeUIViewController(context: Context) -> UIImagePickerController {
    let picker = UIImagePickerController()
    picker.sourceType = .camera
    picker.delegate = context.coordinator
    return picker
  }
  func updateUIViewController(_ controller: UIImagePickerController, context: Context) {}
  func makeCoordinator() -> Coordinator { Coordinator(self) }

  final class Coordinator: NSObject, UIImagePickerControllerDelegate, UINavigationControllerDelegate {
    let parent: CameraPicker
    init(_ parent: CameraPicker) { self.parent = parent }
    func imagePickerController(_ picker: UIImagePickerController, didFinishPickingMediaWithInfo info: [UIImagePickerController.InfoKey: Any]) {
      if let image = info[.originalImage] as? UIImage, let data = image.jpegData(compressionQuality: 0.9) { parent.onPick(data) }
      parent.dismiss()
    }
    func imagePickerControllerDidCancel(_ picker: UIImagePickerController) { parent.dismiss() }
  }
}
#endif
