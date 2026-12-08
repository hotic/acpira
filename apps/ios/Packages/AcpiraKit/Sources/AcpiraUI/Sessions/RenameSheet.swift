import AcpiraDesign
import AcpiraModels
import SwiftUI

/// Renames a session in a system sheet: one field under an inline title, Save in its bar. Where the engine writes
/// titles (`AppModel.suggestsTitles`) the field ends in the desktop's wand (SessionRows.tsx `RenameInput`): the model's
/// title fills the field and stays editable, a refusal says why under it. An alert cannot hold the wand: its buttons
/// all close it
struct RenameSheet: View {
  let id: String
  @Environment(AppModel.self) private var model
  @Environment(\.dismiss) private var dismiss
  @State private var title: String
  @State private var generating = false
  @State private var failure: String?
  @FocusState private var focused: Bool

  init(id: String, title: String) {
    self.id = id
    _title = State(initialValue: title)
  }

  private var blank: Bool { title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }

  var body: some View {
    NavigationStack {
      Form {
        Section {
          HStack(spacing: Metrics.gap) {
            TextField(text: $title) { Text(web: t("session.titleAria")) }
              .focused($focused)
              .submitLabel(.done)
              .onSubmit(save)
              // Dimmed while the model writes, as on the desktop, yet never disabled: a field that lets go of the
              // keyboard drops the sheet standing on it and lifts it again
              .opacity(generating ? Metrics.renameBusy : 1)
            if model.suggestsTitles { wand }
          }
        } footer: {
          if let failure { Text(verbatim: failure).foregroundStyle(Palette.danger) }
        }
      }
      .listSectionSpacingCompact()
      .listRowBackground(Palette.formRow)
      // The sheet's own glass shows through
      .scrollContentBackground(.hidden)
      .navigationTitle(t("common.rename"))
      .navigationBarTitleDisplayModeInline()
      .toolbar {
        ToolbarItem(placement: .cancellationAction) { CloseButton { dismiss() } }
        ToolbarItem(placement: .confirmationAction) {
          Button(t("mobile.save"), action: save).barButtonBase(text: true).disabled(blank || generating)
        }
      }
    }
    .presentationDetents([.height(Metrics.renameSheet)])
    .onAppear { focused = true }
    // A typed title answers the last refusal
    .onChange(of: title) { _, _ in failure = nil }
  }

  /// The wand keeps its slot while the model writes, as a spinner: nothing in the row moves
  private var wand: some View {
    Button(action: suggest) {
      ZStack {
        Icon(.wandSparkles).opacity(generating ? 0 : 1)
        if generating { ProgressView().controlSize(.small) }
      }
      .frame(width: Metrics.icon, height: Metrics.icon)
      .padding(Metrics.hit)
      .contentShape(Rectangle())
    }
    // A plain button, or the whole form row becomes its tap target
    .buttonStyle(.plain)
    .foregroundStyle(Palette.fg2)
    .padding(-Metrics.hit)
    .disabled(generating)
    .accessibilityLabel(Text(web: t(generating ? "session.suggestTitle.generating" : "session.suggestTitle")))
  }

  private func suggest() {
    generating = true
    failure = nil
    Task {
      let answer = await model.suggestTitle(id)
      generating = false
      switch answer {
      case .title(let suggested): title = suggested
      case .failed(let why): failure = why
      }
      focused = true
    }
  }

  private func save() {
    guard !blank, !generating else { return }
    model.rename(id, to: title)
    dismiss()
  }
}
