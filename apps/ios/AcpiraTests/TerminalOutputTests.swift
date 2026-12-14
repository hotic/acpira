import SwiftUI
import Testing
import UIKit
@testable import AcpiraUI

@MainActor struct TerminalOutputTests {
  /// A long unwrapped line used to blank even the short line above it in the live horizontal scroller.
  @Test func shortLineAboveWideOutputStaysVisible() async throws {
    let scene = try #require(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
    let output = "123456 report.json\n" + String(repeating: "x", count: 2500)
    let pane = OutputPane(top: 0) { Text(verbatim: output).foregroundStyle(.white) }
      .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
      .background(Color.black)
    let host = UIHostingController(rootView: pane)
    host.safeAreaRegions = []
    let window = UIWindow(windowScene: scene)
    window.rootViewController = host
    window.isHidden = false
    defer { window.isHidden = true }
    host.view.layoutIfNeeded()
    try await Task.sleep(for: .milliseconds(300))
    host.view.layoutIfNeeded()

    // Capture the live first line only. CALayer.render replays the drawing and can miss a blank on-screen layer.
    let rect = CGRect(x: 0, y: 0, width: 240, height: 20)
    let shot = UIGraphicsImageRenderer(bounds: rect).image { _ in
      host.view.drawHierarchy(in: host.view.bounds, afterScreenUpdates: true)
    }
    let image = try #require(shot.cgImage)
    let width = Int(rect.width), height = Int(rect.height)
    var pixels = [UInt8](repeating: 0, count: width * height)
    try pixels.withUnsafeMutableBytes { bytes in
      let context = try #require(CGContext(data: bytes.baseAddress, width: width, height: height, bitsPerComponent: 8,
                                           bytesPerRow: width, space: CGColorSpaceCreateDeviceGray(), bitmapInfo: 0))
      context.draw(image, in: rect)
    }
    let ink = pixels.count { $0 > 40 }
    #expect(ink > 50)
  }
}
