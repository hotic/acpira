import AcpiraDesign
import AcpiraModels
import SwiftUI
import Testing
import UIKit
@testable import AcpiraUI

// Real UIWindowScene + drawHierarchy checks run hosted inside Acpira.app so SwiftUI/Metal render servers are active;
// hostless xctest renders drawHierarchy black and CALayer.render can mask TextRenderer texture-allocation failures.
@Suite(.serialized) @MainActor struct CodeSurfaceRenderTests {
  private func countGlyphPixels(in image: UIImage, rect: CGRect) -> Int {
    guard let cg = image.cgImage else { return 0 }
    let scale = image.scale
    let cropRect = CGRect(x: rect.minX * scale, y: rect.minY * scale,
                          width: rect.width * scale, height: rect.height * scale).integral
    guard let cropped = cg.cropping(to: cropRect) else { return 0 }
    var rgba = [UInt8](repeating: 0, count: cropped.width * cropped.height * 4)
    guard let ctx = CGContext(data: &rgba, width: cropped.width, height: cropped.height,
                              bitsPerComponent: 8, bytesPerRow: cropped.width * 4,
                              space: CGColorSpaceCreateDeviceRGB(),
                              bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue) else { return 0 }
    ctx.draw(cropped, in: CGRect(x: 0, y: 0, width: cropped.width, height: cropped.height))
    let br = Int(rgba[0]), bg = Int(rgba[1]), bb = Int(rgba[2])
    var lit = 0
    for i in stride(from: 0, to: rgba.count, by: 4) {
      let d = abs(Int(rgba[i]) - br) + abs(Int(rgba[i + 1]) - bg) + abs(Int(rgba[i + 2]) - bb)
      if d > 60 { lit += 1 }
    }
    return lit
  }

  /// A single unwrapped line wider than RBLayer's 8192 px texture limit (~2730 pt at 3x) must still draw visible
  /// glyphs inside `CodeSurface`; using `CSSLineRenderer` (`textStyle`) left the entire block blank (`lit == 0`).
  @Test func wideSingleLineCodeBlockDrawsGlyphs() async throws {
    let longLine = "这是一个用于验证超宽单行代码块渲染的示例段落，用来测试无换行文本超过单张纹理上限时仍可正常绘制。"
      + "路径示例：(/Users/dev/project/packages/renderer/tools/assets/"
      + String(repeating: "render_preview_stage_export_pipeline_segment/", count: 6)
      + "render_preview.py) 包含连续帧导出与本地预览说明。"

    let scene = try #require(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
    let window = UIWindow(windowScene: scene)
    window.frame = CGRect(x: 0, y: 0, width: 402, height: 400)
    window.overrideUserInterfaceStyle = .dark
    let host = UIHostingController(rootView: VStack(alignment: .leading) {
      CodeSurface(text: longLine, lang: nil)
        .environment(\.deferSelectionSurface, true)
        .padding(.horizontal, 16)
      Spacer()
    }
    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
    .background(Palette.bg0)
    .environment(\.colorScheme, .dark))

    window.rootViewController = host
    window.makeKeyAndVisible()
    defer { window.isHidden = true; window.rootViewController = nil }

    host.view.layoutIfNeeded()
    try await Task.sleep(for: .milliseconds(250))
    host.view.layoutIfNeeded()

    let format = UIGraphicsImageRendererFormat()
    format.scale = scene.screen.scale
    let snapshot = UIGraphicsImageRenderer(bounds: window.bounds, format: format).image { _ in
      window.drawHierarchy(in: window.bounds, afterScreenUpdates: true)
    }

    func findScroll(_ view: UIView) -> UIScrollView? {
      if let s = view as? UIScrollView { return s }
      for sub in view.subviews {
        if let found = findScroll(sub) { return found }
      }
      return nil
    }
    let scroll = try #require(findScroll(host.view))
    #expect(scroll.contentSize.width * scene.screen.scale > 8192)
    let interior = scroll.convert(scroll.bounds, to: window).insetBy(dx: 8, dy: 8)
    let lit = countGlyphPixels(in: snapshot, rect: interior)
    #expect(lit > 50, "Expected visible glyphs inside wide CodeSurface (contentSize=\(scroll.contentSize)), got \(lit)")
  }

  /// A diff row wider than RBLayer's 8192 px texture limit must still draw visible glyphs in both preview and sheet;
  /// `.textStyle(WebType.codeOutput)` on the unwrapped row HStack drops the entire line under `CSSLineRenderer`.
  @Test func wideSingleLineDiffRowDrawsGlyphs() async throws {
    let longCode = "+let path = \"/Users/dev/project/packages/renderer/tools/assets/"
      + String(repeating: "render_preview_stage_export_pipeline_segment/", count: 6)
      + "render_preview.py\" "
      + "// 离线视频预览示例"
    let lines = [DiffLine(kind: .add, text: longCode, newLine: 1)]

    let scene = try #require(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
    let window = UIWindow(windowScene: scene)
    window.frame = CGRect(x: 0, y: 0, width: 402, height: 400)
    window.overrideUserInterfaceStyle = .dark
    let host = UIHostingController(rootView: VStack(alignment: .leading) {
      DiffBlockView(lines: lines, title: "render.swift")
        .padding(.horizontal, 16)
      Spacer()
    }
    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
    .background(Palette.bg0)
    .environment(\.colorScheme, .dark))

    window.rootViewController = host
    window.makeKeyAndVisible()
    defer { window.isHidden = true; window.rootViewController = nil }

    host.view.layoutIfNeeded()
    try await Task.sleep(for: .milliseconds(250))
    host.view.layoutIfNeeded()

    let format = UIGraphicsImageRendererFormat()
    format.scale = scene.screen.scale
    let snapshot = UIGraphicsImageRenderer(bounds: window.bounds, format: format).image { _ in
      window.drawHierarchy(in: window.bounds, afterScreenUpdates: true)
    }

    func findScroll(_ view: UIView) -> UIScrollView? {
      if let s = view as? UIScrollView { return s }
      for sub in view.subviews {
        if let found = findScroll(sub) { return found }
      }
      return nil
    }
    let scroll = try #require(findScroll(host.view))
    #expect(scroll.contentSize.width * scene.screen.scale > 8192)
    // Skip the line-number and sign gutter (~50 pt) so the check covers only the wide code column itself
    let cardFrame = scroll.convert(scroll.bounds, to: window)
    let interior = CGRect(x: cardFrame.minX + 60, y: cardFrame.minY + 2,
                          width: max(0, cardFrame.width - 68), height: max(0, cardFrame.height - 4))
    let lit = countGlyphPixels(in: snapshot, rect: interior)
    #expect(lit > 50, "Expected visible glyphs inside wide DiffBlockView code column (contentSize=\(scroll.contentSize)), got \(lit)")
  }
}
