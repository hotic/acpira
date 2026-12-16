import Foundation
#if canImport(UIKit)
import CoreGraphics
import WebKit
#endif

// Rasterizes SVG markup into a plain `DecodedImage` through one shared, unparented WKWebView so Markdown document
// previews (and remote SVG badges) can draw SVGs inside the native `ImageSlot` / Lightbox pipeline without mounting
// a live web view per image. Drawing via `<img src="data:image/svg+xml;...">` keeps SVG scripts and external fetches
// inert by browser specification.

private enum SvgPatterns {
  nonisolated(unsafe) static let rootTag = /<(?:[a-zA-Z_][\w-]*:)?svg[\s>\/]/
}

/// Whether `text` contains an SVG root tag (matching desktop `files.tsx svgDataUrl`).
nonisolated func looksLikeSvg(_ text: String) -> Bool {
  text.firstMatch(of: SvgPatterns.rootTag) != nil
}

/// Decodes raw bytes as UTF-8 SVG text when they hold an SVG document (rejects NUL-bearing binary data).
nonisolated func svgText(from data: Data) -> String? {
  guard !data.isEmpty, data.count <= 2 * 1024 * 1024, !data.prefix(8192).contains(0),
        let text = String(data: data, encoding: .utf8), looksLikeSvg(text) else { return nil }
  return text
}

#if canImport(UIKit)
@MainActor
final class SvgRenderer: NSObject, WKNavigationDelegate {
  static let shared = SvgRenderer()

  private var web: WKWebView?
  private var loaded: CheckedContinuation<Void, Never>?
  private var loading: Task<Void, Never>?

  private static let page = """
  <!doctype html><html><head><meta charset="utf-8"></head><body><script>
  async function acpiraRasterizeSvg(svg, maxPixel) {
    const doc = new DOMParser().parseFromString(svg, 'image/svg+xml');
    const root = doc.documentElement;
    if (!root || root.localName.toLowerCase() !== 'svg' || doc.querySelector('parsererror')) {
      throw new Error('invalid svg');
    }
    const box = root.viewBox && root.viewBox.baseVal;
    const rawW = root.getAttribute('width') || '';
    const rawH = root.getAttribute('height') || '';
    let w = (/%/.test(rawW) ? 0 : parseFloat(rawW)) || (box && box.width) || 300;
    let h = (/%/.test(rawH) ? 0 : parseFloat(rawH)) || (box && box.height) || 150;
    if (!(w > 0) || !(h > 0)) { w = 300; h = 150; }
    root.setAttribute('width', w);
    root.setAttribute('height', h);
    const img = new Image();
    const serialized = new XMLSerializer().serializeToString(root);
    await new Promise((ok, fail) => {
      img.onload = ok;
      img.onerror = () => fail(new Error('svg image'));
      img.src = 'data:image/svg+xml;charset=utf-8,' + encodeURIComponent(serialized);
    });
    const scale = Math.min(3, maxPixel / Math.max(w, h));
    const cw = Math.max(1, Math.ceil(w * scale));
    const ch = Math.max(1, Math.ceil(h * scale));
    const canvas = document.createElement('canvas');
    canvas.width = cw;
    canvas.height = ch;
    const ctx = canvas.getContext('2d');
    ctx.drawImage(img, 0, 0, cw, ch);
    return canvas.toDataURL('image/png').slice(22);
  }
  </script></body></html>
  """

  func rasterize(_ svg: String, maxPixel: Int = MediaLoader.maxPixel) async throws -> DecodedImage {
    let web = try await ready()
    let result = try await web.callAsyncJavaScript(
      "return await acpiraRasterizeSvg(svg, maxPixel)",
      arguments: ["svg": svg, "maxPixel": maxPixel],
      in: nil, contentWorld: .page)
    guard let png = result as? String, let data = Data(base64Encoded: png),
          let image = MediaLoader.decodeNow(data) else { throw MediaLoader.Failure.undecodable }
    return image
  }

  private func ready() async throws -> WKWebView {
    if let web, loading == nil { return web }
    if loading == nil {
      let config = WKWebViewConfiguration()
      config.websiteDataStore = .nonPersistent()
      let web = WKWebView(frame: .zero, configuration: config)
      web.navigationDelegate = self
      self.web = web
      loading = Task { @MainActor in
        await withCheckedContinuation { self.loaded = $0; web.loadHTMLString(Self.page, baseURL: nil) }
      }
    }
    await loading?.value
    loading = nil
    guard let web else { throw CancellationError() }
    return web
  }

  nonisolated func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
    MainActor.assumeIsolated { finishLoad() }
  }

  nonisolated func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) {
    MainActor.assumeIsolated { finishLoad() }
  }

  private func finishLoad() {
    loaded?.resume()
    loaded = nil
  }
}
#endif
