import AcpiraModels
import Foundation
import SwiftUI
#if canImport(UIKit)
import UIKit
#endif

/// shared/pastedText.ts: classify a single insertion, never the accumulated or restored draft.
nonisolated enum PastedText {
  static let characters = 2000
  static let lines = 20
  static let maxBytes = 1024 * 1024

  enum Result: Equatable {
    case inline
    case attachment(Attachment)
    case tooBig
  }

  static func collect(_ text: String, name: String) -> Result {
    // JavaScript counts UTF-16 units; CRLF is one line break, as are a lone CR and LF.
    let units = text.utf16
    if units.count < characters {
      var count = 1
      var previous: UInt16?
      for unit in units {
        if unit == 13 || (unit == 10 && previous != 13) { count += 1 }
        if count >= lines { break }
        previous = unit
      }
      if count < lines { return .inline }
    }
    guard text.utf8.count <= maxBytes else { return .tooBig }
    let bytes = Data(text.utf8)
    // Like a staged photo, a local text attachment carries base64 until the engine gives it a blob name.
    return .attachment(.text(blob: bytes.base64EncodedString(), name: name))
  }

  static func inline(_ blob: String?) -> String? {
    guard let blob, !blob.contains("."), let data = Data(base64Encoded: blob) else { return nil }
    return String(data: data, encoding: .utf8)
  }
}

/// The system Paste action is handled before insertion. A keyboard's clipboard shortcut can instead call
/// insertText directly, bypassing both pasteDelegate and shouldChangeTextIn. Catch that one edit at the
/// binding boundary, before it becomes the draft, runs suggestions or grows the field.
struct PasteField<Content: View>: View {
  @Binding var text: String
  @Binding var staged: [Attachment]
  @Environment(AppModel.self) private var model: AppModel?
  var notice: (String) -> Void
  @ViewBuilder var content: (Binding<String>) -> Content
  #if canImport(UIKit)
  @State private var keyboard = KeyboardPaste()
  #endif

  var body: some View {
    #if canImport(UIKit)
    content(Binding(get: { text }, set: { value in
      if !keyboard.consume(value, replacing: text, take: take) { text = value }
    }))
    .background(TextPasteProbe(keyboard: keyboard, take: take).allowsHitTesting(false).accessibilityHidden(true))
    #else
    content($text)
    #endif
  }

  private func take(_ value: String) -> Bool {
    if let files = SessionLinks.pasted(value, title: { SessionLinks.title($0, in: model?.summaries ?? []) }) {
      for case let .file(uri, name) in files {
        if !staged.contains(where: { if case .file(uri, _) = $0 { true } else { false } }) {
          staged.append(.file(uri: uri, name: name))
        }
      }
      return true
    }
    let name = t("attach.pastedText")
    switch PastedText.collect(value, name: name) {
    case .inline: return false
    case .attachment(let attachment): staged.append(attachment)
    case .tooBig: notice(t("attach.tooBigFile", ["name": name, "mb": PastedText.maxBytes >> 20]))
    }
    return true
  }
}

#if canImport(UIKit)
/// The system's paste delegate handles item providers. A keyboard can also insert its clipboard as one edit.
private struct TextPasteProbe: UIViewRepresentable {
  let keyboard: KeyboardPaste
  var take: (String) -> Bool

  func makeUIView(context: Context) -> Finder { Finder(keyboard: keyboard, take: take) }
  func updateUIView(_ view: Finder, context: Context) {
    view.take = take
    view.install()
  }
  static func dismantleUIView(_ view: Finder, coordinator: ()) { view.detach() }

  final class Finder: UIView, UITextPasteDelegate {
    var take: (String) -> Bool
    private weak var input: (UIView & UITextPasteConfigurationSupporting)?
    private weak var previous: (any UITextPasteDelegate)?
    private let keyboard: KeyboardPaste

    init(keyboard: KeyboardPaste, take: @escaping (String) -> Bool) {
      self.keyboard = keyboard
      self.take = take
      super.init(frame: .zero)
    }
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func didMoveToWindow() {
      super.didMoveToWindow()
      if window == nil { detach() } else { install() }
    }

    func install() {
      // The background and native field are siblings below SwiftUI's field host
      Task { @MainActor [weak self] in
        guard let self, window != nil else { return }
        guard let field = nearestTextInput(from: self) else { return }
        if input !== field {
          detach()
          input = field
          keyboard.attach(field as? UITextView)
        }
        if field.pasteDelegate !== self {
          previous = field.pasteDelegate
          field.pasteDelegate = self
        }
      }
    }

    func detach() {
      keyboard.attach(nil)
      if input?.pasteDelegate === self { input?.pasteDelegate = previous }
      input = nil
      previous = nil
    }

    func textPasteConfigurationSupporting(_ textPasteConfigurationSupporting: any UITextPasteConfigurationSupporting,
                                          transform item: any UITextPasteItem) {
      // UIKit loads the user's paste, not an unsolicited clipboard read. Discarding the item leaves even an
      // existing selection untouched; returning an empty string would instead delete the selected text.
      guard item.itemProvider.canLoadObject(ofClass: NSString.self) else {
        fallback(textPasteConfigurationSupporting, item: item)
        return
      }
      item.itemProvider.loadObject(ofClass: NSString.self) { [weak self] object, _ in
        let text = object as? String
        Task { @MainActor in
          guard let self else { item.setDefaultResult(); return }
          if let text, self.take(text) { item.setNoResult() }
          else { self.fallback(textPasteConfigurationSupporting, item: item) }
        }
      }
    }

    private func fallback(_ input: any UITextPasteConfigurationSupporting, item: any UITextPasteItem) {
      if let previous, previous.responds(to: #selector(UITextPasteDelegate.textPasteConfigurationSupporting(_:transform:))) {
        previous.textPasteConfigurationSupporting?(input, transform: item)
      } else {
        item.setDefaultResult()
      }
    }
  }
}

/// TextKit reports the exact replacement span in UTF-16, even when the paste repeats the surrounding text.
/// Only a field write consumes it: restoring a draft writes the text storage too, but never the binding.
private final class KeyboardPaste: NSObject {
  private weak var editor: UITextView?
  private var insertion: (range: NSRange, replaced: Int)?
  private var consumed = false

  func attach(_ view: UITextView?) {
    NotificationCenter.default.removeObserver(self)
    insertion = nil
    consumed = false
    editor = view
    if let view {
      NotificationCenter.default.addObserver(self, selector: #selector(edited),
                                             name: NSTextStorage.didProcessEditingNotification, object: view.textStorage)
    }
  }

  @objc private func edited() {
    guard let storage = editor?.textStorage, storage.editedMask.contains(.editedCharacters) else { return }
    consumed = false
    let range = storage.editedRange
    insertion = range.length >= PastedText.lines - 1 ? (range, range.length - storage.changeInLength) : nil
  }

  func consume(_ value: String, replacing old: String, take: (String) -> Bool) -> Bool {
    // SwiftUI can repeat the same write after a selection change. Ignore it until the next native edit.
    if consumed { return true }
    guard let (range, replaced) = insertion else { return false }
    insertion = nil
    guard let editor, editor.markedTextRange == nil, !editor.isWritingToolsActive,
          UITextInputContext.current()?.isDictationInputExpected != true,
          editor.undoManager?.isUndoing != true, editor.undoManager?.isRedoing != true else { return false }
    let after = value as NSString
    guard range.location != NSNotFound, NSMaxRange(range) <= after.length,
          old.utf16.count == after.length - range.length + replaced,
          take(after.substring(with: range)) else { return false }
    editor.text = old
    insertion = nil
    consumed = true
    // The vertical field keeps its own pending edit. Without the matching change callback it puts the
    // pasted text back into the native view on the update that adds the attachment strip.
    editor.delegate?.textViewDidChange?(editor)
    editor.selectedRange = NSRange(location: range.location, length: replaced)
    return true
  }
}

/// The native field a probe in the field's `.background` sits beside: the nearest text field or text view below an
/// ancestor of `probe`. Never the whole window: the expanded editor can coexist with the composer's field underneath it
@MainActor func nearestTextInput(from probe: UIView) -> (UIView & UITextPasteConfigurationSupporting)? {
  func find(in view: UIView) -> (UIView & UITextPasteConfigurationSupporting)? {
    if let field = view as? UITextField { return field }
    if let field = view as? UITextView { return field }
    for child in view.subviews where child !== probe {
      if let field = find(in: child) { return field }
    }
    return nil
  }
  var parent = probe.superview
  while let view = parent, !(view is UIWindow) {
    if let field = find(in: view) { return field }
    parent = view.superview
  }
  return nil
}
#endif
