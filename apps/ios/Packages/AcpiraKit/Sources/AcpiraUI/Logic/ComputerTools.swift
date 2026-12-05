import AcpiraDesign
import AcpiraModels
import Foundation

// chat/computerTools.ts: Acpira's computer-use rows (engine `computer_tool_target`). The target is the app the call
// went to, and an act's target has a second line saying what its steps did, in the driver's `> ` line format:
// `click "Select", type "hello"`. Each step is a verb, then what it acted on as a JSON string when there is something
// to name

private let computerIcons: [String: LucideIcon] = [
  "verb.computerApps": .layoutGrid,
  "verb.computerObserve": .scanEye,
  "verb.computerAct": .mousePointerClick,
  "verb.computerSee": .camera,
]

func isComputerTool(_ block: ToolCallBlock) -> Bool {
  block.verbKey.map { computerIcons[$0] != nil } ?? false
}

func computerIcon(_ block: ToolCallBlock) -> LucideIcon {
  computerIcons[block.verbKey ?? ""] ?? .mousePointerClick
}

private func targetLine(_ block: ToolCallBlock, _ at: Int) -> String? {
  let lines = block.target?.split(separator: "\n", omittingEmptySubsequences: false) ?? []
  return at < lines.count && !lines[at].isEmpty ? String(lines[at]) : nil
}

/// The app a call went to; computer_apps names none
func computerApp(_ block: ToolCallBlock) -> String? { targetLine(block, 0) }

struct ComputerStep: Equatable {
  var verb: String
  var what: String?
}

private let stepPattern = try? NSRegularExpression(pattern: #"\s*([a-z_]+)(?: ("(?:[^"\\]|\\.)*"))?\s*(?:,|$)"#)

func computerSteps(_ block: ToolCallBlock) -> [ComputerStep] {
  guard let stepPattern, let text = targetLine(block, 1) else { return [] }
  let line = text as NSString
  var steps: [ComputerStep] = []
  var at = 0
  while at < line.length {
    let rest = NSRange(location: at, length: line.length - at)
    guard let m = stepPattern.firstMatch(in: text, options: .anchored, range: rest), m.range.length > 0 else { return [] }
    var what: String?
    if m.range(at: 2).location != NSNotFound {
      let raw = line.substring(with: m.range(at: 2))
      what = (try? JSONDecoder().decode(String.self, from: Data(raw.utf8))) ?? raw
    }
    steps.append(ComputerStep(verb: line.substring(with: m.range(at: 1)), what: what))
    at = m.range.location + m.range.length
  }
  return steps
}

/// A free-form step description on the second line when the call does not use structured step tokens (e.g. Codex cua_repl)
func computerNote(_ block: ToolCallBlock) -> String? {
  guard let raw = targetLine(block, 1) else { return nil }
  let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
  return !trimmed.isEmpty && computerSteps(block).isEmpty ? trimmed : nil
}

private let stepKeys: [String: String] = [
  "click": "computer.click",
  "double_click": "computer.doubleClick",
  "right_click": "computer.rightClick",
  "type": "computer.type",
  "set": "computer.set",
  "key": "computer.key",
  "scroll": "computer.scroll",
  "menu": "computer.menu",
  "wait": "computer.wait",
]

/// Keys as a keyboard prints them: ctrl+shift+a reads Ctrl+Shift+A
private func keyName(_ keys: String) -> String {
  keys.split(separator: "+", omittingEmptySubsequences: false).map { $0.prefix(1).uppercased() + $0.dropFirst() }.joined(separator: "+")
}

/// A step as words: its verb, and what it acted on with no quotes around it (the row sets that part apart by ink)
func computerStepParts(_ step: ComputerStep) -> ComputerStep {
  let verb = stepKeys[step.verb].map { t($0) } ?? step.verb
  return ComputerStep(verb: verb, what: step.what.map { step.verb == "key" ? keyName($0) : $0 })
}

/// An act's steps as plain text, for places without ink: 点击 选择、输入 hello、按 Ctrl+A
func computerStepsLabel(_ block: ToolCallBlock) -> String? {
  let steps = computerSteps(block)
  guard !steps.isEmpty else { return nil }
  return steps.map(computerStepParts).map { part in part.what.map { "\(part.verb) \($0)" } ?? part.verb }.joined(separator: t("turns.nameSep"))
}

/// One call inside a run on the same app: what that call did
func computerEntryLabel(_ block: ToolCallBlock) -> String? {
  if block.verbKey == "verb.computerObserve" { return t("computer.observeEntry") }
  if block.verbKey == "verb.computerSee" { return t("computer.seeEntry") }
  if let note = computerNote(block) { return note }
  return computerSteps(block).isEmpty ? t("verb.computerAct") : nil
}
