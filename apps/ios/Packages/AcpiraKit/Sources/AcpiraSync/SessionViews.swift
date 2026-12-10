import AcpiraModels

/// Sessions whose last view the page keeps after switching away (packages/ui/sessionViews.ts VIEW_CACHE_ENTRIES). At
/// least the engine's SENT_VIEWS_MAX: it only patches against views it sent within its own bound, so every view it may
/// patch against is still here
public let viewCacheEntries = 12

/// What a session push does to the page
public enum SessionPush: Equatable, Sendable {
  /// The view to show
  case show(SessionView)
  /// Older than the view on screen, or a patch for a different session: nothing changes on screen
  case stale
  /// The page does not hold the view the patch was computed against: ask for the whole view (`resync`)
  case unknown
}

/// What a `sessionEarlier` chunk does to the page
public enum EarlierPush: Equatable, Sendable {
  /// The view of the chunk's session, on screen or kept, with the chunk in front
  case took(SessionView)
  /// The page holds no view of that session, or a kept one the chunk did not fit (dropped): nothing changes on screen
  case stale
  /// The chunk does not fit the view on screen: ask for the whole view (`resync`)
  case unknown
}

/// What the page shows plus the last view of each recent session (packages/ui/sessionViews.ts, the reference for every
/// rule here). Switching back to a kept session arrives as a patch against the kept view, not the whole transcript.
/// A whole view always replaces its patch base, but only the selected session can be shown. Revs are not comparable
/// across epochs (a session followed from another engine counts from -2^40, a reopened one from 0 again).
public struct SessionViews: Sendable {
  /// Least recently shown first; the view on screen is in here too
  private var views: [String: SessionView] = [:]
  private var order: [String] = []
  /// The requested session, including while it has no preview or is waiting for a fresh view.
  public private(set) var selectedId: String?
  public private(set) var selectionGeneration: UInt64 = 0
  /// The kept session `select` put on screen, until the engine's first reply for it lands. That reply carries what
  /// happened while the reader was away, which the thread shows in place instead of playing it as live output
  public private(set) var catchingUp: String?
  public private(set) var current: SessionView?

  public init() {}

  /// `init`: the engine starts its record of what the page holds over, so the page does too
  public mutating func reset(active: SessionView?) -> SessionView? {
    views = [:]
    order = []
    beginSelection(active?.id)
    guard let active else { return nil }
    return show(active)
  }

  /// Optimistically switch to a kept session on a tap, so the screen changes before the engine answers; its patch (or
  /// whole view) that follows updates it in place. Nil when the session is not kept
  public mutating func select(_ id: String, summary: SessionSummary? = nil) -> SessionView? {
    if selectedId == id, let current {
      selectionGeneration &+= 1
      return current
    }
    beginSelection(id)
    guard let kept = views[id], !kept.running, summary?.unread != true,
          summary?.state != .working, summary?.state != .waiting, summary?.state != .unread else { return nil }
    catchingUp = id
    return show(kept)
  }

  /// Leave the chat, retaining its view as a patch base. An in-flight push must not select it again.
  public mutating func leave() { beginSelection(nil) }

  private mutating func beginSelection(_ id: String?) {
    selectedId = id
    selectionGeneration &+= 1
    current = nil
    catchingUp = nil
  }

  /// A whole view is taken whatever its rev. A late view only refreshes its kept patch base.
  public mutating func whole(_ next: SessionView) -> SessionView? {
    // A standalone feed can start with a whole baseline instead of init. Once it has a selection history,
    // even a nil selection is intentional.
    if selectionGeneration == 0 { beginSelection(next.id) }
    guard next.id == selectedId else { keep(next); return nil }
    catchingUp = nil
    return show(next)
  }

  public mutating func patch(_ p: SessionPatch) -> SessionPush {
    let selected = p.id == selectedId
    let onScreen = selected ? current : nil
    let held = onScreen ?? views[p.id]
    if let next = applySessionPatch(held, p) {
      let updated = newer(onScreen ?? held, next)
      if selected {
        catchingUp = nil
        return .show(show(updated))
      }
      views[p.id] = updated
      return .stale
    }
    if let rev = (selected ? onScreen : held)?.rev, rev >= (p.view.rev ?? 0) { return .stale }
    drop(p.id)
    return selected ? .unknown : .stale
  }

  /// The part right ahead of a view the page holds, on screen or kept (the reader may have switched away since the
  /// thread asked): that view with the chunk in front, where it stands. The engine moved its record of where the
  /// page's copy starts when it cut the chunk, so a chunk that does not fit a held view leaves the two apart, and every
  /// later patch and chunk would count from the wrong turn: the copy is dropped as unknown, as after a patch that did
  /// not fit (sessionWindow.ts only drops the chunk)
  public mutating func earlier(_ c: SessionEarlier) -> EarlierPush {
    let onScreen = current?.id == c.id
    guard let held = onScreen ? current : views[c.id] else { return .stale }
    guard let next = applySessionEarlier(held, c) else {
      drop(c.id)
      return onScreen ? .unknown : .stale
    }
    // In place: taking in an earlier part is no reason to count the session as shown more recently
    if views[c.id] != nil { views[c.id] = next }
    if onScreen { current = next }
    return .took(next)
  }

  /// Ids kept, least recently shown first
  public var kept: [String] { order }

  private mutating func show(_ view: SessionView) -> SessionView {
    keep(view)
    current = view
    return view
  }

  private mutating func keep(_ view: SessionView) {
    order.removeAll { $0 == view.id }
    order.append(view.id)
    views[view.id] = view
    while order.count > viewCacheEntries, let index = order.firstIndex(where: { $0 != selectedId }) {
      views[order.remove(at: index)] = nil
    }
  }

  /// Drop kept views the engine evicted from its sent views: it can no longer patch them, so holding them only costs
  /// memory (packages/ui/sessionViews.ts `evict`). The view on screen stays
  public mutating func evict(_ ids: [String]?) {
    for id in ids ?? [] where id != current?.id { drop(id) }
  }

  private mutating func drop(_ id: String) {
    views[id] = nil
    order.removeAll { $0 == id }
  }
}

/// The page's handling of session pushes (packages/ui/App.tsx, its `init`, `session`, `noSession` and `sessionPatch`
/// cases, plus `sessionEarlier`): the view to show, and a `resync` asked once for a patch or chunk that does not fit,
/// until a whole view lands
public struct SessionFeed: Sendable {
  public enum Outcome: Equatable, Sendable {
    /// Show this view (nil: no session)
    case show(SessionView?)
    /// A view the page already holds, with the earlier part it asked for in front: nothing in the session changed,
    /// and the session on screen stays the one it was
    case earlier(SessionView)
    case unchanged
    /// Post `resync`: the engine sends the whole view again
    case resync
  }

  public private(set) var views = SessionViews()
  private var resyncGeneration: UInt64?

  public init() {}

  public mutating func receive(_ message: HostMsg) -> Outcome {
    switch message {
    case .initState(let state):
      resyncGeneration = nil
      return .show(views.reset(active: state.active))
    case .session(let view, let evicted):
      let shown = views.whole(view)
      views.evict(evicted)
      guard let shown else { return .unchanged }
      resyncGeneration = nil
      return .show(shown)
    case .noSession:
      resyncGeneration = nil
      views.leave()
      return .show(nil)
    case .sessionPatch(let patch, let evicted):
      let outcome = views.patch(patch)
      views.evict(evicted)
      switch outcome {
      case .show(let view): return .show(view)
      case .stale: return .unchanged
      case .unknown: return askResync()
      }
    case .sessionEarlier(let chunk):
      switch views.earlier(chunk) {
      case .took(let view): return .earlier(view)
      case .stale: return .unchanged
      case .unknown: return askResync()
      }
    default:
      return .unchanged
    }
  }

  /// A recognized patch or window chunk failed to decode, so it cannot advance the held view.
  public mutating func malformedUpdate() -> Outcome { askResync() }

  private mutating func askResync() -> Outcome {
    let generation = views.selectionGeneration
    guard views.selectedId != nil, resyncGeneration != generation else { return .unchanged }
    resyncGeneration = generation
    return .resync
  }

  /// A tap on a session: its kept view at once, or nil to wait for the engine's
  public mutating func select(_ id: String, summary: SessionSummary? = nil) -> SessionView? {
    views.select(id, summary: summary)
  }

  public mutating func leave() { views.leave() }
}
