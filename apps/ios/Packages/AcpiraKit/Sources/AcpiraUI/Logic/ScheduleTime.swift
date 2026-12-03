import AcpiraModels
import Foundation

// chat/scheduleTime.ts: Antigravity's `schedule` rows carry their timer (`300s`) or cadence (a 5-field cron) in `meta`

func isScheduleTool(_ block: ToolCallBlock) -> Bool {
  block.verbKey == "verb.schedule" || block.verbKey == "verb.scheduleCron"
}

/// What a schedule row's trailing slot says; `mono` for a cron expression left as written
struct ScheduleMeta: Equatable {
  var text: String
  var mono = false
}

private func digits(_ s: Substring) -> Int? {
  !s.isEmpty && s.allSatisfy { $0.isASCII && $0.isNumber } ? Int(s) : nil
}

private func intIn(_ s: Substring, _ range: ClosedRange<Int>) -> Int? {
  guard s.count <= 2, let n = digits(s), range.contains(n) else { return nil }
  return n
}

/// `*/N`
private func every(_ s: Substring) -> Int? {
  s.hasPrefix("*/") ? digits(s.dropFirst(2)) : nil
}

private func pad2(_ n: Int) -> String { n < 10 ? "0\(n)" : "\(n)" }

func formatScheduleMeta(_ meta: String) -> ScheduleMeta {
  let trimmed = meta.trimmingCharacters(in: .whitespacesAndNewlines)
  if trimmed.hasSuffix("s"), let total = digits(trimmed.dropLast()) {
    let h = total / 3600, m = total % 3600 / 60, s = total % 60
    let time = h > 0 ? (m > 0 ? t("schedule.hm", ["h": h, "m": m]) : t("schedule.h", ["h": h]))
      : m > 0 ? (s > 0 ? t("turns.elapsed.ms", ["m": m, "s": s]) : t("turns.elapsed.m", ["m": m]))
      : t("turns.elapsed.s", ["s": s])
    return ScheduleMeta(text: t("schedule.in", ["time": time]))
  }
  let fields = trimmed.split(whereSeparator: \.isWhitespace)
  guard fields.count == 5 else { return ScheduleMeta(text: trimmed) }
  let (min, hour) = (fields[0], fields[1])
  if fields[2] == "*", fields[3] == "*", fields[4] == "*" {
    if let n = every(min), hour == "*", n > 0 { return ScheduleMeta(text: t("schedule.everyM", ["m": n])) }
    if min == "0", hour == "*" { return ScheduleMeta(text: t("schedule.hourly")) }
    if min == "0", let n = every(hour), n > 0 {
      return ScheduleMeta(text: n == 1 ? t("schedule.hourly") : t("schedule.everyH", ["h": n]))
    }
    if let m = intIn(min, 0...59) {
      if hour == "*" { return ScheduleMeta(text: t("schedule.hourlyAt", ["mm": pad2(m)])) }
      if let h = intIn(hour, 0...23) { return ScheduleMeta(text: t("schedule.daily", ["time": "\(pad2(h)):\(pad2(m))"])) }
    }
  }
  return ScheduleMeta(text: trimmed, mono: true)
}
