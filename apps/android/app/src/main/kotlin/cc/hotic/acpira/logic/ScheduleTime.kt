package cc.hotic.acpira.logic

import cc.hotic.acpira.i18n.t
import cc.hotic.acpira.model.ToolCallBlock

// chat/scheduleTime.ts, following apps/ios AcpiraUI/Logic/ScheduleTime.swift: Antigravity's `schedule` rows carry their
// timer (`300s`) or cadence (a 5-field cron) in `meta`

fun isScheduleTool(block: ToolCallBlock): Boolean = block.verbKey == "verb.schedule" || block.verbKey == "verb.scheduleCron"

/** What a schedule row's trailing slot says; [mono] for a cron expression left as written */
data class ScheduleMeta(val text: String, val mono: Boolean = false)

private fun digits(s: String): Int? = if (s.isNotEmpty() && s.all { it in '0'..'9' }) s.toIntOrNull() else null

private fun intIn(s: String, range: IntRange): Int? = if (s.length <= 2) digits(s)?.takeIf { it in range } else null

/** `*` + `/N` */
private fun every(s: String): Int? = if (s.startsWith("*/")) digits(s.drop(2)) else null

private fun pad2(n: Int): String = n.toString().padStart(2, '0')

fun formatScheduleMeta(meta: String): ScheduleMeta {
  val trimmed = meta.trim()
  val total = if (trimmed.endsWith("s")) digits(trimmed.dropLast(1)) else null
  if (total != null) {
    val h = total / 3600
    val m = total % 3600 / 60
    val s = total % 60
    val time = when {
      h > 0 -> if (m > 0) t("schedule.hm", "h" to h, "m" to m) else t("schedule.h", "h" to h)
      m > 0 -> if (s > 0) t("turns.elapsed.ms", "m" to m, "s" to s) else t("turns.elapsed.m", "m" to m)
      else -> t("turns.elapsed.s", "s" to s)
    }
    return ScheduleMeta(t("schedule.in", "time" to time))
  }
  val fields = trimmed.split(Regex("\\s+"))
  if (fields.size != 5) return ScheduleMeta(trimmed)
  val (min, hour) = fields
  if (fields[2] == "*" && fields[3] == "*" && fields[4] == "*") {
    val everyM = every(min)
    if (everyM != null && hour == "*" && everyM > 0) return ScheduleMeta(t("schedule.everyM", "m" to everyM))
    if (min == "0" && hour == "*") return ScheduleMeta(t("schedule.hourly"))
    val everyH = every(hour)
    if (min == "0" && everyH != null && everyH > 0) {
      return ScheduleMeta(if (everyH == 1) t("schedule.hourly") else t("schedule.everyH", "h" to everyH))
    }
    val m = intIn(min, 0..59)
    if (m != null) {
      if (hour == "*") return ScheduleMeta(t("schedule.hourlyAt", "mm" to pad2(m)))
      intIn(hour, 0..23)?.let { h -> return ScheduleMeta(t("schedule.daily", "time" to "${pad2(h)}:${pad2(m)}")) }
    }
  }
  return ScheduleMeta(trimmed, mono = true)
}
