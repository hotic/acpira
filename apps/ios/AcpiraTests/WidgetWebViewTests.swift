import SwiftUI
import Testing
import UIKit
import WebKit
@testable import AcpiraUI

// Real WKWebView integration tests run hosted inside Acpira.app so WebKit has a foreground UIWindowScene and an
// attached UIWindow; running a detached WKWebView inside hostless SwiftPM xctest starved WebContent under CI load
@Suite(.serialized) @MainActor struct WidgetWebViewTests {
  /// Forwards navigation callbacks to the real coordinator while surfacing load errors and transient WebContent exits
  @MainActor private final class NavigationProbe: NSObject, WKNavigationDelegate {
    let coordinator: WidgetWebView.Coordinator
    let html: String
    var failure: String?
    private var retried = false

    init(coordinator: WidgetWebView.Coordinator, html: String) {
      self.coordinator = coordinator
      self.html = html
    }

    func webView(_ webView: WKWebView, decidePolicyFor action: WKNavigationAction) async -> WKNavigationActionPolicy {
      await coordinator.webView(webView, decidePolicyFor: action)
    }

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
      coordinator.webView(webView, didFinish: navigation)
    }

    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: any Error) {
      failure = "provisional navigation failed: \(error.localizedDescription)"
    }

    func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: any Error) {
      failure = "navigation failed: \(error.localizedDescription)"
    }

    func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
      if !retried {
        retried = true
        coordinator.started = false
        webView.loadHTMLString(html, baseURL: nil)
      } else {
        failure = "WebContent process terminated twice"
      }
    }
  }

  @Test func webViewReportsHeightAndBlocksUnactivatedOrForgedPrompts() async throws {
    var reported: CGFloat = 0
    var prompts: [String] = []
    let binding = Binding(get: { reported }, set: { reported = $0 })
    let html = WidgetDoc.build("""
      <div style="height: 48px">pick</div>
      <script>
        try { window.acpira.sendPrompt('auto'); } catch (_) {}
        window.webkit.messageHandlers.acpiraWidget.postMessage({ token: 'forged', prompt: 'forged' });
      </script>
      """, dark: true)
    let representable = WidgetWebView(html: html, dark: true, height: binding, onPrompt: { prompts.append($0) })
    let coordinator = representable.makeCoordinator()
    let config = WKWebViewConfiguration()
    config.websiteDataStore = .nonPersistent()
    config.userContentController.addUserScript(
      WKUserScript(source: WidgetDoc.bootstrap(token: coordinator.token), injectionTime: .atDocumentStart, forMainFrameOnly: true))
    config.userContentController.add(coordinator, name: "acpiraWidget")

    let web = WKWebView(frame: CGRect(x: 0, y: 0, width: 320, height: 200), configuration: config)
    let probe = NavigationProbe(coordinator: coordinator, html: html)
    web.navigationDelegate = probe
    coordinator.onPrompt = { prompts.append($0) }

    // Attach to the hosted app's active window so WebKit keeps a foreground assertion and runs layout / ResizeObserver
    let hostWindow = UIApplication.shared.connectedScenes
      .compactMap { $0 as? UIWindowScene }
      .flatMap(\.windows)
      .first(where: \.isKeyWindow)
      ?? UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first?.windows.first
    let fallbackWindow: UIWindow? = hostWindow == nil ? UIWindow(frame: CGRect(x: 0, y: 0, width: 320, height: 200)) : nil
    if let fallbackWindow {
      fallbackWindow.makeKeyAndVisible()
    }
    let container = try #require(hostWindow ?? fallbackWindow)
    container.addSubview(web)
    defer {
      web.removeFromSuperview()
      fallbackWindow?.isHidden = true
      WidgetWebView.dismantleUIView(web, coordinator: coordinator)
    }

    web.loadHTMLString(html, baseURL: nil)
    let deadline = ContinuousClock.now + .seconds(30)
    while reported == 0, probe.failure == nil, ContinuousClock.now < deadline {
      try? await Task.sleep(for: .milliseconds(50))
    }

    #expect(probe.failure == nil, "\(probe.failure ?? "")")
    #expect(reported >= 48)
    #expect(prompts.isEmpty)
  }

  @Test func crushedWideGridAutoScalesToFitAndTogglesBackToActualSize() async throws {
    var reported: CGFloat = 0
    var fit = WidgetFitState()
    let binding = Binding(get: { reported }, set: { reported = $0 })
    let fitBinding = Binding(get: { fit }, set: { fit = $0 })
    // Reproduces an 11-column minmax(0, 1fr) grid with fixed 36 px cells inside overflow-x: auto
    let cells = (0..<11).map { "<div class='cell' style='width:36px;height:24px'>\($0)</div>" }.joined()
    let html = WidgetDoc.build("""
      <div style="overflow-x:auto">
        <div style="display:inline-grid;gap:2px;grid-template-columns:auto repeat(11, minmax(0, 1fr))">
          <div style="width:128px;height:24px">A00</div>\(cells)
        </div>
      </div>
      """, dark: true)
    let representable = WidgetWebView(html: html, dark: true, height: binding, fitState: fitBinding)
    let coordinator = representable.makeCoordinator()
    let config = WKWebViewConfiguration()
    config.websiteDataStore = .nonPersistent()
    config.userContentController.addUserScript(
      WKUserScript(source: WidgetDoc.bootstrap(token: coordinator.token), injectionTime: .atDocumentStart, forMainFrameOnly: true))
    config.userContentController.add(coordinator, name: "acpiraWidget")

    let web = WKWebView(frame: CGRect(x: 0, y: 0, width: 320, height: 200), configuration: config)
    let probe = NavigationProbe(coordinator: coordinator, html: html)
    web.navigationDelegate = probe

    let hostWindow = UIApplication.shared.connectedScenes
      .compactMap { $0 as? UIWindowScene }
      .flatMap(\.windows)
      .first(where: \.isKeyWindow)
      ?? UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first?.windows.first
    let fallbackWindow: UIWindow? = hostWindow == nil ? UIWindow(frame: CGRect(x: 0, y: 0, width: 320, height: 200)) : nil
    if let fallbackWindow { fallbackWindow.makeKeyAndVisible() }
    let container = try #require(hostWindow ?? fallbackWindow)
    container.addSubview(web)
    defer {
      web.removeFromSuperview()
      fallbackWindow?.isHidden = true
      WidgetWebView.dismantleUIView(web, coordinator: coordinator)
    }

    web.loadHTMLString(html, baseURL: nil)
    let deadline = ContinuousClock.now + .seconds(30)
    // Wait for both the fit state and the following height IPC message before asserting
    while !(fit.scaled && reported > 0), probe.failure == nil, ContinuousClock.now < deadline {
      try? await Task.sleep(for: .milliseconds(50))
    }

    #expect(probe.failure == nil, "\(probe.failure ?? "")")
    #expect(fit.wide)
    #expect(fit.scaled)
    #expect(fit.expandable)
    #expect(reported > 0)

    // After scaling, adjacent cells no longer overlap horizontally
    let overlap = try await web.evaluateJavaScript("""
      (function () {
        var cells = document.querySelectorAll('.cell');
        return cells[0].getBoundingClientRect().right - cells[1].getBoundingClientRect().left;
      })()
      """) as? Double
    #expect((overlap ?? 99) <= 1.0)

    // Toggling fit off returns to 1:1 while keeping wide true so the user can toggle back
    _ = try await web.evaluateJavaScript(WidgetDoc.fit(enabled: false))
    let toggleDeadline = ContinuousClock.now + .seconds(10)
    while fit.scaled, ContinuousClock.now < toggleDeadline {
      try? await Task.sleep(for: .milliseconds(50))
    }
    #expect(fit.wide)
    #expect(!fit.scaled)
  }
}
