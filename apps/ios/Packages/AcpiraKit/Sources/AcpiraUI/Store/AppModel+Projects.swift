import AcpiraDesign
import AcpiraFixtures
import AcpiraModels
import AcpiraSync
import Foundation
import Observation
import SwiftUI

// Projects and sections of the session list: what the folder menus list, moving, placing and removing projects,
// and the user's sections

extension AppModel {
  // MARK: - Summary index & projects

  /// O(1) lookup by session id, rebuilt only when `summaries` mutates
  func summary(_ id: String) -> SessionSummary? {
    let list = summaries
    ensureSummaryIndex(list)
    return summaryIndexCache.byId[id].flatMap { list[safe: $0] }
  }

  /// Whether any session is unread, cached alongside the id index
  var hasUnread: Bool {
    let list = summaries
    ensureSummaryIndex(list)
    return summaryIndexCache.unread
  }

  /// Summaries sorted with pinned first, then newest `updatedAt`, cached until `summaries` mutates
  var sortedSummaries: [SessionSummary] {
    let list = summaries
    if sortedSummariesCache.gen != summaryCacheGen {
      sortedSummariesCache = (
        summaryCacheGen,
        list.sorted { ($0.pinned == true ? 1 : 0, $0.updatedAt) > ($1.pinned == true ? 1 : 0, $1.updatedAt) }
      )
    }
    return sortedSummariesCache.list
  }

  private func ensureSummaryIndex(_ list: [SessionSummary]) {
    guard summaryIndexCache.gen != summaryCacheGen else { return }
    var byId: [String: Int] = Dictionary(minimumCapacity: list.count)
    var unread = false
    for i in list.indices {
      let s = list[i]
      if byId[s.id] == nil { byId[s.id] = i }
      if !unread && (s.unread == true || s.state == .unread) { unread = true }
    }
    summaryIndexCache = (summaryCacheGen, byId, unread)
  }

  /// Every known project for the folder menus, the latest first: folders added by hand, the ones sessions work in, then
  /// the registered ones no session used yet
  var projects: [String] { cachedProjects().all }

  /// A chat's folder: directly inside `chatRoot`, in either separator (sessionTree.ts isChatFolder)
  func isChat(_ cwd: String) -> Bool {
    guard let root = chatRoot, !root.isEmpty else { return false }
    let r = root.utf8, c = cwd.utf8
    if c.count > r.count + 1 {
      var ri = r.startIndex
      var ci = c.startIndex
      var matched = true
      while ri < r.endIndex {
        if c[ci] != r[ri] { matched = false; break }
        r.formIndex(after: &ri)
        c.formIndex(after: &ci)
      }
      if matched {
        let sep = c[ci]
        if sep == 0x2F || sep == 0x5C {
          c.formIndex(after: &ci)
          while ci < c.endIndex {
            let b = c[ci]
            if b == 0x2F || b == 0x5C { return false }
            c.formIndex(after: &ci)
          }
          return true
        }
      }
    }
    // Fall back to canonical grapheme comparison only when non-ASCII normalization could differ
    guard r.contains(where: { $0 >= 0x80 }) else { return false }
    guard let cut = cwd.lastIndex(where: { $0 == "/" || $0 == "\\" }) else { return false }
    return cut > cwd.startIndex && cwd.index(after: cut) < cwd.endIndex && cwd[..<cut] == root
  }

  /// A new session in `cwd` starts as a chat: no folder picked, or one picked from a chat (Shell.tsx `newIn`: from a
  /// chat, "new" is another chat). Only where the engine says where chats live
  func startsChat(_ cwd: String) -> Bool { chatRoot != nil && (cwd.isEmpty || isChat(cwd)) }

  /// The project a folder belongs to: the one whose primary folder it is or that lists it as a further folder; else
  /// the folder stands for itself (sessionTree.ts `projectOf`)
  func projectOf(_ folder: String) -> String {
    guard !folder.isEmpty else { return folder }
    if projectMeta[folder] != nil { return folder }
    for (key, meta) in projectMeta where meta.extra?.contains(folder) == true { return key }
    return folder
  }

  /// A project's display name: its custom name when set, else the primary folder's basename
  func projectTitle(_ cwd: String) -> String {
    let key = projectOf(cwd)
    if let name = projectMeta[key]?.name, !name.isEmpty { return name }
    return projectName(RemoteFolder.parse(key)?.path ?? key)
  }

  /// Every folder belonging to `cwd`'s project, the primary folder first
  func projectFolders(_ cwd: String) -> [String] {
    let key = projectOf(cwd)
    let extra = (projectMeta[key]?.extra ?? []).filter { !$0.isEmpty && $0 != key }
    return [key] + extra
  }

  /// Where a session sits, as a row's second line says it: its project's name, or "Chats"
  func placeName(_ cwd: String) -> String { isChat(cwd) ? t("session.group.chats") : projectTitle(cwd) }

  /// The SSH host a folder lives on, nil for a local folder; `view` is nil until the engine has said how that host is
  func host(of cwd: String) -> (folder: RemoteFolder, view: ConnectionView?)? {
    guard let folder = RemoteFolder.parse(cwd) else { return nil }
    return (folder, connections.first { $0.alias == folder.alias })
  }

  /// The built-in agent (BUILTIN_AGENT_ID)
  static let builtinAgent: AgentId = "acpira"


  /// The by-project view's projects (sessionTree.ts buildSessionTree): the user's order first, then every other folder a
  /// session ran in, the latest first. Folders taken off the list stay off, and so does a host folder nobody added (a
  /// host's list brings every folder it ever ran a session in; sessionTree.ts offList); their sessions still show in a
  /// search
  var listedProjects: [String] { cachedProjects().listed }

  private func cachedProjects() -> (all: [String], listed: [String]) {
    // Touch tracked properties so @Observable records dependencies even on cache hits
    let list = summaries
    let added = addedProjects
    let order = projectOrder
    let removed = removedProjects
    let meta = projectMeta
    _ = chatRoot
    if projectsCache.gen == projectCacheGen {
      return (projectsCache.all, projectsCache.listed)
    }
    var parentOf: [String: String] = [:]
    for (primary, m) in meta {
      for f in m.extra ?? [] where f != primary && parentOf[f] == nil { parentOf[f] = primary }
    }
    func owner(_ cwd: String) -> String {
      if meta[cwd] != nil { return cwd }
      return parentOf[cwd] ?? cwd
    }
    // Single pass finds the latest updatedAt per unique non-chat project without copying or sorting all summaries
    var latestByCwd: [String: (updatedAt: String, firstIndex: Int)] = [:]
    for i in list.indices {
      let raw = list[i].cwd
      guard !raw.isEmpty, !isChat(raw) else { continue }
      let cwd = owner(raw)
      let updatedAt = list[i].updatedAt
      if let prev = latestByCwd[cwd] {
        if updatedAt > prev.updatedAt { latestByCwd[cwd] = (updatedAt, i) }
      } else {
        latestByCwd[cwd] = (updatedAt, i)
      }
    }
    let used = latestByCwd
      .sorted { a, b in
        if a.value.updatedAt != b.value.updatedAt { return a.value.updatedAt > b.value.updatedAt }
        return a.value.firstIndex < b.value.firstIndex
      }
      .map(\.key)

    let removedSet = Set(removed)
    var seenAll = removedSet
    var all: [String] = []
    all.reserveCapacity(added.count + used.count + order.count)
    for raw in added {
      let cwd = owner(raw)
      if !cwd.isEmpty && !isChat(cwd) && seenAll.insert(cwd).inserted { all.append(cwd) }
    }
    for cwd in used where seenAll.insert(cwd).inserted { all.append(cwd) }
    for raw in order {
      let cwd = owner(raw)
      if !cwd.isEmpty && !isChat(cwd) && seenAll.insert(cwd).inserted { all.append(cwd) }
    }

    var seenListed = removedSet
    var listed: [String] = []
    listed.reserveCapacity(order.count + added.count + used.count)
    for raw in order {
      let cwd = owner(raw)
      if !cwd.isEmpty && !isChat(cwd) && seenListed.insert(cwd).inserted { listed.append(cwd) }
    }
    for raw in added {
      let cwd = owner(raw)
      if !cwd.isEmpty && !isChat(cwd) && seenListed.insert(cwd).inserted { listed.append(cwd) }
    }
    // Registered remote folders already entered `seenListed` above, so unregistered remote folders are skipped here
    for cwd in used where !cwd.hasPrefix(RemoteFolder.scheme) && seenListed.insert(cwd).inserted { listed.append(cwd) }

    projectsCache = (projectCacheGen, all, listed)
    return (all, listed)
  }

  /// The project leads the by-project view: registered if it was not, then moved before the first one (the desktop
  /// drags it there)
  func moveProjectToTop(_ cwd: String) {
    guard listedProjects.first != cwd else { return }
    if live {
      if !projectOrder.contains(cwd) { post(.categoryOp(op: .addProject(cwd: cwd))) }
      post(.categoryOp(op: .reorderProject(cwd: cwd, before: projectOrder.first { $0 != cwd })))
      return
    }
    projectOrder.removeAll { $0 == cwd }
    projectOrder.insert(cwd, at: 0)
  }

  /// Takes a project off the list (its sessions stay and still show in a search); the toast puts it back
  func removeProject(_ cwd: String) {
    let previous = projectMeta[cwd]
    let label = projectTitle(cwd)
    if !post(.categoryOp(op: .removeProject(cwd: cwd))) {
      projectOrder.removeAll { $0 == cwd }
      let extra = projectMeta.removeValue(forKey: cwd)?.extra ?? []
      for f in [cwd] + extra where !f.isEmpty && !removedProjects.contains(f) { removedProjects.append(f) }
      for i in sections.indices { sections[i].projects.removeAll { $0 == cwd } }
    }
    show(t("mobile.project.removed", ["name": label]), icon: .folder,
         action: ToastAction(label: t("common.undo")) { [weak self] in
           guard let self else { return }
           if let previous, (previous.name?.isEmpty == false) || (previous.extra?.isEmpty == false) {
             self.editProject(cwd: cwd, primary: cwd, name: previous.name, extra: previous.extra ?? [])
           } else {
             self.addProject(cwd)
           }
         })
  }

  /// Edits a project's custom name, primary folder and further folders (categories.rs `edit_project`)
  func editProject(cwd: String, primary: String, name: String?, extra: [String]) {
    let trimmedPrimary = primary.trimmingCharacters(in: .whitespacesAndNewlines)
    let resolvedPrimary = trimmedPrimary.isEmpty ? cwd : trimmedPrimary
    guard !resolvedPrimary.isEmpty else { return }
    let trimmedName = name?.trimmingCharacters(in: .whitespacesAndNewlines)
    let cleanName = (trimmedName?.isEmpty == false) ? trimmedName : nil
    var folders = [resolvedPrimary]
    for raw in extra {
      let f = raw.trimmingCharacters(in: .whitespacesAndNewlines)
      if !f.isEmpty, !folders.contains(f) { folders.append(f) }
    }
    let cleanExtra = Array(folders.dropFirst())
    if resolvedPrimary != cwd, openProjects.remove(cwd) != nil { openProjects.insert(resolvedPrimary) }
    addedProjects.removeAll { $0 != resolvedPrimary && folders.contains($0) }
    if post(.categoryOp(op: .editProject(cwd: cwd, primary: resolvedPrimary, name: cleanName, extra: cleanExtra))) {
      return
    }
    projectMeta.removeValue(forKey: cwd)
    for f in folders where f != cwd {
      let own = projectMeta.removeValue(forKey: f) != nil || projectOrder.contains(f)
      if own {
        projectOrder.removeAll { $0 == f }
        for i in sections.indices { sections[i].projects.removeAll { $0 == f } }
      }
      for key in Array(projectMeta.keys) {
        projectMeta[key]?.extra?.removeAll { $0 == f }
      }
    }
    projectMeta = projectMeta.filter { _, m in
      (m.name?.isEmpty == false) || (m.extra?.isEmpty == false)
    }
    if resolvedPrimary != cwd {
      if let at = projectOrder.firstIndex(of: cwd) {
        projectOrder[at] = resolvedPrimary
      } else {
        projectOrder.append(resolvedPrimary)
      }
      for i in sections.indices {
        sections[i].projects = sections[i].projects.map { $0 == cwd ? resolvedPrimary : $0 }
      }
    } else if !projectOrder.contains(resolvedPrimary) {
      projectOrder.append(resolvedPrimary)
    }
    removedProjects.removeAll { folders.contains($0) }
    if cleanName != nil || !cleanExtra.isEmpty {
      projectMeta[resolvedPrimary] = ProjectMeta(name: cleanName, extra: cleanExtra.isEmpty ? nil : cleanExtra)
    }
  }

  /// Files a folder into a section at its end, or takes it out (`section` nil): the project menu's "Move to section"
  func setProjectSection(_ cwd: String, _ section: String?) {
    if post(.categoryOp(op: .setProjectSection(cwd: cwd, section: section))) { return }
    for i in sections.indices { sections[i].projects.removeAll { $0 == cwd } }
    if let section, let at = sections.firstIndex(where: { $0.id == section }) { sections[at].projects.append(cwd) }
  }

  /// Creates a custom project section, optionally filing `project` into it in the same edit
  func createSection(_ name: String, project: String? = nil) {
    let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
    let label = trimmed.isEmpty ? t("session.section.untitled") : trimmed
    let id = "sec-\(UUID().uuidString.prefix(8).lowercased())"
    if post(.categoryOp(op: .createSection(id: id, name: label, project: project))) { return }
    if let project {
      for i in sections.indices { sections[i].projects.removeAll { $0 == project } }
    }
    sections.append(SessionSection(id: id, name: label, projects: project.map { [$0] } ?? []))
  }

  func renameSection(_ id: String, to name: String) {
    let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !trimmed.isEmpty else { return }
    if post(.categoryOp(op: .renameSection(id: id, name: trimmed))) { return }
    if let at = sections.firstIndex(where: { $0.id == id }) { sections[at].name = trimmed }
  }

  /// Deletes a section; its projects remain on the list under "Projects"
  func deleteSection(_ id: String) {
    if post(.categoryOp(op: .deleteSection(id: id))) { return }
    sections.removeAll { $0.id == id }
  }

  func collapseSection(_ id: String, _ collapsed: Bool) {
    if post(.categoryOp(op: .collapseSection(id: id, collapsed: collapsed))) { return }
    if let at = sections.firstIndex(where: { $0.id == id }) { sections[at].collapsed = collapsed ? true : nil }
  }

  func reorderSection(_ id: String, before: String?) {
    if post(.categoryOp(op: .reorderSection(id: id, before: before))) { return }
    guard let from = sections.firstIndex(where: { $0.id == id }) else { return }
    let moving = sections.remove(at: from)
    let at = before.flatMap { anchor in sections.firstIndex { $0.id == anchor } } ?? sections.endIndex
    sections.insert(moving, at: at)
  }

  /// A dragged folder dropped in the list (SessionList.tsx `placeProject`): filed in `section` before `before` (at its
  /// end without one), or out of any section and moved before `before` among the rest (to the end of the order without
  /// one). The engine reorders registered folders only, so a folder listed from its sessions alone is registered first
  func placeProject(_ cwd: String, section: String?, before: String?) {
    if live {
      if let section {
        post(.categoryOp(op: .setProjectSection(cwd: cwd, section: section, before: before)))
        return
      }
      if !projectOrder.contains(cwd) { post(.categoryOp(op: .addProject(cwd: cwd))) }
      if sections.contains(where: { $0.projects.contains(cwd) }) { post(.categoryOp(op: .setProjectSection(cwd: cwd))) }
      post(.categoryOp(op: .reorderProject(cwd: cwd, before: before)))
      return
    }
    for i in sections.indices { sections[i].projects.removeAll { $0 == cwd } }
    if let section, let at = sections.firstIndex(where: { $0.id == section }) {
      let to = before.flatMap { sections[at].projects.firstIndex(of: $0) } ?? sections[at].projects.endIndex
      sections[at].projects.insert(cwd, at: to)
      return
    }
    projectOrder.removeAll { $0 == cwd }
    projectOrder.insert(cwd, at: before.flatMap { projectOrder.firstIndex(of: $0) } ?? projectOrder.endIndex)
  }

  /// The desktop project menu's "Copy path": the folder as the engine names it (`ssh://alias/path` on a host)
  func copyPath(_ cwd: String) {
    UIPasteboardBridge.copy(cwd)
    show(t("session.project.copied"), icon: .folder)
  }

  func toggleOpen(_ cwd: String) {
    if openProjects.remove(cwd) == nil { openProjects.insert(cwd) }
  }

  /// A folder picked by hand: first in the folder menus, and back on the list if it was taken off (the engine registers
  /// it at the end of the user's order)
  func addProject(_ path: String) {
    let trimmed = path.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !trimmed.isEmpty else { return }
    if projectOf(trimmed) != trimmed { return }
    addedProjects.removeAll { $0 == trimmed }
    addedProjects.insert(trimmed, at: 0)
    if !post(.categoryOp(op: .addProject(cwd: trimmed))) {
      removedProjects.removeAll { $0 == trimmed }
      if !projectOrder.contains(trimmed) { projectOrder.append(trimmed) }
    }
  }
}
