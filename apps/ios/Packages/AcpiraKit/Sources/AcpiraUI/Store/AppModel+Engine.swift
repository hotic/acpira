import AcpiraDesign
import AcpiraModels
import AcpiraSync
import Foundation
import os

// AppModel against a live engine: the pushes it applies and the actions it posts. Mirrors what packages/ui/App.tsx does
// with the same messages; the demo's local stand-ins stay in AppModel.swift.

extension AppModel {
  var live: Bool { link != nil }

  /// What the screens show is the engine's own, pushed over a wire that is up: false from a wire's end until the next
  /// one's init replaces what the screens carried over (the demo is always current)
  var current: Bool { link == nil || (!ended && (!resumed || synced)) }

  /// The loader the chat's images ask: the engine's, else the demo's (fixture blobs from the bundle)
  var media: MediaLoader { link?.media ?? .demo }

  /// Posts an action to the engine; false in the demo, where the caller acts locally
  @discardableResult
  func post(_ message: WebviewMsg) -> Bool {
    guard let link else { return false }
    // A resumed wire's view shows no session until its init and the reopen after it, and the engine refuses a session
    // action before that: it waits in the replay
    if resumed, !synced, message.replayable {
      replay.append(message.stamped())
      return true
    }
    link.client.post(message)
    return true
  }

  /// Detaches callbacks and stops the underlying client when another wire replaces this model.
  func stopLink() {
    onClosed = nil
    settleResyncWaits(false)
    link?.client.stop()
  }

  /// Says ready (queued until the view is attached) and applies every event until the wire ends
  func connect() {
    guard let link else { return }
    link.client.post(.ready(patches: true, listPatches: true, window: true, textAppends: true, subagentPatches: true))
    Task { [weak self] in
      await link.client.start()
      for await event in link.client.events {
        guard let self else { return }
        self.receive(event)
      }
    }
  }

  private func receive(_ event: EngineEvent) {
    switch event {
    case .connected(let ok):
      engineFeatures = Set(ok.features ?? [])
    case .host(let message):
      receive(message)
    case .platform(.toast(let level, let text, _)):
      show(text, icon: level == "error" ? .triangleAlert : level == "warning" ? .circleAlert : .info)
    case .platform:
      break
    case .malformedSessionUpdate(let reason):
      EngineLink.log.error("malformed session update: \(reason, privacy: .public)")
      if link?.feed.malformedUpdate() == .resync { post(.resync) }
    case .dropped(let reason):
      EngineLink.log.error("dropped \(reason, privacy: .public)")
      show(t("mobile.engine.dropped"), icon: .triangleAlert)
      // Most likely the view the chat on screen waits for: the toast goes, so its wait page keeps the sentence. A view
      // that does arrive takes the page over anyway
      if let id = watching, views[id] == nil { unavailable[id] = t("mobile.engine.dropped") }
    case .incompatible(let engine):
      // The older side is the one to update
      incompatible = true
      if onClosed == nil {
        show(t(engine < SidecarProtocol.version ? "mobile.engine.updateComputer" : "mobile.engine.updateApp"), icon: .triangleAlert)
      }
    case .closed(let reason):
      EngineLink.log.notice("closed \(reason ?? "", privacy: .public)")
      ended = true
      settleResyncWaits(false)
      holdClocks()
      // A paired computer's wire has its own screens for an ended connection; the development engine gets a toast,
      // unless the version notice already said why
      if let onClosed { onClosed() } else if !incompatible {
        show(t("mobile.engine.disconnected"), icon: .unplug)
      }
    }
  }

  private func receive(_ message: HostMsg) {
    guard let link else { return }
    switch message {
    case .initState(let state):
      // The engine starts its record of what the page holds over: no ask from before is answered
      for id in Array(loadingEarlier.keys) { earlierAnswered(id) }
      earlierFills.removeAll()
      if let base = state.blobBase { link.blobBase = base }
      chatRoot = state.chats
      agents = state.agents
      accounts = state.accounts
      settings = state.settings
      engineSummaries = state.sessions
      engineListRev = 0
      summaries = state.sessions.map { pendingSummary($0, fresh: resumed) }
      if let categories = state.categories { follow(categories) }
      present(message)
      synced = true
      settleResyncWaits(true)
      // The hosts' state for the host folders; the engine pushes it again on every change
      post(.connections)
      // An empty init can reset the selection after a link or notification opened a chat. Re-select it in place,
      // as on reconnect: clearing a visible view here would unmount the composer and end any input in progress.
      if resumed || link.feed.views.selectedId != onScreenSession { reopen() }
      if resumed { flushReplay() }
    case .agents(let list):
      agents = list
    case .sessions(let list):
      engineSummaries = list
      engineListRev = 0
      summaries = list.map { pendingSummary($0) }
      settleResyncWaits(true)
    case .sessionsPatch(let patch):
      // A patch that does not fit the held list (one before it failed to decode) asks for the whole list, once
      guard let rev = engineListRev else { break }
      guard let list = patch.apply(to: engineSummaries, at: rev) else {
        engineListRev = nil
        post(.resyncSessions)
        break
      }
      engineSummaries = list
      engineListRev = patch.rev
      summaries = list.map { pendingSummary($0) }
    case .categories(let categories):
      follow(categories)
    case .connections(let hosts, _):
      let wasConnected = Set(connections.filter { $0.state == .connected }.map(\.alias))
      connections = hosts
      // When an SSH host transitions back to connected, allow a fresh controls probe for folders on that host.
      let newlyConnected = hosts.filter { $0.state == .connected && !wasConnected.contains($0.alias) }.map(\.alias)
      if !newlyConnected.isEmpty {
        for alias in newlyConnected {
          let prefix = "ssh://\(alias)/"
          probedControls = probedControls.filter { !$0.hasPrefix(prefix) }
        }
      }
    case .accounts(let list):
      accounts = list
    case .settings(let next, _):
      settings = next
    case let .controls(agent, controls, shapes, commands, cwd, modeState):
      let target = cwd.flatMap { hostControlsKey(agent, $0) } ?? agent
      if let modeState { draftModeStates[target] = modeState }
      else if !controls.isEmpty { draftModeStates.removeValue(forKey: target) }
      if let cwd, let key = hostControlsKey(agent, cwd) {
        // Keep previously known non-empty options if a transient SSH hiccup returns an empty list.
        if controls.isEmpty, let existing = hostControls[key], !existing.options.isEmpty {
          break
        }
        hostControls[key] = HostControls(options: controls, shapes: shapes, commands: commands)
        break
      }
      if !controls.isEmpty || agentControls[agent]?.isEmpty != false {
        agentControls[agent] = controls
      }
      if let shapes { agentShapes[agent] = shapes }
      if !commands.isEmpty || agentCommands[agent]?.isEmpty != false {
        agentCommands[agent] = commands
      }
    case .accountActions(let actions):
      report(actions)
    case let .sessionHits(seq, list):
      // A reply to an older query is dropped rather than mixed in
      guard seq == searchSeq else { break }
      var answer = SessionHits(query: searchQuery.text, snippets: [:])
      for hit in list where answer.snippets[hit.id] == nil {
        answer.snippets[hit.id] = hit.snippet
        answer.locations[hit.id] = hit.location
        if let summary = hit.summary { answer.summaries.append(summary) }
      }
      hits = answer
    case let .sessionMatches(seq, list, filtered):
      guard seq == searchSeq, let find = searchQuery.find else { break }
      var answer = SessionHits(query: searchQuery.text, snippets: [:], find: find, invalid: !filtered)
      for hit in list where answer.snippets[hit.id] == nil {
        answer.snippets[hit.id] = hit.snippet
        answer.literals[hit.id] = hit.matched
        answer.locations[hit.id] = hit.location
        if let summary = hit.summary { answer.summaries.append(summary) }
      }
      hits = answer
    case let .projectFile(seq, _, _, _), let .sessionChanges(seq, _), let .diffSource(seq, _), let .sessionMarkdown(seq, _, _),
         let .localDir(seq, _, _, _, _):
      answer(seq, message)
    case let .stagedFile(seq, _, _, _):
      link.stagedFile(seq, message)
    case let .providers(view, error):
      receiveProviders(view, error: error)
    case let .providerProbed(id, outcome):
      probing.removeValue(forKey: id)?.resume(returning: outcome)
    case .usage(let view):
      usageView = view
    case .session(let view, _):
      // Also the engine's answer to `loadEarlier` when it no longer knows what the page holds
      earlierAnswered(view.id)
      // A view sent afresh may fill a short thread again
      earlierFills[view.id] = nil
      let made = link.adoptNewSession(view.id)
      present(message)
      made?(view.id)
    case .sessionEarlier(let chunk):
      earlierAnswered(chunk.id)
      present(message)
    case .sessionPatch, .noSession:
      present(message)
    case let .sideChat(request, nil, nil, error):
      handoffAnswered(request, error: error)
    case let .sessionUnavailable(id, reason):
      if returningSession == id { returningSession = nil }
      if views[id] == nil { unavailable[id] = reason }
    case .terminalOutput, .terminalState:
      terminals.receive(message)
    case .imageBlob(let seq, let blob):
      link.staged(seq, blob: blob)
    case let .files(seq, files):
      fileSearch.receive(seq: seq, files: files)
    case let .editTurnResult(requestId, error):
      editAnswered(requestId, error: error)
    case let .suggestSessionTitleResult(requestId, title, error):
      // As App.tsx: an answer without a title is a refusal, with the engine's reason when it gave one
      if let title, !title.isEmpty, error == nil {
        titleAnswered(requestId, .title(title))
      } else {
        titleAnswered(requestId, .failed(error ?? t("session.suggestTitle.failed")))
      }
    case let .subagent(sessionId, subagentId, rev, running, turns, _):
      subagentFeed.receive(session: sessionId, id: subagentId, transcript: SubagentTranscript(rev: rev, running: running, turns: turns))
    case .subagentPatch(let patch):
      if let resync = subagentFeed.receive(patch: patch) { post(resync) }
    default:
      break
    }
  }

  /// The project order, sections and multi-folder metadata every project shell on the machine shares
  private func follow(_ categories: SessionCategories) {
    projectOrder = categories.projects ?? []
    removedProjects = categories.removedProjects ?? []
    sections = categories.sections ?? []
    projectMeta = categories.projectMeta ?? [:]
  }

  private func present(_ message: HostMsg) {
    guard let link else { return }
    let catchingUp = link.feed.views.catchingUp
    let known = Set(link.feed.views.kept)
    let outcome = link.feed.receive(message)
    switch outcome {
    case .show(let view?):
      let wasReturning = returningSession == view.id
      let wasCarried = carried.contains(view.id)
      let previousView = views[view.id]
      let isQuiet: Bool = switch message {
      case .initState: true
      default: !known.contains(view.id) || previousView == nil || catchingUp == view.id || wasReturning || wasCarried
      }
      if wasReturning { returningSession = nil }
      if (wasReturning || wasCarried), let previousView, previousView != view {
        catchUpTicks[view.id, default: 0] &+= 1
      }
      if isQuiet {
        liveSessions.remove(view.id)
        EntranceLedger.seed(view)
      } else {
        liveSessions.insert(view.id)
      }
      // Only the views the feed keeps stay, so a long transcript is not held past its cache bound. Filtered only when
      // one has to go, so a streamed chunk writes `views` once and its readers hear one change
      let kept = Set(link.feed.views.kept)
      // Views carried over from the wire before stay too, while the bound leaves them room; one this wire shows
      // becomes the feed's own
      if !carried.isEmpty {
        carried.removeAll { kept.contains($0) }
        let room = max(0, viewCacheEntries - kept.count)
        if carried.count > room { carried.removeFirst(carried.count - room) }
      }
      let keep = carried.isEmpty ? kept : kept.union(carried)
      if views.keys.contains(where: { !keep.contains($0) }) { views = views.filter { keep.contains($0.key) } }
      // A turn ending live in the chat on top of the screen, the app in front. A quiet view (init, a first or caught-up
      // view on this wire) only reports how a turn ended before
      if !isQuiet, !away, path.last == .chat(view.id), views[view.id]?.running == true, !view.running,
         let haptic = turnEndHaptic(view) {
        Haptics.play(haptic)
      }
      views[view.id] = view
      if unavailable[view.id] != nil { unavailable[view.id] = nil }
      // The engine's view of the chat on screen, back in the foreground: the counters run on the engine's times again
      if clockHeld != nil, !away, view.id == watching { clockHeld = nil }
      // A prompt still on its way gives up its place once the session shows the engine's copy; the ones sent after it
      // keep theirs until their own copies arrive
      if let sent = outgoing[view.id] {
        // Shown by the engine: no wire sends it again. A resend the engine refuses as a duplicate would still switch its
        // view to the session first (`flushReplay`), which reads as looking at it and clears its unread dot
        let delivered = Set(sent.delivered(in: view))
        if !delivered.isEmpty {
          link.client.delivered(delivered)
          replay.removeAll { $0.clientId.map(delivered.contains) == true }
        }
        let left = sent.left(after: view)
        if left != sent { outgoing[view.id] = left.isEmpty ? nil : left }
      }
      settleSummary(view)
    case .earlier(let view):
      // The part ahead of what a thread shows. Nothing in the session changed, so this is no live output, no turn's
      // end and no list feedback; its rows count as there all along (a running turn plays entrances for new ones)
      EntranceLedger.seed(view)
      if views[view.id] != nil { views[view.id] = view }
    case .show(nil):
      returningSession = nil
    case .unchanged:
      break
    case .resync:
      link.client.post(.resync)
    }
  }

  /// How long an ask for a session's earlier part counts as under way. The engine gives no answer when it holds no
  /// view of the session for this page and the view shows another one, and an answer can be left out on the way (the
  /// gateway's send queue): the thread then asks again on the reader's next scroll near its top
  static let earlierWait: Duration = .seconds(15)

  /// The reader scrolls near the top of a view that starts at its tail (`SessionView.earlier`): asks for the part right
  /// ahead of it, one ask at a time, and says whether this one went out. The answer is a `sessionEarlier`, or the whole
  /// `session` again
  @discardableResult func loadEarlier(_ id: String) -> Bool {
    // Only for a view this wire's engine sent: it cuts the chunk from its record of what the page holds, and has none
    // of a view carried over from the wire before
    guard let link, !ended, loadingEarlier[id] == nil, views[id]?.earlier != nil, shown(id) else { return false }
    link.client.post(.loadEarlier(sessionId: id))
    loadingEarlier[id] = Task { [weak self] in
      try? await Task.sleep(for: Self.earlierWait)
      guard !Task.isCancelled else { return }
      self?.loadingEarlier[id] = nil
    }
    return true
  }

  /// The parts a thread asks for by itself, in a row, since its view was shown or sent afresh
  static let earlierFillLimit = 4

  /// The thread is too short to scroll, so the reader has no way to scroll up to the part ahead: the thread asks by
  /// itself (`TranscriptCollectionView.short`), a few parts at most. A part can add no height at all (the steps of a
  /// finished turn sit in a closed fold), and a thread that kept asking would pull a huge turn whole, minutes on a
  /// relayed link; past the allowance it takes the reader's pull at the top (`loadEarlier`)
  func fillEarlier(_ id: String) {
    let left = earlierFills[id] ?? Self.earlierFillLimit
    guard left > 0, loadEarlier(id) else { return }
    earlierFills[id] = left - 1
  }

  private func earlierAnswered(_ id: String) {
    loadingEarlier.removeValue(forKey: id)?.cancel()
  }

  /// A new wire to the computer the screens follow (coming back from the background, a retry): they stay where they
  /// were, showing the last lists and views until this wire's init replaces them, and the drafts stay too. Before, a
  /// fresh model popped every return to an empty list until init landed. A terminal's page goes, since its shell was
  /// attached to the old wire
  func resume(from previous: AppModel) {
    agents = previous.agents
    linkedTurn = previous.linkedTurn
    // The same computer's engine, most likely the same one: what it offers stays offered until this wire's hello says
    // otherwise, instead of every feature going away and coming back within the handshake
    engineFeatures = previous.engineFeatures
    // The loader the rows hold stays theirs, with the images it keeps; its fetches go over this wire from here on
    if let was = previous.link { link?.inherit(was.media) }
    accounts = previous.accounts
    settings = previous.settings
    agentControls = previous.agentControls
    draftModeStates = previous.draftModeStates
    agentShapes = previous.agentShapes
    hostControls = previous.hostControls
    summaries = previous.summaries
    views = previous.views
    // Least recently shown first: what the wire before still carried itself, then its own feed's order
    var seen = Set<String>()
    carried = (previous.carried + (previous.link?.feed.views.kept ?? [])).filter { views[$0] != nil && seen.insert($0).inserted }
    // The replay below sends them again, so they keep reading as sent (their photos are in the loader taken over)
    outgoing = previous.outgoing
    pendingSummaries = previous.pendingSummaries
    path = Array(previous.path.prefix { if case .terminal = $0 { false } else { true } })
    addedProjects = previous.addedProjects
    projectOrder = previous.projectOrder
    removedProjects = previous.removedProjects
    sections = previous.sections
    projectMeta = previous.projectMeta
    chatRoot = previous.chatRoot
    connections = previous.connections
    usageView = previous.usageView
    hits = previous.hits
    openProjects = previous.openProjects
    settingsOpen = previous.settingsOpen
    shared = previous.shared
    drafts = previous.drafts
    newDrafts = previous.newDrafts
    // What the wire before may not have delivered (a prompt sent as the network moved), and anything it had still
    // waiting for its own init; the engine runs each clientId once, so a resend that did arrive changes nothing
    replay = previous.replay + (previous.link?.client.unsent() ?? [])
    away = previous.away
    clockHeld = previous.clockHeld
    resumed = true
  }

  /// A chat opens itself on appear, which a screen carried over never repeats. In the background it waits for the way back.
  private func reopen() {
    guard !away, let id = onScreenSession else { return }
    open(id, preserveView: true)
  }

  /// The chat the stack shows, or the nearest one under the page on top
  private var onScreenSession: String? { path.reversed().lazy.compactMap(\.session).first }

  /// Sends the held session actions in order, after the reopen. An action for a session off screen switches the view
  /// to it first and back after, since the engine acts only on the session the view shows
  private func flushReplay() {
    let held = replay
    replay = []
    let shown = watching
    for message in held {
      guard let target = message.sessionTarget, target != shown else {
        post(message)
        continue
      }
      post(.selectSession(id: target))
      post(message)
      // Back to what the screen shows; with no chat on screen the view must not stay on the target as if watching it
      post(shown.map { .selectSession(id: $0) } ?? .deselectSession(id: target))
    }
  }

  /// The chat the engine's view should count as watched: the one on screen (or under the page on top), none while the
  /// list is on top or the app is in the background
  private var watchable: String? { away ? nil : onScreenSession }

  /// The stack changed or the app went to the background: a chat that left the screen is no longer watched from this
  /// view, so a turn ending there gets its unread dot. The view used to keep the last chat opened, under the list and in
  /// the background alike. A chat coming on screen selects itself (`open`); `back` selects the one on screen again on
  /// the way back from the background, whose view may have moved on meanwhile
  func syncWatching(back: Bool = false) {
    guard let link, !resumed || synced else { return }
    let want = watchable
    if let was = watching, was != want {
      watching = nil
      if returningSession == was { returningSession = nil }
      if link.feed.views.selectedId == was { link.feed.leave() }
      link.client.post(.deselectSession(id: was))
    }
    guard back, let want, watching == nil else { return }
    open(want, preserveView: true)
    // The engine drops the observed child with its session: the inspector on screen follows it again
    if let again = subagentFeed.renewal(session: want) { link.client.post(again) }
  }

  /// The app went to the background (true) or came back
  func setAway(_ now: Bool) {
    guard now != away else { return }
    away = now
    if now { holdClocks() }
    syncWatching(back: !now)
  }

  /// The screens stop following the engine live: running counters stand at this moment (`clockHeld`)
  private func holdClocks() {
    if live, clockHeld == nil { clockHeld = Date() }
  }

  /// The session's view came on this wire and is no longer waiting on a foreground catch-up reply: a view carried over
  /// from the wire before or preserved across a foreground return waits for the engine to show it again
  func shown(_ id: String) -> Bool {
    views[id] != nil && returningSession != id && (link.map { $0.feed.views.kept.contains(id) } ?? true)
  }

  /// A chat came on screen: its kept view at once, and the engine switches the view to it.
  /// `preserveView` keeps an already-visible view on screen in `syncing` state across a foreground return or reconnect
  /// instead of blanking to a loading spinner while the catch-up reply is in flight.
  func open(_ id: String, preserveView: Bool = false) {
    earlierFills[id] = nil
    if runs[id] == nil, let current = views[id] {
      liveSessions.remove(id)
      EntranceLedger.seed(current)
    }
    guard let link else { return }
    // A new pick is a new try
    if unavailable[id] != nil { unavailable[id] = nil }
    if returningSession != id { returningSession = nil }
    if let kept = link.feed.select(id, summary: summary(id)) {
      liveSessions.remove(id)
      EntranceLedger.seed(kept)
      // Usually the view already shown: an equal write would still redraw the chat in the middle of its push
      if views[id] != kept { views[id] = kept }
      if preserveView, views[id] != nil { returningSession = id }
    } else if views[id] != nil {
      if preserveView || returningSession == id || !synced || carried.contains(id) {
        // Keep the on-screen view visible in syncing state until the catch-up reply lands instead of blanking.
        returningSession = id
      } else {
        // Same-wire stale preview opened from the list: wait for the fresh view.
        views[id] = nil
      }
    }
    watching = id
    link.client.post(.selectSession(id: id))
  }

  /// The engine makes the session and shows it on this view; the controls picked on the new-session screen are set on
  /// it, the first prompt follows, and its chat replaces the new-session screen
  /// agent: nil starts the engine's default agent; `opened` runs once its chat is on screen (`-start` with `-subagent`)
  func engineNewSession(agent: AgentId?, cwd: String, controls: SessionControls? = nil, text: String,
                        attachments: [Attachment] = [], opened: (() -> Void)? = nil) {
    guard let link else { return }
    link.awaitNewSession { [weak self] id in
      guard let self else { return }
      if let controls, let made = self.views[id]?.controls { self.apply(controls, over: made, to: id) }
      self.send(id, text: text, attachments: attachments)
      if case .new? = self.path.last { self.path[self.path.count - 1] = .chat(id) } else { self.path.append(.chat(id)) }
      opened?()
    }
    let start = agent ?? ""
    // A chat gets a fresh folder of its own from the engine; an engine that is no project shell ignores the flag and
    // starts it in its default folder
    let settings = controls.map(captureTurnSettings)
    if startsChat(cwd) {
      post(.newSession(agent: start.isEmpty ? nil : start, chat: true, settings: settings))
    } else {
      post(.newSession(agent: start.isEmpty ? nil : start, cwd: cwd.isEmpty ? nil : cwd, settings: settings))
    }
  }

  /// Older engines ignore `newSession.settings`: replay differences against the session they made.
  private func apply(_ picked: SessionControls, over made: SessionControls, to id: String) {
    if let mode = picked.modeId, mode != made.modeId, made.modes.contains(where: { $0.id == mode }) {
      post(.setMode(sessionId: id, id: mode))
    }
    let modelChanged = picked.options.contains { option in
      isModelControl(option) && option.value != made.options.first(where: { $0.id == option.id })?.value
    }
    for option in picked.options {
      guard let value = option.value else { continue }
      let now = made.options.first(where: { $0.id == option.id })
      // A model switch can reset an equal effort or introduce a control absent at startup. Replay the draft's picks
      // after the model, not just differences against the old model; the engine validates them against the new one.
      guard modelChanged || (now != nil && now?.value != value) else { continue }
      post(.setConfig(sessionId: id, configId: option.id, value: value))
    }
  }

  /// An account import that ended without a login: a toast says why (the engine toasts a success itself). Only a change
  /// of state speaks, as every push repeats the actions the engine still keeps
  private func report(_ actions: [AccountAction]) {
    for action in actions where action.via == .import {
      let key = "\(action.agent)/\(action.via.rawValue)"
      guard actionStates.updateValue(action.status, forKey: key) != action.status else { continue }
      let name = agent(action.agent).name
      switch action.status {
      case .missing: show(t("mobile.account.missing", ["agent": name]), icon: .circleAlert)
      case .error: show(action.error ?? t("mobile.account.failed", ["agent": name]), icon: .triangleAlert)
      default: break
      }
    }
  }

  /// Asks the engine for a fresh session list and awaits the next `.initState` or `.sessions` push, settling early on
  /// wire close, cancellation, or timeout `limit`.
  @discardableResult
  func resyncSessions(within limit: Duration = .seconds(3)) async -> Bool {
    guard link != nil, live, !ended else { return false }
    let id = UUID()
    let timeout = Task { @MainActor [weak self] in
      try? await Task.sleep(for: limit)
      self?.settleResyncWait(id, false)
    }
    defer { timeout.cancel() }
    return await withTaskCancellationHandler {
      await withCheckedContinuation { done in
        if Task.isCancelled || ended {
          done.resume(returning: false)
          return
        }
        resyncWaits[id] = done
        post(.resyncSessions)
      }
    } onCancel: {
      Task { @MainActor [weak self] in
        self?.settleResyncWait(id, false)
      }
    }
  }

  private func settleResyncWait(_ id: UUID, _ ok: Bool) {
    resyncWaits.removeValue(forKey: id)?.resume(returning: ok)
  }

  private func settleResyncWaits(_ ok: Bool) {
    guard !resyncWaits.isEmpty else { return }
    let pending = resyncWaits
    resyncWaits.removeAll()
    for done in pending.values { done.resume(returning: ok) }
  }

  /// The engine forks and shows the fork on this view; `open` navigates to it (default: push over the source). `turn`
  /// counts from the session's first turn (nil forks from the last forkable reply). `agent` is the picker result,
  /// including the source agent when it was chosen explicitly.
  func engineFork(_ id: String, through turn: Int? = nil, agent: AgentId? = nil, branch: Bool = false, open: ((String) -> Void)? = nil) {
    guard let link else { return }
    link.awaitNewSession { [weak self] fork in
      if let open { open(fork) } else { self?.path.append(.chat(fork)) }
      self?.show(t("mobile.forked"), icon: .gitBranch)
    }
    post(.forkSession(sessionId: id, turnIndex: turn, agent: agent, branch: branch ? true : nil))
  }
}
