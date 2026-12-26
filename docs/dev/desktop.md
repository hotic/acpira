# Desktop app

`apps/desktop/` is the standalone desktop app: webview bundle and Rust engine outside any IDE, in a Tauri 2 shell (WKWebView on macOS arm64, the primary platform; WebView2 on Windows; WebKitGTK on Linux). A shell like the VS Code extension and IntelliJ plugin; engine behaviour stays in `rust/`.

## Layout

- `rust/crates/acpira-desktop` holds window-free / Tauri-free code (covered by `rust/` gates). `apps/desktop/` is its own Cargo workspace (Tauri needs webkit2gtk on Linux; `rust/` gates must not) and not a pnpm package.
- Dev runs: temp `ACPIRA_HOME` (a real `~/.acpira` gets projects seeded) and a background mode (never steals focus, renders while covered).

## Contracts

- One `SidecarClient` per app on the machine engine the IDE windows share (`host-architecture.md`, Machine engine); quitting only disconnects.
- Multi-folder projects (`SessionCategories.projectMeta`, `editProject`) stay keyed by primary folder (the ACP `cwd`); other folders pass as `additionalDirectories` on new / load / resume. A folder belongs to one project (`projectOf`). Only local folders reach an agent in a local session (`with_other_folders`); extra SSH folders leave the host's list scope (`host_folders`). The built-in agent names them only in a new session's prompt.
- Origin `acpira-app://localhost/` (secure context, no back entry); responses are `no-store` except content-hashed session blobs (`immutable` — WebView2 refetches `no-store` `<img>` on fold moves, causing a blank frame); blobs never fall back to `.zst`.
- `src/init.js` (top frame only) sends one `invoke('acpira_post')` at a time carrying everything posted meanwhile — separate invokes may overtake; down, `Channel` messages carry an index the page reorders by.
- Window state lives in `sessionStorage`; only `sessionListView` also goes to `localStorage`, namespaced per profile (WKWebView ignores `data_directory` there).
- macOS windows start on `/blank` so WebKit's private 60 fps cap (`PreferPageRenderingUpdatesNear60FPSEnabled`, off via `WKPreferences _setEnabled:forFeature:`) drops before the page loads. Private API: recheck each macOS release.
- The shell only reads the shared `<ACPIRA_HOME>/settings.json`. Before any engine exists, hello seeds it from VS Code's (else Cursor's) `acpira.*` keys, skipping `agents` (Settings Sync carries another OS's commands).
- First run (`first_run.rs`): with `<ACPIRA_HOME>` missing no engine starts (it would make the folder); `detectAgents` uses read-only `<engine> agents --json`; Safe Mode refused until consent.

## macOS traps

- Desktop tokens stay unlayered in `styles/desktop.css`, beating the density's `--hdr`.
- `data-moving` goes on the column, not the root: React writes a child's attributes before its parent's.
- A key equivalent takes the key before the page, so menu shortcuts arrive as `HostMsg shellCommand`. Edit must keep its roles or ⌘C / ⌘V / ⌘Z never reach the page; stock items label in the app's language (macOS adds its own in the system one); Quit is the app's own item so window places save first.
- `Info.plist` needs `CFBundleLocalizations` (else macOS withholds the user's language) and `CFBundleURLTypes` for `acpira://`.
- Icon attention is shell-local, not the shared unread marks: an unfocused window still counts as a viewer.
- `mac.rs` `smooth_wheel` eases wheel notches (WebKit jumps them in one frame) with copies of the notch's CGEvent: a fresh one has no window. Set the pixel delta last; the line axis recomputes it.
- Direct touch (macOS 27.2): In WKWebView a tap on `:hover` only hovers, a slide scrolls (`pointerType: mouse`, `maxTouchPoints: 0`, no `hover: none` / `pointer: coarse`). A drag after a hold sends mouse events but `performWindowDrag` returns at once. WebKit wins gestures, so `touch.rs` overlays `init.js` regions and drags in screen coordinates (window coordinates smear). `data-pane-resizing` suspends the overlay until release. Hit-testing every frame stalls WebKit.
- Tap-is-a-hover withholds click when hover reveals clickable content (including opacity-0): clickable rows with hover actions activate on release via `ui/useTapActivate.ts`.
- A finger pinch arrives as WebKit `gesture*` events after `pointerdown` / `pointercancel`; a trackpad pinch has no press — how `init.js` keeps it out of the zoom steps. A page surface that prevents default on `gesturestart` (the image lightbox) keeps the pinch to itself.
- Tauri's drag-drop handler is off: it swallowed every drag, internal reordering included. WKWebView gives a drop no path, so Finder paths come from the drag pasteboard at `dragenter`, matched by name.
- `__acpiraApi.readClipboard` exists: WebKit's `readText` shows a paste bubble.
- A file type nothing claims fails `open` with LSOpen -10814; `open_path` retries with `open -t`. The system terminal uses a self-removing `.command` via `open -a Terminal`: AppleScript needs Automation permission. On Windows only `.exe` editors count: `.cmd` passes a path through a shell.

## Tool panel

`packages/ui/panel/`.

- `ToolPanel` stays mounted across sessions; `FileTree` keys by project root (a remount makes WebKit skip `content-visibility: auto` for a frame).
- Panel shrinks first (`flex-shrink: 1000`); sibling splitters cap growth at chat headroom (`capToChat`) and pin shown panel width (`holdToolPanelWidth`) so the dragged edge moves. Tree `sticky` must sit on the row class (components layer loses to `relative`).
- Tree uses one context-menu root (`projectEdit` / `project_files::edit`: never overwrites, operates on symlink itself, computer only). Delete trashes via `NSFileManager` (the `trash` crate's Finder AppleScript wants Automation); on SSH it is final.
- Browser tabs are same-origin frames (`parent.__acpiraBrowserTab(tab)`), pinned to `tab.folder` / `remote_host` so session switches never retarget another project's preview proxy. WebKit's private `SiteIsolationEnabled` blanks `http://127.0.0.1` iframes under `acpira-app://`, so tabs share the chat's WebContent process: `display: none` halts rAF/compositing when off-tab or `document.hidden`, while active tabs stay mounted (off-tab pages sleep after grace). `<Shell>` stays mounted under Settings and `ToolPanelDock` across project-less sessions. `WindowEvent::Focused` pushes via `window.__acpiraFocus`.
- `open_browser` carries the asking session's id and folder (`openBrowser.sessionId` / `cwd`); the page files the tab in that session's slot (`openBrowserFor`), backgrounded when the slot is off screen. The shell matches a reusable tab window-wide by site: another slot's tab can navigate before the page opens its own.
- `/file?path=` serves only types a page shows inert (`page.rs` `media_mime`), never HTML or SVG — their scripts would run with the app's origin. It and audio / video blobs answer `Range` (bounded 206): WKWebView's player reads byte ranges to probe and seek media. `preload="metadata"` paints no frame, so the viewer seeks just past zero.
- macOS delivers `acpira://` links as `RunEvent::Opened`, held till windows restore.

## Packaging (macOS)

- The engine binary is `acpira-engine`: plain `acpira` collides with `Acpira` on a case-insensitive volume and silently replaced it.
- `assets/` ship zstd-packed except `main.js` / `main.css`, which change every release: compressed they differ whole in every update delta.
- Ad hoc signing runs only on the build machine; local builds use the release team too: macOS keys privacy grants (App Management) on the signature. `Entitlements.plist` is empty on purpose — WKWebView's JIT runs in WebKit's own process.
- The dmg re-signs and notarizes itself: Tauri notarizes only the app; Apple wants the outermost container.
- `minimumSystemVersion` is the shell's deployment target too. The real floor is the system WebKit (15.0 ships Safari 18): newer page features must degrade.

## Smoke

`scripts/smoke.mjs` runs the real app on a temp home, profile and HOME, `test/fake-agent.ts` its only agent; `--app` also updates through a delta and restarts.

- It starts without the data folder: consent comes first.
- WKWebView has no DevTools protocol and Tauri's WebDriver does not run on macOS, so a `smoke`-feature build listens on `ACPIRA_DESKTOP_HOOK`. Clicks are DOM events at the element's centre: pressing something mid-slide fails.
- The fake agent is copied into the temp folder so only this run's processes match its path. A home opening stored Claude sessions needs `{"claude":{"command":"/usr/bin/false"}}` in `agents.json`: disabling `claude` does not stop its adapter.
- Hand-check (macOS): IME, Edit ⌘C/⌘V/⌘Z, paste/Finder drag, folder dialog, notifications, engine-failure dialog, full screen, 9-language menus, Dock env, Reload, file links, system/tab terminals.

## Updates

No Sparkle or `tauri-plugin-updater`: `acpira-desktop/src/update/`, shell side `src/app/updates.rs`, release side `docs/releasing.md` "Desktop app".

- The manifest's Ed25519 signature covers every digest; a build without `update::PUBLIC_KEYS`, or macOS without `TEAM_ID`, never checks.
- The bundle must match the base byte for byte, else the full package; the result checks against the manifest file list (incl. `_CodeSignature` and the stapled ticket), so the client never signs.
- https to GitHub, then its mirror (`acpira_shared::release`), each hop checked. Staging sits on the install's volume, passes `codesign --verify --deep --strict` with the team and `spctl`, then `renamex_np(RENAME_SWAP)`.
- Running turns survive: the updated app's engine binary is a newer build that takes the machine engine over while the old one finishes its turns.
- Windows: a running exe renames but cannot overwrite, so it is renamed aside (held by the old engine too, deleted best effort later). The updater never checks the exe's Authenticode — the signed manifest is the whole check. Writability is a probe file: the read-only attribute means nothing.
- Unverified: a real update's team check, App Translocation, read-only volumes, a proxied download, release update jobs.

## WebKit performance

Observed: WebKit 22625 (macOS 27).

- `panic = "abort"` ends the process on panic and voids `objc2::exception::catch` (an NSException unwinding through Rust aborts), so Cocoa calls that may throw stay on the main thread (`serve::reply`, since WebKit stops tasks on session switch). Keep the embedded window icon tiny (raw RGBA).
- WebKit lays a block out incrementally only when appending at its end; inline-box edits, removals, pre-child inserts, floats, bidi, `::first-letter`, `text-wrap: balance | pretty`, `text-autospace` drop its `LineLayout`. Dropped layouts park until an idle frame of a visible key window (`Page::deleteRemovedNodesAndDetachedRenderers`), memory pressure, or list cap (rare at 120 Hz+), so `markdown/glyphRuns.ts` keeps spans and `markdown/CodeBlock.tsx` makes each fence line a block. Open: streaming inside inline code/bold/links relays its paragraph.
- Keep `[data-thread]` mounted on session switches; only its contents are keyed by session. Retired `WKCompositingLayer` trees retaining tiled IOSurfaces were reported on system WebKit 21624. The host may retain those surfaces even when their memory is charged to WebContent (`owned unmapped (graphics)`), so a page reload alone is not a reliable reset.
- WebContent does not return memory (`notifyutil` low-memory hits all WebKit processes). Measure with `__XPC_Malloc=1` + `heap <pid>` after two GCs (`footprint` counts libpas kept pages).
- UI process kills WebContent on failed layer-tree IPC (`ExcUserFault_Acpira` in `establishLayerTreeScrollingRelations`; macOS 27.0.1). Reloading restores `sessionStorage` and loops, so `App::page_process_ended` disables `AsyncOverflowScrollingEnabled` on a quick second crash.

## Windows

One portable `Acpira.exe` (WebView2) carrying engine and page.

- The custom scheme is `http://acpira-app.localhost` in navigation and `location` (the handler sees `acpira-app://`); `page::app_origin` is the one source. Windows start on the page, not `/blank`, which WebView2 keeps as back entry.
- One exe, roles by first argument (`is_engine_command`: the engine's commands, `gateway` among them); the attached engine needs explicit `stdio`, a bare start is the window. `test/rustWorkspace.test.ts` keeps `apps/desktop/Cargo.lock`'s engine crates at `rust/Cargo.lock`'s versions.
- Named pipes are owner-only and the client checks the server pid's user: another user could create the name first.
- Every engine child needs `CREATE_NO_WINDOW` or a console pops.
- Authenticode: Certum's cloud certificate via `ssign` (`sign-windows.mjs`), CI only. Smart App Control blocks unsigned executables with no override, so the engine inside every VSIX and IntelliJ zip signs too, not just `Acpira.exe`.
- `additional_browser_args` replaces wry's defaults and must match across every webview of the process, so `browser_args` repeats them.
- Dropped files have no path: `init.js` sends them via `postMessageWithAdditionalObjects`, the shell reads `ICoreWebView2File::Path`; `pathForFile` is async.
- `decorations(false)` + `shadow(true)` keeps Windows 11 corners, shadow, edge resize. Snap Layouts need the system caption (`HTMAXBUTTON`), which windowed WebView2 cannot give.
- Building a window inside WebView2's main-thread callback hangs the webview, so menu and caption picks queue. Maximize calls `ShowWindow`: tao counts a `SetWindowPos`-shown window as hidden.
- Smoke runs as an Interactive scheduled task (SSH has no desktop), isolating `USERPROFILE`, `APPDATA`, `LOCALAPPDATA` — else settings seed from the real VS Code. No background smoke yet.
- Not yet verified: toast click, the missing-WebView2 box, an Explorer drag, folder dialog, IME, mixed DPI, CI runs.

## Linux

WebKitGTK 4.1, deb / rpm / AppImage, no in-app updates; observed: WebKitGTK 2.50.4 (Ubuntu 22.04).

- XDG portals before 1.15 wrap `color-scheme` twice; tao's `ThemeChanged` names no window and Tauri drops it — hence `linux::watch_theme`.
- Notifications use GIO D-Bus from the main context: a call from another thread never completes.
- A title-bar press moves only after a few px: `begin_move_drag` on press grabs the pointer and the page never sees a double click.
- WebKitGTK zooms by `gtk-xft-dpi` / 96: Plasma X11 scaling needs `Xft.dpi` 192, else (VNC) half-size.
- Drags expose no files to the page (`allowsFileAccess` false outside Cocoa, webkit.org/b/271957), so `linux::hook_webview` records `text/uri-list` before `dragenter` for `dragPaths()`. Pasting copied files is not wired.
- `system::run` waits at most 1 s: KDE's `xdg-open` hands its handles to the browser; a piped wait held the main thread until it quit.
- No GPU: no WebGL in `OffscreenCanvas` (`effects/webgl.ts` falls back).
- Build on Ubuntu 22.04 for a low glibc floor. The engine sits in `libexec/acpira/`: linuxdeploy patchelfs every ELF under `usr/bin` / `usr/lib`, treats static-pie as dynamic, crashed it.
- Keep `bundle.linux.appimage.bundleMediaFramework: true` with `gstreamer1.0-plugins-{base,good}` and `gstreamer1.0-alsa` on the build host: `AppRun` points `GST_PLUGIN_SYSTEM_PATH_1_0` inside the AppDir, and WebKitGTK 4.1 `SIGABRT`s on `<audio>` without matching bundled plugins (`package-linux.mjs` checks them). `linux::hook_webview` wires bounded auto-reload on `web-process-terminated`.
- AppImage compression must match Tauri's bundled type2 runtime (zlib/zstd, not xz). Keep linuxdeploy's runtime and AppDir (`scripts/repack-appimage.mjs`) and use Tauri's cached `appimagetool` to regenerate the ELF's `.digest_md5`.
- An AppImage relaunch mounts at a new path: it starts a second engine.
- Smoke-verified under Xvfb + openbox. Not yet: GNOME / Plasma Wayland, NVIDIA (blank window; `WEBKIT_DISABLE_DMABUF_RENDERER=1` usual remedy), IME, fractional scaling; releases ship the packages (`desktop-linux`) as a preview until checked. AppImage needs libfuse2, registers no `acpira://`. Flatpak / Snap would cut the engine off from CLIs on PATH.
