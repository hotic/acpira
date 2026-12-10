import AcpiraMarkdown
import AcpiraModels
import AcpiraSync
@testable import AcpiraUI
import CryptoKit
import Foundation
import Testing

/// Engine-backed mobile performance benchmark runner for iOS (driven by `scripts/probe/mobile-perf.mjs`).
/// Returns immediately when `ACPIRA_MOBILE_PERF_SPEC` is unset so normal `swift test` stays fast and offline.
@MainActor
struct MobilePerfBench {
  private struct Spec: Decodable {
    let scenario: String
    let caseId: String
    let proxyPort: Int
    let controlPort: Int
    let token: String
    let cwd: String
    let promptCommand: String?
    let expectedFinalTextHash: String?
    let expectedMarker: String?
    let targetSessionId: String?
    let siblingSessionId: String?
    let expectedTurnCount: Int?
    let listTargetIds: [String]?
    let outFile: String
  }

  private struct ProxyStats: Decodable {
    let upBytes: Int
    let downBytes: Int
  }

  private struct Output: Encodable {
    let wire: [String: Double]
    let pipeline: [String: Double]?
    let stage: [String: Double]?
    let correctnessAssertions: [String: Bool]
  }

  @Test func runIfConfigured() async throws {
    guard let specPath = ProcessInfo.processInfo.environment["ACPIRA_MOBILE_PERF_SPEC"], !specPath.isEmpty else {
      return
    }
    let data = try Data(contentsOf: URL(filePath: specPath))
    let spec = try JSONDecoder().decode(Spec.self, from: data)
    let output: Output
    switch spec.scenario {
    case "stream-append", "stream-interact":
      output = try await runStream(spec)
    case "history-open":
      output = try await runHistory(spec)
    case "session-list":
      output = try await runSessionList(spec)
    default:
      throw NSError(domain: "MobilePerfBench", code: 1, userInfo: [NSLocalizedDescriptionKey: "Unknown scenario \(spec.scenario)"])
    }
    let encoded = try JSONEncoder().encode(output)
    try encoded.write(to: URL(filePath: spec.outFile), options: .atomic)
  }

  // MARK: - Helpers

  private func proxyCall(_ port: Int, _ path: String) async throws -> ProxyStats {
    let url = URL(string: "http://127.0.0.1:\(port)\(path)")!
    let (data, _) = try await URLSession.shared.data(from: url)
    return try JSONDecoder().decode(ProxyStats.self, from: data)
  }

  private func sha256Hex(_ text: String) -> String {
    let digest = SHA256.hash(data: Data(text.utf8))
    return digest.map { String(format: "%02x", $0) }.joined()
  }

  private func quantile(_ values: [Double], _ q: Double) -> Double {
    guard !values.isEmpty else { return 0 }
    let sorted = values.sorted()
    let at = Double(sorted.count - 1) * q
    let lo = Int(floor(at))
    let hi = Int(ceil(at))
    return sorted[lo] + (sorted[hi] - sorted[lo]) * (at - Double(lo))
  }

  private func collectReplyText(_ view: SessionView?) -> String {
    guard let last = view?.turns.last, case .agent(let turn) = last else { return "" }
    return turn.blocks.compactMap { if case .text(let tb) = $0 { tb.markdown } else { nil } }.joined()
  }

  private func waitUntil(timeoutSeconds: Double = 60, _ condition: () -> Bool) async throws {
    let deadline = ContinuousClock.now + .seconds(timeoutSeconds)
    while ContinuousClock.now < deadline {
      if condition() { return }
      try await Task.sleep(for: .milliseconds(5))
    }
    throw NSError(domain: "MobilePerfBench", code: 2, userInfo: [NSLocalizedDescriptionKey: "Timed out waiting for condition"])
  }

  /// Observing transport wrapper to count resync requests and capture raw wire frames for exact decode+apply timing.
  private final class SpyTransport: EngineTransport, @unchecked Sendable {
    let inner: WebSocketTransport
    private let lock = NSLock()
    private var resyncCount = 0
    private var resyncSessionsCount = 0
    private var capturing = false
    private var capturedLines: [Data] = []

    init(port: Int, token: String) {
      inner = WebSocketTransport(port: port, token: token)
    }

    func resetCounts(capture: Bool = false) {
      lock.lock()
      resyncCount = 0
      resyncSessionsCount = 0
      capturing = capture
      capturedLines.removeAll(keepingCapacity: true)
      lock.unlock()
    }

    func stopCapture() -> [Data] {
      lock.lock(); defer { lock.unlock() }
      capturing = false
      let out = capturedLines
      capturedLines.removeAll(keepingCapacity: false)
      return out
    }

    func counts() -> (resync: Int, resyncSessions: Int) {
      lock.lock(); defer { lock.unlock() }
      return (resyncCount, resyncSessionsCount)
    }

    func frames() -> AsyncThrowingStream<String, Error> {
      let base = inner.frames()
      return AsyncThrowingStream { continuation in
        let task = Task {
          do {
            for try await frame in base {
              self.recordFrame(frame)
              continuation.yield(frame)
            }
            continuation.finish()
          } catch {
            continuation.finish(throwing: error)
          }
        }
        continuation.onTermination = { _ in task.cancel() }
      }
    }

    private func recordFrame(_ frame: String) {
      lock.lock()
      let active = capturing
      lock.unlock()
      guard active else { return }
      var batch: [Data] = []
      for line in frame.utf8.split(separator: UInt8(ascii: "\n")) where !line.isEmpty {
        batch.append(Data(line))
      }
      lock.lock()
      if capturing { capturedLines.append(contentsOf: batch) }
      lock.unlock()
    }

    func send(_ text: String) async throws {
      if text.contains(#""type":"resync""#) { lock.withLock { resyncCount += 1 } }
      if text.contains(#""type":"resyncSessions""#) { lock.withLock { resyncSessionsCount += 1 } }
      try await inner.send(text)
    }

    func close() { inner.close() }
  }

  private func syncUnitAssertions() -> [String: Bool] {
    let mirrorRev = -(1 << 40)
    let baseJson = #"{"id":"s-mirror","agent":"fake","title":"M","cwd":"/tmp","status":"ready","running":true,"rev":\#(mirrorRev),"earlier":{"turns":5,"blocks":0},"turns":[{"role":"agent","blocks":[{"type":"text","markdown":"hello","streaming":true}]}]}"#
    guard let baseView = try? JSONDecoder().decode(SessionView.self, from: Data(baseJson.utf8)) else {
      return ["mirrorRev64Bit": false, "badBaseRecovery": false, "windowGuard": false]
    }
    var nextHead = baseView
    nextHead.turns = []
    nextHead.rev = mirrorRev + 1
    let patch = SessionPatch(id: "s-mirror", base: mirrorRev, view: nextHead, keep: 0,
                             turns: [.agent(AgentTurn(blocks: []))], keepBlocks: 1, blocks: [])
    let applied = applySessionPatch(baseView, patch)
    let mirrorRev64Bit = applied?.rev == mirrorRev + 1

    let badBase = SessionPatch(id: "s-mirror", base: mirrorRev + 99, view: nextHead, keep: 0,
                               turns: [.agent(AgentTurn(blocks: []))], keepBlocks: 1, blocks: [])
    let badBaseRecovery = applySessionPatch(baseView, badBase) == nil

    var wrongWindowHead = nextHead
    wrongWindowHead.earlier = ViewEarlier(turns: 2, blocks: 0)
    let mismatchPatch = SessionPatch(id: "s-mirror", base: mirrorRev, view: wrongWindowHead, keep: 0,
                                     turns: [.agent(AgentTurn(blocks: []))], keepBlocks: 1, blocks: [])
    let windowGuard = applySessionPatch(baseView, mismatchPatch) == nil
    return [
      "mirrorRev64Bit": mirrorRev64Bit,
      "badBaseRecovery": badBaseRecovery,
      "windowGuard": windowGuard,
    ]
  }

  // MARK: - Stream render simulation (uses real AcpiraUI LiveReplySplits, threadItems, StreamPacer, StreamParse)

  private func renderStreamStep(_ view: SessionView, splits: LiveReplySplits,
                                pacer: inout StreamPacer, parse: StreamParse,
                                simTime: inout Double) -> Double {
    let t0 = CFAbsoluteTimeGetCurrent()
    _ = splits.note(view)
    let items = threadItems(view, wholeTurns: [], liveSplits: splits)
    for item in items {
      if case .liveTail(let payload) = item.kind {
        simTime += StreamPace.standard.tick
        pacer.receive(payload.tailMarkdown, streaming: payload.streaming, now: simTime, skip: false)
        pacer.tick(now: simTime, dt: StreamPace.standard.tick)
        let visible = pacer.visible
        if !visible.isEmpty {
          _ = parse(visible)
        }
        let settledChars = pacer.settledCount
        if settledChars >= 80, !visible.isEmpty {
          let settledUTF8: Int
          if settledChars >= pacer.count {
            settledUTF8 = visible.utf8.count
          } else if let idx = visible.index(visible.startIndex, offsetBy: settledChars, limitedBy: visible.endIndex) {
            settledUTF8 = visible[..<idx].utf8.count
          } else {
            settledUTF8 = 0
          }
          if settledUTF8 >= 64 {
            let dropped = splits.tryFreeze(
              turnIndex: payload.index, textIndex: payload.textIndex,
              expectedCommittedUTF8: payload.committedUTF8, tailMarkdown: payload.tailMarkdown,
              settledTailUTF8: settledUTF8, images: payload.images
            )
            if dropped > 0 {
              pacer.dropPrefix(dropped)
              parse.reset()
            }
          }
        }
      }
    }
    return (CFAbsoluteTimeGetCurrent() - t0) * 1000.0
  }

  private func renderSettledView(_ view: SessionView, splits: LiveReplySplits, inspectHead: Bool = false) -> (ms: Double, parsedCount: Int) {
    let t0 = CFAbsoluteTimeGetCurrent()
    let items = threadItems(view, wholeTurns: [], liveSplits: splits)
    // Exercise visible viewport agent/reply rows' Markdown parsing (tail 6 on open/warm-switch, head 4 after loadEarlier).
    let replyItems = items.filter {
      switch $0.kind {
      case .agent, .replyPiece: return true
      default: return false
      }
    }
    let visible = inspectHead ? Array(replyItems.prefix(4)) : Array(replyItems.suffix(6))
    var parsedCount = 0
    for item in visible {
      switch item.kind {
      case .agent(let turn, _, _, _, _, _, _, let subagents, let cut, _):
        let texts = replyTexts(turn, subagents: subagents)
        let slices = replySlices(texts, cut)
        for sl in slices { parsedCount += sl.segments.count }
      case .replyPiece(let segments, _, _, _):
        parsedCount += segments.count
      default:
        break
      }
    }
    return ((CFAbsoluteTimeGetCurrent() - t0) * 1000.0, parsedCount)
  }

  // MARK: - Scenarios

  private func runStream(_ spec: Spec) async throws -> Output {
    let spy = SpyTransport(port: spec.proxyPort, token: spec.token)
    let link = EngineLink(transport: spy, language: "en", blobBase: "http://127.0.0.1:\(spec.proxyPort)/blobs")
    let model = AppModel(link: link, options: LaunchOptions.current(["app"]))
    defer { link.client.stop() }

    try await waitUntil { model.synced }
    model.post(.newSession(agent: "fake", cwd: spec.cwd))
    try await waitUntil { !model.summaries.isEmpty }
    let sid = model.summaries[0].id
    model.open(sid)
    try await waitUntil { model.views[sid]?.status == .ready }

    let splits = LiveReplySplits()
    var pacer = StreamPacer(streaming: true)
    let parse = StreamParse()
    var simTime = 1.0
    var interactTurnIdx: Int? = nil
    if spec.scenario == "stream-interact" {
      // Seed one settled older turn (thought + text) before measuring so mid-stream interaction targets a real hidden/collapsible turn.
      model.send(sid, text: "default", attachments: [])
      try await waitUntil {
        guard let v = model.views[sid], !v.running, v.turns.count >= 2 else { return false }
        if case .agent = v.turns.last { return true }
        return false
      }
      if let v = model.views[sid] {
        interactTurnIdx = v.turnBase + v.turns.count - 1
      }
    }

    // Reset wire proxy counters right before sending the perf prompt.
    _ = try await proxyCall(spec.controlPort, "/reset")
    let baseView = model.views[sid]
    spy.resetCounts(capture: true)

    let prompt = spec.promptCommand ?? ""
    let marker = spec.expectedMarker ?? ""
    model.send(sid, text: prompt, attachments: [])

    var lastRev = model.views[sid]?.rev ?? -1
    var renderSamples: [Double] = []
    var interactSamples: [Double] = []
    var pushCounter = 0
    var streamSettled = false
    let reveal = TurnReveal()
    let deadline = ContinuousClock.now + .seconds(90)
    while ContinuousClock.now < deadline {
      if let view = model.views[sid], (view.rev ?? -1) != lastRev {
        lastRev = view.rev ?? -1
        renderSamples.append(renderStreamStep(view, splits: splits, pacer: &pacer, parse: parse, simTime: &simTime))
        pushCounter += 1
        // For stream-interact, execute real product UI toggles on the older settled turn and active exchange, asserting visible change.
        if spec.scenario == "stream-interact", let olderIdx = interactTurnIdx, pushCounter % 10 == 0,
           (view.turnBase + view.turns.count - 1) > olderIdx,
           olderIdx >= view.turnBase, (olderIdx - view.turnBase) < view.turns.count,
           case .agent(let olderTurn) = view.turns[olderIdx - view.turnBase] {
          let ti0 = CFAbsoluteTimeGetCurrent()
          let beforeItems = threadItems(view, preOpen: [], wholeTurns: [], liveSplits: splits)
          let beforeTail = beforeItems.last
          let beforeReveal = reveal.index
          reveal.toggle(olderIdx)
          let afterItems = threadItems(view, preOpen: [.fold, .thought], wholeTurns: [], liveSplits: splits)
          let afterTail = afterItems.last
          let afterReveal = reveal.index
          let shown = displayTurn(olderTurn, absorbed: absorbedNotices(olderTurn))
          let split = splitCodexBlocks(shown.blocks)
          let expandedSteps = groupProcess(visibleSteps(split.process, hiding: []))
          let collapsedSteps = groupProcess(visibleSteps(split.process, hiding: [.thought]))
          let restoredSteps = groupProcess(visibleSteps(split.process, hiding: []))
          reveal.toggle(olderIdx)
          let restoredReveal = reveal.index
          if let bt = beforeTail, let at = afterTail,
             beforeReveal == nil, afterReveal == olderIdx, restoredReveal == nil,
             !bt.preOpen.contains(.fold), at.preOpen.contains(.fold), bt != at,
             !expandedSteps.isEmpty, collapsedSteps.count < expandedSteps.count, restoredSteps.count == expandedSteps.count {
            interactSamples.append((CFAbsoluteTimeGetCurrent() - ti0) * 1000.0)
          }
        }
        if !view.running && collectReplyText(view).contains(marker) {
          streamSettled = true
          break
        }
      }
      try await Task.sleep(for: .milliseconds(2))
    }
    if !streamSettled {
      throw NSError(domain: "MobilePerfBench", code: 3, userInfo: [NSLocalizedDescriptionKey: "Stream did not settle within 90s"])
    }

    // Flush final settled pass if stream finished.
    if let finalView = model.views[sid] {
      renderSamples.append(renderStreamStep(finalView, splits: splits, pacer: &pacer, parse: parse, simTime: &simTime))
    }

    let rawLines = spy.stopCapture()
    let wire = try await proxyCall(spec.controlPort, "/stats")
    let finalText = collectReplyText(model.views[sid])
    let hashOk = sha256Hex(finalText) == (spec.expectedFinalTextHash ?? "")
    let counts = spy.counts()

    // Time exact JSONDecoder + SessionFeed apply cost over the real wire frames captured during the stream.
    let decoder = JSONDecoder()
    var decodeSamples: [Double] = []
    var shadowFeed = SessionFeed()
    if let baseView { _ = shadowFeed.receive(.session(session: baseView, evicted: nil)) }
    for line in rawLines {
      let t0 = CFAbsoluteTimeGetCurrent()
      if let envelope = try? decoder.decode(SidecarMsg.self, from: line),
         case .hostMessage(_, let host) = envelope {
        switch host {
        case .session, .sessionPatch:
          _ = shadowFeed.receive(host)
          decodeSamples.append((CFAbsoluteTimeGetCurrent() - t0) * 1000.0)
        default:
          break
        }
      }
    }
    var assertions: [String: Bool] = [
      "finalTextHash": hashOk,
      "tailMarker": finalText.contains(marker),
      "noUnexpectedResync": counts.resync == 0,
    ]
    if spec.scenario == "stream-append" {
      for (k, v) in syncUnitAssertions() { assertions[k] = v }
    }
    if spec.scenario == "stream-interact" {
      assertions["interactionExecuted"] = interactSamples.count >= 5
    }

    var pipeline: [String: Double] = [
      "pushCount": Double(renderSamples.count),
      "decodeApplyTotalMs": decodeSamples.reduce(0, +),
      "decodeApplyP95Ms": quantile(decodeSamples, 0.95),
      "renderWorkTotalMs": renderSamples.reduce(0, +),
      "renderWorkP95Ms": quantile(renderSamples, 0.95),
      "renderWorkMaxMs": renderSamples.max() ?? 0,
      "resyncCount": Double(counts.resync),
    ]
    if spec.scenario == "stream-interact" {
      pipeline["interactCount"] = Double(interactSamples.count)
      pipeline["interactP95Ms"] = quantile(interactSamples, 0.95)
    }

    return Output(
      wire: ["downBytes": Double(wire.downBytes), "upBytes": Double(wire.upBytes)],
      pipeline: pipeline,
      stage: nil,
      correctnessAssertions: assertions
    )
  }

  private func runHistory(_ spec: Spec) async throws -> Output {
    let spy = SpyTransport(port: spec.proxyPort, token: spec.token)
    let link = EngineLink(transport: spy, language: "en", blobBase: "http://127.0.0.1:\(spec.proxyPort)/blobs")
    let model = AppModel(link: link, options: LaunchOptions.current(["app"]))
    defer { link.client.stop() }

    try await waitUntil { model.synced && model.summaries.count >= 2 }
    let targetId = spec.targetSessionId!
    let siblingId = spec.siblingSessionId!
    let splits = LiveReplySplits()

    _ = try await proxyCall(spec.controlPort, "/reset")
    spy.resetCounts()
    let tCold0 = CFAbsoluteTimeGetCurrent()
    model.open(targetId)
    try await waitUntil { (model.views[targetId]?.turns.count ?? 0) > 0 }
    let coldView = model.views[targetId]!
    let coldPass = renderSettledView(coldView, splits: splits, inspectHead: false)
    let coldRenderMs = coldPass.ms
    let coldOpenMs = (CFAbsoluteTimeGetCurrent() - tCold0) * 1000.0
    let coldWire = try await proxyCall(spec.controlPort, "/stats")

    let tailText = collectReplyText(coldView)
    let earlierPresent = coldView.earlier.map { $0.turns > 0 || $0.blocks > 0 } ?? false
    let lastGlobalIdx = coldView.turnBase + coldView.turns.count - 1
    let globalTurnIndexOk = lastGlobalIdx == (spec.expectedTurnCount ?? -1) - 1
    var visibleParsedOk = coldPass.parsedCount > 0

    var earlierTimes: [Double] = []
    for _ in 0..<3 {
      guard let cur = model.views[targetId], cur.earlier != nil else { break }
      let prevTurns = cur.turns.count
      let prevBlocks = cur.earlier?.blocks ?? 0
      let t0 = CFAbsoluteTimeGetCurrent()
      model.loadEarlier(targetId)
      try await waitUntil {
        guard let next = model.views[targetId] else { return false }
        return next.turns.count > prevTurns || (next.earlier?.blocks ?? 0) < prevBlocks || next.earlier == nil
      }
      if let updated = model.views[targetId] {
        let ep = renderSettledView(updated, splits: splits, inspectHead: true)
        if ep.parsedCount <= 0 { visibleParsedOk = false }
      }
      earlierTimes.append((CFAbsoluteTimeGetCurrent() - t0) * 1000.0)
    }

    // Switch to sibling, then back to target (warm switch via SessionViews cache).
    model.open(siblingId)
    try await waitUntil { (model.views[siblingId]?.turns.count ?? 0) > 0 }

    _ = try await proxyCall(spec.controlPort, "/reset")
    let resyncBeforeWarm = spy.counts().resync
    let tWarm0 = CFAbsoluteTimeGetCurrent()
    model.open(targetId)
    // Wait briefly for engine's catch-up patch/session reply to settle.
    try await waitUntil { model.views[targetId] != nil && link.feed.views.catchingUp == nil }
    if let warmView = model.views[targetId] {
      let wp = renderSettledView(warmView, splits: splits, inspectHead: false)
      if wp.parsedCount <= 0 { visibleParsedOk = false }
    }
    let warmSwitchMs = (CFAbsoluteTimeGetCurrent() - tWarm0) * 1000.0
    let warmWire = try await proxyCall(spec.controlPort, "/stats")
    let totalResyncs = spy.counts().resync

    return Output(
      wire: ["coldOpenBytes": Double(coldWire.downBytes), "warmSwitchBytes": Double(warmWire.downBytes)],
      pipeline: nil,
      stage: [
        "coldOpenMs": coldOpenMs,
        "renderWorkMs": coldRenderMs,
        "warmSwitchMs": warmSwitchMs,
        "loadEarlierP95Ms": quantile(earlierTimes, 0.95),
        "warmResyncCount": Double(totalResyncs - resyncBeforeWarm),
      ],
      correctnessAssertions: [
        "tailMarker": tailText.contains(spec.expectedMarker ?? ""),
        "earlierWindowPresent": earlierPresent,
        "globalTurnIndex": globalTurnIndexOk,
        "visibleParsed": visibleParsedOk,
        "noUnexpectedResync": totalResyncs == 0,
      ]
    )
  }

  private func runSessionList(_ spec: Spec) async throws -> Output {
    let spy = SpyTransport(port: spec.proxyPort, token: spec.token)
    spy.resetCounts(capture: true)
    let link = EngineLink(transport: spy, language: "en", blobBase: "http://127.0.0.1:\(spec.proxyPort)/blobs")
    let model = AppModel(link: link, options: LaunchOptions.current(["app"]))
    defer { link.client.stop() }

    try await waitUntil { model.synced && model.summaries.count == 500 }
    let initLines = spy.stopCapture()
    var initDecodeMs = 0.0
    var shadowList: [SessionSummary] = []
    var shadowRev = 0
    for line in initLines {
      let t0 = CFAbsoluteTimeGetCurrent()
      if let env = try? JSONDecoder().decode(SidecarMsg.self, from: line),
         case .hostMessage(_, let host) = env,
         case .initState(let state) = host {
        shadowList = state.sessions
        shadowRev = 0
        initDecodeMs = (CFAbsoluteTimeGetCurrent() - t0) * 1000.0
      }
    }

    func measureListBuild() -> Double {
      let t0 = CFAbsoluteTimeGetCurrent()
      let ordered = model.sortedSummaries.filter { $0.archived != true }
      let listed = model.listedProjects
      var byProject: [String: [SessionSummary]] = [:]
      for s in ordered where s.pinned != true {
        byProject[s.cwd, default: []].append(s)
      }
      var visibleCount = 0
      for cwd in listed {
        let sessions = byProject[cwd] ?? []
        let cut = sessions.count <= 6 ? sessions.count : 5
        let page = SessionListRows(sessions, cut: cut, extra: 0, activeId: nil)
        visibleCount += page.rows.count
        if page.canFold { _ = MoreSummary(page.rest, sending: model.sending) }
      }
      _ = visibleCount
      return (CFAbsoluteTimeGetCurrent() - t0) * 1000.0
    }

    var listBuildTimes: [Double] = [measureListBuild()]
    _ = try await proxyCall(spec.controlPort, "/reset")
    spy.resetCounts(capture: true)

    for id in spec.listTargetIds ?? [] {
      model.post(.pinSession(id: id, pinned: true))
      try await waitUntil { model.summaries.first(where: { $0.id == id })?.pinned == true }
      listBuildTimes.append(measureListBuild())
    }

    let patchLines = spy.stopCapture()
    var listPatchTimes: [Double] = []
    for line in patchLines {
      let t0 = CFAbsoluteTimeGetCurrent()
      if let env = try? JSONDecoder().decode(SidecarMsg.self, from: line),
         case .hostMessage(_, let host) = env,
         case .sessionsPatch(let patch) = host {
        if let next = patch.apply(to: shadowList, at: shadowRev) {
          shadowList = next
          shadowRev = patch.rev
        }
        listPatchTimes.append((CFAbsoluteTimeGetCurrent() - t0) * 1000.0)
      }
    }

    let wire = try await proxyCall(spec.controlPort, "/stats")
    let counts = spy.counts()
    let pinnedCount = model.summaries.filter { $0.pinned == true }.count

    return Output(
      wire: ["listPatchBytes": Double(wire.downBytes)],
      pipeline: nil,
      stage: [
        "initDecodeMs": initDecodeMs,
        "listPatchP95Ms": quantile(listPatchTimes, 0.95),
        "listBuildP95Ms": quantile(listBuildTimes, 0.95),
      ],
      correctnessAssertions: [
        "sessionCount500": model.summaries.count == 500,
        "noUnexpectedResync": counts.resyncSessions == 0,
        "listParity": pinnedCount == 15,
      ]
    )
  }
}
