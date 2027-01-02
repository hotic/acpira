import AcpiraDesign
import AcpiraModels
import QuickLook
import SwiftUI

// The user's prompt card (Turns.tsx UserMessage + Attachments.tsx TurnAttachments), the permission card
// (Permission.tsx + permissionOptions.ts) and the row under a finished reply (TurnActions.tsx).

// MARK: - User message

/// A sent prompt: a right-aligned bubble on the chip fill, no outline; attachments sit above the text inside the same
/// bubble so attachment-only prompts (images, annotations, files) keep a bubble too. The bubble's right edge meets the
/// prose's (the agent turn's --pad). A long press opens message actions; Select text hands the text to native range
/// selection without hiding Edit or Set as goal (Goal.tsx).
struct UserMessageCard: View {
  let turn: UserTurn
  /// The prompt's place in the transcript; nil for a prompt steered into a turn, which is not rewritten on its own
  var index: Int?
  var editable = false
  var goal = false
  #if canImport(UIKit)
  @State private var selection = TextSelectionScope()
  @State private var selectRequested = false
  @Environment(\.deferSelectionSurface) private var deferSelection
  #endif
  @Environment(\.sessionActions) private var actions
  @Environment(\.promptCommands) private var commands
  @Environment(\.mentionPersonas) private var personas
  @Environment(\.media) private var media

  /// The names whose tokens get pills, as the composer painted them; a recorded command keeps its pill even after the
  /// agent stops advertising it
  private var marks: PromptMarkNames {
    PromptMarkNames(commands: commands + [turn.command].compactMap { $0 }, summons: personas.map(\.name))
  }

  var body: some View {
    if turn.auto != true {
      let shown = turn.text.trimmingTrailingWhitespace()
      let attachments = turn.attachments ?? []
      let hasAttachments = attachments.contains { if case .unknown = $0 { false } else { true } }
      let hasText = !shown.isEmpty
      if hasAttachments || hasText {
        let shape = RoundedRectangle(cornerRadius: Metrics.rBubble)
        let edit = editable ? index : nil
        VStack(alignment: .leading, spacing: Metrics.s2) {
          if hasAttachments {
            TurnAttachments(attachments: attachments)
              .environment(\.inMessageBubble, true)
          }
          if hasText {
            #if canImport(UIKit)
            let hasPromptMarks = hasMarks(shown)
            let mountSelection = !deferSelection || selectRequested || hasPromptMarks
            #endif
            // Keep native text drawing: a custom TextRenderer can leave multi-screen prompts blank in a live scroll view.
            // The font, line boxes and CJK wrapping still match the selection surface.
            Text(markedPrompt(shown, names: marks))
              .font(WebType.text1.font())
              .lineBox(WebType.text1)
              .tracking(WebType.text1.tracking)
              .foregroundStyle(Palette.fgStrong)
              .fixedSize(horizontal: false, vertical: true)
              #if canImport(UIKit)
              .accessibilityHidden(mountSelection)
              .overlay {
                if mountSelection {
                  // Only a prompt holding a pill or actively selecting mounts the native UITextView in hosted threads
                  TextSelectionSurface(text: selectionContent(shown, style: WebType.text1), actions: promptActions(edit: edit),
                                       marks: hasPromptMarks ? marks : nil)
                    .environment(\.textSelectionScope, selection)
                }
              }
              #else
              .textSelection(.enabled)
              #endif
          }
        }
        // Uniform s3 around attachments keeps concentric corners (rBubble - s3 == rMd); text-only keeps its tighter inset.
        .padding(.leading, hasText ? Metrics.s3 + Metrics.s0_5 : Metrics.s3)
        .padding(.trailing, hasText ? Metrics.s3 + Metrics.s0_5 : Metrics.s3)
        .padding(.top, hasAttachments ? Metrics.s3 : Metrics.s2_5)
        .padding(.bottom, hasText ? Metrics.s2_5 : Metrics.s3)
        .background(shape.fill(Palette.bg0).overlay(shape.fill(Palette.bubbleBg)))
        .modifier(VoiceLanding(text: shown, index: index, session: media.session))
        .modifier(PromptMenu(show: edit != nil || hasText, shape: shape) {
          if let edit {
            Button { actions.editPrompt(edit) } label: { MenuLabel(t("history.edit"), symbol: "pencil") }
          }
          if hasText {
            Button {
              UIPasteboardBridge.copy(shown)
              actions.toast(t("code.copied"), .copy)
            } label: {
              MenuLabel(t("common.copy"), symbol: "doc.on.doc")
            }
          }
          if goal {
            Button {
              actions.goal(.set, turn.text.trimmingCharacters(in: .whitespacesAndNewlines))
            } label: {
              MenuLabel(t("goal.setFromPrompt"), symbol: "flag")
            }
          }
          #if canImport(UIKit)
          if hasText {
            Button {
              if selection.target != nil {
                selection.select()
              } else {
                selection.pendingSelect = true
                selectRequested = true
              }
            } label: {
              MenuLabel(t("history.selectText"), symbol: "text.cursor")
            }
          }
          #endif
        })
        #if canImport(UIKit)
        .onChange(of: index) { _, _ in
          selectRequested = false
          selection.pendingSelect = false
        }
        .onChange(of: selection.active) { was, now in
          if was && !now { selectRequested = false }
        }
        .environment(\.textSelectionScope, selection)
        #endif
        .padding(.leading, Metrics.bubbleInset)
        .padding(.horizontal, Metrics.pad)
        .frame(maxWidth: .infinity, alignment: .trailing)
      }
    }
  }

  #if canImport(UIKit)
  /// Whether the prompt holds a command or summon token the painter would draw a pill behind
  private func hasMarks(_ text: String) -> Bool {
    guard text.contains("/") || text.contains("@") else { return false }
    return !SlashCommands.renderedMarks(text, commands: marks.commands, summons: marks.summons).marks.isEmpty
  }

  private func promptActions(edit: Int?) -> [SelectionAction] {
    var items: [SelectionAction] = []
    if let edit {
      items.append(SelectionAction(title: t("history.edit"), image: "pencil") { _ in actions.editPrompt(edit) })
    }
    if goal {
      items.append(SelectionAction(title: t("goal.setFromPrompt"), image: "flag") { _ in
        actions.goal(.set, turn.text.trimmingCharacters(in: .whitespacesAndNewlines))
      })
    }
    return items
  }
  #endif
}

/// The prompt's long-press menu, left off when it would hold nothing; the lifted preview keeps the bubble's corners
private struct PromptMenu<Items: View>: ViewModifier {
  var show: Bool
  var shape: RoundedRectangle
  #if canImport(UIKit)
  @Environment(\.textSelectionScope) private var selection
  #endif
  @ViewBuilder var items: Items

  func body(content: Content) -> some View {
    if show {
      #if canImport(UIKit)
      content.contentShape(.contextMenuPreview, shape).contextMenu {
        // Keep the same view tree when handing the gesture to selection, so its native text view survives.
        if selection?.active != true { items }
      }
      #else
      content.contextMenu { items }
      #endif
    } else {
      content
    }
  }
}

/// A prompt steered into a running turn: the same card, inside the turn's process at the point it joined
struct SteeredMessage: View {
  let block: SteerBlock
  var body: some View {
    UserMessageCard(turn: UserTurn(text: block.text, attachments: block.attachments))
      .padding(.horizontal, -Metrics.pad)
  }
}

extension EnvironmentValues {
  /// Attachments rendered inside a user prompt bubble adapt their fill and corner radius to sit concentrically on `bubbleBg`
  @Entry var inMessageBubble = false
}

/// Attachment pills and image tiles, wrapping; quotes ride one annotations chip ahead of them
struct TurnAttachments: View {
  let attachments: [Attachment]
  @State private var preview: URL?
  @Environment(\.media) private var media
  @Environment(\.inMessageBubble) private var inBubble
  @Environment(AppModel.self) private var model: AppModel?

  var body: some View {
    let opener = FileOpener(model: model, session: media.session) { preview = $0 }
    FlowLayout(spacing: inBubble ? Metrics.s2 : Metrics.gap, alignment: inBubble ? .leading : .trailing, shrink: inBubble) {
      // The prompt's quotes lead as one read-only annotations chip (Attachments.tsx TurnAttachments)
      if attachments.contains(where: { if case .quote = $0 { true } else { false } }) {
        QuoteChip(items: .constant(attachments), readOnly: true)
      }
      ForEach(Array(attachments.enumerated()), id: \.offset) { _, item in
        switch item {
        case .image(let blob, _, let name):
          // Inline pixels when the app staged the photo itself, else the engine's blob
          AttachmentThumbnail(blob: blob, name: name)
        // A video shows its first frame and opens in Quick Look; another file on the computer opens in the chat's
        // file page, as a staged one does (FileOpener)
        case .file(let uri, let name):
          if let link = SessionLinks.parse(uri) {
            AttachmentPill(name: SessionLinks.chipLabel(name, link.locator), icon: .messageSquareText, onOpen: opener.open(uri: uri))
          } else if let video = VideoSource.of(uri: uri, name: name, session: media.session, loader: media.loader) {
            VideoAttachmentTile(source: video, name: name) { preview = $0 }
          } else {
            AttachmentPill(name: name, icon: Attachment.isVideo(name: name) ? .fileVideo : .fileText,
                           onOpen: opener.open(uri: uri))
          }
        case .text(let blob, let name, _):
          TextAttachmentChip(blob: blob, name: name)
        case .selection(let uri, let name, let start, let end, _):
          AttachmentPill(name: "\(name) \(start == end ? "L\(start)" : "L\(start)-\(end)")", icon: .textSelect,
                         onOpen: opener.open(uri: uri, line: start))
        case .quote, .unknown:
          EmptyView()
        }
      }
    }
    .quickLookPreview($preview)
  }
}

struct AttachmentPill: View {
  let name: String
  let icon: LucideIcon
  /// What a tap on the glyph and name opens (FileOpener), if the file can be shown here
  var onOpen: (() -> Void)? = nil
  /// A staged pill's ✕, after the name
  var onRemove: (() -> Void)? = nil
  @Environment(\.inMessageBubble) private var inBubble
  var body: some View {
    HStack(spacing: Metrics.s1) {
      let label = HStack(spacing: Metrics.s1) {
        Icon(icon, size: WebMetrics.icon).foregroundStyle(Palette.fg3)
        Text(web: name).lineLimit(1).truncationMode(.middle)
      }
      if let onOpen {
        Button(action: onOpen) { label.contentShape(Rectangle()) }
          .buttonStyle(.plain)
          .accessibilityHint(Text(web: t("common.open")))
      } else {
        label
      }
      if let onRemove {
        Button(action: onRemove) {
          Icon(.x, size: Metrics.chevron, strokeWidth: 2)
            .foregroundStyle(Palette.fg3)
            .frame(width: WebMetrics.ctlSm, height: WebMetrics.ctlSm)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        // The ✕'s hit square reaches into the pill's padding, so its glyph keeps the same inset as the icon
        .padding(.trailing, (Metrics.chevron - WebMetrics.ctlSm) / 2)
        .accessibilityLabel(Text(web: t("common.remove")))
      }
    }
    .textStyle(WebType.text3, weight: .medium)
    .foregroundStyle(Palette.fg2)
    .padding(.horizontal, Metrics.s2)
    .frame(height: WebMetrics.ctlSm)
    .background(inBubble ? Palette.active : Palette.chip, in: RoundedRectangle(cornerRadius: inBubble ? Metrics.rMd : Metrics.rSm))
  }
}

/// flex-wrap: items left to right, wrapping at the proposed width, rows aligned to their tops. An item wider than a row
/// is offered the row's width (a pill truncates its name instead of running off the screen). `.trailing` or `shrink`
/// takes only the widest row's width so bubbles hug their attachments instead of stretching across the column
struct FlowLayout: Layout {
  var spacing: CGFloat
  var alignment: HorizontalAlignment = .leading
  var shrink = false

  func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
    let rows = arrange(width: proposal.width ?? .infinity, subviews: subviews)
    let width = rows.map { $0.width }.max() ?? 0
    let height = rows.map(\.height).reduce(0, +) + spacing * CGFloat(max(0, rows.count - 1))
    return CGSize(width: alignment == .trailing || shrink ? width : proposal.width ?? width, height: height)
  }

  func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
    var y = bounds.minY
    for row in arrange(width: bounds.width, subviews: subviews) {
      var x = alignment == .trailing ? bounds.maxX - row.width : bounds.minX
      for (index, size) in zip(row.items, row.sizes) {
        subviews[index].place(at: CGPoint(x: x, y: y), proposal: ProposedViewSize(size))
        x += size.width + spacing
      }
      y += row.height + spacing
    }
  }

  private struct FlowRow { var items: [Int] = []; var sizes: [CGSize] = []; var width: CGFloat = 0; var height: CGFloat = 0 }

  private func arrange(width: CGFloat, subviews: Subviews) -> [FlowRow] {
    var rows: [FlowRow] = []
    var row = FlowRow()
    for (i, view) in subviews.enumerated() {
      var size = view.sizeThatFits(.unspecified)
      if size.width > width { size = view.sizeThatFits(ProposedViewSize(width: width, height: nil)) }
      let next = row.items.isEmpty ? size.width : row.width + spacing + size.width
      if next > width && !row.items.isEmpty {
        rows.append(row); row = FlowRow()
      }
      row.width = row.items.isEmpty ? size.width : row.width + spacing + size.width
      row.height = max(row.height, size.height)
      row.items.append(i)
      row.sizes.append(size)
    }
    if !row.items.isEmpty { rows.append(row) }
    return rows
  }
}

// MARK: - Permission

/// One option as the card shows it: known CLI labels shortened, unfamiliar ones verbatim
struct DisplayOption: Identifiable {
  var id: String
  var label: String
  var kind: PermissionKind
  var detail: String?
  var bypass = false
}

/// Complete adapter plan headings (permissionOptions.ts PLAN_TITLES); custom mode names stay the agent's text
private let planTitles: [String: String] = [
  "Approve Plan": "permission.plan.approve", "Ready to code?": "permission.plan.ready",
  "Implement this plan?": "permission.plan.implementTitle", "Enter plan mode": "permission.plan.enterTitle",
  "EnterPlanMode": "permission.plan.enterTitle", "Exit plan mode": "permission.plan.exitTitle",
  "ExitPlanMode": "permission.plan.exitTitle", "exit_plan_mode": "permission.plan.exitTitle",
]

/// planApprovalTitle: a known plan heading in the current language, anything else verbatim
func planApprovalTitle(_ title: String) -> String { planTitles[title].map { t($0) } ?? title }

/// Known plan approval options (PLAN_OPTIONS): Claude's and Codex's exact labels, matched with their kind
private let planOptions: [(kind: PermissionKind, labels: [String], key: String, bypass: Bool)] = [
  (.allow_once, ["Yes, manually approve edits", "Yes, and manually approve edits"], "permission.plan.manual", false),
  (.reject_once, ["No, keep planning"], "permission.plan.continue", false),
  (.allow_always, ["Yes, and use auto mode", "Yes, and use \"auto\" mode"], "permission.plan.auto", false),
  (.allow_always, ["Yes, auto-accept edits", "Yes, and auto-accept edits"], "permission.plan.acceptEdits", false),
  (.allow_always, ["Yes, and bypass permissions"], "permission.plan.bypass", true),
  (.allow_once, ["Yes, implement this plan"], "permission.plan.implement", false),
  // Codex also uses this rejection on ordinary approvals; it keeps its exact meaning
  (.reject_once, ["No, and tell Codex what to do differently"], "permission.feedbackCodex", false),
  (.allow_once, ["Yes, enter plan mode"], "permission.plan.enter", false),
  (.reject_once, ["No, start implementing now"], "permission.plan.start", false),
]

/// permissionOption's patterns, compiled once each: the card relabels its options every time it is built
private enum PermissionPatterns {
  private static var cache: [String: NSRegularExpression] = [:]

  static func compiled(_ pattern: String) -> NSRegularExpression? {
    if let kept = cache[pattern] { return kept }
    let made = try? NSRegularExpression(pattern: pattern, options: [.caseInsensitive])
    cache[pattern] = made
    return made
  }
}

/// permissionOption: ACP kinds say nothing of scope, so only complete, known labels are rewritten. `plan`: the option
/// belongs to a linked plan approval, where Build / Revise and Kimi's reject-and-exit are localized too
func permissionOption(_ option: PermissionOption, plan: Bool = false) -> DisplayOption {
  var out = DisplayOption(id: option.id, label: option.label, kind: option.kind, detail: option.detail)
  let label = option.label
  func matches(_ pattern: String) -> [String]? {
    guard let regex = PermissionPatterns.compiled(pattern),
          let m = regex.firstMatch(in: label, range: NSRange(label.startIndex..., in: label)) else { return nil }
    return (0..<m.numberOfRanges).map { i in
      Range(m.range(at: i), in: label).map { String(label[$0]) } ?? ""
    }
  }
  if let known = planOptions.first(where: { $0.kind == option.kind && $0.labels.contains(label) }) {
    out.label = t(known.key); out.bypass = known.bypass; return out
  }
  if plan {
    switch (option.kind, label) {
    case (.allow_once, "Build"): out.label = t("plan.build"); return out
    case (.reject_once, "Revise"): out.label = t("plan.revise"); return out
    case (.allow_always, "Build with Bypass Permissions"): out.label = t("permission.plan.buildBypass"); out.bypass = true; return out
    case (.reject_once, "Reject and exit Plan mode"): out.label = t("permission.plan.rejectExit"); return out
    default: break
    }
  }
  if option.kind == .allow_once, matches("^(Allow|Allow once|Yes|Yes, allow once|Yes, proceed|Yes, just this once)$") != nil {
    out.label = t("permission.once"); return out
  }
  if option.kind == .reject_once, matches("^(Reject|Reject once|Deny|No|No, reject|Cancel|No, continue without running it)$") != nil {
    out.label = t("permission.reject"); return out
  }
  guard option.kind == .allow_always else { return out }
  if matches("^(Yes, during this session|Yes, and (?:don't|do not) ask again for this command in this session|Allow for this session)$") != nil {
    out.label = t("permission.session"); return out
  }
  // Case-sensitive like the TypeScript, whose pattern carries no `i` flag
  if let m = label.wholeMatch(of: /Yes, clear context(?: \((\d+(?:\.\d+)?)% used\))? and (use auto mode|bypass permissions|auto-accept edits)/) {
    let key = m.2 == "use auto mode" ? "permission.plan.clearAuto" : m.2 == "bypass permissions" ? "permission.plan.clearBypass"
      : "permission.plan.clearAcceptEdits"
    out.label = t(key, ["usage": m.1.map { t("permission.plan.usage", ["percent": String($0)]) } ?? ""])
    out.bypass = m.2 == "bypass permissions"
    return out
  }
  if label == "Yes, switch to bypass mode" { out.label = t("permission.bypass"); out.bypass = true; return out }
  let session = matches("^Yes, allow `([^`]+)` commands \\(this session\\)$") ?? matches("^Always allow `([^`]+)` in this session$")
    ?? matches("^Yes, and (?:don't|do not) ask again for commands that start with `([^`]+)`$")
  let dontAsk = matches("^Yes, and (?:don't|do not) ask again for (.+) commands$").map(\.[1]).flatMap { $0 != "similar" ? $0 : nil }
  let project = matches("^Yes, always allow `([^`]+)` commands in `([^`]+)`$")
  let all = matches("^Yes, always allow `([^`]+)` commands in all projects$")
  guard let command = session?[1] ?? dontAsk ?? project?[1] ?? all?[1] else { return out }
  out.label = session != nil || dontAsk != nil ? t("permission.session")
    : project.map { t("permission.project", ["project": $0[2]]) } ?? t("permission.allProjects")
  out.detail = t("permission.commands", ["command": command])
  return out
}

/// An approval request: title row, the command, then the extra-grants menu on the left and reject / allow on the right
struct PermissionCard: View {
  let block: PermissionBlock
  var onChoose: (String) -> Void = { _ in }

  var body: some View {
    let options = block.options.map { permissionOption($0, plan: block.planId != nil) }
    // Several allow_once and no allow_always: a list of answers, every option an equal button
    let flat = !options.contains { $0.kind == .allow_always } && options.filter { $0.kind == .allow_once }.count > 1
    let allow = flat ? nil : options.first { $0.kind == .allow_once }
    let reject = flat ? nil : options.first { $0.kind == .reject_once }
    let more = flat ? [] : options.filter { $0.id != allow?.id && $0.id != reject?.id }
    let title = block.command != nil ? t("permission.run") : planApprovalTitle(block.title)

    VStack(alignment: .leading, spacing: Metrics.gap) {
      Row(dense: true) {
        if block.command != nil { Icon(.terminal, size: WebMetrics.icon) }
      } content: {
        Text(web: title).textStyle(WebType.text2, weight: .medium).foregroundStyle(Palette.popFg2)
      }
      if let command = block.command {
        Text(web: command, size: WebType.mono.size)
          .textStyle(WebType.mono)
          .foregroundStyle(Palette.fg1)
          .fixedSize(horizontal: false, vertical: true)
      }
      if let description = block.description {
        Text(web: description).textStyle(WebType.text3).foregroundStyle(Palette.popFg2)
          .fixedSize(horizontal: false, vertical: true)
      }
      if flat {
        FlowLayout(spacing: Metrics.gap) {
          ForEach(options) { o in
            Button(web: o.label) { choose(o) }
              .modifier(CardButton(primary: false))
              .fixedSize(horizontal: false, vertical: true)
          }
        }
      } else {
        // justify-between with a --gap: the menu left, the answers pushed right, one gap between them at the least
        HStack(spacing: 0) {
          if !more.isEmpty {
            PopupMenu {
              ForEach(more.filter { !$0.bypass } + more.filter(\.bypass)) { o in
                Button { onChoose(o.id) } label: {
                  Text(web: o.label)
                  if let detail = o.detail { Text(web: detail) }
                }
              }
            } label: {
              Text(web: t("permission.more"))
              Icon(.chevronDown, size: WebMetrics.icon)
            }
            .modifier(CardButton(primary: false))
            .menuStyle(.button)
            .fixedSize()
          }
          Spacer(minLength: more.isEmpty ? 0 : Metrics.gap)
          // Keep short choices side by side; external labels wrap whole buttons without hiding permission text.
          FlowLayout(spacing: Metrics.gap, alignment: .trailing) {
            if let reject {
              Button(web: reject.label) { choose(reject) }
                .modifier(CardButton(primary: block.defaultToNo == true))
                .fixedSize(horizontal: false, vertical: true)
            }
            if let allow {
              Button(web: allow.label) { choose(allow) }
                .modifier(CardButton(primary: block.defaultToNo != true))
                .fixedSize(horizontal: false, vertical: true)
            }
          }
        }
      }
    }
    .padding(Metrics.pad)
    .frame(maxWidth: .infinity, alignment: .leading)
    // The dock cards' glass: an approval asks for an answer as the question card does
    .modifier(CardSurface())
  }

  /// An answer from the card's own buttons; the extra grants are system menu items, left as the system plays them
  private func choose(_ option: DisplayOption) {
    switch option.kind {
    case .allow_once, .allow_always: Haptics.play(.approve)
    case .reject_once, .reject_always: Haptics.play(.reject)
    case .unknown: break
    }
    onChoose(option.id)
  }
}

// MARK: - Turn actions

/// Retry · copy the reply · its screenshot · fork from this turn · response statistics; hugs the reply (-mt-gap) at
/// --ctl-sm. Retry shows only on the newest reply when it failed in a way Retry answers (`retryableTurn`, the alert
/// card's rule), so it stays at hand after the card is dismissed. A reply with nothing in it offers no copy, screenshot
/// or statistics. Only the newest reply shows the row at rest; an older one shows it while a tap has it open
/// (`TurnReveal`). The row keeps its height either way, so showing it moves nothing, as the desktop's hover does
struct TurnActions: View {
  let turn: AgentTurn
  var index = 0
  /// The prompt's selections, which name the model when the peer did not
  var settings: TurnSettings?
  var retry = false
  /// The session's newest turn (`-popup stats` opens its card)
  var last = false
  @Environment(\.sessionActions) private var sessionActions
  @Environment(\.planContext) private var context
  @Environment(\.initialPopup) private var initialPopup
  @Environment(\.media) private var media
  @Environment(\.chatAgent) private var agent
  @Environment(\.agentAccent) private var accent
  @Environment(\.displayScale) private var displayScale
  @Environment(AppModel.self) private var model: AppModel?
  @Environment(\.turnReveal) private var reveal
  @Environment(\.accessibilityVoiceOverEnabled) private var voiceOver
  @State private var copied = false
  @State private var stats = false
  /// A screenshot is being drawn: a second tap waits for it
  @State private var sharing = false

  /// A tap to open the row is no gesture VoiceOver offers: with it on, every reply keeps its row
  private var shown: Bool { last || voiceOver || reveal?.index == index }

  var body: some View {
    let shown = shown
    Group {
      if shown {
        let content = hasTurnContent(turn)
        HStack(spacing: Metrics.s0_5) {
          if retry {
            IconButton(.rotateCcw, size: .web, label: t("common.retry")) { sessionActions.retry() }
              .accessibilityHint(Text(web: t("alert.retryHint")))
          }
          let reply = replyMarkdown(turn)
          if let id = media.session, let model, !reply.isEmpty, model.handoffParent(id, index) != nil {
            let direct = model.directHandoff(id, index)
            IconButton(.cornerUpLeft, size: .web, label: t(direct ? "sideChat.send" : "sideChat.sendToComposer")) {
              model.handoff(id, index: index, text: reply, direct: direct)
            }
            .disabled(direct && model.pendingHandoff != nil)
          }
          if !reply.isEmpty {
            IconButton(copied ? .check : .copy, size: .web, label: copied ? t("code.copied") : t("turn.copy")) {
              UIPasteboardBridge.copy(reply)
              Haptics.play(.copy)
              copied = true
              sessionActions.toast(t("code.copied"), .copy)
            }
          }
          if content, let id = media.session {
            IconButton(.link, size: .web, label: t("turn.copyLink")) {
              guard let view = model?.views[id] else { return }
              UIPasteboardBridge.copy(SessionLinks.replyLink(view, at: index))
              Haptics.play(.copy)
              sessionActions.toast(t("session.copied.link"), .link)
            }
          }
          // Where the picture can open: a chat with a Lightbox (a child's transcript shows no action row at all)
          if media.lightbox != nil, !ShareContent(turn).isEmpty {
            IconButton(.image, size: .web, label: t("turn.share")) { share() }
          }
          forkMenu
          if content {
            IconButton(.chartNoAxesColumn, size: .web, label: t("turn.stats"), open: stats) { stats.toggle() }
              .popover(isPresented: $stats) {
                TurnStats(turn: turn, model: modelLabel(turn.usage, settings: settings, controls: context.controls))
                  .presentationCompactAdaptation(.popover)
              }
          }
        }
        .transition(.opacity)
        .task(id: copied) {
          // The check stands for a moment, then the copy glyph returns
          guard copied else { return }
          try? await Task.sleep(for: .milliseconds(1500))
          copied = false
        }
        .task {
          // `-popup stats`: the newest reply's card, once the thread has settled on screen (screenshots)
          guard initialPopup == "stats", last, content else { return }
          try? await Task.sleep(for: .seconds(1))
          stats = true
        }
        .task {
          // `-popup share`: the newest reply's screenshot in the Lightbox (screenshots)
          guard initialPopup == "share", last else { return }
          try? await Task.sleep(for: .seconds(1))
          share()
        }
      } else {
        // Reserve the exact row height without splitting turn blocks or mounting hidden buttons on older turns
        Color.clear
      }
    }
    .frame(maxWidth: .infinity, minHeight: WebMetrics.ctlSm, maxHeight: WebMetrics.ctlSm, alignment: .trailing)
    .padding(.top, -Metrics.gap)
    .allowsHitTesting(shown)
    .accessibilityHidden(!shown)
    .animation(.easeOut(duration: Motion.dur), value: shown)
  }

  private var forkMenu: some View {
    let current = agent?.id ?? ""
    let targets = forkTargets(model?.agents ?? [], current: current)
    let supportsBranch = model?.supportsForkBranch ?? true
    let inBranch = media.session.map { id in
      hasLiveBranchRoot(model?.summary(id), in: model?.summaries ?? [], projectOf: model?.projectOf)
    } ?? false
    let pickKind = supportsBranch && !inBranch
    let directBranch = supportsBranch && inBranch
    return PopupMenu {
      Section(t("turn.fork")) {
        if pickKind {
          forkKindEntry(branch: true, title: t("session.fork.branch"), symbol: "arrow.turn.down.right", targets: targets)
          forkKindEntry(branch: false, title: t("session.fork.sibling"), symbol: "arrow.triangle.branch", targets: targets)
        } else {
          ForEach(targets) { target in
            Button {
              sessionActions.fork(index, target.id, directBranch)
            } label: {
              Label {
                Text(verbatim: target.name)
                if target.available == false { Text(verbatim: t("agent.notInstalled")) }
              } icon: {
                MenuSymbols.agentMark(target, scale: displayScale)
              }
            }
            .disabled(target.available == false)
          }
        }
      }
    } label: {
      Icon(.gitBranch, size: WebMetrics.icon)
    }
    .menuStyle(.button)
    .menuOrder(.fixed)
    .buttonStyle(IconButtonStyle(side: WebMetrics.ctlSm))
    .disabled(targets.isEmpty)
    .accessibilityLabel(Text(web: t("turn.fork")))
  }

  @ViewBuilder
  private func forkKindEntry(branch: Bool, title: String, symbol: String, targets: [AgentInfo]) -> some View {
    if targets.count > 1 {
      Menu {
        ForEach(targets) { target in
          Button {
            sessionActions.fork(index, target.id, branch)
          } label: {
            Label {
              Text(verbatim: target.name)
              if target.available == false { Text(verbatim: t("agent.notInstalled")) }
            } icon: {
              MenuSymbols.agentMark(target, scale: displayScale)
            }
          }
          .disabled(target.available == false)
        }
      } label: {
        Label(title, systemImage: symbol)
      }
    } else if let only = targets.first {
      Button {
        sessionActions.fork(index, only.id, branch)
      } label: {
        Label {
          Text(verbatim: title)
          if only.available == false { Text(verbatim: t("agent.notInstalled")) }
        } icon: {
          Image(systemName: symbol)
        }
      }
      .disabled(only.available == false)
    }
  }

  /// The reply as a watermarked picture at the desktop reading width, opened framed in the chat's Lightbox
  private func share() {
    #if canImport(UIKit)
    guard !sharing, media.lightbox != nil else { return }
    let view = media.session.flatMap { model?.views[$0] }
    let meta = shareMeta(title: view?.title ?? "", agent: agent?.id ?? view?.agent ?? "", agentName: agent?.name ?? "",
                         usage: turn.usage, settings: settings, controls: context.controls)
    let card = ShareCard(meta: meta, content: ShareContent(turn))
    sharing = true
    Haptics.play(.copy)
    Task {
      defer { sharing = false }
      // `ShareCapture.open` preloads only this card's images, code highlights and complex Mermaid diagrams.
      await ShareCapture.open(card, scale: displayScale, media: media, accent: accent)
    }
    #endif
  }
}

/// The one older reply in a thread whose action row a tap has opened; another tap closes it, a tap on another reply
/// moves it there. Nil outside a thread (renders), where only the newest reply shows its row
@Observable final class TurnReveal {
  var index: Int?
  func toggle(_ turn: Int) { index = index == turn ? nil : turn }
}

/// A tap on a settled older reply, handed down to its text's selection surface (which takes the taps on the text
/// itself). Equal while it names the same turn of the same thread, so a redraw of the turn does not count as a change
/// for every paragraph under it
struct ReplyTap: Equatable {
  let index: Int
  let reveal: TurnReveal
  func callAsFunction() { reveal.toggle(index) }
  static func == (a: Self, b: Self) -> Bool { a.index == b.index && a.reveal === b.reveal }
}

extension EnvironmentValues {
  @Entry var turnReveal: TurnReveal?
  @Entry var replyTap: ReplyTap?
}

/// The reply text a copy takes: the turn's final prose, else (a tail the split finds nothing in) its plain text blocks
func replyMarkdown(_ turn: AgentTurn) -> String {
  let reply = splitCodexBlocks(turn.blocks).reply.map(\.markdown).joined(separator: "\n\n")
    .trimmingCharacters(in: .whitespacesAndNewlines)
  if !reply.isEmpty { return reply }
  return turn.blocks.compactMap { if case .text(let b) = $0 { b.markdown } else { nil } }.joined(separator: "\n\n")
    .trimmingCharacters(in: .whitespacesAndNewlines)
}

/// StatsCard: the title with the model, the timing tiles, the token lines with their share chips, the context under a
/// thin divider, and the vendor's request id with its copy action at the foot
struct TurnStats: View {
  let turn: AgentTurn
  var model: String?
  @State private var copied = false

  var body: some View {
    let content = turnStatsContent(turn)
    VStack(alignment: .leading, spacing: Metrics.s1) {
      HStack(spacing: Metrics.s3) {
        Text(web: t("turn.stats"))
          .textStyle(WebType.text2, weight: .medium)
          .foregroundStyle(Palette.fg1)
          .fixedSize()
        Spacer(minLength: 0)
        if let model {
          Text(web: model).textStyle(WebType.text3).foregroundStyle(Palette.fg3).lineLimit(1).truncationMode(.middle)
        }
      }
      .padding(.horizontal, Metrics.s2)
      .frame(minHeight: WebMetrics.ctl)
      // Inset like the web's mx-1.5, so the tile sheet sits inside the token lines instead of running edge to edge
      if !content.tiles.isEmpty { tiles(content.tiles).padding(.horizontal, Metrics.s1_5) }
      if !content.tokens.isEmpty || content.context != nil {
        VStack(alignment: .leading, spacing: 0) {
          ForEach(content.tokens, id: \.label) { stat($0.label, Text(web: $0.value), chip: $0.chip) }
          if let c = content.context {
            if !content.tokens.isEmpty { divider.padding(.vertical, Metrics.s1) }
            stat(t("stats.contextShort"), Text(web: c.used) + Text(web: " / \(c.size)").foregroundStyle(Palette.fg3), chip: c.share)
          }
        }
      }
      if let requestId = turn.usage?.requestId { footer(requestId) }
    }
    .monospacedDigit()
    // Clear of the popover's large corner radius, so no corner runs into the title, the model or the copy button
    .padding(.horizontal, Metrics.s2)
    .padding(.vertical, Metrics.s3)
    // A set width: the popover sizes itself from the card's ideal size, which must already hold the wrapped labels.
    // Wider than the web's, since three tiles at the phone's reading size overflow it
    .frame(width: Metrics.popWide)
    .task(id: copied) {
      guard copied else { return }
      try? await Task.sleep(for: .milliseconds(1500))
      copied = false
    }
  }

  private var divider: some View {
    Rectangle().fill(Palette.line).frame(height: Metrics.hairline).padding(.horizontal, Metrics.s2)
  }

  /// Equal tiles on one sheet, hairlines between them: the figure strong, its label faint beneath. A translucent lift,
  /// not the web's opaque --bg-2: over the popover's glass an opaque fill read as a dark hole
  private func tiles(_ tiles: [StatLine]) -> some View {
    HStack(spacing: 0) {
      ForEach(Array(tiles.enumerated()), id: \.offset) { i, tile in
        if i > 0 { Rectangle().fill(Palette.line).frame(width: Metrics.hairline) }
        VStack(alignment: .leading, spacing: Metrics.s0_5) {
          figure(tile.value).lineLimit(1).minimumScaleFactor(0.7)
          Text(web: tile.label).textStyle(WebType.text4).foregroundStyle(Palette.popFg3).lineLimit(1)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.horizontal, Metrics.s2)
        .padding(.vertical, Metrics.s1_5)
      }
    }
    .fixedSize(horizontal: false, vertical: true)
    .background(Palette.active, in: RoundedRectangle(cornerRadius: Metrics.rMd))
  }

  /// Figure: the digits large, the unit words between them small and faint ("2 分钟 24 秒", "33 tok/s")
  private func figure(_ text: String) -> Text {
    var out = AttributedString()
    var rest = Substring(text)
    while !rest.isEmpty {
      let digits = rest.firstMatch(of: /\d(?:[\d.,\u{a0}\u{202f}]*\d)?/)
      let unit = digits.map { rest[rest.startIndex..<$0.range.lowerBound] } ?? rest
      if !unit.isEmpty {
        var run = CJKWidth.attributed(String(unit), size: WebType.text4.size, paragraph: false)
        run.font = WebType.text4.font()
        run.foregroundColor = Palette.popFg3
        out += run
      }
      guard let digits else { break }
      var run = AttributedString(String(digits.output))
      run.font = WebType.text2.font(.semibold)
      run.foregroundColor = Palette.fg1
      out += run
      rest = rest[digits.range.upperBound...]
    }
    return Text(out)
  }

  /// A label / value line; the chip (cache share, context share) rides with the value on the right
  private func stat(_ label: String, _ value: Text, chip: String?) -> some View {
    HStack(alignment: .firstTextBaseline, spacing: Metrics.s2) {
      Text(web: label).foregroundStyle(Palette.fg2).lineLimit(1).truncationMode(.tail)
      Spacer(minLength: 0)
      if let chip {
        Text(web: chip).foregroundStyle(Palette.fg2).lineLimit(1).fixedSize()
          .padding(.horizontal, Metrics.s1)
          .background(Palette.active, in: RoundedRectangle(cornerRadius: Metrics.rSm))
      }
      value.foregroundStyle(Palette.fg1).lineLimit(1).fixedSize()
    }
    .textStyle(WebType.text3)
    .padding(.horizontal, Metrics.s2)
    .padding(.vertical, Metrics.s0_5)
  }

  /// PanelFooter: the id in faint text and the square copy button, under one divider
  private func footer(_ requestId: String) -> some View {
    let label = copied ? t("stats.requestIdCopied") : t("stats.copyRequestId")
    return VStack(spacing: Metrics.s1) {
      divider.padding(.horizontal, -Metrics.s2)
      HStack(spacing: Metrics.s1) {
        Text(web: requestId)
          .textStyle(WebType.text3)
          .foregroundStyle(Palette.fg3)
          .lineLimit(1)
          .truncationMode(.middle)
          .frame(maxWidth: .infinity, alignment: .leading)
        IconButton(copied ? .check : .copy, size: .web, label: label) {
          UIPasteboardBridge.copy(requestId)
          Haptics.play(.copy)
          copied = true
        }
      }
      .padding(.leading, Metrics.s2)
    }
  }
}
