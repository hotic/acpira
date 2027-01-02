import AcpiraDesign
import AcpiraFixtures
import AcpiraLive
import AcpiraModels
import AcpiraSync
import SwiftUI
#if canImport(UIKit)
import UIKit
#endif

/// Launch options read from the process arguments, so screenshots can pin a fixture, theme, motion and locale:
/// `-fixture showcase -theme light -motion none -locale zh-CN -screen list|chat|new|settings`, or follow a development
/// engine instead of the fixtures: `-engine PORT:TOKEN` (apps/ios/scripts/engine.sh)
public struct LaunchOptions: Sendable {
  public var fixture: String
  public var theme: ColorScheme?
  public var motion: Bool
  public var locale: String?
  public var textSize: String?
  /// `-screen chat|list|new|settings|changes|file`: the screen on launch (`changes` / `file`: the review pages over the
  /// fixture's chat)
  public var screen: String
  /// `-render closed|open|all`: draw the fixture's full-length chat into tmp/acpira-render.png instead of the screens
  public var render: String?
  /// `-popup attach|attach.N|attach.paste|model|model.N|model.N.model|focus…|demo|ring|ring.pick|account|rename|toast|code|lightbox|context|quotes|
  /// fold:N|menu:X,Y`: open that picker, sheet, card or fold, or play the liquid transitions, on launch (screenshots and
  /// recordings, docs/dev/ios.md)
  public var popup: String?
  /// `-replay`: the chat plays its last agent turn back as a live stream (motion recordings)
  public var replay = false
  /// `-open open|all|every`: the live chat with those folds pre-opened, as `-render` draws them
  public var open: String?
  /// `-prompt TEXT`: the chat sends this on launch (screenshots of the demo reply)
  public var prompt: String?
  /// `-draft TEXT`: the chat's composer starts with this typed (screenshots of the lit send button)
  public var draft: String?
  /// `-engine PORT:TOKEN`: the live engine `acpira --ws` serves on the Mac's loopback (development)
  public var engine: String?
  /// `-session ID`: with an engine, the chat of that session opens on launch (what `-fixture` is to the demo)
  public var session: String?
  /// `-start FOLDER`: with an engine, a session of the default agent starts there on launch, `-prompt` its first prompt
  public var start: String?
  /// `-terminal FOLDER`: with an engine, that project's terminal opens on launch; `-type SCRIPT` then types into it
  /// (AppModel.scriptTerminal)
  public var terminal: String?
  public var type: String?
  /// `-subagent ID|tree`: that child's inspector, or the session's subagent graph, pushed over the launch chat (with
  /// `-start`, once the engine has opened the new chat)
  public var subagent: String?
  /// `-orientation portrait|landscape|landscapeLeft|landscapeRight`: debug builds turn the window on launch
  /// (`OrientationProbe`), since the simulator takes no scripted rotation
  public var orientation: String?
  /// `-welcome play|intro|pair|notify`: the first-run flow on launch whatever has been paired, from its start or on
  /// that step (screenshots and recordings)
  public var welcome: String?
  /// The launch asked for the demo's fixtures (`-fixture`, `-screen` or another screenshot flag). A build with a pairing
  /// service launched bare, as from the home screen, starts empty instead: its lists come from a paired computer
  public var demo = true

  /// Flags that pick something from the fixtures, so a launch with any of them shows the demo
  static let demoFlags = ["-fixture", "-screen", "-popup", "-prompt", "-draft", "-replay", "-open", "-subagent", "-render"]

  public static func current(_ arguments: [String] = ProcessInfo.processInfo.arguments) -> LaunchOptions {
    func value(_ flag: String) -> String? {
      guard let at = arguments.firstIndex(of: flag), at + 1 < arguments.count else { return nil }
      return arguments[at + 1]
    }
    let theme: ColorScheme? = switch value("-theme") { case "light": .light; case "dark": .dark; default: nil }
    return LaunchOptions(fixture: value("-fixture") ?? "showcase", theme: theme, motion: value("-motion") != "none",
                         locale: value("-locale"), textSize: value("-textSize"), screen: value("-screen") ?? "chat", render: value("-render"),
                         popup: value("-popup"), replay: arguments.contains("-replay"), open: value("-open"),
                         prompt: value("-prompt"), draft: value("-draft"), engine: value("-engine"),
                         session: value("-session"), start: value("-start"), terminal: value("-terminal"),
                         type: value("-type"), subagent: value("-subagent"), orientation: value("-orientation"),
                         welcome: value("-welcome"), demo: demoFlags.contains(where: arguments.contains))
  }
}

extension EnvironmentValues {
  /// `-popup NAME`: the menu, sheet or panel a screenshot opens on launch
  @Entry var initialPopup: String? = nil
  /// `-draft TEXT`: what the chat's composer starts with
  @Entry var initialDraft: String? = nil
  /// The time quota resets count down from: the real clock, or the fixtures' clock while the app shows fixtures
  @Entry var now: Date = .now
  /// Seconds the app's clock runs ahead of the real one: the fixtures' clock runs on from launch (`AppModel.now`), so a
  /// live counter reads the time the demo turns are stamped with; 0 on the real clock
  @Entry var clockOffset: TimeInterval = 0
  /// The real time the screens stopped following the engine live (`AppModel.clockHeld`): running counters stand at it
  @Entry var clockHeld: Date? = nil
  /// The screens show what an ended wire left (`AppModel.current` false): live marks stop moving and stop is off until
  /// the engine's own state is back, so a turn that ended meanwhile does not read as still running
  @Entry var syncing = false
  /// The sessions whose list mark is the phone's own send still waiting for the engine (`AppModel.sending`): the one
  /// working mark `syncing` does not rest, since no wire said it
  @Entry var sendingSessions: Set<String> = []
  /// The session list stands in a sidebar beside the chat (regular width): a pick replaces the chat beside it instead
  /// of pushing over the list
  @Entry var listInSidebar = false
}

/// Counts the pages opened from the sidebar, the open one tapped again included: where the sidebar slides over the
/// chat, each one folds it away again (a path change alone misses the repeat)
@MainActor @Observable final class SidebarPicks {
  var count = 0
}

/// The app's root: the session list, pushing a chat or the new-session screen, the settings over it as a sheet; the app
/// model holds the stack, so a language switch (which rebuilds every screen) keeps the reader where they were
public struct RootView: View {
  private let options: LaunchOptions
  @State private var model: AppModel
  /// Paired remote access; nil while this build has no pairing service (`-pairing preview` selects the preview fake)
  @State private var pairing: PairingModel?
  /// Notifications from the paired computers: permission, APNs registration, an opened one waiting for its wire
  @State private var push = PushCenter.shared
  /// The chat's composer and the list's bottom bar handed over as one bar across a push or pop (BarHandoff.swift)
  @State private var handoff = BarHandoff()
  @AppStorage(Prefs.theme) private var theme = "system"
  @AppStorage(Prefs.locale) private var locale = "auto"
  @AppStorage(Prefs.textSize) private var textSize = TextSize.default.rawValue
  @AppStorage(Prefs.motion) private var motion = true
  @AppStorage(Prefs.hiddenSteps) private var hiddenSteps = ""
  @AppStorage(Prefs.stepIcons) private var stepIcons = true
  @AppStorage(Prefs.keepProcess) private var keepProcess = false
  @AppStorage(Prefs.toolInput) private var toolInput = false
  /// The first-run flow is over (or was never due): it does not come back, even with every computer removed
  @AppStorage(Prefs.welcomed) private var welcomed = false
  /// The first-run flow is on screen over the screens
  @State private var welcoming = false
  /// Identity of the paired wire currently owned by `model`, preventing duplicate adoption on repeated `.onAppear`
  @State private var wireAdoption = WireAdoption()
  /// One-time pairing/LiveCenter hookup guard for the root view's lifetime
  @State private var pairingBound = false
  /// The link handler, made once per app model (`Memo`): a new one on every rebuild of the root (each push, pop and
  /// toast) never compares equal and updated every selectable paragraph on screen
  @State private var openURLMemo = Memo<OpenURLAction>()

  @Environment(\.scenePhase) private var phase

  /// pairingService: the real paired-remote service when the app target links one (AcpiraRemote); `-pairing preview`
  /// still selects the preview fake, and `-engine` keeps the development engine. offlineVoice: the recognizer of the same
  /// library, for voice input
  public init(options: LaunchOptions = .current(), pairingService: (any PairingService)? = nil, offlineVoice: (any OfflineVoice)? = nil) {
    self.options = options
    if let offlineVoice { OfflineModels.shared.use(offlineVoice) }
    // `-locale` pins a screenshot's language; otherwise the stored choice, then the device's
    L10n.setLocale(options.locale ?? Prefs.resolve(UserDefaults.standard.string(forKey: Prefs.locale) ?? "auto"))
    Tokens.setTextSize(TextSize.resolve(options.textSize ?? UserDefaults.standard.string(forKey: Prefs.textSize)))
    InterFont.register()
    #if os(iOS)
    LegacyBackIndicator.install()
    #endif
    let pairing = PairingModel.launch() ?? (options.engine == nil ? pairingService.map { PairingModel(service: $0) } : nil)
    // A paired build launched bare shows no fixtures: the list stands empty under the connect page until a computer's
    // wire brings its own model
    let blank = pairingService != nil && pairing != nil && !options.demo
    _model = State(initialValue: blank ? AppModel(blank: options) : AppModel(options: options))
    _pairing = State(initialValue: pairing)
  }

  public var body: some View {
    if let render = options.render {
      RenderScreen(fixture: options.fixture, mode: render, scheme: options.theme ?? .dark)
        .preferredColorScheme(options.theme)
        .environment(\.motionEnabled, false)
    } else {
      ZStack {
        screens
        if welcoming {
          WelcomeFlow(start: options.welcome, onDone: endWelcome)
            .environment(model)
            .environment(\.pairing, pairing)
            .environment(\.motionEnabled, options.motion && motion)
            .tint(Palette.fg1)
            .transition(.opacity)
        }
      }
      #if canImport(UIKit)
      .background { WindowTheme(scheme: scheme) }
      #else
      .preferredColorScheme(scheme)
      #endif
      .animation(options.motion && motion ? Motion.ease : nil, value: welcoming)
      .onAppear { bindOnce() }
      .onChange(of: pairing?.loaded, initial: true) { _, _ in startWelcome() }
    }
  }

  /// The first-run flow, once the paired computers are known: for a build that pairs, launched bare, with none paired
  /// yet and the flow never finished. A launch that finds a computer already paired never shows it
  private func startWelcome() {
    guard let pairing, pairing.loaded, !welcoming else { return }
    if options.welcome == nil {
      guard !welcomed, !options.demo, options.engine == nil else { return }
      guard pairing.computers.isEmpty else {
        welcomed = true
        return
      }
    }
    pairing.onboarding = true
    welcoming = true
  }

  private func endWelcome() {
    welcomed = true
    welcoming = false
    pairing?.onboarding = false
    // A pairing link the flow took leaves the add sheet asked for
    pairing?.addOpen = false
  }

  /// Installs pairing callbacks and LiveCenter once on the stable root container. Even if UIKit re-fires `.onAppear`
  /// (e.g. dismissing a `.fullScreenCover` or changing size classes), an already-adopted wire is never re-adopted.
  private func bindOnce() {
    if !pairingBound {
      pairingBound = true
      // A development engine's model is followed from here; a paired computer's from its wire (`followPairing`)
      if !wireAdoption.hasAdopted {
        LiveCenter.shared.follow(model, wire: nil, computerName: nil)
      }
      followPairing()
    } else if let pairing, let wire = pairing.connection, let computer = pairing.selected {
      adoptWire(computer, wire)
    }
  }

  /// A paired computer's wire becomes the app model the screens follow; its end goes back to the pairing model, whose
  /// screens say why and offer a retry. A new wire to the computer already on screen keeps the screens (`resume`)
  private func followPairing() {
    guard let pairing else { return }
    pairing.onConnection = { computer, wire in adoptWire(computer, wire) }
    pairing.onDemo = { enterDemo() }
    // Dialled before this view appeared
    if let wire = pairing.connection, let computer = pairing.selected { adoptWire(computer, wire) }
  }

  private func adoptWire(_ computer: PairedComputer, _ wire: any PairedConnection) {
    guard let pairing else { return }
    // Check identity before stopping the previous model: re-adopting the same wire must be a no-op and must never
    // close the shared link or start a second EngineClient / frames() reader.
    guard wireAdoption.claim(wire as AnyObject) else { return }
    let language = options.locale ?? Locale.preferredLanguages.first ?? "en"
    let previous = model
    let next = AppModel(link: EngineLink(transport: wire, language: language), options: options)
    next.computer = computer.id
    if previous.live, previous.computer == computer.id { next.resume(from: previous) }
    next.onClosed = { [weak pairing] in pairing?.connectionEnded(wire.endReason() ?? .offline, of: wire) }
    // A session link that launched the app before any wire (AppModel.openLink): its chat now that one is up
    if let id = previous.linked {
      previous.linked = nil
      next.linkedTurn = previous.linkedTurn
      if next.path.last != .chat(id) { next.path.append(.chat(id)) }
    }
    // An opened notification from this computer: its chat over whatever the stack holds
    if let open = push.opening, open.computer == computer.id {
      push.opening = nil
      if next.path.last != .chat(open.session) { next.path.append(.chat(open.session)) }
    }
    push.showing = { [weak next] computer, session in next?.computer == computer && next?.path.last == .chat(session) }
    model = next
    previous.stopLink()
    LiveCenter.shared.follow(next, wire: wire, computerName: computer.name)
    // The first wire asks for permission, unless the first-run flow asks (or asked) in its own step; every wire tells
    // its computer where notifications go
    Task {
      if welcomed || welcoming { await push.refresh() } else { await push.activate() }
      if push.settled { await wire.registerPush(push.target) }
    }
  }

  private func enterDemo() {
    var demoOptions = options
    demoOptions.demo = true
    demoOptions.screen = "list"
    welcomed = true
    welcoming = false
    wireAdoption.reset()
    pairing?.onboarding = false
    pairing?.addOpen = false
    pairing = nil
    model.stopLink()
    model = AppModel(options: demoOptions)
  }

  /// An opened notification: its chat at once when its computer is on screen, else follow that computer and let the
  /// new wire open it (`followPairing`). One from a computer no longer paired is dropped
  private func openNotified() {
    guard let open = push.opening else { return }
    // A development engine has no pairing: the session is that engine's
    guard let pairing, !(model.live && model.computer == open.computer) else {
      push.opening = nil
      if let url = URL(string: SessionLinks.link(open.session)) { _ = model.openLink(url) }
      return
    }
    guard pairing.loaded else { return }
    guard pairing.computers.contains(where: { $0.id == open.computer }) else {
      push.opening = nil
      return
    }
    if pairing.selected?.id != open.computer { pairing.select(open.computer) }
  }

  private var scheme: ColorScheme? {
    if let pinned = options.theme { return pinned }
    return switch theme { case "light": .light; case "dark": .dark; default: nil }
  }

  @Environment(\.horizontalSizeClass) private var widthClass
  /// The sidebar's visibility: open where the chat beside it keeps its reading width, folded (the chat leading, the
  /// sidebar sliding over it) where it would not; the toggle works in between
  @State private var columns: NavigationSplitViewVisibility = .automatic
  @State private var roomy = true
  @State private var picks = SidebarPicks()

  private func setRoomy(_ now: Bool) {
    roomy = now
    columns = now ? .all : .automatic
  }

  /// Compact width: the phone's stack. Regular width (iPad, an unfolded iPhone Duo): the list in a sidebar and the
  /// chat beside it, the route's first page at the detail column's root and the rest pushed over it, so one path serves
  /// both shells and a resize across the line keeps the reader where they were. Until a paired computer's lists are in,
  /// the connect page takes the whole window there too: a sidebar and a chat with nothing to show say nothing
  @ViewBuilder private var shell: some View {
    // A demo launch (screenshots) has the fixtures' lists to show
    let covered = !options.demo && (pairing.map { PairHeroList.covers($0, model) } ?? false)
    if widthClass == .regular && !covered {
      NavigationSplitView(columnVisibility: $columns) {
        NavigationStack { SessionListScreen() }
          // The keyboard belongs to the chat or terminal beside the sidebar: its foot stays at the window's bottom
          .ignoresSafeArea(.keyboard)
          .environment(\.listInSidebar, true)
          .environment(picks)
          .navigationSplitViewColumnWidth(Metrics.sidebarW)
      } detail: {
        NavigationStack(path: Binding(get: { Array(model.path.dropFirst()) },
                                      set: { model.path = Array(model.path.prefix(1)) + $0 })) {
          // Nothing picked yet: a new session, as the desktop opens on its composer
          destination(model.path.first ?? .new(agent: nil, cwd: nil))
            .id(model.path.first)
            .navigationDestination(for: Route.self) { route in destination(route).backWithoutMenu() }
        }
      }
      .modifier(SplitStyle(roomy: roomy))
      .onChange(of: picks.count) { if !roomy { columns = .detailOnly } }
      // Read on the first layout too (onGeometryChange only reports changes)
      .background {
        GeometryReader { g in
          let roomy = g.size.width - Metrics.sidebarW >= Metrics.contentW + Metrics.pad * 2
          Color.clear
            // A visibility set in the split view's first layout is dropped: it is set on the next turn
            .onAppear { setRoomy(roomy) }
            .onChange(of: roomy) { _, now in setRoomy(now) }
        }
      }
    } else {
      NavigationStack(path: Bindable(model).path) {
        SessionListScreen()
          .navigationDestination(for: Route.self) { route in destination(route).backWithoutMenu() }
      }
    }
  }

  private var screens: some View {
    shell
    // Over the whole stack, so it stays put while the pages slide under it
    .overlay { BarHandoffLayer() }
    .overlay { VoiceFlightLayer() }
    // A language or text size switch redraws every screen with the new table / type scale
    .id("\(locale)|\(options.textSize ?? textSize)")
    .applyTextSize(options.textSize ?? textSize)
    // The window's room, outside the `.id` so a language switch keeps it (LayoutRoom)
    .measuresRoom()
    .toastLayer(model)
    .sheet(item: Bindable(model).shared) { file in
      ShareSheet(url: file.url).presentationDetents([.medium, .large])
    }
    // Outside the `.id` above, so a language picked in it rebuilds the screens under the sheet, not the sheet away
    .sheet(isPresented: Bindable(model).settingsOpen) { SettingsSheet() }
    // The add-computer sheet and `acpira://pair/…` links (Pairing/)
    .modifier(PairingLayer())
    .environment(model)
    .environment(handoff)
    .environment(\.pairing, pairing)
    // Session links in replies and from outside open that session, a web page the in-app browser; any other link
    // goes to the system
    .environment(\.openURL, openURLMemo("\(ObjectIdentifier(model).hashValue)") { [model] in
      OpenURLAction { url in model.openLink(url) || WebPage.open(url) ? .handled : .systemAction }
    })
    .onOpenURL { url in
      // A tapped Live Activity opens its session like an opened notification, following its computer first
      if let live = LiveLink.parse(url) {
        push.opening = PushOpen(computer: live.computer ?? "", session: live.session)
      } else {
        _ = model.openLink(url)
      }
    }
    .environment(\.motionEnabled, options.motion && motion)
    .environment(\.processPrefs, ProcessPrefs(hidden: ProcessPrefs.hidden(hiddenSteps), stepIcons: stepIcons,
                                               keepProcess: keepProcess, toolInput: toolInput))
    .environment(\.initialPopup, options.popup)
    .environment(\.initialDraft, options.draft)
    .environment(\.preOpen, PreOpen.folds(options.open))
    // Fixtures carry their own clock (quota resets count down from it); an engine runs on the real one
    .environment(\.now, model.live ? .now : Fixtures.now)
    .environment(\.clockOffset, model.clockOffset)
    .environment(\.clockHeld, model.clockHeld)
    .environment(\.syncing, !model.current)
    .tint(Palette.fg1)
    // A chat that left the screen is no longer watched from the engine's view (its turn ending gets the unread dot).
    // Observed in a leaf view so path pushes/pops never rebuild `RootView.body` or inject a fresh `.now`
    .background { PathWatcher(model: model) }
    .onChange(of: phase) { _, now in
      // Away in the background, back once active; a passing inactive phase (the app switcher, a sheet) changes nothing
      if now == .background { model.setAway(true) } else if now == .active { model.setAway(false) }
      if now != .inactive { pairing?.front = now == .active }
      // Back from the background: let the service clear background state and probe or rebuild its endpoint before dialing
      if now == .active, let pairing {
        pairing.resumeFromForeground()
      }
      // Notifications may have been switched in the system's Settings meanwhile
      if now == .active { Task { await push.refresh() } }
    }
    // A registration that changed (a new token, permission given or taken) goes to the computer on the wire now; the
    // others hear it on their next connection
    .onChange(of: push.target) { _, target in
      if push.settled, let wire = pairing?.connection { Task { await wire.registerPush(target) } }
    }
    .onChange(of: push.permission) { _, _ in
      if push.settled, let wire = pairing?.connection { Task { await wire.registerPush(push.target) } }
    }
    .onChange(of: push.opening, initial: true) { _, _ in openNotified() }
    .onChange(of: pairing?.loaded) { _, _ in openNotified() }
    .task {
      #if DEBUG && canImport(UIKit)
      if let orientation = options.orientation { OrientationProbe.turn(orientation) }
      if let popup = options.popup, popup.hasPrefix("menu:") { await MenuProbe.open(popup) }
      #endif
      if let folder = options.terminal {
        model.openTerminal(folder)
        if model.live, let script = options.type { await model.scriptTerminal(folder, script) }
        return
      }
      if model.live, let folder = options.start {
        // `-subagent tree` opens the new session's graph over its chat (a fresh session's child ids are not known yet)
        model.engineNewSession(agent: nil, cwd: folder, text: options.prompt ?? "") {
          model.path += AppModel.subagentPath(options, after: model.path)
        }
        return
      }
      // The launch chat, also under the inspector or graph `-subagent` pushes over it
      guard case .chat(let id)? = model.path.first else { return }
      // The engine refuses an action for a session its view does not show: switch it first, in posting order
      model.open(id)
      if options.replay { model.replay(id) }
      if let prompt = options.prompt { model.send(id, text: prompt, attachments: []) }
    }
  }

  @ViewBuilder
  private func destination(_ route: Route) -> some View {
    switch route {
    case .chat(let id):
      ChatScreen(id: id)
    case .new(let agent, let cwd):
      let form = model.newDraft(agent: agent, cwd: cwd)
      NewSessionScreen(form: form)
        .id(ObjectIdentifier(form))
        .onDisappear { model.parkNewDraft(form, for: route) }
    case .changes(let id):
      ChangesScreen(sessionId: id)
    case let .file(id, path, line):
      FileScreen(sessionId: id, path: path, line: line)
    case .terminal(let cwd):
      TerminalPage(cwd: cwd)
    case .subagent(let session, let id):
      SubagentInspector(session: session, id: id)
    case .subagents(let session):
      SubagentTreePage(session: session)
    }
  }
}

/// Tracks which paired wire identity the root view has adopted so repeated `.onAppear` callbacks (e.g. after dismissing
/// a `.fullScreenCover` or changing size classes) never spawn a second `EngineClient` on the same live wire.
struct WireAdoption {
  private var current: ObjectIdentifier?

  var hasAdopted: Bool { current != nil }

  mutating func claim(_ wire: AnyObject) -> Bool {
    let id = ObjectIdentifier(wire)
    guard current != id else { return false }
    current = id
    return true
  }

  mutating func reset() {
    current = nil
  }
}

/// Observes `model.path` in isolation so navigation pushes and pops do not invalidate `RootView`
private struct PathWatcher: View {
  let model: AppModel

  var body: some View {
    Color.clear
      .onChange(of: model.path) { _, _ in model.syncWatching() }
  }
}

#if canImport(UIKit)
/// Set the theme on the window: an open sheet keeps its old scheme when only the presenting view's preference changes.
/// A nil scheme clears the override so the window and its sheets follow subsequent system changes too.
private struct WindowTheme: UIViewRepresentable {
  let scheme: ColorScheme?

  final class Anchor: UIView {
    var style: UIUserInterfaceStyle = .unspecified { didSet { apply() } }

    override func didMoveToWindow() {
      super.didMoveToWindow()
      apply()
    }

    private func apply() {
      guard let window, window.overrideUserInterfaceStyle != style else { return }
      window.overrideUserInterfaceStyle = style
    }
  }

  func makeUIView(context: Context) -> Anchor { Anchor() }
  func updateUIView(_ view: Anchor, context: Context) { view.style = UIUserInterfaceStyle(scheme) }
}

/// The system share sheet for an exported file or the lightbox's current image
struct ShareSheet: UIViewControllerRepresentable {
  private let item: Any
  init(url: URL) { item = url }
  init(image: UIImage) { item = image }

  func makeUIViewController(context: Context) -> UIActivityViewController {
    UIActivityViewController(activityItems: [item], applicationActivities: nil)
  }
  func updateUIViewController(_ controller: UIActivityViewController, context: Context) {}
}
#else
struct ShareSheet: View {
  let url: URL
  var body: some View { Text(verbatim: url.path) }
}
#endif

/// Balanced while the sidebar fits beside the chat's reading width; otherwise the chat leads and the sidebar slides
/// over it (a visibility of `.detailOnly` under `.balanced` is overridden by the split view itself)
private struct SplitStyle: ViewModifier {
  var roomy: Bool

  @ViewBuilder func body(content: Content) -> some View {
    if roomy { content.navigationSplitViewStyle(.balanced) } else { content.navigationSplitViewStyle(.prominentDetail) }
  }
}

/// Renders the poster once laid out and writes it where `ios/scripts/render.sh` picks it up
struct RenderScreen: View {
  let fixture: String
  let mode: String
  let scheme: ColorScheme
  @State private var done = false

  var body: some View {
    let preOpen = PreOpen.folds(mode)
    Text(verbatim: done ? "rendered" : "rendering")
      .task {
        guard let session = Fixtures.session(fixture) else { return }
        // Tasks do not run in ImageRenderer: the images are at hand before it draws
        await MediaLoader.demo.preload(session)
        let poster = ChatPoster(session: session, width: 402, preOpen: preOpen)
          .environment(\.colorScheme, scheme)
          .environment(\.motionEnabled, false)
          .environment(\.snapshot, true)
          // The fixture's clock, as the live chat reads it
          .environment(\.clockOffset, Fixtures.now.timeIntervalSinceNow)
        let renderer = ImageRenderer(content: poster)
        renderer.scale = 2  // the LAB reference shots are @2x
        #if canImport(UIKit)
        // The palette's dynamic UIColors resolve against the current trait collection, not the SwiftUI environment
        let traits = UITraitCollection(userInterfaceStyle: scheme == .dark ? .dark : .light)
        var image: UIImage?
        // The first pass lays out; measured paddings (chip lines) settle in state, the second pass draws with them
        traits.performAsCurrent { _ = renderer.uiImage }
        try? await Task.sleep(for: .milliseconds(500))
        traits.performAsCurrent { image = renderer.uiImage }
        if let data = image?.pngData() {
          try? data.write(to: FileManager.default.temporaryDirectory.appendingPathComponent("acpira-render.png"))
        }
        #endif
        done = true
      }
  }
}

#Preview {
  RootView(options: LaunchOptions(fixture: "showcase", theme: .dark, motion: false, locale: "zh-CN", screen: "chat"))
}
