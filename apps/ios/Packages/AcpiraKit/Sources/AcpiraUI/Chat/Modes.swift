import AcpiraDesign
import AcpiraFixtures
import AcpiraModels
import QuickLook
import SwiftUI
#if canImport(PhotosUI)
import PhotosUI
#endif
#if canImport(UIKit)
import UIKit
#endif

// MARK: - Mode

/// modeIcons.ts `asksFirst`: an `ask` the engine classes as the agent's standard approval level (FX: ask before
/// acting), not the read-only question mode other agents give that id
private func asksFirst(_ mode: SessionOption) -> Bool { mode.kind == "standard" && mode.id == "ask" }

/// modeIcons.ts: the glyph is inferred from keywords in id + name; first match wins
func modeIcon(_ mode: SessionOption) -> LucideIcon {
  if mode.kind == "full_access" { return .shieldOff }
  if mode.kind == "auto_review" { return .sparkles }
  if asksFirst(mode) { return .shieldEllipsis }
  if mode.id == "auto_edit" || mode.id == "acceptEdits" { return .code }
  // modeIcons.ts `BY_ID`: ids the keywords misread (Droid's normal / auto-low / auto-high; Hermes's accept_edits / dont_ask)
  let byId: [String: LucideIcon] = [
    "normal": .infinity, "auto-low": .code, "auto-high": .shieldOff, "accept_edits": .folderPen, "dont_ask": .code,
  ]
  if let icon = byId[mode.id] { return icon }
  let key = "\(mode.id) \(mode.name)".lowercased()
  let rules: [(String, LucideIcon)] = [
    (#"\braw\b"#, .unplug),
    (#"bypass|yolo|auto[\s-]?accept|full[\s-]?access|unsafe"#, .shieldOff),
    (#"debug"#, .bug),
    (#"plan|\bspec\b"#, .listTodo),
    (#"read[\s-]?only"#, .eye),
    (#"workspace"#, .folderPen),
    (#"\bask\b|chat|question"#, .messageCircleQuestionMark),
    (#"smart|\bauto\b"#, .sparkles),
    (#"code|edit|build"#, .code),
    (#"\bteam\b|multitask|orchestrat"#, .users),
    (#"agent|default|normal"#, .infinity),
  ]
  return rules.first { key.range(of: $0.0, options: .regularExpression) != nil }?.1 ?? .circleDashed
}

/// modeIcons.ts `modeLabel`: the short name for a mode the built-in integrations are known to send, matched on the
/// exact id (never the display name, so a user's own agent keeps its name), in the app's language and one length in
/// CJK; anything unknown shows the agent's own name
func modeLabel(_ mode: SessionOption) -> String {
  if mode.kind == "full_access" { return t("composer.modeShort.full") }
  if mode.kind == "auto_review" { return t("composer.modeShort.auto") }
  if asksFirst(mode) { return t("composer.access.ask") }
  let short: [String: String] = [
    "default": "composer.access.ask", "agent": "composer.modeShort.agent", "build": "composer.modeShort.build",
    "plan": "composer.modeShort.plan", "raw": "composer.modeShort.raw", "team": "composer.modeShort.team",
    "acceptEdits": "composer.modeShort.autoEdit", "accept_edits": "composer.modeShort.workspace",
    "dont_ask": "composer.modeShort.autoEdit", "auto_edit": "composer.modeShort.autoEdit",
    "auto": "composer.modeShort.auto", "smart": "composer.modeShort.smart", "bypassPermissions": "composer.modeShort.full",
    "bypass": "composer.modeShort.full", "yolo": "composer.modeShort.full", "agent-full-access": "composer.modeShort.full",
    "normal": "composer.access.ask", "spec": "composer.modeShort.plan", "auto-low": "composer.modeShort.autoEdit",
    "auto-medium": "composer.modeShort.auto", "auto-high": "composer.modeShort.full",
    "read-only": "composer.modeShort.readOnly", "workspace-write": "composer.modeShort.workspace",
    "ask": "composer.modeShort.ask", "code": "composer.modeShort.code", "accept-edits": "composer.modeShort.code",
  ]
  guard let key = short[mode.id] else { return mode.name }
  return t(key)
}

/// modeIcons.ts `modeName`: a working mode where it is picked by name (the `/` list, the bar's pill), the bare name
/// without the bean labels' padding to one length; unknown modes keep the label
func modeName(_ mode: SessionOption) -> String {
  let names = ["plan": "composer.modeName.plan", "spec": "composer.modeName.plan", "team": "composer.modeName.team", "raw": "composer.modeName.raw"]
  return names[mode.id].map { t($0) } ?? modeLabel(mode)
}

/// modeIcons.ts `modeHint`: one line on what the mode does, else the agent's own description
func modeHint(_ mode: SessionOption) -> String? {
  let hints = ["plan": "composer.modeHint.plan", "spec": "composer.modeHint.plan", "team": "composer.modeHint.team", "raw": "composer.modeHint.raw"]
  return hints[mode.id].map { t($0) } ?? mode.description
}
