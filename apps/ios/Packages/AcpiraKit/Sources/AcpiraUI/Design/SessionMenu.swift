import AcpiraModels
import SwiftUI
#if os(iOS)
import UIKit
#endif

/// The shared session actions and folder choices. A submenu keeps its contents until the presenter asks for them.
enum SessionMenuEntry {
  case action(String, String, subtitle: String? = nil, destructive: Bool = false, disabled: Bool = false, perform: () -> Void)
  case choice(String, String, selected: Bool, perform: () -> Void)
  case agent(AgentInfo, selected: Bool, perform: () -> Void)
  case folders([String], picker: NativeProjectMenu, showHost: Bool = false)
  case section([Self])
  case menu(String, String, disabled: Bool = false, children: () -> [Self])
}

/// SwiftUI's row context menu, folder picker and legacy toolbar.
struct SessionMenuItems: View {
  let entries: [SessionMenuEntry]
  @Environment(\.displayScale) private var displayScale

  var body: some View {
    ForEach(entries.indices, id: \.self) { i in
      switch entries[i] {
      case let .action(title, symbol, subtitle, destructive, disabled, perform):
        Button(role: destructive ? .destructive : nil, action: perform) { label(title, symbol, subtitle) }
          .disabled(disabled)
      case let .choice(title, symbol, selected, perform):
        Toggle(isOn: Binding(get: { selected }, set: { if $0 { perform() } })) { MenuLabel(title, symbol: symbol) }
      case let .agent(target, selected, perform):
        // The check identifies the source. Tapping it also forks, onto the same agent.
        Toggle(isOn: Binding(get: { selected }, set: { _ in perform() })) {
          Label {
            Text(verbatim: target.name)
            if target.available == false { Text(verbatim: t("agent.notInstalled")) }
          } icon: {
            MenuSymbols.agentMark(target, scale: displayScale)
          }
        }
        .disabled(target.available == false)
      case let .folders(paths, picker, showHost):
        picker.projects(paths, showHost: showHost)
      case let .section(items):
        Section { SessionMenuItems(entries: items) }
      case let .menu(title, symbol, disabled, children):
        Menu { SessionMenuItems(entries: children()) } label: { MenuLabel(title, symbol: symbol) }
          .disabled(disabled)
      }
    }
  }

  private func label(_ title: String, _ symbol: String, _ subtitle: String?) -> some View {
    Label {
      Text(verbatim: title)
      if let subtitle { Text(verbatim: subtitle) }
    } icon: { MenuSymbols.image(symbol) }
  }
}

#if os(iOS)
/// SwiftUI resolves a toolbar Menu's entire project tree while UIKit is morphing the navigation bar.
/// Keep the ellipsis in the native glass group and supply its actions only when the menu opens.
struct DeferredSessionMenu: UIViewRepresentable {
  let menu: NativeSessionMenu

  final class Coordinator {
    var menu: NativeSessionMenu
    init(_ menu: NativeSessionMenu) { self.menu = menu }
  }

  func makeCoordinator() -> Coordinator { Coordinator(menu) }

  func makeUIView(context: Context) -> UIButton {
    let button = UIButton(type: .system)
    button.setImage(UIImage(systemName: "ellipsis"), for: .normal)
    button.showsMenuAsPrimaryAction = true
    button.menu = UIMenu(children: [UIDeferredMenuElement.uncached { [weak coordinator = context.coordinator] done in
      done(coordinator?.menu.entries.map(\.element) ?? [])
    }])
    return button
  }

  func updateUIView(_ button: UIButton, context: Context) {
    context.coordinator.menu = menu
    button.accessibilityLabel = t("session.more")
  }
}

private extension SessionMenuEntry {
  @MainActor var element: UIMenuElement {
    switch self {
    case let .action(title, symbol, subtitle, destructive, disabled, perform):
      var attrs: UIMenuElement.Attributes = []
      if destructive { attrs.insert(.destructive) }
      if disabled { attrs.insert(.disabled) }
      return UIAction(title: title, subtitle: subtitle, image: UIImage(systemName: symbol),
                      attributes: attrs) { _ in perform() }
    case let .choice(title, symbol, selected, perform):
      return UIAction(title: title, image: UIImage(systemName: symbol),
                      state: selected ? .on : .off) { _ in if !selected { perform() } }
    case let .agent(target, selected, perform):
      let scale = UIApplication.shared.connectedScenes.compactMap { ($0 as? UIWindowScene)?.screen.scale }.first ?? 2
      return UIAction(title: target.name,
                      subtitle: target.available == false ? t("agent.notInstalled") : nil,
                      image: MenuSymbols.agentUIImage(target, scale: scale),
                      attributes: target.available == false ? .disabled : [],
                      state: selected ? .on : .off) { _ in perform() }
    case let .folders(paths, picker, showHost):
      let selected = NativeProjectMenu.projectOf(picker.cwd, meta: picker.projectMeta)
      return UIMenu(options: .displayInline, children: paths.map { folder in
        let item = NativeProjectMenu.folderLabel(folder, showHost: showHost, projectMeta: picker.projectMeta)
        return UIAction(title: item.title, subtitle: item.subtitle, image: UIImage(systemName: item.symbol),
                        state: selected == folder && !picker.chat ? .on : .off) { _ in picker.onSelect(folder) }
      })
    case let .section(items):
      return UIMenu(options: .displayInline, children: items.map(\.element))
    case let .menu(title, symbol, disabled, children):
      let image = UIImage(systemName: symbol)
      if disabled { return UIAction(title: title, image: image, attributes: .disabled) { _ in } }
      return UIMenu(title: title, image: image, children: [
        UIDeferredMenuElement.uncached { done in done(children().map(\.element)) },
      ])
    }
  }
}
#endif
