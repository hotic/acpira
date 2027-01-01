import AcpiraDesign
import AcpiraModels
import SwiftUI

/// Edits a project's custom name, primary folder and further folders (packages/ui chat/ProjectDialog.tsx).
/// The first folder is the primary one: sessions run there (ACP `cwd`) and agents receive the others as
/// `additionalDirectories`. Nothing reaches the engine until Save, which posts one `editProject` op.
struct EditProjectSheet: View {
  @Environment(AppModel.self) private var model
  @Environment(\.dismiss) private var dismiss
  let cwd: String
  var onSave: (_ primary: String, _ name: String?, _ extra: [String]) -> Void
  var onRemove: () -> Void
  @State private var name: String
  @State private var folders: [String]
  @State private var picking = false

  init(cwd: String, meta: ProjectMeta?, onSave: @escaping (_ primary: String, _ name: String?, _ extra: [String]) -> Void,
       onRemove: @escaping () -> Void) {
    self.cwd = cwd
    self.onSave = onSave
    self.onRemove = onRemove
    _name = State(initialValue: meta?.name ?? "")
    let extra = (meta?.extra ?? []).filter { !$0.isEmpty && $0 != cwd }
    _folders = State(initialValue: [cwd] + extra)
  }

  private var primary: String? { folders.first }

  /// Folders already on the project list that are not part of this project yet, for quick merging
  private var otherFolders: [String] {
    var seen = Set(folders)
    var out: [String] = []
    for project in model.listedProjects {
      for folder in model.projectFolders(project) where !folder.isEmpty && seen.insert(folder).inserted {
        out.append(folder)
      }
    }
    return out
  }

  var body: some View {
    NavigationStack {
      Form {
        Section {
          TextField(text: $name) {
            Text(verbatim: primary.map { folderName(RemoteFolder.parse($0)?.path ?? $0) } ?? t("session.project.name"))
          }
          .submitLabel(.done)
          .onSubmit(save)
        } header: {
          Text(web: t("session.project.name"), paragraph: false)
        }

        Section {
          ForEach(folders, id: \.self) { folder in
            folderRow(folder)
          }
          addFolderControl
        } header: {
          Text(web: t("session.project.folders"), paragraph: false)
        } footer: {
          Text(web: t("session.project.foldersDesc"))
        }

        Section {
          Button(role: .destructive) {
            onRemove()
            dismiss()
          } label: {
            Text(web: t("session.project.remove"), paragraph: false)
          }
        }
      }
      .formPage()
      .navigationTitle(t("session.project.editTitle"))
      .navigationBarTitleDisplayModeInline()
      .toolbar {
        ToolbarItem(placement: .cancellationAction) { CloseButton { dismiss() } }
        ToolbarItem(placement: .confirmationAction) {
          Button(t("mobile.save"), action: save)
            .barButtonBase(text: true)
            .disabled(primary == nil)
        }
      }
      .modifier(AddProjectPicker(isPresented: $picking, onAdd: append))
    }
  }

  @ViewBuilder
  private func folderRow(_ folder: String) -> some View {
    let remote = RemoteFolder.parse(folder)
    let path = remote?.path ?? folder
    let detail = remote.map { "\($0.alias) · \(path)" } ?? path
    let isPrimary = folder == primary
    let canRemove = folders.count > 1
    HStack(spacing: Metrics.gap) {
      Image(systemName: remote == nil ? "folder" : "globe")
        .foregroundStyle(Palette.fg3)
        .frame(width: Metrics.icon)
      VStack(alignment: .leading, spacing: Metrics.s0_5) {
        Text(verbatim: folderName(path))
          .textStyle(TypeScale.field)
          .foregroundStyle(Palette.fg1)
          .lineLimit(1)
          .truncationMode(.tail)
        Text(verbatim: detail)
          .textStyle(TypeScale.text3)
          .foregroundStyle(Palette.fg3)
          .lineLimit(1)
          .truncationMode(.middle)
      }
      .frame(maxWidth: .infinity, alignment: .leading)
      if isPrimary {
        Text(web: t("session.project.primary"), paragraph: false)
          .textStyle(TypeScale.text3)
          .foregroundStyle(Palette.fg3)
          .fixedSize()
      } else {
        Button { makePrimary(folder) } label: {
          Text(web: t("session.project.makePrimary"), paragraph: false)
            .textStyle(TypeScale.text3)
            .foregroundStyle(Palette.fg2)
        }
        .buttonStyle(.borderless)
        .fixedSize()
      }
      if canRemove {
        Button { remove(folder) } label: {
          Icon(.x, size: Metrics.icon)
            .foregroundStyle(Palette.fg3)
            .padding(Metrics.s1)
            .contentShape(Rectangle())
        }
        .buttonStyle(.borderless)
        .accessibilityLabel(Text(web: t("common.remove")))
      }
    }
    .swipeActions(edge: .leading, allowsFullSwipe: true) {
      if !isPrimary {
        Button { makePrimary(folder) } label: {
          Label(t("session.project.makePrimary"), systemImage: "star")
        }
      }
    }
    .swipeActions(edge: .trailing, allowsFullSwipe: true) {
      if canRemove {
        Button(role: .destructive) { remove(folder) } label: {
          Label(t("common.remove"), systemImage: "trash")
        }
        .tint(.red)
      }
    }
  }

  /// Offers existing listed folders to fold in alongside browsing or typing a new path on the computer
  @ViewBuilder
  private var addFolderControl: some View {
    let existing = otherFolders
    if existing.isEmpty {
      Button { picking = true } label: {
        Label(t("session.project.addFolder"), systemImage: "folder.badge.plus")
      }
    } else {
      Menu {
        Button { picking = true } label: {
          MenuLabel(t("mobile.projects.add"), symbol: "folder.badge.plus")
        }
        Section {
          ForEach(existing, id: \.self) { folder in
            let item = NativeProjectMenu.folderLabel(folder, showHost: true)
            Button { append(folder) } label: {
              Text(verbatim: item.title)
              Text(verbatim: item.subtitle)
              MenuSymbols.image(item.symbol)
            }
          }
        }
      } label: {
        Label(t("session.project.addFolder"), systemImage: "folder.badge.plus")
          .frame(maxWidth: .infinity, alignment: .leading)
          .contentShape(Rectangle())
      }
    }
  }

  private func append(_ folder: String) {
    let trimmed = folder.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !trimmed.isEmpty, !folders.contains(trimmed) else { return }
    withAnimation(Motion.ease) { folders.append(trimmed) }
  }

  private func makePrimary(_ folder: String) {
    withAnimation(Motion.ease) {
      folders = [folder] + folders.filter { $0 != folder }
    }
  }

  private func remove(_ folder: String) {
    guard folders.count > 1 else { return }
    withAnimation(Motion.ease) { folders.removeAll { $0 == folder } }
  }

  private func save() {
    guard let primary else { return }
    let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
    onSave(primary, trimmed.isEmpty ? nil : trimmed, Array(folders.dropFirst()))
    dismiss()
  }
}
