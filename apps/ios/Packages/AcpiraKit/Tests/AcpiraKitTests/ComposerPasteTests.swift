#if os(iOS)
import AcpiraFixtures
import AcpiraModels
import SwiftUI
import Testing
import UIKit
@testable import AcpiraUI

/// The system Paste action and a keyboard's clipboard shortcut reach the native editor by different routes.
@MainActor @Suite(.serialized) struct ComposerPasteTests {
  @Test(arguments: [false, true])
  func paste(expanded: Bool) async throws {
    let session = try #require(Fixtures.session("empty"))
    let draft = ComposerDraft()
    draft.text = "abcd"
    @Bindable var bindings = draft
    let host = UIHostingController(rootView: Group {
      if expanded {
        ExpandedComposer(text: $bindings.text, staged: $bindings.staged, filled: true, onSend: {}, onCollapse: {})
      } else {
        Composer(session: session, text: $bindings.text, staged: $bindings.staged)
      }
    })
    let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 390, height: 844))
    window.rootViewController = host
    window.makeKeyAndVisible()
    defer { window.isHidden = true; window.rootViewController = nil }
    host.view.layoutIfNeeded()
    await Task.yield()
    let editor = try #require(textView(host.view))
    editor.becomeFirstResponder()
    await Task.yield()
    let selected = NSRange(location: 1, length: 2)
    editor.selectedRange = selected
    let pasted = String(repeating: "  内容\r\n", count: 30)
    editor.paste(itemProviders: [NSItemProvider(object: pasted as NSString)])
    for _ in 0..<100 where draft.staged.isEmpty && editor.text == "abcd" {
      try await Task.sleep(for: .milliseconds(10))
    }
    #expect(draft.staged.count == 1)
    #expect(editor.text == "abcd")
    #expect(editor.selectedRange == selected)
    let second = String(repeating: "😀", count: 1000)
    editor.insertText(second)
    await Task.yield()
    host.view.layoutIfNeeded()
    #expect(draft.staged.count == 2)
    #expect(editor.text == "abcd")
    #expect(editor.selectedRange == selected)
    editor.insertText("!")
    #expect(draft.text == "a!d")
    let third = String(repeating: "x", count: 2001)
    editor.insertText(third)
    await Task.yield()
    host.view.layoutIfNeeded()
    #expect(editor.text == "a!d")
    #expect(draft.text == "a!d")
    let originals = draft.staged.compactMap { attachment -> String? in
      guard case .text(let blob, _, _) = attachment else { return nil }
      return PastedText.inline(blob)
    }
    #expect(originals == [pasted, second, third])

    let link = "vscode://hotic.acpira/session/s1?turn=1-3&t64=eA"
    editor.paste(itemProviders: [NSItemProvider(object: link as NSString)])
    for _ in 0..<100 where draft.staged.count == 3 { try await Task.sleep(for: .milliseconds(10)) }
    #expect(draft.staged.last == .file(uri: "acpira://session/s1?turn=1-3&t64=eA", name: "s1"))
    editor.insertText(link)
    await Task.yield()
    #expect(draft.staged.count == 4)
    #expect(draft.text == "a!d")
  }

  /// A draft alone cannot preserve an IME's in-progress text. The same native editor must keep focus through init.
  @Test func composingAcrossEmptyInit() async throws {
    let harness = EngineModelTests()
    let (model, wire) = try await harness.connected()
    defer { wire.close() }
    model.path = [.chat("s1")]
    let draft = model.draft(for: "s1")
    let host = UIHostingController(rootView: NavigationStack { ChatScreen(id: "s1") }.environment(model))
    let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 390, height: 844))
    window.rootViewController = host
    window.makeKeyAndVisible()
    defer { window.isHidden = true; window.rootViewController = nil }
    host.view.layoutIfNeeded()
    await Task.yield()
    let editor = try #require(textView(host.view))
    try #require(editor.becomeFirstResponder())
    await Task.yield()
    editor.insertText("第一段，")
    editor.setMarkedText("继续", selectedRange: NSRange(location: 2, length: 0))

    harness.push(wire, #"{"type":"init","state":{"host":"sidebar","agents":[],"accounts":[],"hidden":{},"sessions":[\#(EngineModelTests.summary)],"settings":{},"locale":"en","home":"/h","cwd":"/w"}}"#)
    try await harness.until { model.agents.isEmpty }
    host.view.layoutIfNeeded()
    try #require(model.returningSession == "s1")
    try #require(textView(host.view) === editor)
    #expect(editor.isFirstResponder)
    #expect(editor.markedTextRange != nil)

    harness.push(wire, #"{"type":"session","session":\#(EngineModelTests.session)}"#)
    try await harness.until { model.shown("s1") }
    host.view.layoutIfNeeded()
    #expect(model.shown("s1"))
    #expect(editor.isFirstResponder)
    editor.insertText("继续输入。")
    #expect(draft.text == "第一段，继续输入。")
  }

  private func textView(_ view: UIView) -> UITextView? {
    if let editor = view as? UITextView, editor.isEditable { return editor }
    for child in view.subviews {
      if let editor = textView(child) { return editor }
    }
    return nil
  }
}
#endif
