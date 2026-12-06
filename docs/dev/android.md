# Android app

`apps/android/` is the Android client, a prototype of the iOS app in native Compose (Material 3 components, the iOS app's tokens and layout). Like the iPhone app it is one more engine client: with the `engine` launch extra it follows a development engine, with `screen` / `fixture` / `demo` it is a demo on the iOS app's synthetic fixtures, and a bare launch follows a paired computer (paired remote access, below). The iOS app is the reference for behaviour and look ([ios.md](ios.md)); a screen ported from it names its Swift source in its doc comment.

## Layout

- One Gradle build (AGP with built-in Kotlin, JDK 21, target 17): `:model` and `:sync` are plain JVM modules so their tests run without a device, `:app` is the Compose app.
  - `:model`: kotlinx.serialization mirrors of `packages/shared/transcript.ts`, `protocol.ts` and `sidecar.ts`. Decoding is tolerant (unknown enum value or block type → placeholder, never a failed view). They cover the same messages and fields as the iOS `AcpiraModels` (a feature ported from iOS needs no protocol change), except `selection` drafts: `ui/Attachments.kt` switches exhaustively over `Draft`. `ContractTest` pins the mirrors to the TypeScript sources (a small TS reader: each action sample must encode exactly its union member's fields, so a new action needs a sample setting every field), decodes the iOS `ContractSamples` and every iOS fixture.
  - `:sync`: transport, envelope client and session patches (`sessionPatch.ts` / `sessionViews.ts` are the reference, as for iOS). `SessionPatchTest` replays `test/fixtures/engine-patches.json`.
  - `:app`: `design/` tokens, fonts, icons; `logic/` pure ports of the iOS `Logic/` files; `store/` the app model and launch options; `ui/` the screens.
- Shared with the iOS app, not copied: fonts, i18n tables and synthetic fixtures are synced from `apps/ios/Packages/AcpiraKit/Sources` into the build by the `syncSharedAssets` task. `app/src/main/assets/icons.json` (lucide, vendor marks, model brand rules) is written by `scripts/export/android-icons.ts`, drift test `test/android-icons.test.ts`.
- Build types: `debug`, `release` (what the GitHub Release ships, signed with the permanent release key: `docs/releasing.md`, "Android app"), and `bench` (release code, debug-signed, profileable) for frame timing.
- `net/` (git-ignored) is `rust/crates/acpira-mobile` as `.so` plus UniFFI Kotlin bindings, from `scripts/build-net.sh`. `app/build.gradle.kts` compiles `src/net` (the iroh-backed `PairingService`) only while `net/stamp` exists, else `src/nonet` (no pairing); rerun the script after acpira-mobile, acpira-net or acpira-shared change (`--if-stale` does nothing otherwise).

## Rules

- Components use no raw numbers: sizes, spacing, radii and type come from `design/Tokens.kt`.
- Compose test tags double as resource ids (`testTagsAsResourceId` in `ui/Root.kt`): `scripts/ui.py`, `scripts/e2e.sh` and the touch-sim skill find controls by them, so a renamed tag breaks those.
- Real prompts from the app spend model calls: develop against fixtures or the fake agent.
- Menus go through `ui/Menu.kt` (the iOS menu look), never a bare Material `DropdownMenu`.
- Transcript rows, folds and code cards read `design/WebScale.kt` (the iOS app's `WebType` / `WebMetrics`), not the chrome's `Metrics` / `Type`, and go through `ui/Rows.kt` (`AcpRow`, `Disclosure`, `Reveal`, `RailColumn`). A fold never uses `AnimatedVisibility`'s defaults: outside a `ColumnScope` they resolve to `expandIn`, which grows the body from its top-left corner on both axes. A long choice list goes behind a submenu level (the new session's folders), as the iOS system menus do.
- A `clickable` on a shaped background clips to that shape first, or the press lights a square.
- The launcher foreground is the iOS `AppIcon.png`'s glyph alone, scaled so the whole iOS icon maps onto the launcher's visible 72 of 108 dp; the full icon as the foreground reads oversized next to other apps.
- The developer overlay (`design/PerfHud.kt`) is a window of its own, not a Compose layer: every dialog, bottom sheet and focusable popup is a newer app window that covers anything older, so the overlay is added again each time the activity's window loses focus.
- A `SelectionContainer` keeps its selection on a tap outside it, and `SelectionState.selectedTexts` is not snapshot state (`snapshotFlow` never fires): Select text on a block or a sent prompt goes through `SelectAllWhile` in `ui/prose/TextSelection.kt`, which polls the selection and clears it on the thread's taps (`ThreadTaps`).
- A recorded `GraphicsLayer` hides through its alpha, never by being left out of the frame: once no display list draws it, the renderer drops its children's own layers' content, and they come back empty because Compose does not re-record them (`ui/BarHandoff.kt`).
- Pages run under the gesture bar: a scrolling page pads `navigationBars` inside its scroll, never on the Scaffold, or the bar's strip shows as a black band.
- A windowed view's thread (`logic/ThreadWindow.kt`, one lazy item per turn keyed by its session index): a part landing ahead is held from a `SideEffect`, before the list measures it; a cut turn that grew at its top goes back by its end from a positioned callback with a forced remeasure (a scroll delta alone shows a frame late, forcing during layout throws). Runs, fold parts and their folds are named after the block the process opened on (`runId`): named by their first block, what the reader opened closes when blocks land ahead. Loads come from the reader's nested-scroll events only (`EarlierReach`), so the scrolls the screen issues itself must stay off nested scroll.

## Wide windows

- `ui/Root.kt` splits a window at least `Metrics.splitMinW` wide and `splitMinH` tall (tablets, an unfolded foldable) into the list and a detail column: the path's first page is the column's root, the rest stack over it, so a rotation or fold keeps the page (apps/ios RootView `shell`). A phone held sideways is wide but short and keeps the stack.
- In the split, list picks go through `AppModel.open` (replace the root, deselect the chat left) rather than `push`; `listInSidebar` says which. The sidebar stands beside the detail only while the detail keeps the reading column, else it slides over from the root page's leading button: a page bar's leading button is `LeadButton`, never a bare back button.
- Pages hold to the reading column (`design/Layout.kt`): a scrolling list pads its sides (`readablePadding`) instead of narrowing itself, so a drag beside the column still scrolls it.
- The activity is not recreated on rotation or fold (`configChanges`): state survives, and a layout reads its size from `BoxWithConstraints`, not the configuration.
- Emulators: `acpira_tablet` and `acpira_fold` (`cmd device_state state 0|2` folds it; two displays, so `screencap -d <id>` from `dumpsys SurfaceFlinger --display-id`). With several devices up, scripts need `ANDROID_SERIAL`.

## Short windows

- A window too short for a page (a 326 dp square cover screen, a phone on its side, split-screen) squashes nothing: pieces give way in an order shared with iOS and HarmonyOS, then the page scrolls (`ui/Welcome.kt` `YieldColumn`, `ui/NewSessionScreen.kt` `HeroColumn`, `ui/Pairing.kt` `PairHeroPlacement`, the pair form's camera card). `wm size 652x652` with `wm density 320` is that square; the AVD's status and gesture bars take 76 dp of it.
- A scroller laid over a tappable backdrop takes its taps (hit testing stops at the first sibling hit): the new session's hero column folds the open ring itself.
- Open: at that square the composer's pickers (`ui/GooLayer.kt`) have room for one bean between the top bar and the composer, and a second column starts outside the window, so the beans still rise over the bar and a fourth is out of reach.

## Composer

- Ported from the iOS `Chat/Composer.swift`, `Design/Goo.swift` and `Logic/ModelCatalog.swift`, Fusion and the built-in agent's sidekick included (`ui/SidekickBeans.kt`; the sidekick's beans are a second level, `Goo.deeper`). The pickers' layer (`GooLayer`) sits over the whole Scaffold, the composer included: under the bar a card grown round a long prompt or attachments covered the lowest beans and took their taps. The layer handles the chip's own tap (one level back) itself.
- Model family keys are the TS ones verbatim (JSON-array strings from `models.ts`): the settings' `hiddenOptions` stores them and the desktop and iOS read the same lists, so `ModelCatalog.group` must not invent its own key format.
- A new session's chips come from a `controls {agent}` request; the page's picks are applied with `setConfig` once `session/new` answers, before the first prompt.
- The camera writes through the `FileProvider` (`res/xml/shared_files.xml`). Because the manifest declares `CAMERA` (for the pairing scan), `ACTION_IMAGE_CAPTURE` throws until that permission is granted, so it is asked first.
- The field runs on `TextFieldState` (`ui/PromptField.kt`): the `/` and `@` lists need the caret, and a long paste is caught by its `InputTransformation`, which only sees user input, so a restored draft is never turned into an attachment. Drafts live in `ChatState` for the process only, as on iOS and in the webview.
- The quote card and the expanded editor are their own windows (`Popup` / `Dialog`): each sets `testTagsAsResourceId` again and the dialog its own status-bar ink.
- A new session's sidekick pick takes its level select from the `controls` answer's `shapes` (`editTurnConfig`), since no session answers it; other picks there only set the value.
- Launch extras `draft` and `popup` (`model`, `model.N`, `model.N.sidekick`, `attach`, `quotes`) open a chat with text typed or a picker out, for screenshots against the demo.

## Tool pages

- Subagent pages, the sidekick relay, the terminal and the file / changes pages are ported from the iOS `Subagents/`, `Terminal/` and `Files/` folders; a file the page cannot show as text downloads through the media layer's `FileDownload`.
- The terminal is ConnectBot's termlib (libvterm over JNI under a Compose canvas, Apache-2.0), the counterpart of SwiftTerm; no WebView. The key bar's sticky Ctrl is a termlib `ModifierManager`, which is how it reaches the soft keyboard's characters as well as the bar's keys. termlib's own scrollback is fixed at 1000 lines.
- `apps/ios/scripts/engine.sh` (`acpira --ws`) makes one engine per WebSocket connection, so a relaunched app meets a new shell; the replay is only seen by leaving and reopening the page on one connection.

## Paired remote access

- Ported from the iOS app's `AcpiraRemote` / `Pairing/` (ios.md "Pairing"): `PairingService` and the models in `:sync`, `store/PairingModel.kt` (dials, redials, presence), `MainActivity.adopt` (one `AppModel` per wire, `resume` keeps the screens on a new wire to the same computer and replays `EngineClient.unsent()`). The composition outlives the model: an effect loop reading it (the running clocks) goes through `rememberUpdatedState`, or it keeps ticking on the closed wire's model, whose clock stays held.
- `scripts/uniffi.toml` renames acpira-mobile's `close` methods and `message` fields for Kotlin only (they clash with `AutoCloseable` / `Throwable`); the Swift bindings keep the Rust names.
- The bindings are generated from the unstripped library (`strip` removes UniFFI's metadata symbols); the copies that ship are stripped afterwards.
- `onStart` runs on launch too: the service treats a foreground notice with no background trip before it as nothing, or it would drop the node the first dial is starting.
- Android 17 (target 37): LAN dials and NSD need the runtime `ACCESS_LOCAL_NETWORK`; without it NSD raises the system's device picker and only the relay is left. Asked when the add sheet opens, and on launch once a computer is paired.
- A sheet or menu is a window of its own: its test tags need `testTagsAsResourceId` again.
- Emulator: it reaches the computer only as 10.0.2.2 (its loopback), not its LAN addresses or Bonjour, so iroh's first dial spends its deadline on the LAN addresses. Behind a proxy TUN the gateway binds IPv4 on the physical address only (`tun::detect`), out of the emulator's reach: the test `gateway.sh` sets `ACPIRA_NET_BYPASS=0` for the wildcard socket. Debug builds take `nearby=ID@10.0.2.2:PORT` to list the gateway in the sheet; a code pairing stores the address it reached first.
- First run (`ui/Welcome.kt`, the iOS flow's rules: a bare launch with no computer paired, until it finishes once): its pairing step is the add sheet's own `PairFlow` in place, so `PairingModel.onboarding` keeps the sheet down meanwhile. Its notification step asks once (the `notify` prefs' `asked`), so a wire asks only on installs that never saw it. A fresh install opens on it, so scripts that pair go through `welcome.start`.
- Compose's `PathParser` misreads arc flags run together with the next number (`0 01-4.45`, as the minified lobehub marks write them); `IconStore.mark` spells them out first.
- The scan (`ui/PairScanner.kt` `QrReader`): zxing-cpp reads the text, since a camera sees a dark-theme card's lit dots swollen and joined, where ZXing finds no code. Hence also the asked frame size (CameraX defaults to 640x480), the exposure held down and the second, tone-curved reading. ZXing still samples the grid when it can (cloned before `Decoder.decode`, which unmasks in place; transposed when mirrored) so the hero redraws the card's own modules; otherwise, and for an opened link, `logic/PairCode.kt` encodes one.
- A read leaves the camera page at once, before any network: a scan that does nothing is the reader, not the link.
- Open: the camera scan on a real phone, NSD on a real network, background grace under Doze.

## Notifications

- No push channel: no Firebase project, and phones sold without Google services have none anyway. Notices come from the followed wire's list instead (`store/Attention.kt`): a session turning to waiting, or ending unread, posts the desktop's `host.attention.*` text. A model's first list is only a baseline.
- Unread needs the engine to see the chat as unwatched: `setAway(true)` deselects the chat on screen, as iOS does.
- `store/AttentionService.kt` (foreground service, type `remoteMessaging`) holds the process while a turn runs, or waits on a card its notice can answer, as the app leaves, started in `onPause` (still visible: a background start is refused); the pairing grace (`enterBackground`) starts only once it lets go. With nothing running the app leaves as before. Its notice is an Android 16 Live Update: vendors may add promotion criteria. Open: those, Doze and vendor task killers (HyperOS) on a real phone.

## Wire traps

- `WireJson` leaves default values out (`encodeDefaults = false`). A field the engine requires but the mirror defaults (`Hello.protocolVersion`) needs `@EncodeDefault`, or the engine answers `hello failed: missing field` and the app sits on "Connecting".
- `EngineClient` gives a wire up when helloOk does not come in time (the engine may keep a refused wire open); the iOS client has no such timeout.
- The emulator dials the Mac's engine on its own loopback: `adb reverse tcp:PORT tcp:PORT`. The engine checks the `Origin` header against its loopback address, which `WebSocketTransport` sends.

## Checks

- `cd apps/android && ./gradlew :model:test :sync:test :app:assembleDebug` (JDK 21: `JAVA_HOME=$(/usr/libexec/java_home -v 21)`).
- `apps/android/scripts/e2e.sh`: the app against `apps/ios/scripts/engine.sh` (fake agent only) on a booted emulator, driven through its screens: a new chat's reply, then a permission approved.
- `apps/android/scripts/e2e-paired.sh`: a fresh install against `apps/ios/scripts/gateway.sh` (fake agent, relays off): pair by code, the wire, a reply and a permission over the link. It clears the app's data.
- An `adb install -r` relaunches the replaced activity with its old intent; a launch right after it can show the old screen. Force-stop and wait a second first, as the scripts do. The same goes after `pm clear` / `pm grant`: the system's teardown can kill a launch that follows at once, leaving the splash up.
