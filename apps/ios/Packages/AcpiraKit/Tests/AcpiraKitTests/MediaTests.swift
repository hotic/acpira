import AcpiraFixtures
import AcpiraMarkdown
import AcpiraModels
import AcpiraSync
@testable import AcpiraUI
import CoreGraphics
import Foundation
import ImageIO
import SwiftUI
import Synchronization
import Testing
#if canImport(UIKit)
import UIKit
#endif

/// Counts what a fake store was asked for, across the loads the tests run concurrently
actor Calls {
  private(set) var list: [String] = []
  func add(_ call: String) { list.append(call) }
}

/// A 1×1 PNG (the fake agent's red dot)
let dotPNG = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg=="

// The media cache's bounds and sharing, the HTTP blob route, where an image's pixels come from, and the loader over a
// store the test plays
@MainActor
struct MediaCacheTests {
  func cache(budget: Int = 100, limit: Int = 10) -> MediaCache<String, Int> {
    MediaCache(budget: budget, limit: limit, cost: { $0 })
  }

  @Test func concurrentRequestsShareOneLoad() async throws {
    let cache = cache()
    let calls = Calls()
    let make: @Sendable () async throws -> Int = {
      await calls.add("load")
      try await Task.sleep(for: .milliseconds(20))
      return 7
    }
    async let a = cache.load("k", make)
    async let b = cache.load("k", make)
    #expect(try await [a, b] == [7, 7])
    #expect(await calls.list == ["load"])
    // Kept: a later request does not load again
    #expect(try await cache.load("k", make) == 7)
    #expect(await calls.list == ["load"])
  }

  @Test func aFailedLoadIsNotKept() async throws {
    let cache = cache()
    struct Boom: Error {}
    await #expect(throws: Boom.self) { try await cache.load("k") { throw Boom() } }
    #expect(cache.cached("k") == nil)
    #expect(try await cache.load("k") { 3 } == 3)
  }

  @Test func theLeastRecentlyUsedGoesFirst() {
    let cache = cache(limit: 2)
    cache.keep("a", 1)
    cache.keep("b", 1)
    _ = cache.cached("a")
    cache.keep("c", 1)
    #expect(cache.cached("b") == nil)
    #expect(cache.cached("a") == 1 && cache.cached("c") == 1)
    #expect(cache.count == 2)
  }

  @Test func theBudgetBoundsTheTotalCost() {
    let cache = cache(budget: 10)
    cache.keep("a", 4)
    cache.keep("b", 4)
    cache.keep("c", 4)
    #expect(cache.cached("a") == nil)
    #expect(cache.total == 8)
    // More than the whole budget: handed out, never kept
    cache.keep("huge", 11)
    #expect(cache.cached("huge") == nil)
    #expect(cache.total == 8)
  }

  @Test func blobURL() {
    #expect(HTTPBlobs.url(base: "http://127.0.0.1:7400/blobs", session: "s-1", name: "ab12.png")?.absoluteString
            == "http://127.0.0.1:7400/blobs/s-1/ab12.png")
    #expect(HTTPBlobs.url(base: "not a url", session: "s", name: "n.png") == nil)
  }
}

@MainActor
struct MediaSourceTests {
  @Test func storedNamesAndInlinePixels() {
    #expect(MediaSource.stored("ab12cd34.png", session: "s") == .blob(session: "s", name: "ab12cd34.png"))
    #expect(MediaSource.stored(dotPNG, session: "s") == .inline(dotPNG))
    // A blob name needs the session it belongs to; inline pixels do not
    #expect(MediaSource.stored("ab12cd34.png", session: nil) == nil)
    #expect(MediaSource.stored(dotPNG, session: nil) == .inline(dotPNG))
    #expect(MediaSource.stored(nil, session: "s") == nil)
  }

  @Test func agentImages() {
    #expect(MediaSource.agentImage(blob: nil, uri: "data:image/png;base64,\(dotPNG)", session: "s") == .inline(dotPNG))
    // A path alone (a session on an SSH host keeps the host's): the engine stages it on demand
    #expect(MediaSource.agentImage(blob: nil, uri: "/repo/red.png", session: "s") == .file(session: "s", path: "/repo/red.png"))
    #expect(MediaSource.agentImage(blob: nil, uri: "https://example.com/a.png", session: "s") == nil)
    #expect(MediaSource.agentImage(blob: nil, uri: "//example.com/a.png", session: "s") == nil)
    #expect(MediaSource.agentImage(blob: "a.png", uri: "/repo/red.png", session: "s") == .blob(session: "s", name: "a.png"))
    #expect(fileOfURI("/repo/red.png") == "/repo/red.png")
    #expect(fileOfURI("file:///repo/my%20shot.png") == "/repo/my shot.png")
    #expect(fileOfURI("https://example.com/a.png") == nil)
    #expect(fileOfURI("C:\\shots\\a.png") == "C:\\shots\\a.png")
  }

  /// ToolCall.tsx FileRef: the call's saved copy first, the path only where the link stages files, never a line
  @Test func fileRowsOpenTheirImages() throws {
    let refs = try JSONDecoder().decode([ImageRef].self, from: Data(#"""
    [{"blob":"a1.png","mimeType":"image/png","uri":"/w/shots/a.png"},{"blob":"b1.png","mimeType":"image/png"}]
    """#.utf8))
    #expect(fileRowImage("/w/a.png", image: refs[0], session: "s", canStage: false) == .blob(session: "s", name: "a1.png"))
    // A paired wire stages nothing, so a row without a saved copy stays plain there
    #expect(fileRowImage("/w/b.png", image: nil, session: "s", canStage: false) == nil)
    #expect(fileRowImage("/w/b.png", image: nil, session: "s", canStage: true) == .file(session: "s", path: "/w/b.png", shown: false))
    #expect(fileRowImage("/w/notes.md", image: nil, session: "s", canStage: true) == nil)
    #expect(fileRowImage("/w/a.png:12", image: refs[0], session: "s", canStage: true) == nil)
    // Rows pair with images by the uri's file, else by place when there is one per row or per image row
    #expect(rowImage("/w/x/a.png", at: 1, of: ["/w/b.png", "/w/x/a.png"], images: refs) == refs[0])
    #expect(rowImage("/w/b.png", at: 0, of: ["/w/b.png", "/w/c.png"], images: refs) == refs[0])
    #expect(rowImage("/w/c.png", at: 1, of: ["/w/b.png", "/w/c.png", "/w/d.png"], images: refs) == nil)
    let uriLess = try JSONDecoder().decode([ImageRef].self, from: Data(#"[{"blob":"x1.png","mimeType":"image/png"},{"blob":"x2.png","mimeType":"image/png"}]"#.utf8))
    let mixed = ["/w/marks.tsx:180", "/w/SidekickRelay.tsx", "/w/.acpira/tmp/a.png", "/w/.acpira/tmp/b.png"]
    #expect(rowImage(mixed[0], at: 0, of: mixed, images: uriLess) == nil)
    #expect(rowImage(mixed[2], at: 2, of: mixed, images: uriLess) == uriLess[0])
    #expect(rowImage(mixed[3], at: 3, of: mixed, images: uriLess) == uriLess[1])
  }

  @Test func documentImagesResolveRasterAndSvgWithinProject() {
    #expect(MediaSource.documentImage("docs/assets/logo.svg", documentPath: "README.zh-CN.md", session: "s")
            == .svgFile(session: "s", path: "docs/assets/logo.svg"))
    #expect(MediaSource.documentImage("../logo.svg?raw=1", documentPath: "docs/guide.md", session: "s")
            == .svgFile(session: "s", path: "logo.svg"))
    #expect(MediaSource.documentImage("/media/a%20%23.png?raw=1", documentPath: "docs/guide.md", session: "s")
            == .file(session: "s", path: "media/a #.png", shown: false))
    #expect(MediaSource.documentImage("https://example.com/mit.svg", documentPath: "README.md", session: "s")
            == .web(URL(string: "https://example.com/mit.svg")!))
    for bad in ["../../logo.svg", "../notes.txt", "file:///shot.svg", "//host/a.svg"] {
      #expect(MediaSource.documentImage(bad, documentPath: "docs/guide.md", session: "s") == nil)
    }
    let svg = #"<svg xmlns="http://www.w3.org/2000/svg"><rect/></svg>"#
    #expect(MediaSource.dataURI("data:image/svg+xml;charset=utf-8,\(svg.addingPercentEncoding(withAllowedCharacters: .urlQueryAllowed)!)")
            == .inlineSvg(svg))
  }

  @Test func svgFileAndRemoteSvgUseRasterizer() async throws {
    let dotData = try #require(Data(base64Encoded: dotPNG))
    let dot = try #require(MediaLoader.decodeNow(dotData))
    let logo = #"<svg xmlns="http://www.w3.org/2000/svg" width="96" height="96"><rect/></svg>"#
    let calls = Calls()
    let loader = MediaLoader(
      fetch: { _, _ in throw MediaLoader.Failure.noSource },
      web: { _ in Data(logo.utf8) },
      readText: { _, path in
        await calls.add("read:\(path)")
        return path == "docs/assets/logo.svg" ? logo : "not an svg"
      },
      svgRasterize: { svg in
        await calls.add("svg:\(svg.count)")
        return dot
      })
    let loaded = try await loader.image(.svgFile(session: "s", path: "docs/assets/logo.svg"))
    #expect(loaded == dot)
    // Cached by SVG content: second read hits the cache without re-rasterizing
    _ = try await loader.image(.svgFile(session: "s", path: "docs/assets/logo.svg"))
    #expect(await calls.list == ["read:docs/assets/logo.svg", "svg:\(logo.count)", "read:docs/assets/logo.svg"])
    // Non-SVG text is refused
    await #expect(throws: MediaLoader.Failure.self) {
      _ = try await loader.image(.svgFile(session: "s", path: "docs/fake.svg"))
    }
    // Remote SVG bytes fall back to SVG rasterizer
    let remote = try await loader.image(.web(URL(string: "https://example.com/badge.svg")!))
    #expect(remote == dot)
  }

  @Test func aWidgetsHTMLIsItsPageNotAnImage() throws {
    let json = #"{"id":"w","kind":"other","verb":"Widget","verbKey":"verb.showWidget","status":"completed","contents":["#
      + #"{"type":"image","blob":"a.html","mimeType":"text/html"},{"type":"image","blob":"b.png","mimeType":"image/png"}]}"#
    let block = try JSONDecoder().decode(ToolCallBlock.self, from: Data(json.utf8))
    #expect(toolImages(block).map(\.blob) == ["b.png"])
    #expect(toolWidget(block)?.blob == "a.html")
    // A result for the reader, as imageTools.ts isImageResultBlock: under its row, after a closed fold
    #expect(isImageResult(block))
  }

  @Test func aShownFileKeptAsItsPathIsStillTheRowsResult() throws {
    let json = #"{"id":"i","kind":"other","verb":"Show image","verbKey":"verb.showImage","status":"completed","contents":["#
      + #"{"type":"image","uri":"/srv/app/shot.png","mimeType":"image/png"},{"type":"image","uri":"/srv/app/page.html","mimeType":"text/html"},"#
      + #"{"type":"image","uri":"https://example.com/x.png","mimeType":"image/png"},{"type":"text","text":"Shown to the user"}]}"#
    let block = try JSONDecoder().decode(ToolCallBlock.self, from: Data(json.utf8))
    #expect(toolImages(block).map(\.uri) == ["/srv/app/shot.png"])
    #expect(toolWidget(block)?.uri == "/srv/app/page.html")
  }

  @Test func videoResultsNeverEnterTheImageDecoder() throws {
    let json = #"{"id":"v","kind":"other","verb":"Video","verbKey":"verb.showVideo","status":"completed","contents":[{"type":"image","blob":"clip.mp4","mimeType":"video/mp4"}]}"#
    let block = try JSONDecoder().decode(ToolCallBlock.self, from: Data(json.utf8))
    #expect(toolImages(block).isEmpty)
    #expect(toolVideos(block).map(\.blob) == ["clip.mp4"])
    #expect(isImageResult(block))
  }

  @Test func markdownImages() throws {
    let images = try JSONDecoder().decode([ImageRef].self, from: Data(#"""
    [{"uri":"docs/my%20arch.png","blob":"b1.png","mimeType":"image/png"},{"uri":"./gone.png","mimeType":"image/png"}]
    """#.utf8))
    #expect(MediaSource.markdown("https://example.com/a.png", images: nil, session: "s") == .web(URL(string: "https://example.com/a.png")!))
    #expect(MediaSource.markdown("data:image/png;base64,\(dotPNG)", images: nil, session: "s") == .inline(dotPNG))
    // Read by the engine with the text: matched on the source as written, percent-decoded on both sides
    #expect(MediaSource.markdown("docs/my arch.png", images: images, session: "s") == .blob(session: "s", name: "b1.png"))
    // Not read with the text (a session on an SSH host, or missing then): staged on demand
    #expect(MediaSource.markdown("./gone.png", images: images, session: "s") == .file(session: "s", path: "./gone.png"))
    // Never seen: staged on demand, the path decoded
    #expect(MediaSource.markdown("/tmp/new%20one.png", images: images, session: "s") == .file(session: "s", path: "/tmp/new one.png"))
    #expect(MediaSource.markdown("blob:abc", images: nil, session: "s") == nil)
  }

  @Test func paragraphsSplitAtTheirImages() {
    guard case .paragraph(let inlines) = Markdown.parse("Before:\n![a](x.png)\nafter **this**")[0] else {
      Issue.record("not a paragraph"); return
    }
    #expect(paragraphParts(inlines) == [.text([.text("Before:")]), .image(src: "x.png", alt: "a"),
                                        .text([.text("after "), .strong([.text("this")])])])
    #expect(holdsImage(inlines))
    guard case .paragraph(let badge) = Markdown.parse("[![CI](b.svg)](https://ci)")[0] else { return }
    #expect(!holdsImage(badge))
    guard case .paragraph(let two) = Markdown.parse("![a](1.png) ![b](2.png)")[0] else { return }
    #expect(paragraphParts(two) == [.image(src: "1.png", alt: "a"), .image(src: "2.png", alt: "b")])
  }

  @Test func theMediaFixtureHoldsEveryKind() throws {
    let view = try #require(Fixtures.session("media"))
    let sources = MediaLoader.sources(in: view)
    #expect(sources.contains { if case .inline = $0 { true } else { false } })
    #expect(sources.filter { if case .blob = $0 { true } else { false } }.count == 6)
    // Every stored blob ships with the fixtures
    for case .blob(_, let name) in sources { #expect(Fixtures.blob(name) != nil, "\(name)") }
  }

  /// The Lightbox swipes through the session's images from the tapped one, which keeps its own pixels and name; one
  /// the session does not show stands alone
  @Test func theLightboxGalleryOpensAtTheTappedImage() throws {
    let view = try #require(Fixtures.session("media"))
    let entries = MediaLoader.entries(in: view)
    #expect(entries.map(\.source) == MediaLoader.sources(in: view))
    let image = try #require(MediaLoader.decodeNow(Data(base64Encoded: dotPNG)!))
    let tapped = LightboxItem(image: image, name: "row.png", source: entries[2].source)
    let gallery = tapped.gallery(in: view)
    #expect(gallery.start == 2)
    #expect(gallery.pages.map(\.source) == entries.map(\.source))
    #expect(gallery.pages[2].name == "row.png" && gallery.pages[2].image == image)
    #expect(gallery.pages[1].image == nil && gallery.pages[1].name == entries[1].name)
    let stray = LightboxItem(image: image, source: .inline("elsewhere"))
    #expect(stray.gallery(in: view).pages.count == 1)
    #expect(tapped.gallery(in: nil).pages.count == 1)
  }
}

struct MarkdownImageTests {
  @Test func images() {
    #expect(Markdown.parse("![alt *text*](a.png \"title\")") == [.paragraph([.image(url: "a.png", alt: "alt text")])])
    #expect(Markdown.parse("![shot](<my shot.png>)") == [.paragraph([.image(url: "my shot.png", alt: "shot")])])
    #expect(Markdown.parse("[![CI](b.svg)](https://ci)") == [.paragraph([.link(url: "https://ci", [.image(url: "b.svg", alt: "CI")])])])
    // A bang with no link after it stays text
    #expect(Markdown.parse("Wow! [x](y)") == [.paragraph([.text("Wow! "), .link(url: "y", [.text("x")])])])
    #expect(Markdown.parse("![half](") == [.paragraph([.text("![half](")])])
    #expect(Markdown.plain([.image(url: "a.png", alt: "Chart")]) == "Chart")
  }
}

@MainActor
struct PhotoAttachmentTests {
  @Test func scrollingScreenshotKeepsReadableWidthAndOriginalBytes() async throws {
    let file = FileManager.default.temporaryDirectory.appendingPathComponent("\(UUID().uuidString).png")
    defer { try? FileManager.default.removeItem(at: file) }
    let context = try #require(CGContext(data: nil, width: 1080, height: 11880, bitsPerComponent: 8, bytesPerRow: 0,
                                        space: CGColorSpaceCreateDeviceGray(), bitmapInfo: CGImageAlphaInfo.none.rawValue))
    let png = try #require(CGImageDestinationCreateWithURL(file as CFURL, "public.png" as CFString, 1, nil))
    CGImageDestinationAddImage(png, try #require(context.makeImage()), nil)
    try #require(CGImageDestinationFinalize(png))
    let data = try Data(contentsOf: file)
    let jpeg = try #require(await AttachmentImage.compressed(data))
    let source = try #require(CGImageSourceCreateWithData(jpeg as CFData, nil))
    let image = try #require(CGImageSourceCreateImageAtIndex(source, 0, nil))
    #expect((726...728).contains(image.width))
    #expect(image.height == 8000)
    let original = try #require(PickedOriginal(file).attachment)
    #expect(AppModel.drafts([original]) == [.image(mimeType: "image/png", data: data.base64EncodedString(), name: file.lastPathComponent)])
  }

  @Test func oversizedOriginalKeepsFileBytesInsteadOfSendingAPreview() throws {
    let file = FileManager.default.temporaryDirectory.appendingPathComponent("\(UUID().uuidString).png")
    defer { try? FileManager.default.removeItem(at: file) }
    var data = try #require(Data(base64Encoded: dotPNG))
    data.append(Data(count: AttachmentImage.maxBytes))
    try data.write(to: file)
    let original = try #require(PickedOriginal(file).attachment)
    guard case .file(let uri, _) = original, let url = URL(string: uri), AttachmentFile.isCopy(url) else {
      Issue.record("Expected a local file attachment"); return
    }
    defer { try? FileManager.default.removeItem(at: url.deletingLastPathComponent()) }
    #expect(try Data(contentsOf: url) == data)
  }
}

@MainActor
struct MediaLoaderTests {
  @Test func transcriptCardPreservesPNGAlpha() async throws {
    // dotPNG is half-transparent red. Even a translucent second copy behind it would raise its alpha.
    let source = MediaSource.inline(dotPNG)
    let loader = MediaLoader(fetch: { _, _ in throw MediaLoader.Failure.noSource })
    _ = try await loader.image(source)
    let slot = ImageSlot(source: source)
      .environment(\.media, MediaScope(loader: loader))
      .frame(width: 320)
    let card = try #require(ImageRenderer(content: slot).cgImage)
    let center = try #require(card.cropping(to: CGRect(x: card.width / 2, y: card.height / 2, width: 1, height: 1)))
    let pixel = try #require(CGContext(data: nil, width: 1, height: 1, bitsPerComponent: 8, bytesPerRow: 4,
                                       space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue))
    pixel.draw(center, in: CGRect(x: 0, y: 0, width: 1, height: 1))
    let alpha = try #require(pixel.data).load(fromByteOffset: 3, as: UInt8.self)
    #expect((126...128).contains(alpha))
  }

  @Test func cardAndViewerShareStagingButLaterVisitsCheckForRewrites() async throws {
    let calls = Calls()
    let loader = MediaLoader(fetch: { _, name in
      await calls.add(name)
      return Data(base64Encoded: dotPNG)!
    }, stage: { _, _, _ in
      await calls.add("stage")
      try? await Task.sleep(for: .milliseconds(30))
      return await calls.list.contains("first.png") ? "next.png" : "first.png"
    })
    let source = MediaSource.file(session: "s", path: "preview.png")
    async let card = loader.image(source)
    async let viewer = loader.image(source)
    let (a, b) = try await (card, viewer)
    #expect(a == b && loader.peek(source) == a)
    _ = try await loader.image(source)
    #expect(await calls.list == ["stage", "first.png", "stage", "next.png"])
  }

  @Test func blobsFetchOnceAndFilesAreStagedFirst() async throws {
    let calls = Calls()
    let loader = MediaLoader(fetch: { session, name in
      await calls.add("fetch \(session)/\(name)")
      try await Task.sleep(for: .milliseconds(10))
      return Data(base64Encoded: dotPNG)!
    }, stage: { session, path, _ in
      await calls.add("stage \(session) \(path)")
      return path.hasSuffix("missing.png") ? nil : "staged.png"
    })
    let source = MediaSource.blob(session: "s", name: "a.png")
    async let first = loader.image(source)
    async let second = loader.image(source)
    let (a, b) = try await (first, second)
    #expect(a == b && a.width == 1 && a.height == 1)
    #expect(loader.peek(source) == a)
    _ = try await loader.image(.file(session: "s", path: "/w/shot.png"))
    await #expect(throws: (any Error).self) { try await loader.image(.file(session: "s", path: "/w/missing.png")) }
    #expect(await calls.list == ["fetch s/a.png", "stage s /w/shot.png", "fetch s/staged.png", "stage s /w/missing.png"])
  }

  @Test func inlinePixelsLoadBeforeTheyCanBePeeked() async throws {
    let loader = MediaLoader(fetch: { _, _ in throw MediaLoader.Failure.noSource })
    let source = MediaSource.inline(dotPNG)
    #expect(loader.peek(source) == nil)
    let image = try await loader.image(source)
    #expect(image.width == 1 && loader.peek(source) == image)
    await #expect(throws: MediaLoader.Failure.undecodable) { try await loader.image(.inline("not base64 at all")) }
  }

  /// The engine names a blob by its content (transcript_store.rs blob_name): the fixtures' PNGs were stored that way
  @Test func blobNamesFollowTheEngine() throws {
    for name in ["0483733ab40fd77d.png", "40fabf5efc593792.png"] {
      #expect(MediaLoader.blobName(try #require(Fixtures.blob(name)), mimeType: "image/png") == name)
    }
    let dot = try #require(Data(base64Encoded: dotPNG))
    #expect(MediaLoader.blobName(dot, mimeType: "image/jpeg") == "c414cd0e204de974.jpg")
    #expect(MediaLoader.blobName(dot, mimeType: "image/heic") == "c414cd0e204de974.bin")
  }

  /// An animated GIF plays: every frame decoded, on an even beat where a longer frame repeats, and a zero delay plays
  /// at the browsers' 100 ms
  @Test func animatedImagesKeepTheirFrames() throws {
    let gif = try Self.gif(delays: [0.1, 0.2, 0])
    let image = try #require(MediaLoader.decodeNow(gif))
    #expect(image.animated)
    #expect(abs(image.frameDuration - 0.1) < 0.001)
    // 0.1 once, 0.2 twice, the zero delay as 0.1 once
    #expect(image.frames.count == 4)
    #expect(image.frames[1] === image.frames[2])
    #expect(image.frames[0] !== image.frames[1])
    #expect(image.cgImage === image.frames[0])
    #expect(image.frame(at: Date(timeIntervalSinceReferenceDate: 0.15)) === image.frames[1])
    // A single frame stays a still picture
    let still = try #require(MediaLoader.decodeNow(try Self.gif(delays: [0.1])))
    #expect(!still.animated)
    #expect(still.stream == nil)
    // One too long to hold decoded streams from its bytes instead of freezing on its first frame
    let long = try Self.gif(delays: Array(repeating: 0.04, count: MediaLoader.animationMaxFrames + 1))
    let streamed = try #require(MediaLoader.decodeNow(long))
    #expect(!streamed.animated)
    #expect(streamed.stream == long)
  }

  /// A short loop and a recording too long to cache must start and play at the same resolution.
  @Test func animationPreviewDoesNotDependOnFrameCount() throws {
    for count in [2, MediaLoader.animationMaxFrames + 1] {
      let gif = try Self.gif(delays: Array(repeating: 0.05, count: count), width: 800)
      let image = try #require(MediaLoader.decodeNow(gif))
      let data = try #require(image.stream)
      let source = try #require(CGImageSourceCreateWithData(data as CFData, nil))
      let poster = try #require(image.preview)
      #expect(poster.width == MediaLoader.animationPreviewPixel)
      #expect(MediaLoader.streamFrame(source, at: 1, preview: true)?.width == poster.width)
      #expect(MediaLoader.streamFrame(source, at: 1)?.width == 800)
      #expect(image.width == 800)
      #expect(image.cost == data.count + image.cgImage.bytesPerRow * image.height + poster.bytesPerRow * poster.height)
    }
    let still = try #require(MediaLoader.decodeNow(try Self.gif(delays: [0.1], width: 800)))
    #expect(still.preview == nil)
    #expect(still.width == 800)
  }

  /// A GIF of solid frames, one colour each, with these delays
  static func gif(delays: [Double], width: Int = 4) throws -> Data {
    let data = NSMutableData()
    let out = try #require(CGImageDestinationCreateWithData(data, "com.compuserve.gif" as CFString, delays.count, nil))
    for (i, delay) in delays.enumerated() {
      let context = try #require(CGContext(data: nil, width: width, height: 4, bitsPerComponent: 8, bytesPerRow: width * 4,
                                           space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue))
      context.setFillColor(CGColor(red: Double(i % 2), green: Double(i / 2 % 2), blue: 0.5, alpha: 1))
      context.fill(CGRect(x: 0, y: 0, width: width, height: 4))
      let frame = try #require(context.makeImage())
      let props = [kCGImagePropertyGIFDictionary: [kCGImagePropertyGIFDelayTime: delay, kCGImagePropertyGIFUnclampedDelayTime: delay]]
      CGImageDestinationAddImage(out, frame, props as CFDictionary)
    }
    #expect(CGImageDestinationFinalize(out))
    return data as Data
  }

  @Test func theDemoReadsFixtureBlobs() async throws {
    let view = try #require(Fixtures.session("media"))
    await MediaLoader.demo.preload(view)
    // A file is staged by an engine, which the demo has not: its card names it (the fixture's missing ./old-shot.png)
    for source in MediaLoader.sources(in: view) {
      if case .file = source { continue }
      #expect(MediaLoader.demo.peek(source) != nil, "\(source)")
    }
  }
}

struct LightboxGeometryTests {
  @Test func fitting() {
    #expect(LightboxGeometry.fit(CGSize(width: 800, height: 400), in: CGSize(width: 400, height: 800)) == CGSize(width: 400, height: 200))
    #expect(LightboxGeometry.fit(CGSize(width: 10, height: 20), in: CGSize(width: 400, height: 800)) == CGSize(width: 400, height: 800))
    #expect(LightboxGeometry.centering(CGSize(width: 400, height: 200), in: CGSize(width: 400, height: 800)) == CGSize(width: 0, height: 300))
    #expect(LightboxGeometry.centering(CGSize(width: 900, height: 900), in: CGSize(width: 400, height: 800)) == .zero)
    // Framed cards rest inside the bar/safe-area stage and unlock the whole screen once zoomed
    let atStage = LightboxGeometry.centering(CGSize(width: 370, height: 700), in: CGSize(width: 402, height: 874),
                                             top: 126, left: 16, bottom: 48, right: 16)
    #expect(atStage == (top: 126, left: 16, bottom: 48, right: 16))
    let shorter = LightboxGeometry.centering(CGSize(width: 370, height: 400), in: CGSize(width: 402, height: 874),
                                             top: 126, left: 16, bottom: 48, right: 16)
    #expect(shorter == (top: 276, left: 16, bottom: 198, right: 16))
    let zoomed = LightboxGeometry.centering(CGSize(width: 1000, height: 1200), in: CGSize(width: 402, height: 874),
                                            top: 126, left: 16, bottom: 48, right: 16)
    #expect(zoomed == (top: 0, left: 0, bottom: 0, right: 0))
    // Never a rounding error past the screen, which would let the unzoomed picture scroll sideways
    let screen = CGSize(width: 402, height: 874)
    for width in stride(from: 1000.0, to: 4000.0, by: 7.0) {
      let fit = LightboxGeometry.fit(CGSize(width: width, height: width / 2), in: screen)
      #expect(fit.width <= screen.width && fit.height <= screen.height)
    }
  }

  @Test func zooming() {
    // At least 4×; further while a screen pixel still meets an image pixel
    #expect(LightboxGeometry.maxZoom(pixels: CGSize(width: 800, height: 400), fitted: CGSize(width: 400, height: 200), screenScale: 3) == 4)
    #expect(LightboxGeometry.maxZoom(pixels: CGSize(width: 6000, height: 3000), fitted: CGSize(width: 400, height: 200), screenScale: 3) == 5)
    #expect(LightboxGeometry.zoomRect(around: CGPoint(x: 100, y: 100), scale: 2, in: CGSize(width: 400, height: 800))
            == CGRect(x: 0, y: -100, width: 200, height: 400))
  }

  @Test func pulling() {
    #expect(LightboxGeometry.pull(-50, height: 800) == 0)
    #expect(LightboxGeometry.pull(200, height: 800) == 0.5)
    #expect(LightboxGeometry.pull(900, height: 800) == 1)
    #expect(LightboxGeometry.closes(dy: 130, velocity: 0, height: 800))
    #expect(!LightboxGeometry.closes(dy: 60, velocity: 100, height: 800))
    // A quick flick closes from a short pull, but not one going up
    #expect(LightboxGeometry.closes(dy: 30, velocity: 1200, height: 800))
    #expect(!LightboxGeometry.closes(dy: -30, velocity: 1200, height: 800))
  }

  @Test func departureKeepsTheReleaseDirection() {
    let move = CGPoint(x: 60, y: 200)
    #expect(LightboxGeometry.departure(from: move, velocity: .zero, height: 800) == CGPoint(x: 240, y: 800))
    #expect(LightboxGeometry.departure(from: move, velocity: CGPoint(x: -200, y: 1000), height: 800)
            == CGPoint(x: -60, y: 800))
    // An upward release after crossing the threshold still departs along the pull, not back into the screen.
    #expect(LightboxGeometry.departure(from: move, velocity: CGPoint(x: 0, y: -100), height: 800)
            == CGPoint(x: 240, y: 800))
    #expect(LightboxGeometry.departure(from: .zero, velocity: .zero, height: 800) == .zero)
  }
}

#if canImport(UIKit)
@MainActor
struct LightboxLayoutTests {
  @Test func pendingPageCanRetryInPlace() async throws {
    let calls = Calls()
    let loader = MediaLoader(fetch: { _, name in
      await calls.add(name)
      if await calls.list.count == 1 { throw MediaLoader.Failure.noSource }
      return Data(base64Encoded: dotPNG)!
    })
    let item = LightboxItem(image: nil, source: .blob(session: "s", name: "preview.png"))
    let pager = PagerView(loader: loader)
    var image: DecodedImage?
    pager.onPage = { _, result in image = result }
    pager.frame = CGRect(x: 0, y: 0, width: 400, height: 800)
    pager.show([item.tapped], at: 0)
    pager.layoutIfNeeded()
    func controls() -> [UIView] {
      pager.subviews.flatMap(\.subviews).flatMap(\.subviews)
    }
    #expect(controls().contains { $0 is UIActivityIndicatorView })
    try await EngineModelTests().until { controls().contains { $0 is UIButton } }
    let retry = try #require(controls().compactMap { $0 as? UIButton }.first)
    retry.sendActions(for: .primaryActionTriggered)
    try await EngineModelTests().until { image != nil }
    #expect(image?.width == 1)
    #expect(await calls.list == ["preview.png", "preview.png"])
  }

  @Test func layoutDuringAPullPreservesTheTransformAndCenter() throws {
    let image = try #require(UIImage(data: Data(base64Encoded: dotPNG)!))
    let view = ZoomView(image: image)
    view.frame = CGRect(x: 0, y: 0, width: 400, height: 800)
    view.layoutIfNeeded()
    let scroll = try #require(view.subviews.first as? UIScrollView)
    let transform = CGAffineTransform(translationX: 60, y: 200).scaledBy(x: 0.875, y: 0.875)
    scroll.transform = transform
    for _ in 0..<3 {
      view.setNeedsLayout()
      view.layoutIfNeeded()
      #expect(scroll.transform == transform)
      #expect(scroll.center == CGPoint(x: 200, y: 400))
      #expect(scroll.bounds.size == view.bounds.size)
    }
  }
}
#endif

/// The store's side: imageBlob requests answered by seq, the blob base InitState names
@MainActor
struct EngineMediaTests {
  @Test func lightboxCrossesAnImageFreeWindowAndKeepsTheTappedPicture() async throws {
    let engine = EngineModelTests()
    let (model, wire) = try await engine.connected()
    model.open("s2")
    engine.push(wire, #"{"type":"session","session":{"id":"s2","agent":"fake","rev":2,"earlier":{"turns":2,"blocks":0},"turns":[{"role":"user","text":"now","attachments":[{"kind":"image","blob":"now.png","mimeType":"image/png"}]}]}}"#)
    try await engine.until { model.views["s2"] != nil }
    let thread = LightboxThread(model: model, session: "s2")
    let image = try #require(MediaLoader.decodeNow(Data(base64Encoded: dotPNG)!))
    let source = MediaSource.blob(session: "s2", name: "now.png")
    let item = LightboxItem(image: image, source: source)
    #expect(item.gallery(in: thread.view).pages.count == 1)
    // A forward swipe must not pull history. A backward swipe joins the thread's outstanding request.
    #expect(await thread.neighbour(of: source, step: 1, item: item) == nil)
    #expect(model.loadEarlier("s2"))
    let back = Task { await thread.neighbour(of: source, step: -1, item: item) }
    engine.push(wire, #"{"type":"sessionEarlier","chunk":{"id":"s2","from":{"turns":2,"blocks":0},"turns":[{"role":"agent","blocks":[]}],"earlier":{"turns":1,"blocks":0}}}"#)
    try await engine.until { wire.types.filter { $0 == "webviewMessage:loadEarlier" }.count == 2 }
    engine.push(wire, #"{"type":"sessionEarlier","chunk":{"id":"s2","from":{"turns":1,"blocks":0},"turns":[{"role":"user","text":"then","attachments":[{"kind":"image","blob":"then.png","mimeType":"image/png"}]}]}}"#)
    let previous = try #require(await back.value)
    #expect(previous.index == 0 && previous.pages[0].source == .blob(session: "s2", name: "then.png"))
    #expect(previous.pages[1].image == image)
  }

  @Test func lightboxFindsNewImagesOnlyInTheOpenTranscript() async throws {
    let engine = EngineModelTests()
    let (model, _) = try await engine.connected()
    let thread = LightboxThread(model: model, session: "s1")
    let image = try #require(MediaLoader.decodeNow(Data(base64Encoded: dotPNG)!))
    let source = MediaSource.blob(session: "s1", name: "first.png")
    let item = LightboxItem(image: image, source: source)
    let first = Turn.user(UserTurn(text: "first", attachments: [.image(blob: "first.png", mimeType: "image/png", name: nil)]))
    model.views["s1"]?.turns = [first]
    #expect(item.gallery(in: thread.view).pages.count == 1)
    model.views["s1"]?.queued = [QueuedPrompt(id: "q", text: "next", attachments: [.image(blob: "next.png", mimeType: "image/png", name: nil)])]
    let next = try #require(await thread.neighbour(of: source, step: 1, item: item))
    #expect(next.pages[next.index].source == .blob(session: "s1", name: "next.png"))
    let other = Turn.user(UserTurn(text: "child", attachments: [.image(blob: "child.png", mimeType: "image/png", name: nil)]))
    model.subagentFeed.receive(session: "s1", id: "child", transcript: SubagentTranscript(rev: 1, running: false, turns: [first, other]))
    let child = LightboxThread(model: model, session: "s1", subagent: "child")
    #expect(item.gallery(in: child.view).pages.map(\.source) == [source, .blob(session: "s1", name: "child.png")])
  }

  @Test func imageBlobRequestsAreAnswered() async throws {
    let engine = EngineModelTests()
    let (model, wire) = try await engine.connected()
    let link = try #require(model.link)
    let staged = Task { await link.stage("s1", "/w/a.png") }
    try await engine.until { wire.types.last == "webviewMessage:imageBlob" }
    #expect(wire.sent.last?.contains("a.png") == true)
    engine.push(wire, #"{"type":"imageBlob","seq":1,"blob":"ab12.png"}"#)
    #expect(await staged.value == "ab12.png")
  }

  /// The engine's copy of a sent photo names the blob it stored instead of the pixels. The thumbnail draws it on its
  /// first pass from the photo the phone already holds: this wire has no blob route, so a fetch would leave the
  /// placeholder for good
  @Test func aSentPhotoKeepsItsPixelsOnceTheEngineEchoesIt() async throws {
    let engine = EngineModelTests()
    let (model, wire) = try await engine.connected()
    model.open("s1")
    model.send("s1", text: "look", attachments: [.image(blob: dotPNG, mimeType: "image/png", name: nil)])
    engine.push(wire, #"{"type":"sessionPatch","patch":{"id":"s1","base":1,"view":{"id":"s1","agent":"fake","rev":2,"running":true},"keep":1,"turns":[{"role":"user","id":"u2","text":"look","attachments":[{"kind":"image","blob":"c414cd0e204de974.png","mimeType":"image/png"}]},{"role":"agent","blocks":[]}]}}"#)
    try await engine.until { model.views["s1"]?.turns.count == 3 }
    guard case .user(let echo)? = model.views["s1"]?.turns[1], case .image(let blob, _, _)? = echo.attachments?.first else {
      Issue.record("no echoed photo")
      return
    }
    let source = try #require(MediaSource.stored(blob, session: "s1"))
    #expect(source == .blob(session: "s1", name: "c414cd0e204de974.png"))
    let shown = try #require(model.media.peek(source))
    #expect(shown == model.media.peek(.inline(dotPNG)))
  }

  /// A paired wire brings the session's blobs over its own link: the computer's HTTP route is loopback only
  @Test func aPairedWireFetchesBlobsOverItsLink() async throws {
    let wire = BlobWire()
    let link = EngineLink(transport: wire, language: "en", blobBase: "http://127.0.0.1:1/blobs")
    let image = try await link.media.image(.blob(session: "s1", name: "dot.png"))
    #expect(image.width == 1)
    #expect(wire.asked.withLock { $0 } == ["s1/dot.png"])
    // Files the session shows go as `imageBlob` with `shown`; file rows not in `shows_file` go as `stageFile`
    #expect(link.media.canStage)
    await link.client.start()
    wire.feed.yield(EngineClientTests.helloOk)
    let engine = EngineModelTests()
    let row = Task { await link.stage("s1", "/w/search-hit.png", shown: false) }
    try await engine.until { wire.sent.withLock { $0.last?.contains("stageFile") == true } }
    #expect(wire.sent.withLock { $0.last?.contains("stageFile") == true })
    link.stagedFile(1, .stagedFile(seq: 1, blob: "hit.png", size: 42))
    #expect(await row.value == "hit.png")
  }

  @Test func initNamesTheBlobBase() async throws {
    let engine = EngineModelTests()
    let (model, wire) = try await engine.connected()
    #expect(model.link?.blobBase == nil)
    engine.push(wire, #"{"type":"init","state":{"host":"sidebar","agents":[],"accounts":[],"hidden":{},"sessions":[],"settings":{},"locale":"en","home":"/h","cwd":"/w","blobBase":"http://127.0.0.1:7400/blobs"}}"#)
    try await engine.until { model.link?.blobBase != nil }
    #expect(model.link?.blobBase == "http://127.0.0.1:7400/blobs")
  }
}

/// A paired wire that answers blobs only: the 1×1 dot for any name
final class BlobWire: EngineTransport, PairedBlobs {
  let asked = Mutex<[String]>([])
  let sent = Mutex<[String]>([])
  private let stream: AsyncThrowingStream<String, Error>
  let feed: AsyncThrowingStream<String, Error>.Continuation
  init() { (stream, feed) = AsyncThrowingStream.makeStream() }
  func frames() -> AsyncThrowingStream<String, Error> { stream }
  func send(_ text: String) async throws { sent.withLock { $0.append(text) } }
  func close() {}
  func blob(session: String, name: String) async throws -> Data {
    asked.withLock { $0.append("\(session)/\(name)") }
    return Data(base64Encoded: dotPNG)!
  }
}

/// A sent video's tile finds the phone's copy under the name transcript_store.rs `blob_name` gives the engine's copy
struct VideoCacheTests {
  @Test func blobNameMatchesTheEngine() {
    // sha256("abc") = ba7816bf8f01cfea…; ext_of_name lowercases, and a name without an extension parks as .bin
    #expect(VideoCache.blobName(Data("abc".utf8), name: "Clip.MP4") == "ba7816bf8f01cfea.mp4")
    #expect(VideoCache.blobName(Data("abc".utf8), name: "clip") == "ba7816bf8f01cfea.bin")
    #expect(VideoCache.isBlobName("ba7816bf8f01cfea.mp4"))
    #expect(!VideoCache.isBlobName("ScreenRecording_11-01-2026 12-02-08_1.mp4"))
  }

  /// A download that stops keeps what came over; the next tap resumes after it, and the card's progress clears either way
  @MainActor @Test func aStoppedDownloadResumes() async throws {
    let name = String(UUID().uuidString.replacingOccurrences(of: "-", with: "").lowercased().prefix(16)) + ".mp4"
    let bytes = Data((0..<1000).map { UInt8($0 % 251) })
    let starts = Mutex<[Int]>([])
    let loader = MediaLoader(fetch: { _, _ in throw MediaLoader.Failure.noSource }, download: { _, _, to, progress in
      let held = (try? Data(contentsOf: to)) ?? Data()
      starts.withLock { $0.append(held.count) }
      if held.isEmpty {
        try bytes.prefix(400).write(to: to)
        progress(400, 1000)
        throw URLError(.timedOut)
      }
      let file = try FileHandle(forWritingTo: to)
      try file.seekToEnd()
      try file.write(contentsOf: bytes.dropFirst(held.count))
      try file.close()
      progress(1000, 1000)
      return 1000
    })
    let source = VideoSource.blob(session: "s", name: name)
    await #expect(throws: VideoCache.Failure.interrupted) { try await VideoCache.shared.file(source, loader: loader) }
    #expect(VideoCache.shared.transfers[source] == nil)
    let url = try await VideoCache.shared.file(source, loader: loader)
    defer { try? FileManager.default.removeItem(at: url) }
    #expect(try Data(contentsOf: url) == bytes)
    #expect(starts.withLock { $0 } == [0, 400])
    #expect(VideoCache.shared.transfers[source] == nil)
  }
}
