package cc.hotic.acpira.logic

import cc.hotic.acpira.i18n.t
import cc.hotic.acpira.model.ToolCallBlock
import kotlinx.serialization.json.Json

// chat/computerTools.ts, following apps/ios AcpiraUI/Logic/ComputerTools.swift: Acpira's computer-use rows (engine
// `computer_tool_target`). The target is the app the call went to, and an act's target has a second line saying what its
// steps did, in the driver's `> ` line format: `click "Select", type "hello"`. Each step is a verb, then what it acted
// on as a JSON string when there is something to name

private val computerIcons = mapOf(
  "verb.computerApps" to "layoutGrid",
  "verb.computerObserve" to "scanEye",
  "verb.computerAct" to "mousePointerClick",
  "verb.computerSee" to "camera",
)

fun isComputerTool(block: ToolCallBlock): Boolean = block.verbKey in computerIcons

fun computerIcon(block: ToolCallBlock): String = computerIcons[block.verbKey] ?: "mousePointerClick"

private fun targetLine(block: ToolCallBlock, at: Int): String? = block.target?.split('\n')?.getOrNull(at)?.takeIf { it.isNotEmpty() }

/** The app a call went to; computer_apps names none */
fun computerApp(block: ToolCallBlock): String? = targetLine(block, 0)

data class ComputerStep(val verb: String, val what: String? = null)

private val stepPattern = Regex("""\s*([a-z_]+)(?: ("(?:[^"\\]|\\.)*"))?\s*(?:,|$)""")

fun computerSteps(block: ToolCallBlock): List<ComputerStep> {
  val line = targetLine(block, 1) ?: return emptyList()
  val steps = ArrayList<ComputerStep>()
  var at = 0
  while (at < line.length) {
    val m = stepPattern.matchAt(line, at)?.takeIf { it.value.isNotEmpty() } ?: return emptyList()
    val raw = m.groups[2]?.value
    steps += ComputerStep(m.groupValues[1], raw?.let { runCatching { Json.decodeFromString<String>(it) }.getOrDefault(it) })
    at = m.range.last + 1
  }
  return steps
}

/** A free-form step description on the second line when the call does not use structured step tokens (e.g. Codex cua_repl) */
fun computerNote(block: ToolCallBlock): String? {
  val trimmed = targetLine(block, 1)?.trim()?.takeIf { it.isNotEmpty() } ?: return null
  return if (computerSteps(block).isEmpty()) trimmed else null
}

private val stepKeys = mapOf(
  "click" to "computer.click",
  "double_click" to "computer.doubleClick",
  "right_click" to "computer.rightClick",
  "type" to "computer.type",
  "set" to "computer.set",
  "key" to "computer.key",
  "scroll" to "computer.scroll",
  "menu" to "computer.menu",
  "wait" to "computer.wait",
)

/** Keys as a keyboard prints them: ctrl+shift+a reads Ctrl+Shift+A */
private fun keyName(keys: String): String = keys.split('+').joinToString("+") { it.replaceFirstChar(Char::uppercaseChar) }

/** A step as words: its verb, and what it acted on with no quotes around it (the row sets that part apart by ink) */
fun computerStepParts(step: ComputerStep): ComputerStep =
  ComputerStep(stepKeys[step.verb]?.let { t(it) } ?: step.verb, step.what?.let { if (step.verb == "key") keyName(it) else it })

/** An act's steps as plain text, for places without ink: 点击 选择、输入 hello、按 Ctrl+A */
fun computerStepsLabel(block: ToolCallBlock): String? =
  computerSteps(block).takeIf { it.isNotEmpty() }?.map(::computerStepParts)
    ?.joinToString(t("turns.nameSep")) { part -> part.what?.let { "${part.verb} $it" } ?: part.verb }

/** One call inside a run on the same app: what that call did */
fun computerEntryLabel(block: ToolCallBlock): String? = when {
  block.verbKey == "verb.computerObserve" -> t("computer.observeEntry")
  block.verbKey == "verb.computerSee" -> t("computer.seeEntry")
  else -> computerNote(block) ?: if (computerSteps(block).isEmpty()) t("verb.computerAct") else null
}
