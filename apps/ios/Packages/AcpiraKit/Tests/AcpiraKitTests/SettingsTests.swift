import AcpiraModels
import Foundation
import JavaScriptCore
import SwiftUI
import Testing
@testable import AcpiraUI

// The engine settings the phone edits: the model menus' hidden families (cases from packages/shared/test/modelCatalog.test.ts
// and models.test.ts, so the phone and the desktop read one `hiddenOptions` alike) and the agent switches and order

@Suite @MainActor struct ModelVisibilityTests {
  private func options(_ names: [String]) -> [SessionOption] { names.map { SessionOption(id: $0, name: $0) } }
  private func sourced(_ id: String, _ name: String, _ source: String, _ kind: String) -> SessionOption {
    var o = SessionOption(id: id, name: name)
    o.source = SessionOption.Source(id: source, name: source, kind: kind)
    return o
  }

  @Test func familyKeysAreTheDesktopsJSONKeys() {
    let families = ModelCatalog.group([sourced("gw/k3", "K3", "asgard/gw", "custom"), SessionOption(id: "k2", name: "K2")])
    #expect(families.map(\.key) == [#"["asgard/gw","K3"]"#, "K2"])
    #expect(families[0].sourceKind == "custom")
  }

  @Test func newestReleaseOfEachSeriesComesFirst() {
    let families = ModelCatalog.group(options(["Claude Opus 5", "GLM-5.2", "Claude Opus 5.5", "Kimi K2.7", "GLM-5.3", "Kimi K3"]))
    #expect(ModelCatalog.prioritize(families).map(\.name) == ["Claude Opus 5.5", "GLM-5.3", "Kimi K3", "Claude Opus 5", "GLM-5.2", "Kimi K2.7"])
    #expect(ModelCatalog.prioritize(ModelCatalog.group(options(["Opus 5.9", "Automatic", "Opus 5.10", "Qwen 8B", "Qwen 32B"]))).map(\.name)
      == ["Opus 5.10", "Automatic", "Qwen 8B", "Qwen 32B", "Opus 5.9"])
    #expect(ModelCatalog.prioritize(ModelCatalog.group(options(["claude-opus-4-6", "claude-opus-4-8"])))[0].name == "claude-opus-4-8")
    let bySource = ModelCatalog.group([
      sourced("official-old", "Claude Opus 5", "official", "official"), sourced("gateway-new", "Claude Opus 5.5", "gateway", "custom"),
      sourced("official-new", "Claude Opus 5.5", "official", "official"),
    ])
    #expect(ModelCatalog.prioritize(bySource).map { $0.variants[0].id } == ["official-new", "gateway-new", "official-old"])
  }

  @Test func searchMatchesNameSourceAndVariantId() {
    let families = ModelCatalog.group([sourced("asgard/opus-max", "Claude Opus 5.5 Max", "asgard", "custom"), SessionOption(id: "auto", name: "Automatic")])
    #expect(ModelCatalog.filter(families, query: " ASGARD opus ").map(\.key) == [families[0].key])
    #expect(ModelCatalog.filter(families, query: "opus-max").map(\.key) == [families[0].key])
    #expect(ModelCatalog.filter(families, query: "unmatched").isEmpty)
    #expect(ModelCatalog.filter(families, query: "  ").count == 2)
  }

  @Test func bulkSwitchKeepsUnknownEntriesAndTheCurrentValue() {
    let choices = options(["Claude Opus 5 Low", "Claude Opus 5 Max", "GLM-5.3"])
    let families = ModelCatalog.group(choices)
    let hidden = ModelCatalog.setAllVisible(families, hidden: ["absent-model"], visible: false)
    #expect(families.allSatisfy { ModelCatalog.hidden($0, in: hidden) })
    #expect(ModelCatalog.visibleOptions(choices, hidden: hidden, current: choices[0].id) == [choices[0]])
    #expect(ModelCatalog.setAllVisible(families, hidden: hidden, visible: true) == ["absent-model"])
  }

  @Test func legacyNameOnlyEntriesSplitPerSource() {
    let kimi = [sourced("kimi-code/k3", "K3", "kimi-code", "official"), sourced("asgard/kimi-k3", "K3", "asgard", "custom")]
    let families = ModelCatalog.group(kimi)
    #expect(families.allSatisfy { ModelCatalog.hidden($0, in: ["K3"]) })
    let hidden = ModelCatalog.setVisible(kimi, hidden: ["K3"], key: families[1].key, show: true)
    #expect(hidden == [families[0].key])
    #expect(ModelCatalog.visibleOptions(kimi, hidden: hidden, current: nil).map(\.id) == ["asgard/kimi-k3"])
    #expect(ModelCatalog.setAllVisible(families, hidden: ["K3"], visible: true).isEmpty)
  }

  @Test func theModelsPageSplitsOfficialFromCustom() {
    var control = ConfigControl(id: "model", name: "Model", category: "model", type: "select",
                                options: [sourced("o/k3", "K3", "official", "official"), sourced("g/k3", "K3", "gw", "custom"), SessionOption(id: "auto", name: "Auto")])
    control.value = "o/k3"
    let effort = ConfigControl(id: "effort", name: "Effort", category: "thought_level", type: "select", options: options(["low", "high"]))
    // Permission levels, Fast selects and sidekick controls are composer controls, not model families
    let approval = ConfigControl(id: "approval", name: "Approval", category: "_permission_mode", type: "select", options: options(["ask", "full"]))
    let speed = ConfigControl(id: "speed", name: "Speed", category: "model_config", type: "select", options: options(["standard", "fast"]))
    let sidekick = ConfigControl(id: "sidekick", name: "Sidekick", category: "_sidekick", type: "select", options: options(["none", "g/k3"]))
    let sidekickEffort = ConfigControl(id: "sidekick_effort", name: "Sidekick effort", category: "_sidekick_effort", type: "select", options: options(["low", "high"]))
    let catalogs = ModelSettings.catalogs([control, effort, approval, speed, sidekick, sidekickEffort]) ?? []
    #expect(catalogs.map(\.control.id) == ["model"])
    let groups = ModelSettings.groups(catalogs, query: "")
    #expect(groups.map(\.key) == ["model:official", "model:custom", "model:other"])
    #expect(groups.map { $0.rows.count } == [1, 1, 1])
    #expect(ModelSettings.count([control], hidden: ["model": [catalogs[0].families[0].key]])! == (shown: 2, total: 3))
  }
}

@Suite @MainActor struct EngineSettingsTests {
  private func model() -> AppModel {
    AppModel(options: LaunchOptions(fixture: "showcase", theme: nil, motion: false, locale: "en", screen: "list"))
  }

  @Test func agentsSwitchOffAndReorderLikeTheDesktop() throws {
    let m = model()
    let ids = m.agents.map(\.id)
    try #require(ids.count >= 2)
    m.setAgentEnabled(ids[0], false)
    #expect(m.settings?.disabledAgents == [ids[0]])
    #expect(m.agent(ids[0]).disabled == true)
    #expect(!launchable(m.agents).contains { $0.id == ids[0] })
    // The default that was switched off reads as the agent new sessions fall back to
    if let settings = m.settings, settings.defaultAgent == ids[0] {
      #expect(pickDefaultAgent(m.agents, settings.defaultAgent) != ids[0])
    }
    m.setAgentEnabled(ids[0], true)
    #expect(m.settings?.disabledAgents == [])
    m.moveAgents(from: IndexSet(integer: 0), to: ids.count)
    #expect(m.settings?.agentOrder == Array(ids.dropFirst()) + [ids[0]])
    #expect(m.agents.map(\.id).last == ids[0])
  }

  @Test func theLastAgentOnStaysOn() {
    let m = model()
    let ids = m.agents.map(\.id)
    // An agent not installed on that computer starts nothing, so it is not the one that stays
    let last = m.agents.last { $0.available != false }?.id
    for id in ids { m.setAgentEnabled(id, false) }
    #expect(launchable(m.agents).map(\.id) == [last])
  }

  @Test func hiddenModelsDropEmptyEntries() {
    let m = model()
    m.setHidden("claude", control: "model", ["a"])
    #expect(m.settings?.hiddenOptions == ["claude": ["model": ["a"]]])
    m.setHidden("claude", control: "model", [])
    #expect(m.settings?.hiddenOptions == [:])
  }
}

// The composer's model chip lists what the settings left visible, the model in use whatever its family
@Suite @MainActor struct HiddenModelChipTests {
  @Test func hiddenFamiliesLeaveTheChipButNotTheCurrentModel() {
    let control = ConfigControl(id: "model", name: "Model", category: "model", type: "select",
                                options: ["Kimi K3", "GLM-5.3", "Opus 5.5"].map { SessionOption(id: $0, name: $0) }, value: "GLM-5.3")
    let controls = SessionControls(options: [control])
    let all = ModelChoices(controls: controls, onSetConfig: { _, _ in }).families.map(\.name)
    let shown = ModelChoices(controls: controls, hidden: ["model": ["Kimi K3", "GLM-5.3"]], onSetConfig: { _, _ in }).families.map(\.name)
    #expect(all.count == 3)
    #expect(shown.sorted() == ["GLM-5.3", "Opus 5.5"])
  }
}

// The widget page: no network, the widget's own CSP and <base> dropped, the theme's variables on :root
@Suite @MainActor struct WidgetDocTests {
  @Test func theWidgetGetsOurHeadAndNoNetwork() {
    let doc = WidgetDoc.build(#"<meta http-equiv="Content-Security-Policy" content="default-src *"><base href="https://x.test/"><p class="text-muted-foreground">hi</p>"#, dark: true)
    #expect(doc.contains("default-src 'none'"))
    #expect(!doc.contains("default-src *"))
    #expect(!doc.contains("<base"))
    #expect(doc.contains(#"<html class="dark">"#))
    #expect(doc.contains("--muted-foreground: rgba("))
    #expect(doc.contains("--color-muted-foreground: var(--muted-foreground);"))
    #expect(!WidgetDoc.tailwindTheme.contains("--color-radius"))
    #expect(doc.contains("overflow-wrap: break-word;"))
    #expect(WidgetDoc.fit(enabled: false).contains("false"))
    #expect(doc.hasSuffix(#"<p class="text-muted-foreground">hi</p>"#))
  }

  @Test func aThemeSwitchSetsTheSameVariables() {
    let light = WidgetDoc.theme(dark: false)
    #expect(light.contains("classList.toggle('dark', false)"))
    #expect(light.contains("colorScheme = 'light'"))
    // Every variable the page head declares is set again
    for (name, _) in WidgetDoc.vars(dark: false) { #expect(light.contains("\"\(name)\"")) }
  }

  @Test func bootstrapExposesSendPromptBehindActivationAndToken() {
    let ctx = JSContext()!
    ctx.evaluateScript("""
      var posted = [], active = false;
      var window = this, navigator = { userActivation: { get isActive() { return active; } } };
      var document = { addEventListener: function () {}, documentElement: { getBoundingClientRect: function () { return { height: 0 }; } } };
      function addEventListener() {}
      window.webkit = { messageHandlers: { acpiraWidget: { postMessage: function (m) { posted.push(m); } } } };
      """)
    ctx.evaluateScript(WidgetDoc.bootstrap(token: "tok-1"))
    #expect(ctx.exception == nil)

    // Without user activation (a script running at load), sendPrompt throws and posts nothing
    ctx.evaluateScript("var err = ''; try { window.acpira.sendPrompt('hi'); } catch (e) { err = e.message; }")
    #expect(ctx.evaluateScript("err")?.toString().contains("click or key") == true)
    #expect(ctx.evaluateScript("posted.length")?.toInt32() == 0)

    // Activated: validates input, then posts with the bootstrap's private token
    ctx.evaluateScript("active = true;")
    ctx.evaluateScript("err = ''; try { window.acpira.sendPrompt('   '); } catch (e) { err = e.name; }")
    #expect(ctx.evaluateScript("err")?.toString() == "TypeError")
    ctx.evaluateScript("err = ''; try { window.acpira.sendPrompt('x'.repeat(20001)); } catch (e) { err = e.name; }")
    #expect(ctx.evaluateScript("err")?.toString() == "RangeError")
    ctx.evaluateScript("window.acpira.sendPrompt('  Picked D  ');")
    #expect(ctx.evaluateScript("posted.length")?.toInt32() == 1)
    #expect(ctx.evaluateScript("posted[0].token")?.toString() == "tok-1")
    #expect(ctx.evaluateScript("posted[0].prompt")?.toString() == "  Picked D  ")
  }

  @Test func domMutationsKeepCurrentFitScaleUnlessStylesOrOverflowChange() {
    let ctx = JSContext()!
    ctx.evaluateScript("""
      var posted = [], clearCalls = 0, readyCb = null, mutCb = null;
      var bodyH = 420, bodyScrollW = 560;
      function makeStyle() {
        var map = {};
        return {
          setProperty: function (k, v) { map[k] = v; },
          removeProperty: function (k) { if (k === 'transform' && map[k]) clearCalls++; delete map[k]; },
          get map() { return map; },
        };
      }
      var body = {
        style: makeStyle(),
        get scrollWidth() { return bodyScrollW; },
        getElementsByTagName: function () { return []; },
        getBoundingClientRect: function () { return { height: bodyH }; },
      };
      var de = {
        clientWidth: 360,
        get scrollWidth() { return bodyScrollW; },
        style: makeStyle(),
        getBoundingClientRect: function () { return { height: bodyH }; },
      };
      var window = this, navigator = {};
      var document = {
        documentElement: de,
        body: body,
        addEventListener: function (t, cb) { if (t === 'DOMContentLoaded') readyCb = cb; },
      };
      function addEventListener() {}
      function getComputedStyle() { return {}; }
      function MutationObserver(cb) { mutCb = cb; this.observe = function () {}; }
      function ResizeObserver() { this.observe = function () {}; }
      window.webkit = { messageHandlers: { acpiraWidget: { postMessage: function (m) { posted.push(m); } } } };
      """)
    ctx.evaluateScript(WidgetDoc.bootstrap(token: "tok-fit"))
    #expect(ctx.exception == nil)

    // Initial load fits the 560px content into the 360px viewport
    ctx.evaluateScript("readyCb();")
    #expect(ctx.evaluateScript("body.style.map.width")?.toString() == "560px")
    let clearsAfterInit = ctx.evaluateScript("clearCalls")?.toInt32() ?? -1

    // Hover / detail innerHTML updates within 560px update height without tearing down transform scale
    ctx.evaluateScript("""
      bodyH = 468;
      mutCb([{ target: body, addedNodes: [{ nodeType: 1, nodeName: 'DIV' }], removedNodes: [] }]);
      """)
    #expect(ctx.evaluateScript("clearCalls")?.toInt32() == clearsAfterInit)
    #expect(ctx.evaluateScript("body.style.map.width")?.toString() == "560px")
    #expect(ctx.evaluateScript("posted[posted.length - 1].height")?.toInt32() == 468)

    // Switching to a wider tab (scrollWidth > fitW + 8) upgrades the fit target
    ctx.evaluateScript("""
      bodyScrollW = 680;
      mutCb([{ target: body, addedNodes: [{ nodeType: 1, nodeName: 'TABLE' }], removedNodes: [] }]);
      """)
    #expect((ctx.evaluateScript("clearCalls")?.toInt32() ?? 0) > clearsAfterInit)
    #expect(ctx.evaluateScript("body.style.map.width")?.toString() == "680px")

    // Initial DOMContentLoaded schedules on rAF so microtask Tailwind builds land before the first height report
    let fresh = JSContext()!
    fresh.evaluateScript("""
      var posted = [], readyCb = null, mutCb = null, rafCb = null, curH = 247;
      function makeStyle() { return { setProperty: function () {}, removeProperty: function () {} }; }
      var body = { style: makeStyle(), scrollWidth: 320, getElementsByTagName: function () { return []; }, getBoundingClientRect: function () { return { height: curH }; } };
      var de = { clientWidth: 360, scrollWidth: 320, style: makeStyle(), getBoundingClientRect: function () { return { height: curH }; } };
      var window = this, navigator = {};
      var document = {
        documentElement: de, body: body,
        addEventListener: function (t, cb) { if (t === 'DOMContentLoaded') readyCb = cb; },
      };
      function addEventListener() {}
      function getComputedStyle() { return {}; }
      function requestAnimationFrame(cb) { rafCb = cb; return 1; }
      function MutationObserver(cb) { mutCb = cb; this.observe = function () {}; }
      function ResizeObserver() { this.observe = function () {}; }
      window.webkit = { messageHandlers: { acpiraWidget: { postMessage: function (m) { if (m.height) posted.push(m.height); } } } };
      """)
    fresh.evaluateScript(WidgetDoc.bootstrap(token: "tok-tw"))
    fresh.evaluateScript("readyCb();")
    #expect(fresh.evaluateScript("posted.length")?.toInt32() == 0)
    fresh.evaluateScript("""
      curH = 612;
      mutCb([{ target: { nodeName: 'STYLE' }, addedNodes: [], removedNodes: [] }]);
      rafCb();
      """)
    #expect(fresh.evaluateScript("posted.length")?.toInt32() == 1)
    #expect(fresh.evaluateScript("posted[0]")?.toInt32() == 612)
  }

  @Test func promptGateTrimsCapsAndThrottlesAndRespectsThreadRole() {
    var gate = WidgetPromptGate()
    let t0 = ContinuousClock.now
    #expect(gate.accept("   ", now: t0) == nil)
    #expect(gate.accept(String(repeating: "a", count: WidgetDoc.promptMax + 1), now: t0) == nil)
    #expect(gate.accept("  Picked D \n", now: t0) == "Picked D")
    // A second tap inside the gap drops; after the gap it goes through
    #expect(gate.accept("Again", now: t0 + .milliseconds(400)) == nil)
    #expect(gate.accept("Again", now: t0 + .milliseconds(1100)) == "Again")

    var main = EnvironmentValues()
    main.applyThread(SessionView(id: "s", agent: "claude", title: "", cwd: "", status: .ready), quiet: false)
    #expect(main.widgetCanSend)
    main.applyThread(SessionView(id: "s", agent: "claude", title: "", cwd: "", status: .readonly), quiet: false)
    #expect(!main.widgetCanSend)

    var inspector = EnvironmentValues()
    inspector.subagentTranscript = true
    inspector.applyThread(SessionView(id: "s", agent: "claude", title: "", cwd: "", status: .ready), quiet: false)
    #expect(!inspector.widgetCanSend)
  }
}

#if canImport(UIKit)
@Suite @MainActor struct WidgetDocUIKitTests {
  @Test func coordinatorVerifiesTokenAndUpdatesHeightOrPrompt() {
    var reported: CGFloat = 0
    var fit = WidgetFitState()
    var prompts: [String] = []
    let binding = Binding(get: { reported }, set: { reported = $0 })
    let fitBinding = Binding(get: { fit }, set: { fit = $0 })
    let coordinator = WidgetWebView(html: "", dark: true, height: binding, fitState: fitBinding).makeCoordinator()
    coordinator.onPrompt = { prompts.append($0) }
    let t0 = ContinuousClock.now

    // A forged or missing token is ignored for height, fit and prompt messages
    coordinator.receive(["token": "forged", "height": 120.0], now: t0)
    coordinator.receive(["token": "forged", "wide": true, "scaled": true, "expandable": true], now: t0)
    coordinator.receive(["token": "forged", "prompt": "forged"], now: t0)
    coordinator.receive(["height": 120.0], now: t0)
    #expect(reported == 0)
    #expect(fit == WidgetFitState())
    #expect(prompts.isEmpty)

    // Positive heights and valid fit states update their bindings; zero or negative heights are ignored
    coordinator.receive(["token": coordinator.token, "height": 0.0], now: t0)
    #expect(reported == 0)
    coordinator.receive(["token": coordinator.token, "height": 48.0], now: t0)
    #expect(reported == 48)
    coordinator.receive(["token": coordinator.token, "wide": true, "scaled": true, "expandable": true], now: t0)
    #expect(fit == WidgetFitState(wide: true, scaled: true, expandable: true))

    // Valid prompts go through the trim and rate-limit gate, and stop when onPrompt is cleared
    coordinator.receive(["token": coordinator.token, "prompt": "  Picked A \n"], now: t0)
    coordinator.receive(["token": coordinator.token, "prompt": "Too soon"], now: t0 + .milliseconds(400))
    coordinator.receive(["token": coordinator.token, "prompt": "Second"], now: t0 + .milliseconds(1100))
    coordinator.onPrompt = nil
    coordinator.receive(["token": coordinator.token, "prompt": "Ignored"], now: t0 + .seconds(3))
    #expect(prompts == ["Picked A", "Second"])
  }
}
#endif

// Session links read the same as in TypeScript and Rust: every case of test/fixtures/session-links.json
@Suite @MainActor struct SessionLinkTests {
  struct Case: Decodable { var input: String; var link: String?; var ref: String?; var locator: SessionLinks.Locator? }

  @Test func everySharedCaseAgrees() throws {
    let data = try Data(contentsOf: ContractTests.root.appending(path: "test/fixtures/session-links.json"))
    let cases = try JSONDecoder().decode([Case].self, from: data)
    #expect(cases.count > 10)
    for c in cases {
      #expect(SessionLinks.id(ofLink: c.input) == c.link, "link \(c.input)")
      #expect(SessionLinks.ref(c.input) == c.ref, "ref \(c.input)")
      let parsed = SessionLinks.parse(c.input)
      if let link = c.link {
        #expect(parsed == SessionLinks.Parsed(id: link, locator: c.locator ?? SessionLinks.Locator()), "locator \(c.input)")
      } else {
        #expect(parsed == nil, "nil \(c.input)")
      }
    }
  }
}

@Suite @MainActor struct LinkOpeningTests {
  @Test func aSessionLinkOpensThatSession() throws {
    let m = AppModel(options: LaunchOptions(fixture: "showcase", theme: nil, motion: false, locale: "en", screen: "list"))
    let id = try #require(m.summaries.first?.id)
    #expect(m.openLink(try #require(URL(string: "vscode://hotic.acpira/session/\(id)"))))
    #expect(m.path.last == .chat(id))
    // Opening it again does not stack it twice
    #expect(m.openLink(try #require(URL(string: "acpira://session/\(id)"))))
    #expect(m.path.count == 1)
    #expect(!m.openLink(try #require(URL(string: "https://example.com/session/\(id)"))))
    #expect(m.openLink(try #require(URL(string: "acpira://session/nope"))))
    #expect(m.toast != nil && m.path.count == 1)
  }

  @Test func aLinkBeforeAnyWireWaitsForIt() throws {
    let m = AppModel(blank: LaunchOptions(fixture: "showcase", theme: nil, motion: false, locale: "en", screen: "list"))
    #expect(m.openLink(try #require(URL(string: "acpira://session/abc"))))
    #expect(m.toast == nil && m.path.isEmpty && m.linked == "abc")
  }
}
