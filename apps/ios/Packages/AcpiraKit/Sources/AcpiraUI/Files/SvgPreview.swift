import AcpiraDesign
import SwiftUI
#if canImport(UIKit)
import WebKit

/// An SVG drawn from its source (FileViewer.tsx SvgPreview): as an image in a page without scripts, so its own never
/// run and it loads nothing, fitted to the page and zoomed by a pinch. The page's background shows around it
struct SvgPreview: UIViewRepresentable {
  /// Read once: a file page loads its text once
  let text: String

  func makeUIView(context: Context) -> WKWebView {
    let config = WKWebViewConfiguration()
    config.defaultWebpagePreferences.allowsContentJavaScript = false
    let web = WKWebView(frame: .zero, configuration: config)
    web.isOpaque = false
    web.backgroundColor = .clear
    web.scrollView.backgroundColor = .clear
    let style = "html,body{margin:0;height:100%;background:transparent}"
      + "img{display:block;box-sizing:border-box;width:100%;height:100%;padding:\(Int(Metrics.pad))px;object-fit:contain}"
    web.loadHTMLString(
      "<!doctype html><meta name=\"viewport\" content=\"width=device-width,initial-scale=1,maximum-scale=10\"><style>\(style)</style>"
        + "<img src=\"data:image/svg+xml;base64,\(Data(text.utf8).base64EncodedString())\">",
      baseURL: nil)
    return web
  }

  func updateUIView(_ web: WKWebView, context: Context) {}
}
#else
struct SvgPreview: View {
  let text: String
  var body: some View { EmptyView() }
}
#endif
