import AcpiraDesign
import AcpiraModels
import Foundation

// shared/models.ts + shared/composerControls.ts: the model list rebuilt from flat option names (Devin flattens
// model × effort × Fast × 1M into one select), the native reasoning / Fast controls, and the chip's badges. The wire
// ids stay untouched; only the presentation is derived.

/// One option of a family: the wire id plus the dimensions parsed from its name
struct ModelVariant: Hashable, Sendable {
  var id: String
  var name: String
  /// None / Minimal / Low / Medium / High / XHigh / Max / Thinking; "" is the level-less (Standard) variant
  var effort: String
  var fast: Bool
  /// Ultra Fast speed tier (Droid "GPT-6.2 Sol Ultra Fast", Pi "MiMo V2.5 Pro UltraSpeed")
  var ultraFast = false
  /// The 1M context variant
  var long: Bool
  /// Paid priority-queue variant (Devin SWE-2 Priority beside Free base)
  var priority = false
  /// Trailing [Deprecated] / (Deprecated) tag stripped from the name
  var deprecated = false
  /// Fusion only: the lead family (effort / fast describe it) and the sidekick label ("SWE-2 High")
  var lead: String?
  var sidekick: String?
}

/// A model family: one row of the panel's list, its variants the params underneath
struct ModelFamily: Hashable, Sendable {
  /// Namespaced identity, so equal display names from different providers stay apart
  var key: String
  var name: String
  var brand: String?
  /// The blurb every option of the family shares, if any
  var description: String?
  var source: String?
  /// `official` / `custom`, from the agent adapter's source metadata
  var sourceKind: String?
  var variants: [ModelVariant]
  /// Effort labels by strength, deduplicated
  var efforts: [String] = []
  var hasFast = false
  var hasUltraFast = false
  var hasLong = false
  var hasPriority = false
  /// True when every variant in the family is marked deprecated
  var deprecated = false
  /// Fusion only: lead families and sidekick labels in first-seen order
  var fusion: (leads: [String], sidekicks: [String])?

  static func == (a: ModelFamily, b: ModelFamily) -> Bool { a.key == b.key && a.variants == b.variants }
  func hash(into hasher: inout Hasher) { hasher.combine(key) }
}

/// Compiled once: a regex literal is compiled again each time it is evaluated, and the composer's chips and the thread's
/// sidekick names run these for every option on every build
private enum CatalogPatterns {
  nonisolated(unsafe) static let fusion = /^(?i)Fusion\s*\((.+?)\s+\+\s+(.+)\)$/
  nonisolated(unsafe) static let levelWords = /(?:reasoning|thinking|effort|level)/
  nonisolated(unsafe) static let separators = /[\s_-]/
  nonisolated(unsafe) static let reasoningId = /reasoning_effort|thought_level|thinking|thinking_level/
  nonisolated(unsafe) static let fastId = /(^|[\s_-])(?i)fast($|[\s_-])/
  nonisolated(unsafe) static let fastName = /(?i)fast( mode)?/
}

enum ModelCatalog {
  static let fusion = "Fusion"
  private static let levels: [String: String] = [
    "none": "None", "minimal": "Minimal", "low": "Low", "medium": "Medium", "high": "High", "xhigh": "XHigh", "x-high": "XHigh", "max": "Max",
  ]
  private static let effortOrder = ["", "Thinking", "None", "Minimal", "Low", "Medium", "High", "XHigh", "Max"]
  static func rank(_ effort: String) -> Int { effortOrder.firstIndex(of: effort) ?? effortOrder.count }

  struct Parsed: Equatable {
    var family: String
    var effort: String
    var fast: Bool
    var ultraFast = false
    var long: Bool
    var priority = false
    var deprecated = false
    var lead: String?
    var sidekick: String?
  }

  /// "Fusion (GPT-6 Astra High Thinking Fast + GPT-5.6 Luna High Thinking Fast)": lead GPT-6 Astra at High, sidekick
  /// "GPT-5.6 Luna High", Fast from either side (one pair-level switch on the wire)
  static func parseFusion(_ name: String) -> Parsed? {
    let trimmed = name.trimmingCharacters(in: .whitespaces)
    guard let m = trimmed.firstMatch(of: CatalogPatterns.fusion) else { return nil }
    let lead = parse(String(m.1)), sk = parse(String(m.2))
    let ultraFast = lead.ultraFast || sk.ultraFast
    return Parsed(family: fusion, effort: lead.effort, fast: !ultraFast && (lead.fast || sk.fast), ultraFast: ultraFast, long: lead.long, lead: lead.family,
                  sidekick: [sk.family, sk.effort].filter { !$0.isEmpty }.joined(separator: " "))
  }

  private static func stripHyphenSuffix(_ token: String, suffixes: [String]) -> String? {
    let lower = token.lowercased()
    for suffix in suffixes where lower.hasSuffix(suffix) {
      let end = token.index(token.endIndex, offsetBy: -suffix.count)
      let head = String(token[..<end])
      if let ch = head.last, ch.isASCII && (ch.isLetter || ch.isNumber) {
        return head
      }
    }
    return nil
  }

  private static func parseEffortTokens(_ tokens: [String]) -> (rest: [String], effort: String) {
    var w = tokens
    var thinking = false, effort = ""
    if w.last?.lowercased() == "thinking" { thinking = true; w.removeLast() }
    let last = w.last?.lowercased() ?? ""
    if last == "high", w.count >= 2, w[w.count - 2].lowercased() == "extra" {
      effort = "XHigh"; w.removeLast(2)
    } else if let level = levels[last] {
      effort = level; w.removeLast()
    } else if last == "no", thinking {
      effort = "None"; thinking = false; w.removeLast()
    }
    if effort.isEmpty && thinking { effort = "Thinking" }
    return (w, effort)
  }

  /// `<family> [effort] [Thinking] [Fast | Ultra Fast] [1M] [Priority] [[Deprecated]]`
  static func parse(_ name: String) -> Parsed {
    if let fusion = parseFusion(name) { return fusion }
    var t = name.trimmingCharacters(in: .whitespaces).split(whereSeparator: \.isWhitespace).map(String.init)
    var fast = false, ultraFast = false, long = false, priority = false, deprecated = false, effort = ""
    // [Deprecated], Ultra Fast, Fast [Mode], Highspeed, 1M and Priority may trail, in any order
    func stripTrailingFlags() {
      while !t.isEmpty {
        let last = t[t.count - 1].lowercased()
        let prev = t.count > 1 ? t[t.count - 2].lowercased() : ""
        let prev2 = t.count > 2 ? t[t.count - 3].lowercased() : ""
        if t.count > 1 && (last == "[deprecated]" || last == "(deprecated)") { deprecated = true; t.removeLast() }
        else if t.count > 3 && last == "mode" && prev == "fast" && prev2 == "ultra" { ultraFast = true; t.removeLast(3) }
        else if t.count > 2 && last == "mode" && (prev == "ultrafast" || prev == "ultra-fast" || prev == "ultraspeed") { ultraFast = true; t.removeLast(2) }
        else if t.count > 2 && last == "fast" && prev == "ultra" { ultraFast = true; t.removeLast(2) }
        else if t.count > 1 && (last == "ultrafast" || last == "ultra-fast" || last == "ultraspeed") { ultraFast = true; t.removeLast() }
        // Droid / Factory spells it "Opus 5.5 Fast Mode"; Kimi spells it "K2.7 Coding Highspeed"
        else if t.count > 2 && last == "mode" && prev == "fast" { fast = true; t.removeLast(2) }
        else if t.count > 2 && last == "speed" && prev == "high" { fast = true; t.removeLast(2) }
        else if t.count > 1 && (last == "fast" || last == "highspeed" || last == "high-speed") { fast = true; t.removeLast() }
        else if t.count > 1 && last == "1m" { long = true; t.removeLast() }
        else if t.count > 1 && last == "priority" { priority = true; t.removeLast() }
        else if let head = stripHyphenSuffix(t[t.count - 1], suffixes: ["-ultra-fast", "-ultrafast", "-ultraspeed"]) {
          ultraFast = true; t[t.count - 1] = head
        } else if let head = stripHyphenSuffix(t[t.count - 1], suffixes: ["-fast", "-high-speed", "-highspeed"]) {
          fast = true; t[t.count - 1] = head
        } else { break }
      }
    }
    stripTrailingFlags()
    if t.count > 1, t.last?.hasSuffix(")") == true {
      var open: Int?
      for i in stride(from: t.count - 1, through: 1, by: -1) {
        if t[i].hasPrefix("(") { open = i; break }
      }
      if let idx = open {
        var group = Array(t[idx...])
        group[0].removeFirst()
        group[group.count - 1].removeLast()
        let inner = group.filter { !$0.isEmpty }
        if !inner.isEmpty, inner.allSatisfy({ !$0.contains("(") && !$0.contains(")") }) {
          let p = parseEffortTokens(inner)
          if !p.effort.isEmpty && p.rest.isEmpty {
            effort = p.effort
            t.removeSubrange(idx...)
            stripTrailingFlags()
          }
        }
      }
    }
    if effort.isEmpty && t.count > 1 {
      let p = parseEffortTokens(Array(t.dropFirst()))
      if !p.effort.isEmpty {
        effort = p.effort
        t = [t[0]] + p.rest
        stripTrailingFlags()
      }
    }
    return Parsed(family: t.joined(separator: " "), effort: effort, fast: !ultraFast && fast, ultraFast: ultraFast, long: long, priority: priority, deprecated: deprecated)
  }

  /// `group` for the composer's model chip, which reads the same list on every redraw (a keystroke redraws it): the
  /// last list's families are kept
  static func grouped(_ options: [SessionOption], agent: String? = nil) -> [ModelFamily] {
    if let last = lastGroup, last.agent == agent, last.options == options { return last.families }
    let families = group(options, agent: agent)
    lastGroup = (options, agent, families)
    return families
  }
  private static var lastGroup: (options: [SessionOption], agent: String?, families: [ModelFamily])?

  private static func speedRank(_ v: ModelVariant) -> Int { v.ultraFast ? 2 : v.fast ? 1 : 0 }

  static func group(_ options: [SessionOption], agent: String? = nil) -> [ModelFamily] {
    struct Base: Hashable { var namespace: String?; var family: String }
    struct Tuple: Hashable { var base: Base; var effort: String; var fast: Bool; var ultraFast: Bool; var long: Bool; var priority: Bool; var lead: String?; var sidekick: String? }
    // With no provider metadata, equal parameter tuples are ambiguous, not interchangeable
    var tuples = Set<Tuple>(), ambiguous = Set<Base>()
    for o in options {
      let p = parse(o.name)
      let base = Base(namespace: o.source?.id ?? o.group?.id, family: p.family)
      let tuple = Tuple(base: base, effort: p.effort, fast: p.fast, ultraFast: p.ultraFast, long: p.long, priority: p.priority, lead: p.lead, sidekick: p.sidekick)
      if tuples.contains(tuple) { ambiguous.insert(base) }
      tuples.insert(tuple)
    }
    var order: [String] = []
    var map: [String: ModelFamily] = [:]
    for o in options {
      let p = parse(o.name)
      let namespace = o.source?.id ?? o.group?.id
      let separate = ambiguous.contains(Base(namespace: namespace, family: p.family))
      let source = o.source?.name ?? o.group?.name ?? (separate ? o.id : nil)
      // The TS keys verbatim (JSON arrays): settings `hiddenOptions` stores them, shared with the desktop
      let key = separate ? jsonKey([namespace, p.family, o.id]) : namespace.map { jsonKey([$0, p.family]) } ?? p.family
      var f = map[key] ?? {
        order.append(key)
        return ModelFamily(key: key, name: p.family, description: o.description, source: source, sourceKind: o.source?.kind,
                           variants: [])
      }()
      // Fusion pairs are Devin's own routing, like Adaptive
      if f.brand == nil { f.brand = p.lead != nil ? "devin" : optionBrand(o) }
      if f.description != o.description { f.description = nil }
      if let lead = p.lead {
        var fu = f.fusion ?? ([], [])
        if !fu.leads.contains(lead) { fu.leads.append(lead) }
        if let sk = p.sidekick, !fu.sidekicks.contains(sk) { fu.sidekicks.append(sk) }
        f.fusion = fu
      }
      f.variants.append(ModelVariant(id: o.id, name: o.name, effort: p.effort, fast: p.fast, ultraFast: p.ultraFast, long: p.long, priority: p.priority, deprecated: p.deprecated, lead: p.lead, sidekick: p.lead != nil ? p.sidekick : nil))
      map[key] = f
    }
    return order.map { key in
      var f = map[key]!
      if f.brand == nil, let agent { f.brand = VendorMarks.agentBrands[agent] }
      // The ranks read a copy: the sort mutates the family's variants
      let fusion = f.fusion
      let leadRank = { (v: ModelVariant) in fusion?.leads.firstIndex(of: v.lead ?? "") ?? 0 }
      let skRank = { (v: ModelVariant) in fusion?.sidekicks.firstIndex(of: v.sidekick ?? "") ?? 0 }
      f.variants.sort { a, b in
        let keys = [leadRank(a) - leadRank(b), (a.priority ? 1 : 0) - (b.priority ? 1 : 0), rank(a.effort) - rank(b.effort),
                    skRank(a) - skRank(b), speedRank(a) - speedRank(b), (a.long ? 1 : 0) - (b.long ? 1 : 0),
                    (a.deprecated ? 1 : 0) - (b.deprecated ? 1 : 0)]
        return (keys.first { $0 != 0 } ?? 0) < 0
      }
      var seen = Set<String>()
      f.efforts = f.variants.map(\.effort).filter { seen.insert($0).inserted }.sorted { rank($0) < rank($1) }
      f.hasFast = f.variants.contains(where: \.fast)
      f.hasUltraFast = f.variants.contains(where: \.ultraFast)
      f.hasLong = f.variants.contains(where: \.long)
      f.hasPriority = f.variants.contains(where: \.priority)
      f.deprecated = !f.variants.isEmpty && f.variants.allSatisfy(\.deprecated)
      return f
    }
  }

  /// `JSON.stringify` of a short array of strings and nulls, as models.ts builds a family's key
  static func jsonKey(_ parts: [String?]) -> String {
    let data = try? JSONSerialization.data(withJSONObject: parts.map { $0.map { $0 as Any } ?? NSNull() }, options: [.withoutEscapingSlashes])
    return data.flatMap { String(data: $0, encoding: .utf8) } ?? parts.map { $0 ?? "" }.joined(separator: "/")
  }

  /// True when the family offers multiple effort choices on the same (speed, long, priority) tier
  static func hasEmbeddedEfforts(_ f: ModelFamily) -> Bool {
    guard f.efforts.count > 1 else { return false }
    var byTier: [Int: Set<String>] = [:]
    for v in f.variants {
      let key = (v.ultraFast ? 8 : 0) | (v.fast ? 4 : 0) | (v.long ? 2 : 0) | (v.priority ? 1 : 0)
      byTier[key, default: []].insert(v.effort)
      if byTier[key]!.count > 1 { return true }
    }
    return false
  }

  /// Exact effort / speed / 1M first on the requested priority tier (defaulting to standard / non-priority)
  static func findVariant(_ f: ModelFamily, effort: String, fast: Bool, long: Bool, priority: Bool = false, ultraFast: Bool = false) -> ModelVariant? {
    func search(_ pool: [ModelVariant]) -> ModelVariant? {
      func hit(_ fa: Bool, _ uf: Bool, _ lo: Bool) -> ModelVariant? {
        pool.first { $0.effort == effort && $0.fast == fa && $0.ultraFast == uf && $0.long == lo }
      }
      if ultraFast {
        return hit(false, true, long) ?? hit(false, true, false)
          ?? hit(true, false, long) ?? hit(true, false, false)
          ?? hit(false, false, long) ?? hit(false, false, false)
          ?? pool.first { $0.effort == effort }
      }
      return hit(fast, false, long) ?? hit(fast, false, false)
        ?? hit(false, false, long) ?? hit(false, false, false)
        ?? pool.first { $0.effort == effort }
    }
    return search(f.variants.filter { $0.priority == priority }) ?? (priority ? search(f.variants) : nil)
  }

  /// The offered Fusion pair nearest to lead × effort × sidekick × fast
  static func findFusionVariant(_ f: ModelFamily, lead: String, effort: String, sidekick: String?, fast: Bool) -> ModelVariant? {
    let ofLead = f.variants.filter { $0.lead == lead }
    let pool = ofLead.isEmpty ? f.variants : ofLead
    func hit(_ e: String, _ sk: String?, _ fa: Bool) -> ModelVariant? {
      pool.first { $0.effort == e && (sk == nil || $0.sidekick == sk) && $0.fast == fa }
    }
    func at(_ e: String) -> ModelVariant? { hit(e, sidekick, fast) ?? hit(e, sidekick, false) ?? hit(e, nil, fast) ?? hit(e, nil, false) }
    var seen = Set<String>()
    let nearest = pool.map(\.effort).filter { $0 != effort && seen.insert($0).inserted }.sorted {
      let da = abs(rank($0) - rank(effort)), db = abs(rank($1) - rank(effort))
      return da != db ? da < db : rank($0) > rank($1)
    }
    return at(effort) ?? nearest.lazy.compactMap(at).first ?? pool.first
  }

  /// "GPT-6 Astra High + SWE-2 High Fast"
  static func fusionLabel(_ v: ModelVariant) -> String {
    let lead = [v.lead ?? "", v.effort].filter { !$0.isEmpty }.joined(separator: " ")
    let sk = [v.sidekick ?? "", v.fast ? "Fast" : ""].filter { !$0.isEmpty }.joined(separator: " ")
    return [lead, sk].filter { !$0.isEmpty }.joined(separator: " + ")
  }

  /// The vendor of an option: its wire id is the real identity ("asgard/kimi-k3"), the name only a label
  static func optionBrand(_ o: SessionOption) -> String? { VendorBrand.of(o.id, name: o.name) }

  /// A Standard / Thinking pair is a Thinking switch rather than two segments
  static func thinkingOnly(_ f: ModelFamily) -> Bool { hasEmbeddedEfforts(f) && f.efforts.count == 2 && f.efforts.contains("") && f.efforts.contains("Thinking") }
  static func variantScale(_ f: ModelFamily) -> Bool { hasEmbeddedEfforts(f) && !thinkingOnly(f) }
  static func fusionEfforts(_ f: ModelFamily, _ v: ModelVariant) -> [String] {
    let lead = v.lead ?? f.fusion?.leads.first ?? ""
    return f.efforts.filter { e in f.variants.contains { $0.lead == lead && $0.effort == e } }
  }
}

// MARK: - Native controls

/// composerControls.ts: reasoning levels, Fast and the badges, whatever the wire shape
enum ComposerControls {
  private static let levels = ["None", "Minimal", "Low", "Medium", "High", "XHigh", "Max", "Persistent", "Ultra", "Thinking"]

  private static func compact(_ value: String) -> String {
    value.lowercased().replacing(CatalogPatterns.levelWords, with: "").replacing(CatalogPatterns.separators, with: "")
  }

  /// Presentation only: Low / Medium / High / XHigh / Max / Persistent / Ultra; the wire ids stay
  static func effortLabel(_ option: SessionOption) -> String {
    func canonical(_ value: String) -> String? {
      let key = compact(value)
      return key == "extrahigh" ? "XHigh" : levels.first { $0.lowercased() == key }
    }
    return canonical(option.id) ?? canonical(option.name) ?? option.name
  }

  static func effortOptions(_ options: [SessionOption]) -> [SessionOption] {
    func rank(_ name: String) -> Int { levels.firstIndex(of: name) ?? levels.count }
    return options.map { var o = $0; o.name = effortLabel($0); return o }
      .enumerated().sorted { rank($0.element.name) != rank($1.element.name) ? rank($0.element.name) < rank($1.element.name) : $0.offset < $1.offset }
      .map(\.element)
  }

  static func isUltra(_ label: String?) -> Bool { label == "Ultra" }

  static func isReasoning(_ c: ConfigControl) -> Bool {
    c.category == "thought_level" || (c.category == nil && c.id.wholeMatch(of: CatalogPatterns.reasoningId) != nil)
  }

  /// Kimi folds thinking on / off into the effort select
  private static func toggleSide(_ o: SessionOption) -> String? {
    let key = compact(o.id).isEmpty ? compact(o.name) : compact(o.id)
    return key == "on" || key == "off" ? key : nil
  }

  /// Kimi keeps the previous model's leftover value: drop the stranger, keep the native set
  private static func nativeThoughtOptions(_ options: [SessionOption]) -> [SessionOption] {
    let toggles = options.filter { toggleSide($0) != nil }
    let efforts = options.filter { toggleSide($0) == nil }
    let ons = toggles.filter { toggleSide($0) == "on" }
    if toggles.contains(where: { toggleSide($0) == "off" }) { return options }
    if !ons.isEmpty && efforts.count > 1 { return efforts }
    if !ons.isEmpty && efforts.count == 1 { return ons }
    return options
  }

  struct Reasoning {
    var efforts: [SessionOption]
    var offId: String?
    var onId: String?
    var value: String?
    var off: Bool
  }

  static func presentReasoning(_ c: ConfigControl) -> Reasoning {
    let native = nativeThoughtOptions(c.options)
    let efforts = effortOptions(native.filter { toggleSide($0) == nil })
    let offId = native.first { toggleSide($0) == "off" }?.id
    let onId = native.first { toggleSide($0) == "on" }?.id
    let value = native.contains { $0.id == c.value } ? c.value : thoughtValue(native)
    return Reasoning(efforts: efforts, offId: offId, onId: onId, value: value, off: offId != nil && value == offId)
  }

  private static func thoughtValue(_ native: [SessionOption]) -> String? {
    let efforts = native.filter { toggleSide($0) == nil }
    return efforts.first { $0.id == "high" }?.id ?? efforts.first?.id ?? native.first { toggleSide($0) == "on" }?.id ?? native.first?.id
  }

  static func reasoningVisible(_ c: ConfigControl) -> Bool {
    let p = presentReasoning(c)
    return p.efforts.count > 1 || p.offId != nil
  }

  static func reasoningChip(_ c: ConfigControl) -> String? {
    let p = presentReasoning(c)
    return p.off ? nil : p.efforts.first { $0.id == p.value }?.name
  }

  enum SpeedTier: String {
    case standard = "Off", fast = "Fast", ultrafast = "Ultra Fast"

    init?(id: String?) {
      switch id {
      case "standard", "default", "off": self = .standard
      case "fast", "priority": self = .fast
      case "ultrafast": self = .ultrafast
      default: return nil
      }
    }
  }

  enum FastControlKind { case toggle, tiers }

  static func fastKind(_ c: ConfigControl) -> FastControlKind? {
    if c.type == "boolean" {
      let fast = c.category == sidekickFastCategory || c.id.firstMatch(of: CatalogPatterns.fastId) != nil
        || c.name.wholeMatch(of: CatalogPatterns.fastName) != nil
      return fast ? .toggle : nil
    }
    let tiers = c.options.compactMap { SpeedTier(id: $0.id) }
    guard tiers.count == c.options.count, tiers.contains(.standard), tiers.contains(where: { $0 != .standard }) else { return nil }
    // Ultra Fast is a distinct selection even on models offering just Off and Ultra Fast.
    return tiers.count == 2 && !tiers.contains(.ultrafast) ? .toggle : .tiers
  }

  static func isFast(_ c: ConfigControl) -> Bool { fastKind(c) != nil }

  /// Resolve the selected speed tier for both native speed controls and synthesized embedded speed selects
  static func speedTier(of c: ConfigControl) -> SpeedTier {
    if c.type == "boolean" { return c.value == "true" ? .fast : .standard }
    if let tier = SpeedTier(id: c.value) { return tier }
    if let option = c.options.first(where: { $0.id == c.value }), let tier = SpeedTier(rawValue: option.name) { return tier }
    return .standard
  }

  static func fastOn(_ c: ConfigControl) -> Bool {
    speedTier(of: c) != .standard
  }

  static func fastValue(_ c: ConfigControl, on: Bool) -> String {
    if c.type == "boolean" { return String(on) }
    return c.options.first { (SpeedTier(id: $0.id) != .standard) == on }?.id ?? (on ? "fast" : "standard")
  }

  static func modelConfigChip(_ c: ConfigControl) -> String? {
    if isFast(c) { return fastOn(c) ? speedTier(of: c).rawValue : nil }
    if c.type == "boolean" { return c.value == "true" ? c.name : nil }
    return c.options.first { $0.id == c.value }?.name
  }

  struct Tag: Hashable { var label: String; var ultra = false; var fast = false }

  /// The model chip's badges in the order they give way: effort (or Ultra), Fast, 1M, then the rest — regardless of
  /// whether a parameter comes from the model name (Droid's "Opus 5.5 Fast Mode") or a native control
  static func chipTags(_ cur: ModelFamily?, _ v: ModelVariant?, reasoning: [ConfigControl], modelConfig: [ConfigControl], standard: String) -> [Tag] {
    var efforts: [Tag] = [], speeds: [Tag] = [], rest: [Tag] = []
    let nativeLevel = reasoning.contains { reasoningChip($0) != nil }
    if let cur, let v, v.lead != nil || ModelCatalog.hasEmbeddedEfforts(cur) || !v.effort.isEmpty || v.fast || v.ultraFast || v.long || v.priority {
      let effort = nativeLevel ? "" : !v.effort.isEmpty ? v.effort : (v.lead == nil && ModelCatalog.hasEmbeddedEfforts(cur) ? standard : "")
      if !effort.isEmpty { efforts.append(Tag(label: effort)) }
      if v.ultraFast { speeds.append(Tag(label: "Ultra Fast", fast: true)) }
      else if v.fast { speeds.append(Tag(label: "Fast", fast: true)) }
      if v.priority { rest.append(Tag(label: "Priority")) }
      if v.long { rest.append(Tag(label: "1M")) }
    }
    for c in reasoning { if let level = reasoningChip(c) { efforts.append(Tag(label: level, ultra: isUltra(level))) } }
    for c in modelConfig {
      guard let label = modelConfigChip(c) else { continue }
      if isFast(c) { speeds.append(Tag(label: label, fast: true)) }
      else { rest.append(Tag(label: label)) }
    }
    return efforts + speeds + rest
  }

  /// The built-in agent's sidekick select (custom category), its level and its Fast, the model panel's second side
  static let sidekickCategory = "_sidekick", sidekickEffortCategory = "_sidekick_effort", sidekickFastCategory = "_sidekick_fast"
  /// The sidekick's value for none
  static let noSidekick = "none"

  /// One CLI a sidekick can run in, with its models in the select's order
  struct SidekickCli: Identifiable, Equatable {
    let id: String
    let name: String
    var options: [SessionOption]
  }

  /// composerControls.ts `sidekickClis`: the select's models by the CLI each runs in, which the host's select
  /// (host_sidekick.rs) puts in `group`, the session's own CLI first. None and options without a CLI (the built-in
  /// agent's own select) stay out, so fewer than two CLIs leave none to choose between
  static func sidekickClis(_ options: [SessionOption]) -> [SidekickCli] {
    var out: [SidekickCli] = []
    for o in options where o.id != noSidekick {
      guard let g = o.group else { continue }
      if let i = out.firstIndex(where: { $0.id == g.id }) {
        out[i].options.append(o)
      } else {
        out.append(SidekickCli(id: g.id, name: g.name, options: [o]))
      }
    }
    return out
  }

  /// composerControls.ts `sidekickChannel`: the channel a sidekick option comes through, its source; on the built-in
  /// agent's own select (no CLI in `group`) the provider it puts in `description`. The host's select keeps the CLI's
  /// name there, which is no channel
  static func sidekickChannel(_ o: SessionOption) -> String? {
    o.source?.name ?? (o.group == nil ? o.description : nil)
  }

  /// composerControls.ts `sidekickFamilies`: group sidekick options into the same ModelFamily shape the lead's list
  /// uses (collapsing embedded effort / Fast / 1M variants such as Factory's "Opus 5.5 Fast Mode" or Devin's "SWE-2 High Fast").
  static func sidekickFamilies(_ options: [SessionOption], cliId: String? = nil) -> [ModelFamily] {
    let real = options.filter { $0.id != noSidekick }
    let normalized: [SessionOption] = if cliId != nil {
      real.map { o in
        var copy = o
        copy.group = nil
        copy.description = nil
        return copy
      }
    } else {
      real.map { o in
        guard o.source == nil, o.group == nil, let desc = o.description, !desc.isEmpty else { return o }
        var copy = o
        copy.source = SessionOption.Source(id: desc, name: desc, kind: "custom")
        copy.description = nil
        return copy
      }
    }
    let families = ModelCatalog.group(normalized)
    guard let cliId else { return families }
    return families.map { f in
      var copy = f
      copy.key = "\(cliId)\u{0}\(f.key)"
      return copy
    }
  }

  /// Resolve the currently picked sidekick's family and variant across either a host-sidekick CLI list or a native select
  static func findSidekickFamily(_ options: [SessionOption], value: String?) -> (family: ModelFamily, variant: ModelVariant, cli: SidekickCli?)? {
    guard let value, !value.isEmpty, value != noSidekick else { return nil }
    let clis = sidekickClis(options)
    if !clis.isEmpty {
      for cli in clis {
        if let f = sidekickFamilies(cli.options, cliId: cli.id).first(where: { $0.variants.contains { $0.id == value } }),
           let v = f.variants.first(where: { $0.id == value }) {
          return (f, v, cli)
        }
      }
      return nil
    }
    guard let f = sidekickFamilies(options).first(where: { $0.variants.contains { $0.id == value } }),
          let v = f.variants.first(where: { $0.id == value }) else { return nil }
    return (f, v, nil)
  }

  /// Families filed under their channel in first-seen order, those without one first unlabelled; nil with fewer than two
  /// channels, where the list stays flat (ModelPicker.tsx `bySource`)
  static func byChannelFamilies(_ families: [ModelFamily]) -> [(channel: String, families: [ModelFamily])]? {
    var groups: [(channel: String, families: [ModelFamily])] = []
    for f in families {
      let channel = (f.source != nil && !f.variants.contains { $0.id == f.source }) ? (f.source ?? "") : ""
      if let i = groups.firstIndex(where: { $0.channel == channel }) { groups[i].families.append(f) } else { groups.append((channel, [f])) }
    }
    guard groups.filter({ !$0.channel.isEmpty }).count >= 2 else { return nil }
    return groups.filter { $0.channel.isEmpty } + groups.filter { !$0.channel.isEmpty }
  }

  /// Rows filed under their channel in first-seen order, those without one first unlabelled; nil with fewer than two
  /// channels, where the list stays flat (ModelPicker.tsx `bySource`)
  static func byChannel(_ options: [SessionOption]) -> [(channel: String, options: [SessionOption])]? {
    var groups: [(channel: String, options: [SessionOption])] = []
    for o in options {
      let channel = sidekickChannel(o) ?? ""
      if let i = groups.firstIndex(where: { $0.channel == channel }) { groups[i].options.append(o) } else { groups.append((channel, [o])) }
    }
    guard groups.filter({ !$0.channel.isEmpty }).count >= 2 else { return nil }
    return groups.filter { $0.channel.isEmpty } + groups.filter { !$0.channel.isEmpty }
  }

  /// A permission level offered as a config option (the built-in agent's approval, Claude's levels split off its modes
  /// by the engine): a bean of its own
  static let permissionCategory = "_permission_mode"

  /// Composer.tsx `split`: beside a permission control the modes get no bean. The first is the resting one; the rest
  /// are working modes, entered by name from the `/` list and shown as a pill while in force. nil without that split
  static func workingModes(_ controls: SessionControls) -> [SessionOption]? {
    guard !controls.modes.isEmpty, controls.options.contains(where: { $0.category == permissionCategory && $0.type != "boolean" }) else {
      return nil
    }
    return Array(controls.modes.dropFirst())
  }

  /// The working mode in force (the pill), nil at rest or without the split
  static func workingMode(_ controls: SessionControls) -> SessionOption? {
    workingModes(controls)?.first { $0.id == controls.modeId }
  }

  /// The toolbar's split: model selectors, reasoning, model parameters, working modes, the permission level, the
  /// sidekick, the rest
  struct Split {
    var models: [ConfigControl] = []; var reasoning: [ConfigControl] = []; var modelConfig: [ConfigControl] = []; var collaboration: [ConfigControl] = []
    var permission: [ConfigControl] = []; var agent: [ConfigControl] = []
    var sidekick: [ConfigControl] = []; var sidekickEffort: [ConfigControl] = []; var sidekickFast: [ConfigControl] = []
    var other: [ConfigControl] = []
  }

  static func split(_ options: [ConfigControl]) -> Split {
    var s = Split()
    for c in options {
      if isReasoning(c) { s.reasoning.append(c) }
      else if c.category == "collaboration_mode" && c.type != "boolean" { s.collaboration.append(c) }
      else if c.category == permissionCategory && c.type != "boolean" { s.permission.append(c) }
      else if c.type != "boolean" && (c.category == "agent" || (c.category == nil && c.id == "agent")) { s.agent.append(c) }
      else if c.category == sidekickCategory && c.type != "boolean" { s.sidekick.append(c) }
      else if c.category == sidekickEffortCategory && c.type != "boolean" { s.sidekickEffort.append(c) }
      else if c.category == sidekickFastCategory { s.sidekickFast.append(c) }
      else if c.category == "model_config" || c.category == "speed" { s.modelConfig.append(c) }
      else if c.type != "boolean" && (c.category == "model" || (c.category == nil && (c.id == "model" || ModelCatalog.group(c.options).count < c.options.count))) { s.models.append(c) }
      else { s.other.append(c) }
    }
    return s
  }
}
