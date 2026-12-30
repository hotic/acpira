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

  var body: some View {
    GeometryReader { space in
      VStack(spacing: 0) {
        ZStack {
          grid
            .opacity(preview.isEmpty ? 1 : 0)
            .allowsHitTesting(preview.isEmpty)
            .accessibilityHidden(!preview.isEmpty)
          if !preview.isEmpty {
            PhotoReview(items: preview, picked: $picked) { preview = [] }
          }
        }
        controls
      }
      .frame(width: space.size.width, height: space.size.height)
      .clipped()
    }
    .background(Palette.bg0.ignoresSafeArea())
  }

  private var grid: some View {
    // Keep the inline picker's intrinsic height from pushing the controls below the safe area.
    Color.clear.overlay {
      PhotosPicker(t("mobile.attach.photos"), selection: $picked, maxSelectionCount: 4,
                   selectionBehavior: .continuousAndOrdered, matching: .any(of: [.images, .videos]),
                   preferredItemEncoding: .current, photoLibrary: .shared())
        .photosPickerStyle(.inline)
        .photosPickerDisabledCapabilities([.selectionActions, .stagingArea])
        // Keep system search and metadata options until the selection actions take their place.
        .photosPickerAccessoryVisibility(picked.isEmpty ? .automatic : .hidden, edges: .bottom)
        .tint(.blue)
    }
    .clipped()
    // Albums use the leading corner for their own Back button.
    .overlay(alignment: .topTrailing) {
      Button { dismiss() } label: {
        Image(systemName: "xmark").imageScale(.large)
          .frame(width: Metrics.barCtl, height: Metrics.barCtl).background(.thinMaterial, in: Circle())
      }
      .buttonStyle(.plain)
      .accessibilityLabel(t("common.close"))
      .padding(Metrics.pad)
    }
  }

  private var controls: some View {
    HStack(spacing: Metrics.s2) {
      Button { preview = picked } label: {
        Text(t("mobile.attach.preview"))
          .frame(minWidth: Metrics.barCtl, minHeight: Metrics.barCtl).contentShape(Rectangle())
      }
      .disabled(picked.isEmpty || !preview.isEmpty)
      .opacity(preview.isEmpty ? 1 : 0)
      .accessibilityHidden(!preview.isEmpty)
      .frame(maxWidth: .infinity, alignment: .leading)

      Toggle(isOn: $originals) {
        Label(t("mobile.attach.originals"), systemImage: originals ? "checkmark.circle.fill" : "circle")
          .labelStyle(.titleAndIcon)
          .frame(minHeight: Metrics.barCtl).contentShape(Rectangle())
      }
      .toggleStyle(.button)
      .accessibilityLabel(t("mobile.attach.originals"))
      .disabled(!picked.isEmpty && picked.allSatisfy(\.isVideo))

      let addLabel = picked.isEmpty ? t("mobile.add") : "\(t("mobile.add")) (\(picked.count))"
      Button {
        onAdd(picked, originals)
        dismiss()
      } label: {
        ViewThatFits(in: .horizontal) {
          Text(addLabel).padding(.horizontal, Metrics.pad)
          Text(addLabel).font(.subheadline.weight(.medium)).padding(.horizontal, Metrics.s2)
          Label("\(picked.count)", systemImage: "plus").padding(.horizontal, Metrics.s2)
        }
        .font(.body.weight(.medium)).padding(.vertical, Metrics.s2)
        .foregroundStyle(Palette.btn1Fg).background(Palette.btn1Bg, in: Capsule())
        .frame(minHeight: Metrics.barCtl).contentShape(Rectangle())
      }
      .accessibilityLabel(addLabel)
      .disabled(picked.isEmpty)
      .frame(maxWidth: .infinity, alignment: .trailing)
    }
    .buttonStyle(.plain)
    .lineLimit(1).minimumScaleFactor(0.75)
    .padding(.horizontal, Metrics.pad).padding(.vertical, Metrics.s1)
  }
}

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
            .frame(width: Metrics.barCtl, height: Metrics.barCtl).background(.thinMaterial, in: Circle())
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
      .padding(.horizontal, Metrics.pad).padding(.bottom, Metrics.s2)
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
