import AcpiraModels
import Foundation

/// The desktop's `SessionList.tsx` cutRows: keep attention and the open chat outside paging, plus a small live tail.
struct SessionListRows {
  let rows: [SessionSummary]
  let rest: [SessionSummary]
  let canFold: Bool

  init(_ sessions: [SessionSummary], cut: Int, extra: Int, activeId: String?) {
    let beyond = sessions.dropFirst(cut + extra)
    let attention: (SessionSummary) -> Bool = { isUnread($0) || $0.state == .waiting || $0.state == .error }
    let live = beyond.filter { ($0.state == .working || $0.state == .background) && !attention($0) }
    var kept = Set(beyond.filter(attention).map(\.id))
    // Match LIVE_KEEP: many pure live sessions stay paged, but attention is never capped.
    if live.count <= 5 { kept.formUnion(live.map(\.id)) }
    if let activeId, beyond.contains(where: { $0.id == activeId }) { kept.insert(activeId) }
    let pageable = sessions.dropFirst(cut).filter { !kept.contains($0.id) }
    rows = Array(sessions.prefix(cut)) + Array(pageable.prefix(extra)) + beyond.filter { kept.contains($0.id) }
    rest = Array(pageable.dropFirst(extra))
    canFold = !pageable.isEmpty
  }
}

/// Position of a single-level fork branch row on its root's vertical trunk
struct BranchLine: Equatable {
  let first: Bool
  let last: Bool
  /// True when the root row above carries a project subtitle (`Metrics.sessionRow` = 68pt vs single-line `Metrics.sheetRow` = 52pt)
  var parentTall: Bool = false
}

/// One root session with its single-level sub-branches (`packages/ui/chat/forkBranches.ts`)
struct ForkGroup {
  let root: SessionSummary
  let branches: [SessionSummary]
  var all: [SessionSummary] { branches.isEmpty ? [root] : [root] + branches }
}

/// Strip stacked leading fork prefixes ("Fork: ", "分支：", etc.) for sub-branch rows nested under their root
func stripForkPrefix(_ title: String) -> String {
  let localized = t("session.forkTitle", ["title": ""]).trimmingCharacters(in: .whitespaces)
  let prefixes = ["Fork:", "分支：", "分支:", "フォーク：", "フォーク:", "포크：", "포크:", "Bifurcación:", "Abzweigung:", "Bifurcation :", "Bifurcation:", "Ответвление:"]
  var out = title.trimmingCharacters(in: .whitespaces)
  for _ in 0..<4 {
    let before = out
    if !localized.isEmpty && out.hasPrefix(localized) {
      out = String(out.dropFirst(localized.count)).trimmingCharacters(in: .whitespaces)
    }
    for prefix in prefixes where out.lowercased().hasPrefix(prefix.lowercased()) {
      out = String(out.dropFirst(prefix.count)).trimmingCharacters(in: .whitespaces)
    }
    if out == before { break }
  }
  return out.isEmpty ? title : out
}

/// Metadata attached to a branch root row in the mobile list so it can render a fold toggle and folded rollup state
struct BranchRootMeta: Equatable {
  let count: Int
  let folded: Bool
  let mark: ProjectMark?
}

/// Whether `child` and `parent` share the same scope boundary (pin state, archive state, category, normalized project)
private func sameBranchScope(_ child: SessionSummary, _ parent: SessionSummary, projectOf: ((String) -> String)?) -> Bool {
  if (child.pinned == true) != (parent.pinned == true) { return false }
  if (child.archived == true) != (parent.archived == true) { return false }
  if (child.category ?? "") != (parent.category ?? "") { return false }
  if let projectOf, projectOf(child.cwd) != projectOf(parent.cwd) { return false }
  return true
}

/// True when `session` still attaches to a live ancestor in `sessions` within the same scope boundary.
/// Once the root is deleted, archived, or moved out of scope, an orphaned branch behaves as a top-level session.
func hasLiveBranchRoot(_ session: SessionSummary?, in sessions: [SessionSummary], projectOf: ((String) -> String)? = nil) -> Bool {
  guard let session, let first = session.branchOf else { return false }
  var byId: [String: SessionSummary] = [:]
  byId.reserveCapacity(sessions.count)
  for s in sessions { byId[s.id] = s }
  var seen: Set<String> = [session.id]
  var cur: String? = first
  while let id = cur {
    guard seen.insert(id).inserted, let parent = byId[id], sameBranchScope(session, parent, projectOf: projectOf) else { return false }
    if parent.branchOf == nil { return true }
    cur = parent.branchOf
  }
  return false
}

/// Group one bucket's ordered sessions into a single-level forest: sessions with `branchOf` attach under their topmost
/// visible ancestor in the same bucket and scope; orphans stay normal top-level rows
func groupForkBranches(_ sessions: [SessionSummary], projectOf: ((String) -> String)? = nil) -> [ForkGroup] {
  guard sessions.contains(where: { $0.branchOf != nil }) else {
    return sessions.map { ForkGroup(root: $0, branches: []) }
  }
  var byId: [String: SessionSummary] = [:]
  var rank: [String: Int] = [:]
  for (i, s) in sessions.enumerated() {
    byId[s.id] = s
    rank[s.id] = i
  }
  func visibleRoot(_ s: SessionSummary) -> String? {
    var seen: Set<String> = [s.id]
    var cur = s.branchOf
    var top: String?
    while let id = cur, let parent = byId[id], sameBranchScope(s, parent, projectOf: projectOf) {
      guard seen.insert(id).inserted else { return nil }
      top = id
      cur = parent.branchOf
    }
    return top
  }
  var children: [String: [SessionSummary]] = [:]
  var roots: [SessionSummary] = []
  for s in sessions {
    if let rootId = visibleRoot(s) {
      children[rootId, default: []].append(s)
    } else {
      roots.append(s)
    }
  }
  return roots
    .map { root -> (ForkGroup, Int) in
      let branches = children[root.id] ?? []
      let group = ForkGroup(root: root, branches: branches)
      let first = group.all.compactMap { rank[$0.id] }.min() ?? Int.max
      return (group, first)
    }
    .sorted { $0.1 < $1.1 }
    .map(\.0)
}

/// Flattened row entries yielded directly into the lazy session list so nested branches never allocate inner VStacks
enum ProjectListEntry: Identifiable {
  case session(SessionSummary, branch: BranchLine?, root: BranchRootMeta? = nil)
  case branchMore(rootId: String, summary: MoreSummary, line: BranchLine)

  var id: String {
    switch self {
    case .session(let s, _, _): s.id
    case .branchMore(let rootId, _, _): "branch-more:\(rootId)"
    }
  }
}

/// Inner branch cut: strictly respects `BRANCH_CAP = 2`, keeping only active and attention branches outside folding;
/// plain working/background branches roll up onto the branch MoreRow.
private func cutBranchTail(_ branches: [SessionSummary], extra: Int, activeId: String?) -> (rows: [SessionSummary], rest: [SessionSummary], canFold: Bool) {
  let cut = min(SessionListGroupRows.branchCap, branches.count)
  let beyond = branches.dropFirst(cut + extra)
  let attention: (SessionSummary) -> Bool = { isUnread($0) || $0.state == .waiting || $0.state == .error }
  var kept = Set(beyond.filter(attention).map(\.id))
  if let activeId, beyond.contains(where: { $0.id == activeId }) { kept.insert(activeId) }
  let pageable = branches.dropFirst(cut).filter { !kept.contains($0.id) }
  let rows = Array(branches.prefix(cut)) + Array(pageable.prefix(extra)) + beyond.filter { kept.contains($0.id) }
  return (rows, Array(pageable.dropFirst(extra)), !pageable.isEmpty)
}

/// Flatten already-grouped trees into lazy list entries with per-root branch folding
func flattenForkGroupEntries(_ groups: [ForkGroup], branchExtra: [String: Int], activeId: String?,
                             sending: Set<String>, foldedBranches: Set<String> = [], parentTall: Bool = false) -> [ProjectListEntry] {
  var out: [ProjectListEntry] = []
  for g in groups {
    if g.branches.isEmpty {
      out.append(.session(g.root, branch: nil))
      continue
    }
    let folded = foldedBranches.contains(g.root.id)
    var rollup: ProjectMark? = nil
    if folded {
      var builder = ProjectMarkBuilder()
      for s in g.all { builder.add(s, sending: sending) }
      rollup = builder.mark
    }
    out.append(.session(g.root, branch: nil, root: BranchRootMeta(count: g.branches.count, folded: folded, mark: rollup)))
    if folded { continue }
    let bKey = "branch:\(g.root.id)"
    let page = cutBranchTail(g.branches, extra: branchExtra[bKey] ?? 0, activeId: activeId)
    let total = page.rows.count + (page.canFold ? 1 : 0)
    for (i, b) in page.rows.enumerated() {
      out.append(.session(b, branch: BranchLine(first: i == 0, last: i == total - 1, parentTall: parentTall)))
    }
    if page.canFold {
      out.append(.branchMore(rootId: g.root.id, summary: MoreSummary(page.rest, sending: sending),
                             line: BranchLine(first: page.rows.isEmpty, last: true, parentTall: parentTall)))
    }
  }
  return out
}

/// Project one non-search bucket (by time, by agent, or ungrouped) into lazy branch entries without outer paging
func flatBranchEntries(_ sessions: [SessionSummary], branchExtra: [String: Int], activeId: String?,
                       sending: Set<String>, foldedBranches: Set<String> = [], projectOf: @escaping (String) -> String) -> [ProjectListEntry] {
  guard sessions.contains(where: { $0.branchOf != nil }) else {
    return sessions.map { .session($0, branch: nil) }
  }
  let groups = groupForkBranches(sessions, projectOf: projectOf)
  return flattenForkGroupEntries(groups, branchExtra: branchExtra, activeId: activeId, sending: sending, foldedBranches: foldedBranches, parentTall: true)
}

/// Whole-tree outer cut + per-root branch cap (`BRANCH_CAP = 2`) mirroring `ForkBranchTree.tsx`
struct SessionListGroupRows {
  static let branchCap = 2
  let entries: [ProjectListEntry]
  let rest: [SessionSummary]
  let canFold: Bool

  init(_ sessions: [SessionSummary], perProject: Int, extra: Int, branchExtra: [String: Int],
       activeId: String?, sending: Set<String>, foldedBranches: Set<String> = [], projectOf: ((String) -> String)? = nil) {
    let groups = groupForkBranches(sessions, projectOf: projectOf)
    let cut = groups.count <= perProject + 1 ? groups.count : perProject
    let beyond = groups.dropFirst(cut + extra)
    let attention: (SessionSummary) -> Bool = { isUnread($0) || $0.state == .waiting || $0.state == .error }
    let groupAttention: (ForkGroup) -> Bool = { $0.all.contains(where: attention) }
    let groupLive: (ForkGroup) -> Bool = { g in
      g.all.contains(where: { $0.state == .working || $0.state == .background }) && !groupAttention(g)
    }
    let live = beyond.filter(groupLive)
    var kept = Set(beyond.filter(groupAttention).map(\.root.id))
    if live.count <= 5 { kept.formUnion(live.map(\.root.id)) }
    if let activeId, let match = beyond.first(where: { $0.all.contains(where: { $0.id == activeId }) }) {
      kept.insert(match.root.id)
    }
    let pageable = groups.dropFirst(cut).filter { !kept.contains($0.root.id) }
    let visibleGroups = Array(groups.prefix(cut)) + Array(pageable.prefix(extra)) + beyond.filter { kept.contains($0.root.id) }
    let hiddenGroups = Array(pageable.dropFirst(extra))
    rest = hiddenGroups.flatMap(\.all)
    canFold = !pageable.isEmpty
    entries = flattenForkGroupEntries(visibleGroups, branchExtra: branchExtra, activeId: activeId, sending: sending, foldedBranches: foldedBranches)
  }
}
