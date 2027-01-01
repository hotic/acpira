import AcpiraDesign
import AcpiraModels
import SwiftUI
#if canImport(UIKit)
import UIKit
#endif

// The system's own menus, bars and settings form. The "…", project and agent pickers are system `Menu`s; the model's
// choices and attach open liquid beans out of the composer (Composer.swift, Goo.swift).

// MARK: - Marks as menu images

/// Pre-resolved SF Symbol cache for menus: SwiftUI's `Label(_, systemImage:)` inside `Menu` and `.contextMenu` resolves
/// through `PlatformItemListNamedImageRepresentable` -> `CUICatalog.findAsset` on every row and navigation transition.
/// Handing menus a cached `UIImage(systemName:)` keeps identical template symbol rendering while skipping catalog lookups.
@MainActor enum MenuSymbols {
  #if canImport(UIKit)
  private static var cache: [String: UIImage] = [:]
  #endif

  // System menus drop a custom Label icon unless it's an Image. Cache the template across reply rows and themes.
  private static var agentMarks: [String: Image] = [:]
  #if canImport(UIKit)
  private static var agentUIImages: [String: UIImage] = [:]
  #endif

  static func agentMark(_ agent: AgentInfo, scale: CGFloat) -> Image {
    let key = "\(scale):\(agent.id):\(agent.name)"
    if let hit = agentMarks[key] { return hit }
    let renderer = ImageRenderer(content: VendorMark(brand: agent.id, name: agent.name, size: Metrics.iconCtl, fit: true))
    renderer.scale = scale
    guard let mark = renderer.cgImage else { return image("person.crop.circle") }
    let icon = Image(decorative: mark, scale: scale).renderingMode(.template)
    agentMarks[key] = icon
    return icon
  }

  #if canImport(UIKit)
  static func agentUIImage(_ agent: AgentInfo, scale: CGFloat) -> UIImage? {
    let key = "\(scale):\(agent.id):\(agent.name)"
    if let hit = agentUIImages[key] { return hit }
    let renderer = ImageRenderer(content: VendorMark(brand: agent.id, name: agent.name, size: Metrics.iconCtl, fit: true))
    renderer.scale = scale
    guard let img = renderer.uiImage?.withRenderingMode(.alwaysTemplate) else { return UIImage(systemName: "person.crop.circle") }
    agentUIImages[key] = img
    return img
  }
  #endif

  static func image(_ name: String) -> Image {
    if name == "branch.detach" { return customStrokeImage(name, elements: branchDetachElements) }
    #if canImport(UIKit)
    if let hit = cache[name] { return Image(uiImage: hit) }
    if let ui = UIImage(systemName: name) {
      cache[name] = ui
      return Image(uiImage: ui)
    }
    return Image(systemName: name)
    #else
    return Image(systemName: name)
    #endif
  }

  #if canImport(UIKit)
  static func uiImage(_ name: String, scale: CGFloat) -> UIImage? {
    if name == "branch.detach" { return customStrokeUIImage(name, elements: branchDetachElements, scale: scale) }
    if let hit = cache[name] { return hit }
    if let ui = UIImage(systemName: name) {
      cache[name] = ui
      return ui
    }
    return nil
  }
  #endif

  private static let branchDetachElements: [IconElement] = [
    .path("M6 3v12"),
    .circle(cx: 6, cy: 18, r: 3),
    .path("M10.5 12A7.5 7.5 0 0 1 17 6h3.5"),
    .path("M17.5 3 20.5 6l-3 3"),
  ]

  private static var customImages: [String: Image] = [:]

  private static func customStrokeView(_ elements: [IconElement]) -> some View {
    Canvas { ctx, size in
      let s = min(size.width, size.height) / 24
      var p = Path()
      for el in elements { p.addPath(el.path) }
      ctx.stroke(p.applying(CGAffineTransform(scaleX: s, y: s)),
                 with: .color(.primary),
                 style: StrokeStyle(lineWidth: 1.75 * s, lineCap: .round, lineJoin: .round))
    }
    .frame(width: Metrics.iconCtl, height: Metrics.iconCtl)
  }

  private static func customStrokeImage(_ key: String, elements: [IconElement]) -> Image {
    if let hit = customImages[key] { return hit }
    let renderer = ImageRenderer(content: customStrokeView(elements))
    renderer.scale = 3
    guard let cg = renderer.cgImage else { return Image(systemName: "arrow.triangle.branch") }
    let img = Image(decorative: cg, scale: 3).renderingMode(.template)
    customImages[key] = img
    return img
  }

  #if canImport(UIKit)
  private static func customStrokeUIImage(_ key: String, elements: [IconElement], scale: CGFloat) -> UIImage? {
    let cacheKey = "\(key):\(scale)"
    if let hit = cache[cacheKey] { return hit }
    let renderer = ImageRenderer(content: customStrokeView(elements))
    renderer.scale = scale
    guard let ui = renderer.uiImage?.withRenderingMode(.alwaysTemplate) else { return UIImage(systemName: "arrow.triangle.branch") }
    cache[cacheKey] = ui
    return ui
  }
  #endif
}

/// Menu label backed by `MenuSymbols` so `Menu` / `.contextMenu` items bypass repeated `CUICatalog` asset lookups
struct MenuLabel: View {
  let title: String
  let symbol: String

  init(_ title: String, symbol: String) {
    self.title = title
    self.symbol = symbol
  }

  var body: some View {
    #if canImport(UIKit)
    Label { Text(verbatim: title) } icon: { MenuSymbols.image(symbol) }
    #else
    Label(title, systemImage: symbol)
    #endif
  }
}

// MARK: - Session "…"

/// The session's "…" menu: the account and the session's changes, pin, unread and rename, copy / move / export in
/// submenus, the project's terminal, settings, archive and delete. A list row's long press shows it too, without the
/// chat's own entries (the desktop's row menu) and without delete, which the row's swipe offers
/// Whether the list shows the session's unread mark (a background session carries it beside its ring)
func isUnread(_ s: SessionSummary) -> Bool { s.state == .unread || s.unread == true }

struct NativeSessionMenu: View {
  var pinned: Bool
  /// The session carries the list's unread mark: the entry reads "mark as read"
  var unread = false
  var archived = false
  var actions = HeaderActions()

  var body: some View { SessionMenuItems(entries: entries) }

  /// Also used by the toolbar's deferred native menu, so a list row and an open chat offer the same actions.
  var entries: [SessionMenuEntry] {
    var entries: [SessionMenuEntry] = []
    var session: [SessionMenuEntry] = []
    if let account = actions.account { session.append(.action(t("common.account"), "person.crop.circle", perform: account)) }
    if let changes = actions.changes { session.append(.action(t("panel.changes"), "plusminus", perform: changes)) }
    if !session.isEmpty { entries.append(.section(session)) }

    var edit: [SessionMenuEntry] = []
    edit.append(.action(t(pinned ? "common.unpin" : "common.pin"), pinned ? "pin.slash" : "pin", perform: actions.pin))
    if let mark = actions.unread {
      edit.append(.action(t(unread ? "session.markRead" : "session.markUnread"), unread ? "envelope.open" : "envelope.badge") { mark(!unread) })
    }
    edit.append(.action(t("common.rename"), "pencil", perform: actions.rename))
    if let fork = actions.fork {
      let targets = actions.forkAgents
      if !targets.isEmpty {
        let pickKind = actions.supportsForkBranch && !actions.inBranch
        let directBranch = actions.supportsForkBranch && actions.inBranch
        if pickKind {
          let kindEntry: (Bool, String, String) -> SessionMenuEntry = { branch, title, symbol in
            if targets.count > 1 {
              return .menu(title, symbol) {
                targets.map { target in .agent(target) { fork(target.id, branch) } }
              }
            }
            let only = targets[0]
            return .action(title, symbol,
                           subtitle: only.available == false ? t("agent.notInstalled") : nil,
                           disabled: only.available == false) { fork(only.id, branch) }
          }
          edit.append(.menu(t("session.fork"), "arrow.triangle.branch") {
            [
              kindEntry(true, t("session.fork.branch"), "arrow.turn.down.right"),
              kindEntry(false, t("session.fork.sibling"), "arrow.triangle.branch"),
            ]
          })
        } else if targets.count > 1 {
          edit.append(.menu(t("session.fork"), "arrow.triangle.branch") {
            targets.map { target in .agent(target) { fork(target.id, directBranch) } }
          })
        } else {
          let only = targets[0]
          edit.append(.action(t("session.fork"), "arrow.triangle.branch",
                              subtitle: only.available == false ? t("agent.notInstalled") : nil,
                              disabled: only.available == false) { fork(only.id, directBranch) })
        }
      }
    }
    if let detach = actions.detachBranch {
      edit.append(.action(t("session.detachBranch"), "branch.detach", perform: detach))
    }
    edit.append(.menu(t("session.copy"), "doc.on.doc") {
      var copy: [SessionMenuEntry] = [
        .action(t("session.copy.link"), "link") { actions.copy(.link) },
        .action(t("session.copy.markdown"), "doc.text") { actions.copy(.markdown) },
      ]
      if !actions.cwd.isEmpty { copy.append(.action(t("session.copy.cwd"), "folder") { actions.copy(.cwd) }) }
      return copy
    })
    let currentProject = NativeProjectMenu.projectOf(actions.cwd, meta: actions.projectMeta)
    if let move = actions.move, actions.addFolder != nil || actions.projects.contains(where: { $0 != currentProject }) {
      edit.append(.menu(t("session.moveToProject"), "arrow.forward.folder") {
        NativeProjectMenu(cwd: currentProject, recent: actions.projects, sections: actions.sections, projectMeta: actions.projectMeta,
                          chat: actions.chat, onSelect: { if $0 != currentProject { move($0) } }, onAdd: actions.addFolder).entries
      })
    }
    // Keep local takeover below project moves so opening the menu does not trigger an accidental handover
    if let takeOverLocal = actions.takeOverLocal {
      edit.append(.action(actions.takeOverLocalLabel ?? t("session.takeOverLocal"), actions.takeOverLocalSymbol, perform: takeOverLocal))
    }
    edit.append(.menu(t("session.export"), "square.and.arrow.up") {
      var export: [SessionMenuEntry] = [.action(t("session.export.markdown"), "doc.text") { actions.export(.markdown) }]
      if actions.exportJSON { export.append(.action(t("session.export.json"), "curlybraces") { actions.export(.json) }) }
      export.append(.action(t("session.export.text"), "text.alignleft") { actions.export(.text) })
      return export
    })
    entries.append(.section(edit))

    var pages: [SessionMenuEntry] = []
    if let subagents = actions.subagents {
      pages.append(.action(t("subagents.graph"), "point.3.connected.trianglepath.dotted", subtitle: actions.subagentCounts, perform: subagents))
    }
    if let terminal = actions.terminal { pages.append(.action(t("panel.terminal"), "apple.terminal", perform: terminal)) }
    if let settings = actions.settings { pages.append(.action(t("session.settings"), "gearshape", perform: settings)) }
    if !pages.isEmpty { entries.append(.section(pages)) }

    var removal: [SessionMenuEntry] = []
    if let archive = actions.archive {
      removal.append(.action(t(archived ? "session.unarchive" : "session.archive"), archived ? "arrow.up.bin" : "archivebox") { archive(!archived) })
    }
    if let delete = actions.delete {
      removal.append(.action(t(actions.archive != nil ? "session.deleteForever" : "common.delete"), "trash", destructive: true, perform: delete))
    }
    if !removal.isEmpty { entries.append(.section(removal)) }
    return entries
  }
}

// MARK: - Project / agent

/// Native project menus: custom sections first, then remaining local folders or an SSH host's folders, then Add (the
/// caller raises its alert; none without `onAdd`). The new session's folder picker and the session menu's "Move to project".
struct NativeProjectMenu: View {
  let cwd: String
  let recent: [String]
  var sections: [SessionSection] = []
  var projectMeta: [String: ProjectMeta] = [:]
  /// `cwd` is a chat's (or the draft is one): no folder is ticked, and the chat option is where offered
  var chat = false
  var onSelect: (String) -> Void
  var onAdd: (() -> Void)?
  /// The new session's chat: a session in no project, ahead of the folders; nil where a session moves
  var onChat: (() -> Void)?

  /// Maps a folder to its owning project's primary folder when `meta` groups it there
  static func projectOf(_ folder: String, meta: [String: ProjectMeta]) -> String {
    guard !folder.isEmpty else { return folder }
    if meta[folder] != nil { return folder }
    for (key, m) in meta where m.extra?.contains(folder) == true { return key }
    return folder
  }

  /// The folders the menu offers: custom sections first, then the remaining folders on this computer and each SSH host
  static func grouped(cwd: String, recent: [String], chat: Bool, sections: [SessionSection] = [], projectMeta: [String: ProjectMeta] = [:])
    -> (sections: [(section: SessionSection, projects: [String])], local: [String], remote: [String], hosts: [String])
  {
    let own = projectOf(cwd, meta: projectMeta)
    var seen = Set<String>()
    let folders = ((chat ? [] : [own]) + recent.map { projectOf($0, meta: projectMeta) }).filter { !$0.isEmpty && seen.insert($0).inserted }
    let known = Set(folders)
    var filed = Set<String>()
    let runs: [(section: SessionSection, projects: [String])] = sections.compactMap { s in
      let items = s.projects.filter { known.contains($0) && filed.insert($0).inserted }
      return items.isEmpty ? nil : (s, items)
    }
    let rest = folders.filter { !filed.contains($0) }
    var local: [String] = []
    var remote: [String] = []
    var seenHosts = Set<String>()
    var hosts: [String] = []
    for folder in rest {
      if let parsed = RemoteFolder.parse(folder) {
        remote.append(folder)
        if seenHosts.insert(parsed.alias).inserted { hosts.append(parsed.alias) }
      } else {
        local.append(folder)
      }
    }
    return (runs, local, remote, hosts)
  }

  /// The folders the menu offers: this computer's, and each SSH host's in the order they first turn up
  static func places(cwd: String, recent: [String], chat: Bool) -> (local: [String], remote: [String], hosts: [String]) {
    let g = grouped(cwd: cwd, recent: recent, chat: chat)
    return (g.local, g.remote, g.hosts)
  }

  var body: some View { SessionMenuItems(entries: entries) }

  var entries: [SessionMenuEntry] {
    let (runs, local, remote, hosts) = Self.grouped(cwd: cwd, recent: recent, chat: chat, sections: sections, projectMeta: projectMeta)
    var entries: [SessionMenuEntry] = []
    if let onChat {
      entries.append(.section([.choice(t("session.group.chats"), "bubble.left.and.bubble.right", selected: chat, perform: onChat)]))
    }
    if !runs.isEmpty {
      entries.append(.section(runs.map { run in
        .menu(run.section.name.isEmpty ? t("session.section.untitled") : run.section.name, "square.stack") {
          [.folders(run.projects, picker: self, showHost: true)]
        }
      }))
    }
    var machines: [SessionMenuEntry] = []
    if runs.isEmpty || !local.isEmpty {
      machines.append(.menu(t("mobile.projects.local"), "desktopcomputer", disabled: local.isEmpty) { [.folders(local, picker: self)] })
    }
    if runs.isEmpty || !remote.isEmpty {
      machines.append(.menu(t("mobile.projects.remote"), "globe", disabled: remote.isEmpty) {
        hosts.map { host in
          .menu(host, "server.rack") { [.folders(remote.filter { RemoteFolder.parse($0)?.alias == host }, picker: self)] }
        }
      })
    }
    if !machines.isEmpty { entries.append(.section(machines)) }
    if let onAdd { entries.append(.action(t("mobile.projects.add"), "folder.badge.plus", perform: onAdd)) }
    return entries
  }

  func projects(_ paths: [String], showHost: Bool) -> some View {
    let selected = Self.projectOf(cwd, meta: projectMeta)
    return Picker(selection: Binding(get: { selected }, set: { onSelect($0) })) {
      ForEach(paths, id: \.self) { folder in
        let item = Self.folderLabel(folder, showHost: showHost, projectMeta: projectMeta)
        Button {} label: {
          Text(verbatim: item.title)
          Text(verbatim: item.subtitle)
          MenuSymbols.image(item.symbol)
        }
        .tag(folder)
      }
    } label: {
      EmptyView()
    }
    .pickerStyle(.inline)
  }

  static func folderLabel(_ folder: String, showHost: Bool, projectMeta: [String: ProjectMeta] = [:]) -> (title: String, subtitle: String, symbol: String) {
    let remote = RemoteFolder.parse(folder)
    let custom = projectMeta[folder]?.name
    let title = (custom?.isEmpty == false ? custom : nil) ?? folderName(remote?.path ?? folder)
    return (title, subtitle(folder, showHost: showHost), remote == nil ? "folder" : "globe")
  }

  /// The title names the project and its menu names the machine (unless inside a custom section, where `showHost` adds
  /// an SSH host's alias), leaving the parent path as the subtitle.
  static func subtitle(_ folder: String, showHost: Bool = false) -> String {
    let remote = RemoteFolder.parse(folder)
    let path = remote?.path ?? folder
    let parent = folderOf(path.hasSuffix("/") && path != "/" ? String(path.dropLast()) : path)
    let parts = parent.split(whereSeparator: { $0 == "/" || $0 == "\\" })
    let tail = parts.suffix(2).joined(separator: "/")
    let short = tail.isEmpty ? (path.hasPrefix("/") ? "/" : ".")
      : parts.count > 2 ? "…/\(tail)" : parent
    if showHost, let alias = remote?.alias { return "\(alias) · \(short)" }
    return short
  }
}

/// NativeProjectMenu as a popover, for regular width: it stands centred under its button, where a system menu opens
/// from one of the button's edges and reads crooked under the new session's centred mark. The menu's custom sections
/// and per-machine submenus become sections
struct ProjectPopover: View {
  let cwd: String
  let recent: [String]
  var sections: [SessionSection] = []
  var projectMeta: [String: ProjectMeta] = [:]
  var chat = false
  var onSelect: (String) -> Void
  var onAdd: (() -> Void)?
  var onChat: (() -> Void)?
  @State private var height = Metrics.popLg

  var body: some View {
    let (runs, local, remote, hosts) = NativeProjectMenu.grouped(cwd: cwd, recent: recent, chat: chat, sections: sections, projectMeta: projectMeta)
    let list = VStack(alignment: .leading, spacing: 0) {
      if let onChat {
        row(t("session.group.chats"), symbol: "bubble.left.and.bubble.right", on: chat, action: onChat)
      }
      ForEach(runs, id: \.section.id) { run in
        header(run.section.name.isEmpty ? t("session.section.untitled") : run.section.name)
        ForEach(run.projects, id: \.self) { folder($0, showHost: true) }
      }
      if !local.isEmpty {
        header(t("mobile.projects.local"))
        ForEach(local, id: \.self) { folder($0) }
      }
      ForEach(hosts, id: \.self) { host in
        header(host)
        ForEach(remote.filter { RemoteFolder.parse($0)?.alias == host }, id: \.self) { folder($0) }
      }
      if let onAdd {
        Divider().padding(.vertical, Metrics.s1)
        row(t("mobile.projects.add"), symbol: "folder.badge.plus", action: onAdd)
      }
    }
    .padding(.vertical, Metrics.s2)
    // As tall as its rows, scrolling only past the cap
    ScrollView { list.onGeometryChange(for: CGFloat.self) { $0.size.height } action: { height = $0 } }
      .scrollBounceBehavior(.basedOnSize)
      .frame(width: Metrics.popWide, height: min(height, Metrics.popLg * 1.5))
  }

  private func header(_ title: String) -> some View {
    Text(verbatim: title)
      .textStyle(TypeScale.text3, weight: .medium)
      .foregroundStyle(Palette.popFg3)
      .padding(.horizontal, Metrics.pad)
      .padding(.top, Metrics.s3)
      .padding(.bottom, Metrics.s1)
  }

  private func folder(_ folder: String, showHost: Bool = false) -> some View {
    let item = NativeProjectMenu.folderLabel(folder, showHost: showHost, projectMeta: projectMeta)
    let selected = NativeProjectMenu.projectOf(cwd, meta: projectMeta)
    return row(item.title, detail: item.subtitle, symbol: item.symbol, on: !chat && folder == selected) { onSelect(folder) }
  }

  private func row(_ title: String, detail: String? = nil, symbol: String, on: Bool = false,
                   action: @escaping () -> Void) -> some View {
    Button(action: action) {
      HStack(spacing: Metrics.s3) {
        Image(systemName: symbol).frame(width: Metrics.icon)
        VStack(alignment: .leading, spacing: Metrics.s0_5) {
          Text(verbatim: title).textStyle(TypeScale.text2).foregroundStyle(Palette.fg1)
          if let detail { Text(verbatim: detail).textStyle(TypeScale.text3).foregroundStyle(Palette.popFg3) }
        }
        .lineLimit(1)
        Spacer(minLength: 0)
        if on { Image(systemName: "checkmark").fontWeight(.semibold) }
      }
      .foregroundStyle(Palette.fg1)
      .padding(.horizontal, Metrics.pad)
      .padding(.vertical, Metrics.s2)
      .contentShape(Rectangle())
    }
    .buttonStyle(.plain)
  }
}

/// A path on the engine's computer typed into an alert: the folder picker's typed entry, and the whole of Add on an
/// engine that does not list its folders (AddProjectPicker)
struct AddProjectAlert: ViewModifier {
  @Binding var isPresented: Bool
  var onAdd: (String) -> Void
  @State private var path = ""

  func body(content: Content) -> some View {
    content.alert(t("mobile.projects.add"), isPresented: $isPresented) {
      TextField(text: $path) { Text(web: t("mobile.projects.path")) }
        .autocorrectionDisabled()
        #if os(iOS)
        .textInputAutocapitalization(.never)
        #endif
      Button(t("mobile.cancel"), role: .cancel) { path = "" }
      Button(t("mobile.add")) {
        let folder = path.trimmingCharacters(in: .whitespacesAndNewlines)
        path = ""
        if !folder.isEmpty { onAdd(folder) }
      }
    } message: {
      Text(web: t("mobile.projects.pathHint"))
    }
  }
}

/// The accounts as a system sheet: a form under an inline title, the system's close button in its bar, on the sheet's
/// own glass. A row is one stored login (identity, check, quota bars); a swipe removes it. No "+": adding a login is
/// an import or a terminal sign-in on the engine's machine, which a phone cannot drive
struct NativeAccountSheet: View {
  let agent: AgentInfo
  let accounts: [AccountInfo]
  var accountId: String?
  var onRefresh: () -> Void
  var onSelect: (String) -> Void
  var onRemove: (String) -> Void = { _ in }
  @Environment(\.dismiss) private var dismiss

  var body: some View {
    NavigationStack {
      Form {
        if let local = agent.localAccount {
          // Before a login is found the label is only the product name the bar already shows
          let known = local.label != agent.name || local.detail != nil
          let stale = local.status != "ready" && local.status != "loading"
          Section {
            if known {
              NativeAccountRow(title: local.label, plan: local.detail, caption: t("quota.officialAccount"), quota: local.quota,
                               stale: stale, status: local.quota == nil ? t("quota.status.\(local.status)") : nil)
            } else {
              NativeAccountRow(title: local.status == "login_required" ? t("composer.notLoggedIn") : t("quota.officialAccount"),
                               caption: t("quota.status.\(local.status)"))
            }
          } footer: {
            if local.quota != nil { Text(web: t("quota.local.desc")).textStyle(TypeScale.footnote) }
          }
        } else {
          Section {
            if accounts.isEmpty {
              NativeAccountRow(title: t("settings.agent.accounts.none"))
            }
            ForEach(accounts) { a in
              Button {
                onSelect(a.id)
                dismiss()
              } label: {
                // A plugin's account carries its tag in the plan's place and names the plugin below; a failed read
                // replaces the tag with the issue and dims any last-known bars
                let issue = savedAccountIssue(agent: agent, account: a)
                let issueStatus = a.quota == nil ? a.quotaIssue.flatMap { $0 == .unknown ? nil : t("quota.status.\($0.rawValue)") } : nil
                NativeAccountRow(title: a.label, source: issue == nil ? a.badge : nil, issue: issue,
                                 caption: a.badge == nil ? a.detail : a.plugin, checked: a.id == accountId, checkSlot: true,
                                 quota: a.quota, stale: issue != nil, status: issueStatus)
                  .contentShape(Rectangle())
              }
              .buttonStyle(.plain)
              .swipeActions {
                if a.removable != false {
                  Button(role: .destructive) { onRemove(a.id) } label: { Label(t("common.delete"), systemImage: "trash") }.tint(.red)
                }
              }
            }
          } footer: {
            if agent.credentialsLocked == true { Text(web: t("notice.locked.short")) }
          }
        }
      }
      .listSectionSpacingCompact()
      .listRowBackground(Palette.formRow)
      // The sheet's own glass shows through
      .scrollContentBackground(.hidden)
      .navigationTitle(t("common.account"))
      // The agent whose channel is open names the sheet under its title, not a caption over the rows
      .navigationSubtitleIfAvailable(agent.name)
      .navigationBarTitleDisplayModeInline()
      .toolbar {
        ToolbarItem(placement: .cancellationAction) {
          CloseButton { dismiss() }
        }
        if let quota = QuotaRefresh(agent: agent, accounts: accounts) {
          ToolbarItem(placement: .primaryAction) {
            QuotaRefreshButton(quota: quota, refresh: onRefresh).id(agent.id)
          }
        }
      }
    }
    .presentationDetents([.medium, .large])
  }
}

/// One login in the system account sheet, at the phone's reading sizes (the popup's AccountIdentity is set for a dense
/// desktop panel): a list row's avatar, the name with its plan/source/issue as a tag over a caption, then the desktop-
/// aligned quota bars. The check keeps its slot in a list of logins, so picking one moves nothing
struct NativeAccountRow: View {
  var title: String
  var plan: String?
  /// The tag of an account a plugin lists, in the colour all of them share (--account-source)
  var source: String?
  /// Shown in place of the plan/source tag when a stored account's quota read failed or the keychain is locked
  var issue: SavedAccountIssue?
  var caption: String?
  var checked = false
  var checkSlot = false
  var quota: AccountQuota?
  var stale = false
  /// Shown in place of the quota when there is none (still loading, signed out …)
  var status: String?

  var body: some View {
    VStack(alignment: .leading, spacing: Metrics.s3) {
      HStack(spacing: Metrics.s3) {
        Circle()
          .fill(Palette.popHover)
          .frame(width: Metrics.avatar, height: Metrics.avatar)
          .overlay { Icon(.userRound, size: Metrics.barIcon, strokeWidth: 1.75).foregroundStyle(Palette.fg2) }
        VStack(alignment: .leading, spacing: Metrics.s0_5) {
          HStack(alignment: .firstTextBaseline, spacing: Metrics.s2) {
            Text(web: title, paragraph: false)
              .textStyle(TypeScale.body, weight: .semibold)
              .foregroundStyle(Palette.fgStrong)
              .lineLimit(1)
              .truncationMode(.middle)
            if let issue {
              Text(web: issue.text, paragraph: false)
                .textStyle(TypeScale.text4, weight: .medium)
                .foregroundStyle(issue.warn ? Palette.warn : Palette.fg3)
                .padding(.horizontal, Metrics.s2)
                .padding(.vertical, Metrics.s0_5)
                .background(Capsule().fill(issue.warn ? Palette.warn.opacity(0.15) : Palette.popActive))
                .fixedSize()
            } else if let source {
              Text(web: source, paragraph: false)
                .textStyle(TypeScale.text4, weight: .medium)
                .foregroundStyle(Palette.accountSource)
                .padding(.horizontal, Metrics.s2)
                .padding(.vertical, Metrics.s0_5)
                .background(Capsule().fill(Palette.accountSource.opacity(0.1)))
                .overlay(Capsule().strokeBorder(Palette.accountSource.opacity(0.25)))
                .fixedSize()
            } else if let plan {
              Text(web: plan, paragraph: false)
                .textStyle(TypeScale.text4, weight: .medium)
                .foregroundStyle(Palette.fg1)
                .padding(.horizontal, Metrics.s2)
                .padding(.vertical, Metrics.s0_5)
                .background(Capsule().fill(Palette.popActive))
                .fixedSize()
            }
          }
          if let caption {
            Text(web: caption, paragraph: true)
              .textStyle(TypeScale.text3)
              .foregroundStyle(Palette.fg2)
              .fixedSize(horizontal: false, vertical: true)
          }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        if checkSlot {
          Image(systemName: "checkmark").font(.body.weight(.semibold)).foregroundStyle(Palette.ok).opacity(checked ? 1 : 0)
        }
      }
      if let quota {
        QuotaBars(quota: quota, stale: stale)
      } else if let status {
        Text(web: status, paragraph: false).textStyle(TypeScale.text3).foregroundStyle(Palette.fg2)
      }
    }
    .padding(.vertical, Metrics.s1_5)
  }
}

/// A pushed screen's inline title in the system bar, with the bare back chevron
struct SystemTitle: ViewModifier {
  var title: String
  /// The title and back button leave the bar (`barAside`)
  var aside = false
  func body(content: Content) -> some View {
    content.navigationTitle(aside ? "" : title).navigationBarTitleDisplayModeInline().backWithoutTitle().barAside(aside)
  }
}

extension ToolbarItemPlacement {
  /// The bar's leading edge (`topBarLeading` on iOS, the navigation slot elsewhere)
  static var leadingBar: ToolbarItemPlacement {
    #if os(iOS)
    .topBarLeading
    #else
    .navigation
    #endif
  }
}

extension View {

  func navigationBarTitleDisplayModeInline() -> some View {
    #if os(iOS)
    navigationBarTitleDisplayMode(.inline)
    #else
    self
    #endif
  }

  /// A settings form on the form page (in dark the same page as list and chat): the system's grouped structure, rows
  /// on the form fill, sections a step apart. Every pushed form uses it, so a step deeper keeps the same page
  func formPage() -> some View {
    listSectionSpacingCompact()
      .listRowBackground(Palette.formRow)
      .scrollContentBackground(.hidden)
      .background(Palette.formPage)
  }

  /// Sections a step apart instead of the system's tall default gap
  func listSectionSpacingCompact() -> some View {
    #if os(iOS)
    listSectionSpacing(.compact)
    #else
    self
    #endif
  }

  /// While a composer picker is out its dim spreads to the screen's top, but the system bar is drawn over every view
  /// of the page, so its title and glass buttons lay across the beans and captions that rise that far (a column above
  /// a long draft with the keyboard up). The items leave instead, the back button with them (the screen also drops
  /// its own), and the bar keeps its height so nothing under the dim moves. The height is held on purpose: SwiftUI
  /// drops a bar left with no title and no items, which took its top safe area away and moved the page up under the
  /// dim (the new session's hero jumped, the thread shifted)
  func barAside(_ aside: Bool) -> some View {
    #if os(iOS)
    navigationBarBackButtonHidden(aside).toolbar(.visible, for: .navigationBar)
    #else
    self
    #endif
  }

  /// The back button as the bare chevron, without the previous screen's title
  @ViewBuilder
  func backWithoutTitle() -> some View {
    #if os(iOS)
    // Before iOS 26 the editor role stays off: the bar places the back indicator differently under it, and the legacy
    // indicator (`LegacyBackIndicator`) can sit right for one placement only. The title is already gone there, since
    // the page under hands over an untitled back item (`backWithoutMenu`)
    if #available(iOS 26, *) {
      toolbarRole(.editor).backWithoutMenu()
    } else {
      backWithoutMenu()
    }
    #else
    self
    #endif
  }

  /// The back button a page hands to the pages pushed over it, without the long-press history menu: every page here
  /// leaves its back title empty, so the menu only ever held blank rows
  func backWithoutMenu() -> some View {
    #if os(iOS)
    background { BackMenuOff() }
    #else
    self
    #endif
  }

}

#if os(iOS)
/// The system back button's ground before iOS 26. The bar draws a bare chevron there while every other control stands
/// on a base (the legacy glass circle), so the back indicator becomes that circle with the chevron in it: still the
/// system's item, with its swipe and its place
@MainActor
enum LegacyBackIndicator {
  static func install() {
    if #available(iOS 26, *) { return }
    let image = indicator()
    UINavigationBar.appearance().backIndicatorImage = image
    UINavigationBar.appearance().backIndicatorTransitionMaskImage = image
  }

  /// A template image: the bar tints it with its ink, so the alphas alone make the legacy glass ground in either
  /// scheme (`Palette.active` and `Palette.line` are that ink at these strengths) under a full-strength chevron
  private static func indicator() -> UIImage {
    // The edge is stroked on the circle's outline, half outside it, as `LegacyGlassButtonStyle` strokes its capsule
    let side = Metrics.ctlSm + Metrics.hairline * 2
    let box = CGRect(x: 0, y: 0, width: side, height: side)
    let image = UIGraphicsImageRenderer(size: box.size).image { _ in
      let circle = UIBezierPath(ovalIn: box.insetBy(dx: Metrics.hairline, dy: Metrics.hairline))
      UIColor.black.withAlphaComponent(groundAlpha).setFill()
      circle.fill()
      UIColor.black.withAlphaComponent(edgeAlpha).setStroke()
      circle.lineWidth = Metrics.hairline
      circle.stroke()
      let font = UIImage.SymbolConfiguration(pointSize: TypeScale.body.size, weight: .semibold)
      guard let chevron = UIImage(systemName: "chevron.backward", withConfiguration: font)?
        .withTintColor(.black, renderingMode: .alwaysOriginal) else { return }
      chevron.draw(at: CGPoint(x: (side - chevron.size.width) / 2, y: (side - chevron.size.height) / 2))
    }
    return image.withRenderingMode(.alwaysTemplate).withAlignmentRectInsets(UIEdgeInsets(top: -drop, left: -lead, bottom: drop, right: lead))
  }

  /// `Palette.active` / `Palette.line` as a share of the ink
  private static let groundAlpha: CGFloat = 0.08
  private static let edgeAlpha: CGFloat = 0.06
  /// How far the image sits from where the bar puts its own chevron, so the circle lines up with the trailing items:
  /// the same distance from the screen's edge, on the same centre line (measured on iOS 18.2)
  private static let lead: CGFloat = 7
  private static let drop: CGFloat = 8
}

/// A back item UIKit cannot hang the back-stack menu on: the menu it assigns on push is dropped
private final class MenulessBackItem: UIBarButtonItem {
  override var menu: UIMenu? {
    get { nil }
    set {}
  }
}

/// Sets the hosting page's `backBarButtonItem` (the one the next page's back button is built from) to a menuless one
private struct BackMenuOff: UIViewControllerRepresentable {
  func makeUIViewController(context: Context) -> Probe { Probe() }
  func updateUIViewController(_ controller: Probe, context: Context) {}

  final class Probe: UIViewController {
    override func loadView() {
      view = UIView()
      view.isUserInteractionEnabled = false
    }

    override func didMove(toParent parent: UIViewController?) {
      super.didMove(toParent: parent)
      apply()
    }

    override func viewWillAppear(_ animated: Bool) {
      super.viewWillAppear(animated)
      apply()
    }

    /// The page is the ancestor sitting directly in the navigation stack
    private func apply() {
      var page: UIViewController = self
      while let up = page.parent, !(up is UINavigationController) { page = up }
      guard page.parent is UINavigationController, !(page.navigationItem.backBarButtonItem is MenulessBackItem) else { return }
      page.navigationItem.backBarButtonItem = MenulessBackItem(title: "", style: .plain, target: nil, action: nil)
    }
  }
}
#endif

// MARK: - Screenshot probe

#if DEBUG && canImport(UIKit)
/// `-popup menu:X,Y` (points): opens the system menu whose button covers that point, for screenshots of an open
/// `Menu` (a launch argument cannot open one, and the simulator takes no scripted taps here). Debug builds only: it
/// calls UIKit's private `_presentMenuAtLocation:`
@MainActor
enum MenuProbe {
  static func open(_ spec: String) async {
    let xy = spec.dropFirst("menu:".count).split(separator: ",").compactMap { Double($0) }
    guard xy.count == 2 else { return }
    try? await Task.sleep(for: .seconds(1.5))
    let point = CGPoint(x: xy[0], y: xy[1])
    guard let window = UIApplication.shared.connectedScenes.compactMap({ ($0 as? UIWindowScene)?.keyWindow }).first else { return }
    var hit: (UIContextMenuInteraction, UIView)?
    func walk(_ view: UIView) {
      for case let interaction as UIContextMenuInteraction in view.interactions
      where view.convert(view.bounds, to: window).contains(point) {
        // The deepest view under the point wins
        hit = (interaction, view)
      }
      view.subviews.forEach(walk)
    }
    walk(window)
    let selector = NSSelectorFromString("_presentMenuAtLocation:")
    guard let (interaction, view) = hit, interaction.responds(to: selector) else {
      print("MenuProbe: no menu at \(point)")
      return
    }
    typealias Present = @convention(c) (AnyObject, Selector, CGPoint) -> Void
    unsafeBitCast(interaction.method(for: selector), to: Present.self)(interaction, selector, window.convert(point, to: view))
  }
}
#endif

#if DEBUG && canImport(UIKit)
/// `-orientation portrait|landscape|landscapeLeft|landscapeRight`: turns the window on launch, since `simctl` cannot
/// rotate a device (wide-layout screenshots). Debug builds only; the device itself stays upright, so a full-screen
/// cover that hands orientation back to the system may snap the window upright again
@MainActor
enum OrientationProbe {
  static func turn(_ spec: String) {
    let mask: UIInterfaceOrientationMask? = switch spec {
    case "portrait": .portrait
    case "landscape": .landscape
    case "landscapeLeft": .landscapeLeft
    case "landscapeRight": .landscapeRight
    default: nil
    }
    guard let mask else { return }
    for case let scene as UIWindowScene in UIApplication.shared.connectedScenes {
      scene.requestGeometryUpdate(.iOS(interfaceOrientations: mask)) { error in
        print("OrientationProbe: \(error.localizedDescription)")
      }
    }
  }
}
#endif

/// A sheet's close button: the system's close role (an × in glass) on iOS 26; before it, the same × as a plain bar
/// button, since `ButtonRole.close` is new in 26
struct CloseButton: View {
  var action: () -> Void

  var body: some View {
    if #available(iOS 26, macOS 26, *) {
      Button(role: .close, action: action)
    } else {
      Button(action: action) { Image(systemName: "xmark") }
        .barButtonBase()
        .accessibilityLabel(Text(web: t("common.close")))
    }
  }
}
