#if canImport(PhotosUI)
import AcpiraDesign
import AVKit
import CoreTransferable
import ImageIO
import Photos
import PhotosUI
import SwiftUI
import UniformTypeIdentifiers

extension PhotosPickerItem {
  var isVideo: Bool { supportedContentTypes.contains { $0.conforms(to: .movie) } }
}

/// The grid stays mounted during review. Its selection and the quality choice belong to this presentation only.
struct PhotoAttachmentPicker: View {
  let onAdd: ([PhotosPickerItem], Bool) -> Void
  @Environment(\.dismiss) private var dismiss
  @State private var picked: [PhotosPickerItem] = []
  @State private var originals = false
  @State private var preview: [PhotosPickerItem] = []
  @State private var homeInset: CGFloat = 0

  var body: some View {
    ZStack {
      grid
        .opacity(preview.isEmpty ? 1 : 0)
        .allowsHitTesting(preview.isEmpty)
        .accessibilityHidden(!preview.isEmpty)
      if !preview.isEmpty {
        PhotoReview(items: preview, picked: $picked) { preview = [] }
      }
    }
    // The photos run on under the glass; only the review, which keeps the safe area, makes room for it.
    .safeAreaInset(edge: .bottom, spacing: 0) {
      if !picked.isEmpty || !preview.isEmpty { controls }
    }
    .modifier(HomeInset(inset: $homeInset))
    .background(Palette.bg0.ignoresSafeArea())
  }

  private var grid: some View {
    PhotosPicker(t("mobile.attach.photos"), selection: $picked, maxSelectionCount: 4,
                 selectionBehavior: .continuousAndOrdered, matching: .any(of: [.images, .videos]),
                 preferredItemEncoding: .current, photoLibrary: .shared())
      .photosPickerStyle(.inline)
      .photosPickerDisabledCapabilities([.selectionActions, .stagingArea])
      // Keep system search and metadata options until the selection actions take their place.
      .photosPickerAccessoryVisibility(picked.isEmpty ? .automatic : .hidden, edges: .bottom)
      .tint(.blue)
      #if canImport(UIKit)
      .background(PickerInset(bottom: picked.isEmpty ? 0 : Metrics.barCtl))
      #endif
      .ignoresSafeArea()
      // Albums use the leading corner for their own Back button.
      .overlay(alignment: .topTrailing) {
        Button { dismiss() } label: {
          Image(systemName: "xmark").imageScale(.large)
            .frame(width: Metrics.barCtl, height: Metrics.barCtl).glassSurface(GlassStyle.bar.interactive(), in: Circle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel(t("common.close"))
        .padding(Metrics.pad)
      }
  }

  /// The system's own bottom row (options, search) steps aside for these once something is picked, so they take its
  /// place and its material: separate glass pieces over the photos, no bar behind them.
  private var controls: some View {
    HStack(spacing: Metrics.s2) {
      Button { preview = picked } label: {
        ViewThatFits(in: .horizontal) {
          Text(t("mobile.attach.preview")).modifier(PhotoBarGlass(pad: Metrics.pad))
          Text(t("mobile.attach.preview")).font(.subheadline).modifier(PhotoBarGlass())
          Image(systemName: "eye").modifier(PhotoBarGlass())
        }
      }
      .accessibilityLabel(t("mobile.attach.preview"))
      .disabled(picked.isEmpty || !preview.isEmpty)
      .opacity(preview.isEmpty ? 1 : 0)
      .accessibilityHidden(!preview.isEmpty)
      .frame(maxWidth: .infinity, alignment: .leading)

      Toggle(isOn: $originals) {
        Label(t("mobile.attach.originals"), systemImage: originals ? "checkmark.circle.fill" : "circle")
          .labelStyle(.titleAndIcon).modifier(PhotoBarGlass())
      }
      .toggleStyle(.button)
      .accessibilityLabel(t("mobile.attach.originals"))
      .disabled(!picked.isEmpty && picked.allSatisfy(\.isVideo))
      // The longest label in most languages: the sides have shorter forms to fall back on.
      .layoutPriority(1)

      let addLabel = picked.isEmpty ? t("mobile.add") : "\(t("mobile.add")) (\(picked.count))"
      Button {
        onAdd(picked, originals)
        dismiss()
      } label: {
        ViewThatFits(in: .horizontal) {
          Text(addLabel).modifier(PhotoBarGlass(pad: Metrics.pad))
          Text(addLabel).font(.subheadline.weight(.semibold)).modifier(PhotoBarGlass())
          Label("\(picked.count)", systemImage: "plus").modifier(PhotoBarGlass())
        }
        .font(.body.weight(.semibold))
      }
      .accessibilityLabel(addLabel)
      .disabled(picked.isEmpty)
      .frame(maxWidth: .infinity, alignment: .trailing)
    }
    .buttonStyle(.plain)
    .lineLimit(1).minimumScaleFactor(0.75)
    // The system's row keeps its size at larger text too; beyond this the long translations lose their label.
    .dynamicTypeSize(...DynamicTypeSize.large)
    // On the system row's spot: sunk into the home band, as far from the sides as from the bottom.
    .padding(.horizontal, PhotoBarGlass.inset)
    .padding(.bottom, homeInset > Metrics.barSink ? -Metrics.barSink : Metrics.s2)
  }
}

/// One control over the photos: a glass capsule as tall as the system's own round buttons there.
private struct PhotoBarGlass: ViewModifier {
  /// The system row's distance from the screen's edges (iOS 27.1 simulator)
  static let inset: CGFloat = 28
  var pad = Metrics.s3

  func body(content: Content) -> some View {
    content.padding(.horizontal, pad).frame(minHeight: Metrics.barCtl)
      .glassSurface(GlassStyle.bar.interactive(), in: Capsule())
      .contentShape(Capsule())
  }
}

#if canImport(UIKit)
/// SwiftUI's safe area does not reach the system grid (another process draws it), so its last row would rest under the
/// controls: the inset goes to the picker's own controller.
private struct PickerInset: UIViewRepresentable {
  let bottom: CGFloat

  func makeUIView(context: Context) -> UIView { UIView() }

  func updateUIView(_ view: UIView, context: Context) {
    let bottom = bottom
    Task { @MainActor in
      var top = view.window?.rootViewController
      while let next = top?.presentedViewController { top = next }
      top.flatMap(Self.picker(in:))?.additionalSafeAreaInsets.bottom = bottom
    }
  }

  private static func picker(in controller: UIViewController) -> PHPickerViewController? {
    controller as? PHPickerViewController ?? controller.children.lazy.compactMap(picker(in:)).first
  }
}
#endif

/// Keep the pages stable when a photo is unchecked, so it can be reselected before returning to the grid.
private struct PhotoReview: View {
  let items: [PhotosPickerItem]
  @Binding var picked: [PhotosPickerItem]
  let back: () -> Void
  @State private var page = 0
  @State private var previews: [PhotosPickerItem: PhotoPreview] = [:]

  var body: some View {
    VStack(spacing: 0) {
      HStack {
        Button(action: back) {
          Image(systemName: "chevron.left").font(.title3)
            .frame(width: Metrics.barCtl, height: Metrics.barCtl).glassSurface(GlassStyle.bar.interactive(), in: Circle())
        }
        .accessibilityLabel(t("common.back"))
        Spacer()
        Text("\(page + 1) / \(items.count)").font(.subheadline.weight(.medium)).monospacedDigit()
        Spacer()
        let current = items[page]
        Toggle(isOn: Binding(get: { picked.contains(current) }, set: { include in
          picked = items.filter { $0 == current ? include : picked.contains($0) }
        })) {
          Image(systemName: picked.contains(current) ? "checkmark.circle.fill" : "circle")
            .font(.title).frame(width: Metrics.barCtl, height: Metrics.barCtl).contentShape(Rectangle())
        }
        .toggleStyle(.button)
        .accessibilityLabel(t("mobile.add"))
      }
      .padding(.horizontal, Metrics.pad).padding(.top, Metrics.s3)

      #if os(iOS)
      TabView(selection: $page) {
        ForEach(items.indices, id: \.self) { i in
          content(items[i]).tag(i)
        }
      }
      .tabViewStyle(.page(indexDisplayMode: .never))
      #else
      content(items[page]).frame(maxWidth: .infinity, maxHeight: .infinity)
      #endif

      HStack(spacing: Metrics.s2) {
        ForEach(items.indices, id: \.self) { i in
          let item = items[i]
          Button { page = i } label: {
            thumbnail(item)
              .frame(width: Metrics.thumb, height: Metrics.thumb)
              .clipShape(RoundedRectangle(cornerRadius: Metrics.s2))
              .contentShape(Rectangle())
              .opacity(picked.contains(item) ? 1 : 0.4)
              .overlay(RoundedRectangle(cornerRadius: Metrics.s2)
                .strokeBorder(i == page ? Palette.fg1 : .clear, lineWidth: Metrics.s0_5))
          }
          .accessibilityLabel(t("common.previewImage", ["name": i + 1]))
          .accessibilityAddTraits(i == page ? .isSelected : [])
          .task {
            let preview = try? await item.loadTransferable(type: PhotoPreview.self)
            if !Task.isCancelled { previews[item] = preview ?? PhotoPreview(image: nil) }
          }
        }
        Spacer()
      }
      .padding(.horizontal, Metrics.pad).padding(.bottom, Metrics.pad)
    }
    .buttonStyle(.plain)
  }

  @ViewBuilder private func content(_ item: PhotosPickerItem) -> some View {
    if item.isVideo && items[page] == item {
      MovieReview(item: item)
    } else if let image = previews[item]?.image {
      #if canImport(UIKit)
      InlineImagePage(image: DecodedImage(cgImage: image))
      #else
      Image(decorative: image, scale: 1).resizable().scaledToFit()
      #endif
    } else if previews[item] == nil {
      ProgressView()
    } else {
      Text(t("panel.error.media"))
    }
  }

  @ViewBuilder private func thumbnail(_ item: PhotosPickerItem) -> some View {
    if let image = previews[item]?.image {
      Image(decorative: image, scale: 1).resizable().scaledToFill()
    } else {
      Image(systemName: item.isVideo ? "video" : "photo")
    }
  }
}

/// Decode bounded, oriented previews from the temporary grants. Adding always reads the selected originals afresh.
private nonisolated struct PhotoPreview: Transferable {
  let image: CGImage?

  static var transferRepresentation: some TransferRepresentation {
    FileRepresentation(importedContentType: .image) { received in
      let image = CGImageSourceCreateWithURL(received.file as CFURL, nil).flatMap {
        CGImageSourceCreateThumbnailAtIndex($0, 0, MediaLoader.thumbnail(2048) as CFDictionary)
      }
      return PhotoPreview(image: image)
    }
    FileRepresentation(importedContentType: .movie) { received in
      PhotoPreview(image: await VideoJobs.firstFrame(received.file))
    }
  }
}

private struct MovieReview: View {
  let item: PhotosPickerItem
  @State private var movie: Playback?
  @State private var failed = false

  private final class Playback {
    let url: URL
    let player: AVPlayer

    init(_ copy: PickedMovie) {
      url = copy.url
      player = AVPlayer(url: url)
    }

    deinit { try? FileManager.default.removeItem(at: url.deletingLastPathComponent()) }
  }

  var body: some View {
    Group {
      if let movie { VideoPlayer(player: movie.player) }
      else if failed { Text(t("panel.error.media")) }
      else { ProgressView() }
    }
    .task {
      guard let copy = try? await item.loadTransferable(type: PickedMovie.self) else { failed = true; return }
      let playback = Playback(copy)
      if !Task.isCancelled { movie = playback }
    }
    .onDisappear { movie?.player.pause() }
  }
}
#endif
