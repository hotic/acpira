#if os(iOS)
import AcpiraDesign
import AcpiraModels
import SwiftUI
import Testing
import UIKit
@testable import AcpiraUI

@MainActor struct ComposerLayoutTests {
  /// With a landscape keyboard the safe-area inset asks for the dock's ideal height. A strip stacked
  /// above the editor used to push the card behind the navigation bar and send below the keyboard.
  @Test func landscapeDraftFitsBetweenNavigationAndKeyboard() throws {
    let page = CGSize(width: 688, height: 80)
    let text = String(repeating: "横屏输入时仍能看到光标。\n", count: 10)
    let photos = Array(repeating: Attachment.image(blob: nil, mimeType: "image/png", name: nil), count: 4)
    let content = Composer(session: SessionView(id: "draft", agent: "codex", title: "", cwd: ""),
                           text: .constant(text), staged: .constant(photos))
      .environment(\.room, LayoutRoom(size: CGSize(width: 874, height: 380), visible: 160))
      .fixedSize(horizontal: false, vertical: true)
    let host = UIHostingController(rootView: content)
    host.safeAreaRegions = []
    let window = UIWindow(frame: CGRect(origin: .zero, size: page))
    window.rootViewController = host
    window.isHidden = false
    defer { window.isHidden = true; window.rootViewController = nil }
    host.view.layoutIfNeeded()

    #expect(host.sizeThatFits(in: page).height <= page.height)
    let field = try #require(textView(in: host.view))
    let frame = field.convert(field.bounds, to: host.view)
    #expect(frame.minY >= 0 && frame.maxY <= page.height)
    #expect(frame.height >= TypeScale.field.lineHeight && field.contentSize.height > frame.height)
    #expect(frame.minX >= Metrics.barCtl && frame.maxX <= page.width - Metrics.barCtl)
  }

  /// The new-session overlay gets a finite proposal between the navigation bar and the software keyboard.
  /// Measure the native editor, not just the SwiftUI card: its text and caret must scroll above the button row.
  @Test func longDraftWithMentionsKeepsToolbarClear() throws {
    let page = CGSize(width: 402, height: 390)
    let text = String(repeating: "这是会换行的长草稿。\n", count: 20) + "@"
    let personas = (1...6).map { MentionPersona(id: "p\($0)", name: "Agent \($0)", agent: "codex") }
    let content = Color.clear.overlay(alignment: .bottom) {
      Composer(session: SessionView(id: "draft", agent: "codex", title: "", cwd: ""),
               text: .constant(text), staged: .constant([]))
        .environment(\.mentionPersonas, personas)
        .environment(\.room, LayoutRoom(size: CGSize(width: page.width, height: 874), visible: page.height))
        .environment(\.motionEnabled, false)
    }
    let host = UIHostingController(rootView: content)
    host.safeAreaRegions = []
    let window = UIWindow(frame: CGRect(origin: .zero, size: page))
    window.rootViewController = host
    window.isHidden = false
    defer { window.isHidden = true; window.rootViewController = nil }
    host.view.layoutIfNeeded()

    let field = try #require(textView(in: host.view))
    let frame = field.convert(field.bounds, to: host.view)
    #expect(field.text == text)
    #expect(field.contentSize.height > frame.height)
    #expect(frame.height >= TypeScale.field.lineHeight)
    #expect(frame.minY >= Metrics.gooRow, "The suggestion list must have room for a selectable row.")
    #expect(frame.maxY <= page.height - Metrics.barCtl - Metrics.s1, "Editor overlaps the toolbar: \(frame)")
  }

  private func textView(in view: UIView) -> UITextView? {
    if let field = view as? UITextView { return field }
    for child in view.subviews { if let found = textView(in: child) { return found } }
    return nil
  }
}
#endif
