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

// The phone composer. The webview's composer (a rounded-lg field over a dense toolbar row) reads as a desktop control
// on a phone, so iOS draws its own: one Liquid Glass bar with `+` and the model's mark at its start and send at its
// end, growing into a card while typing. The mark opens liquid beans holding everything the desktop toolbar spreads
// over chips: the model, its effort and parameters, the mode and any other agent option (Goo.swift). Picked
// attachments wait in a strip above the field. A `/` or `@` token under the caret raises the command or mention list
// over the strip (Suggestions.swift), and the context ring sits beside send (ContextUsage.swift).

struct Composer: View {
  let session: SessionView
  @Binding var text: String
  @Binding var staged: [Attachment]
  var onSend: (String, [Attachment]) -> Void = { _, _ in }
  var onStop: () -> Void = {}
  var onSetMode: (String) -> Void = { _ in }
  var onSetConfig: (String, String) -> Void = { _, _ in }
  /// The new-session screen's prompt: no run to stop, the first message starts the session
  var placeholder: String?
  /// Whether sending a pure voice prompt launches the bubble flight into the thread (false when editing or revising a plan)
  var canFlyVoice = true
  /// True on the new-session screen: the bubble flies across the transition onto turn 0 of the newly created chat
  var newSession = false
  /// Next turn index in the live session, so voice flight matches only the newly added prompt
  var flightFrom: Int?
  /// A compaction is running in this session: the context ring breathes on the compaction beat
  var compacting = false
  /// A new value focuses the field (a sent prompt taken in for editing, HistoryEditor's autoFocus)
  var focusKey: Int?
  @FocusState private var focused: Bool
  /// The card form, owned here rather than read off `focused`. FocusState turns true only once the text view has
  /// become first responder, a round trip through the keyboard service: 140–250 ms after the tap in the simulator, and
  /// on a phone after the keyboard had already risen, so the card began to grow late, in a transaction of its own
  @State private var card = false
  @Environment(\.snapshot) private var snapshot
  /// The face alone, for the list hand-over's stand-in, which draws its own glass under it (BarHandoff.swift)
  @Environment(\.composerBare) private var bare
  @Environment(\.room) private var room
  @Environment(\.motionEnabled) private var motion
  /// The liquid chip that is open (attach, model), if any, the bean whose panel is out (1…, 0 for none), the list the
  /// sidekick's panel opened in place of its rows, and the picker `+` opened
  @State private var goo: String?
  @State private var gooStage = 0
  @State private var gooDeeper: String?
  @State private var source: AttachSource?
  /// The width of the bar's group of `+` and the mark (the mark is gone when the agent offers nothing to pick)
  @State private var lead = Metrics.barCtl * 2
  /// The working mode's pill with its margins, beside the chips while a working mode is in force
  @State private var pillWidth: CGFloat = 0
  /// The chips' top on the screen below its bar (`GooColumn.space`): how far their beans may rise
  @State private var chipTop = CGFloat.infinity
  @Environment(\.initialPopup) private var initialPopup
  /// The field's selection: the caret the `/` and `@` tokens are read at
  @State private var selection: TextSelection?
  /// The text as the field last wrote it or a pick set it; any other change (a restored draft, an edited queue item)
  /// puts the caret at the end, where the field left it at its old offset
  @State private var typed: String?
  /// The pasteboard holds an image, so `+` offers to paste it
  @State private var pasteReady = false
  /// The field's height, so the expand corner shows once the text runs to `expandLines`
  @State private var fieldHeight: CGFloat = 0
  /// The staged strip's height with its gap, so the expand corner sits on the first line under it
  @State private var stripHeight: CGFloat = 0
  /// The draft is open in the whole-screen editor (ExpandedComposer)
  @State private var fullEditor = false
  /// The editor closed for a file page rather than back to the card
  @State private var leftEditor = false
  /// Keeps the card's glass out of the picker until its closing drops reach the chip.
  @State private var holdingPlate = false
  /// A message being spoken (VoiceBar.swift), its insertion range in the draft, and the bar's global frame for its bubble & flight
  @State private var voice = VoiceDraft()
  @State private var voiceInsertRange: Range<Int>?
  @AppStorage(Prefs.voiceInput) private var voiceSwitch = true
  @State private var barFrame: CGRect = .zero
  private var barWidth: CGFloat { barFrame.width }
  @Environment(\.voiceWords) private var voiceWords
  @Environment(\.scenePhase) private var scene
  @Environment(FileSearch.self) private var files: FileSearch?
  @Environment(\.mentionPersonas) private var personas
  @Environment(\.compactAt) private var compactAt
  @Environment(\.sessionActions) private var actions
  @Environment(\.media) private var media
  @State private var popupStarted = false

  private var watch: WatchDraft? { WatchDraft(session) }
  private var hint: String {
    if let watch { return t(watch.canTakeOver ? "composer.placeholder.takeOver" : "composer.placeholder.draft") }
    return placeholder ?? (session.running ? t("composer.placeholder.queue") : t("composer.placeholder"))
  }

  /// The hint as drawn, at rest and in the card alike: its first sentence, cut before the `@` tip. The tip popped in
  /// halfway through the bar's growth into the card, so it is left out. On one line at rest, where a sentence too long
  /// for the bar ends in an ellipsis instead of a wrap stopping halfway through a phrase
  private var restHint: String {
    hint.split(separator: "@", maxSplits: 1).first.map { $0.trimmingCharacters(in: .whitespaces) } ?? hint
  }

  private var filled: Bool { !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || !staged.isEmpty }

  /// The card form: opened for typing, or a draft waiting (collapsed while recording)
  private var expanded: Bool { !voice.on && (card || filled || watch != nil) }

  /// The room the pill takes from the field at rest
  private var restPill: CGFloat { ComposerControls.workingMode(session.controls) == nil ? 0 : pillWidth }

  /// The field: a snapshot draws the placeholder (or the draft) where the field would be
  private var field: some View {
    let rest = !expanded
    return Group {
      if snapshot {
        Group {
          if text.isEmpty { hintText(restHint) } else { Text(web: text).foregroundStyle(Palette.fgStrong) }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
      } else {
        VStack(alignment: .leading, spacing: 0) {
          // The card's cap in whole lines of the field's own line box. lineLimit's cap counts the font's natural line
          // height (about 20.6 pt at this size), not the exact one the field draws, so the last line ran cut under it
          FieldHeight(cap: CGFloat(rest ? 1 : lineCap) * TypeScale.field.lineHeight) {
            PasteField(text: fieldText, staged: $staged, notice: { actions.toast($0, .fileText) }) { input in
              TextField(text: input, selection: fieldSelection, axis: .vertical) {
                // The hint is drawn over the field instead, in both forms (below)
                hintText("")
              }
              .focused($focused)
            }
            .promptMarks(text: text, commands: markCommands, summons: markSummons)
          }
          .clipped()
          // At rest the field takes no touches (the bar's tap focuses it) and its hint is plain text over it: a drag
          // on the bar scrolled the field's own text view, and the hint stayed cut by the one-line frame
          .allowsHitTesting(!rest)
          .overlay(alignment: .topLeading) {
            // The one hint for the bar and the card, so opening the card only carries it up with the card's top. The
            // field's own placeholder took over in the card: drawn by the text view, off the `CSSLineRenderer`
            // baseline, it popped up a few points on the tap and scaled in over the card's growth
            if text.isEmpty {
              hintText(restHint).lineLimit(1).allowsHitTesting(false)
                // Gone at once with the first keystroke, as the field's own text appears
                .transition(.identity)
            }
          }
          .accessibilityLabel(Text(web: hint))
          // The command's own wording for what follows it, a faint second line while its arguments are empty
          if let commandHint {
            Text(web: commandHint, paragraph: false)
              .textStyle(TypeScale.mono)
              .foregroundStyle(Palette.fg3)
              .lineLimit(1)
          }
        }
      }
    }
    .textStyle(TypeScale.field)
    .foregroundStyle(Palette.fgStrong)
    // The field's height comes from FieldHeight; this bound only has to sit past anything it lets through
    .lineLimit(rest ? 1...1 : 1...Self.growLines)
    .frame(minHeight: TypeScale.field.lineHeight, alignment: .topLeading)
  }

  /// The hint as the list's bottom search field sets its own, medium and in its ink, so the bar reads as the same field
  /// on both pages and on the way between them (BarHandoff.swift). Not `.secondary`: under the field's strong
  /// foreground that came out brighter than the system's vibrant hint in dark and darker in light
  private func hintText(_ hint: String) -> Text {
    Text(web: hint).fontWeight(.medium).foregroundStyle(Palette.barHint)
  }

  private var lineCap: Int { room.composerLines(staged: !staged.isEmpty, lineHeight: TypeScale.field.lineHeight) }
  private var inline: Bool { expanded && room.inlineComposer && watch == nil }
  private var trailingControls: CGFloat {
    Metrics.barCtl * (voiceBeside && !voice.on ? 2 : 1) + Metrics.s1 + (session.usage == nil ? 0 : Metrics.ctlSm)
  }
  private var voiceInput: Bool { voiceSwitch && OfflineModels.shared.usable }
  /// Send or stop holds the end slot whenever a run is active or a draft/attachment is waiting, so the waveform stands before it
  private var voiceBeside: Bool { voiceInput && (session.running || filled) }

  /// Pure voice prompts (including the first message of a new or empty session) fly to their landing card in the thread
  private var voiceFlies: Bool { canFlyVoice && !session.running && !filled }
  /// lineLimit's bound, past anything FieldHeight lets through
  private static let growLines = 1000
  /// The lines from which the card offers the whole-screen editor (ChatGPT's expand corner)
  private static let expandLines = 3

  /// The field's top inset in both forms: the text centred in the bar, or below the staged strip
  private var fieldTop: CGFloat {
    if inline { return 0 }
    return (voice.on || staged.isEmpty) ? (Metrics.barCtl - TypeScale.field.lineHeight) / 2 + Metrics.fieldInkDrop : Metrics.s2
  }

  /// A short viewport may never reach the usual three-line threshold.
  private var offersExpand: Bool {
    watch == nil && expanded && !text.isEmpty && fieldHeight >= TypeScale.field.lineHeight * CGFloat(min(Self.expandLines, lineCap)) - Metrics.hairline
  }

  /// The expand corner at the card's top trailing side, centred on the first line, in the column the card keeps free
  /// for it, so its arrival never rewraps the text
  @ViewBuilder private var expandCorner: some View {
    if offersExpand {
      Button { fullEditor = true } label: {
        Icon(.maximize2, size: Metrics.icon)
          .foregroundStyle(Palette.cmpFg2)
          .frame(width: Metrics.s3 * 2 + Metrics.icon, height: TypeScale.field.lineHeight)
          .contentShape(Rectangle())
      }
      .buttonStyle(.plain)
      .accessibilityLabel(Text(web: t("mobile.composer.expand")))
      .padding(.top, inline ? 0 : (staged.isEmpty ? 0 : stripHeight) + fieldTop)
      .padding(.trailing, inline ? trailingControls : 0)
      .transition(.opacity)
    }
  }

  /// Whether the draft goes as one message on the paired link: every attachment travels inside it as base64, and the
  /// link refuses a frame over `MAX_FRAME` (acpira-net) without a word. Several videos within their own budget each can
  /// still pass it together: then the draft stays and says so
  private func fitsOneMessage(text body: String? = nil) -> Bool {
    var bytes = (body ?? text).utf8.count
    for a in staged {
      switch a {
      case let .image(blob?, _, _), let .text(blob?, _, _): bytes += blob.utf8.count
      case let .file(uri, _):
        if let url = URL(string: uri), AttachmentFile.isCopy(url),
           let size = (try? FileManager.default.attributesOfItem(atPath: url.path))?[.size] as? Int {
          bytes += (size + 2) / 3 * 4
        }
      default: break
      }
    }
    if bytes <= AttachmentFile.messageBytes { return true }
    actions.toast(AttachmentFile.tooBig, .paperclip)
    return false
  }

  private var send: some View {
    SendButton(running: session.running && !voice.on, filled: voice.on ? !voice.said.isEmpty && voice.phase != .ending : filled,
               waiting: VideoJobs.shared.pending(staged)) {
      if voice.on {
        Haptics.play(.send)
        voice.flies = voiceFlies
        voice.finish(.send)
      } else if session.running && !filled {
        Haptics.play(.stop)
        onStop()
      } else if fitsOneMessage() {
        Haptics.play(.send)
        onSend(text, staged)
        text = ""
        staged = []
      }
    }
  }

  private func startVoice() {
    Haptics.play(.approve)
    voiceInsertRange = selectionRange
    focused = false
    voice.motion = motion
    withAnimation(motion ? Motion.voiceOpen : nil) {
      card = false
      voice.start(words: voiceWords + personas.map(\.name))
    }
  }

  /// A take that ended: off as a message, or into the field (stop, bubble tap, a call, the recognizer's own end)
  private func takeVoice(_ taken: VoiceDraft.Taken) {
    let range = voiceInsertRange ?? (text.count..<text.count)
    voiceInsertRange = nil
    let merged = DictationText.insert(taken.text, into: text, range: range)
    switch taken.end {
    case .send:
      guard !VideoJobs.shared.pending(staged), fitsOneMessage(text: merged.text) else {
        voice.land()
        apply(PromptEdit(text: merged.text, caret: merged.caret))
        if scene == .active { focusField() }
        return
      }
      if voice.phase == .sending {
        let words = taken.words.isEmpty ? VoiceFlow.follow([], text: merged.text) : taken.words
        let spoken = VoiceFlow.layout(words, room: VoiceBubble.room(barWidth))
        let start = VoiceBubble(bar: barWidth, size: spoken.size).rest.offsetBy(dx: barFrame.minX, dy: barFrame.minY)
        let prompt = VoiceFlight.Prompt(
          text: merged.text,
          from: newSession ? 0 : (flightFrom ?? (session.turnBase + session.turns.count)),
          session: newSession ? nil : session.id
        )
        // Hand the flight over to the root overlay so it survives NewSessionScreen -> ChatScreen replacement.
        VoiceFlight.shared.launch(prompt: prompt, start: start, words: spoken.words,
                                  maxWaitMs: newSession ? 3000 : 600, motion: motion)
        voice.land()
        onSend(merged.text, [])
      } else {
        let attachments = staged
        typed = ""
        text = ""
        staged = []
        onSend(merged.text, attachments)
      }
    case .edit:
      apply(PromptEdit(text: merged.text, caret: merged.caret))
      if scene == .active { focusField() }
    }
  }

  /// At rest one glass bar: `+` and the model's mark at its start, the field, and send at
  /// its end, where Messages keeps it (dim with nothing to send, stop while a turn runs). `+` and the mark are liquid
  /// chips. Typing (focused, or a draft waiting) the bar grows into one glass card as in Codex: the field across the
  /// whole width over a row of the chips and send, so the text is never squeezed between controls. Nothing comes or
  /// goes between the two: the chips keep the bottom-left corner and send the bottom-right one, the glass grows up
  /// around them, and the field stays the same view throughout, so focus holds. The chips and send are glass circles
  /// of their own, as tall as the bar, that its container melts into the bar: their glyphs are glass content, a press
  /// lights only the circle under the finger, and the beans melt out of a chip. The beans are glass in the same
  /// container (`gooGlass()`), over a dim the bar spreads under itself
  var body: some View {
    let expanded = self.expanded
    let inline = self.inline
    let corner = expanded ? Metrics.rComposer : Metrics.barCtl / 2
    // Focus or a draft can expand the card after the picker opened. Drop the glass in that same frame.
    let plate = receded || holdingPlate
    let line = (Metrics.barCtl - TypeScale.field.lineHeight) / 2
    let fieldBottom = expanded ? Metrics.s1 + Metrics.barCtl + Metrics.s1 : line - Metrics.fieldInkDrop
    let fieldStart = expanded ? Metrics.s3 + Metrics.s1 * 2 : lead + restPill + Metrics.s1
    let room = chipTop - Metrics.s2
    let recording = voice.on
    let spoken = VoiceFlow.layout(voice.words, room: VoiceBubble.room(barWidth))
    let bubble = VoiceBubble(bar: barWidth, size: spoken.size)
    return VStack(alignment: .leading, spacing: Metrics.s1_5) {
      suggestions
      // The thread makes room for the bubble as it does for a growing draft
      if recording, !voice.said.isEmpty {
        Color.clear.frame(height: max(0, spoken.size.height + Metrics.gooGap - Metrics.s1_5)).allowsHitTesting(false)
      }
      GlassGroup(spacing: Metrics.gooMerge) {
        ZStack(alignment: .bottomLeading) {
          // Keep the same text view (including the IME's marked text) when rotating with the keyboard open.
          let layout = inline ? AnyLayout(HStackLayout(spacing: Metrics.s2)) : AnyLayout(VStackLayout(alignment: .leading, spacing: 0))
          layout {
            // The inline strip shows two tiles and scrolls to the rest; hidden while recording so the bar stays compact.
            if !recording, !staged.isEmpty {
              StagedAttachments(items: $staged, tileSide: inline ? Metrics.barCtl - Metrics.s2 : Metrics.thumb)
                .frame(width: inline ? Metrics.thumb * 2 : nil)
                .fixedSize(horizontal: false, vertical: true)
                .padding(.top, inline ? 0 : Metrics.s1)
                .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { stripHeight = $0 }
                .padding(.leading, inline ? 0 : Metrics.s3 + Metrics.s1)
            }
            field
              .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { fieldHeight = $0 }
              .padding(.top, fieldTop)
              .padding(.bottom, inline ? 0 : fieldBottom)
              .padding(.leading, inline ? 0 : fieldStart)
              // In the card the text stops short of the expand corner's column
              .padding(.trailing, expanded ? Metrics.s3 + Metrics.icon + Metrics.s1 : trailingControls)
              .modifier(TakeTurns(shown: !recording))
          }
          .frame(minHeight: inline ? Metrics.barCtl : nil)
          .padding(.leading, inline ? lead + restPill + Metrics.s2 : 0)
          .padding(.trailing, inline ? trailingControls : 0)
          .padding(.vertical, inline ? Metrics.s1 : 0)
          // While a picker is out the card's text and strip recede with the page, so only the picker reads. Under
          // beans lying on the draft they blur as well, or the lines read through between the beans
          .animation(recedeCurve) { $0.opacity(goo != nil ? Metrics.gooRecede : 1).blur(radius: receded ? Metrics.s1 : 0) }
          .allowsHitTesting(!recording)
          // Strip tiles scrolled to the side end at the card's rounded edge
          .clipShape(RoundedRectangle(cornerRadius: corner, style: .continuous))
          // In the same glass container, overlapping beans melt into the card. A dimmed plate keeps their circles
          // distinct until the last drop is home, then its fill fades over the returning glass.
          .background {
            let shape = RoundedRectangle(cornerRadius: corner, style: .continuous)
            ZStack {
              // No plate under the glass at rest: the transcript scrolling behind the dock is frosted by the glass
              // itself (`GlassStyle.bar`), and a plate would set the bar apart from the list's search field it turns
              // into on the way back
              shape.fill(Palette.cardBg)
                .overlay(shape.strokeBorder(Palette.cardLine))
                .opacity(plate ? 1 : 0)
                // In at once with the picker, out over the glass as it materialises
                .animation(plate || !motion ? nil : Motion.plateOut, value: plate)
              shape.fill(Palette.gooDim)
                .animation(recedeCurve) { $0.opacity(receded ? 1 : 0) }
            }
          }
          .glassSurface(plate || bare ? .identity : GlassStyle.bar, in: RoundedRectangle(cornerRadius: corner, style: .continuous))
          .contentShape(RoundedRectangle(cornerRadius: corner, style: .continuous))
          .onTapGesture(perform: focusField)
          // The chips' row at the start; the room after them takes no taps, so they reach the field under it
          if watch == nil {
            HStack(spacing: 0) {
              HStack(spacing: 0) {
                LiquidAttach(open: $goo, stage: $gooStage, room: room, paste: paste, personas: personas,
                             onSummon: summon) { source = $0 }
                LiquidControls(controls: session.controls, agent: session.agent, open: $goo, stage: $gooStage, deeper: $gooDeeper, room: room,
                               sidekickLive: session.subagents?.contains { isSidekick($0) && $0.state == .running } == true,
                               onSetMode: onSetMode, onSetConfig: onSetConfig)
              }
              .gooGlass()
              // The chips keep their glass circles on the card, merged into its glass as into the bar's: a circle removed
              // as the card opened (or added as it closed) ran its own glass transition and stood apart as a dark disc
              // behind the glyph until it ended. Bare glyphs only over the plate, where a circle would read as a button
              // (`GooChip`)
              .environment(\.gooBare, plate || bare)
              .environment(\.gooHidden, recording)
              .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { lead = $0 }
              .onGeometryChange(for: CGFloat.self) { $0.frame(in: .named(GooColumn.space)).minY } action: { chipTop = $0 }
              Spacer(minLength: 0)
            }
            // Inset from the card's corner as send is from its own: flush with the card's side, a pressed chip's glass
            // (the whole slot) crossed the card's rounded corner
            .padding([.leading, .bottom], expanded ? Metrics.s1 : 0)
            .allowsHitTesting(!recording)
          }
          VoiceGlass(draft: voice, bubble: bubble, words: spoken.words).frame(height: Metrics.barCtl)
        }
      }
      .onGeometryChange(for: CGRect.self) { $0.frame(in: .global) } action: { barFrame = $0 }
      .overlay(alignment: .bottomLeading) { RecorderFace(draft: voice) }
      .overlay(alignment: .bottomLeading) { VoiceWords(draft: voice, bubble: bubble, words: spoken.words).frame(height: Metrics.barCtl) }
      // Send sits over the container, not in it: the container draws its glass over every plain view inside, so a
      // solid button there came out refracted into a soft blob
      .overlay(alignment: .bottomTrailing) {
        if let watch {
          watchToolbar(watch)
        } else {
          HStack(spacing: 0) {
            HStack(spacing: 0) {
              ring
              if voiceBeside { WaveButton(action: startVoice) }
            }
            .modifier(TakeTurns(shown: !recording))
            .allowsHitTesting(!recording)
            VoiceSendSlot(wave: voiceInput && !filled && !session.running && !recording, onVoice: startVoice) { send }
          }
          .padding([.trailing, .bottom], expanded ? Metrics.s1 : 0)
          .animation(recedeCurve) { $0.opacity(goo != nil ? Metrics.gooRecede : 1) }
        }
      }
      // The working mode in force beside a permission bean (Composer.tsx ModePill), after the chips. Over the
      // container for the same reason as send: inside it the pill's ink came out refracted into a blur
      .overlay(alignment: .bottomLeading) {
        if watch == nil, !recording, let mode = ComposerControls.workingMode(session.controls), let rest = session.controls.modes.first {
          ModePill(mode: mode) { onSetMode(rest.id) }
            .padding(.horizontal, Metrics.s1)
            .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { pillWidth = $0 }
            .padding(.leading, lead + (expanded ? Metrics.s1 : 0))
            .padding(.bottom, expanded ? Metrics.s1 : 0)
            .animation(recedeCurve) { $0.opacity(goo != nil ? Metrics.gooRecede : 1) }
            .transition(.opacity)
        }
      }
      // Over the container for the same reason as send
      .overlay(alignment: inline ? .trailing : .topTrailing) {
        expandCorner.animation(recedeCurve) { $0.opacity(goo != nil ? Metrics.gooRecede : 1) }
      }
      .animation(motion ? Motion.composerMorph : nil, value: expanded)
      .animation(motion ? Motion.quick : nil, value: offersExpand)
    }
    // The backdrop under an open picker, as Messages blurs and dims its page under `+`: under the bar's glass, over the
    // transcript. Blurred as well as dimmed, so a caption never reads against the words or cards behind it (a dim alone
    // left the floating to-do card legible under the beans). Taps on it go to the screen's `gooLayer()`
    .background {
      if !bare {
        Rectangle()
          .fill(.ultraThinMaterial)
          .overlay(Palette.gooDim)
          .frame(width: Metrics.gooScrim, height: Metrics.gooScrim)
          .opacity(goo == nil ? 0 : 1)
          .allowsHitTesting(false)
          // It lifts only as the pieces get home, so the last drop never crosses the bare transcript
          .animation(motion ? goo == nil ? Motion.gooDimOut : Motion.gooSpring : nil, value: goo)
      }
    }
    .onAppear {
      if typed == nil { typed = text }
      startPopup()
    }
    // Collapsing gives the card its focus back; leaving for a file page does not, or the keyboard rose over that page
    .modifier(FullEditorCover(open: $fullEditor, onDismiss: { if leftEditor { leftEditor = false } else { focused = true } }) {
      ExpandedComposer(text: $text, staged: $staged, filled: filled, commands: markCommands, summons: markSummons, onSend: {
        guard watch == nil, fitsOneMessage() else { return }
        Haptics.play(.send)
        onSend(text, staged)
        text = ""
        staged = []
        fullEditor = false
      }, onCollapse: { fullEditor = false }, onLeave: {
        leftEditor = true
        fullEditor = false
      })
    })
    .modifier(AttachPickers(staged: $staged, source: $source))
    .modifier(PasteWatch(ready: $pasteReady, forced: initialPopup == "attach.paste"))
    // Mention.tsx useMentionHits: the query goes out a moment after the last keystroke, and the list closing drops
    // whatever is still on its way
    .task(id: mentionSpan?.query) { await searchFiles(mentionSpan?.query) }
    .onChange(of: text) { _, now in
      guard now != typed else { return }
      typed = now
      selection = TextSelection(insertionPoint: now.endIndex)
    }
    .onChange(of: watch != nil) { _, watching in
      if watching { goo = nil; source = nil; fullEditor = false; voiceInsertRange = nil; voice.drop() }
    }
    .onChange(of: voice.taken) { _, taken in if let taken { takeVoice(taken) } }
    .onChange(of: voice.failure) { _, failure in if let failure { actions.toast(failure.text, .mic) } }
    .onChange(of: scene) { _, now in if now == .background { voice.finish(.edit) } }
    .onDisappear {
      voiceInsertRange = nil
      voice.drop()
      if voice.phase == .sending { voice.land() }
    }
    .onChange(of: focusKey) { _, key in if key != nil { focusField() } }
    // A photo preview ends typing; closing it must not request the keyboard again after the chat has reappeared.
    .onChange(of: media.lightbox?.item?.id) { _, item in if item != nil { focused = false } }
    .task(id: receded) {
      if !receded, holdingPlate, motion {
        // Reopening over the card cancels the pending return to glass.
        guard (try? await Task.sleep(for: .seconds(Motion.gooHome))) != nil else { return }
      }
      holdingPlate = receded
    }
    // The card follows focus that comes or goes some other way (the keyboard swiped away, a pick that sets `focused`)
    .onChange(of: focused) { _, now in
      guard now != card else { return }
      withAnimation(motion ? Motion.composerMorph : nil) { card = now }
    }
    // A focus that never lands gives the card back
    .task(id: card) {
      guard card, !focused, (try? await Task.sleep(for: Self.focusGrace)) != nil, card, !focused else { return }
      withAnimation(motion ? Motion.composerMorph : nil) { card = false }
    }
    // A screen with something of its own over the composer's beans (the new session's hero) hides it while they are out
    .preference(key: ComposerPickerKey.self, value: goo != nil)
    .environment(\.composerInk, true)
  }

  /// A feed change updates only this row; the draft field and its marked text stay mounted.
  private func watchToolbar(_ watch: WatchDraft) -> some View {
    HStack(spacing: Metrics.s2) {
      Icon(watch.state == "disconnected" ? .unplug : .eye, size: Metrics.icon)
      Text(web: t("session.follow.\(watch.state)"))
      Text(web: watch.machine).foregroundStyle(Palette.fg3)
      Spacer(minLength: 0)
      if watch.canTakeOver {
        Button(web: t("notice.takeOver"), action: actions.takeOver)
          .modifier(CardButton(primary: true))
          .fixedSize()
      }
    }
    .textStyle(TypeScale.text3)
    .foregroundStyle(Palette.cmpFg2)
    .lineLimit(1)
    .frame(height: Metrics.barCtl)
    .padding(.leading, Metrics.s3 + Metrics.s1 * 2)
    .padding([.trailing, .bottom], Metrics.s1)
  }

  /// The bar's tap and every other way in: the card opens at once, in an animated transaction that also moves the
  /// thread above it, and the field asks for the keyboard. The card no longer waits for focus to land, so it grows as
  /// the keyboard rises instead of after it
  private func focusField() {
    if !card { withAnimation(motion ? Motion.composerMorph : nil) { card = true } }
    focused = true
  }

  /// How long the card stays open waiting for a focus that has not landed
  private static let focusGrace = Duration.seconds(2)

  /// A picker is out over the card: its beans rise from the chip straight over the draft, and the card recedes under
  /// them. Lifted over the card's top edge instead they stood in a pile over the thread whenever the keyboard was up;
  /// the keyboard stays, so the draft is still being written when the picker closes
  private var receded: Bool { goo != nil && expanded }

  /// What the card recedes and comes back on: the picker's spring on the way out, the page's dim on the way home, so
  /// the draft is only clear again once the beans are back in their chip
  private var recedeCurve: Animation? { motion ? goo == nil ? Motion.gooDimOut : Motion.gooSpring : nil }

  /// The context window ring beside send, once the agent has reported usage
  @ViewBuilder private var ring: some View {
    if let usage = session.usage {
      ContextRing(usage: usage, compacting: compacting, canCompact: session.commands.contains { $0.name == "compact" },
                  compactAt: compactAt, running: session.running, onCompact: actions.compact)
    }
  }

  /// The prompt as the field edits it, noting what it wrote
  private var fieldText: Binding<String> {
    Binding(get: { text }, set: { typed = $0; text = $0 })
  }

  /// The selection as the field reads it, never stale or out of bounds. An outside change (a send clearing the
  /// field, a restored draft, an edited queue item) reaches the field one update before `onChange(of: text)` moves
  /// the caret, and iOS 18's vertical text field traps converting a stale or past-end range to an NSRange
  private var fieldSelection: Binding<TextSelection?> {
    Binding(get: {
      ComposerSelection.forField(selection, text: text, typed: typed)
    }, set: { selection = $0 })
  }

  /// The paste bean's action while the pasteboard holds an image
  private var paste: (() -> Void)? { pasteReady ? { pasteImage() } : nil }

  private func searchFiles(_ query: String?) async {
    guard let query else {
      files?.close()
      return
    }
    try? await Task.sleep(for: Self.debounce)
    if !Task.isCancelled { files?.search(query) }
  }

  /// Mention.tsx's wait before a query goes out
  private static let debounce = Duration.milliseconds(60)

  // MARK: Commands and mentions

  /// The selected character range in `text` (falling back to the end when unset), so dictation inserts at the caret
  private var selectionRange: Range<Int> {
    guard let selection = ComposerSelection.clamp(selection, to: text, typed: typed),
          case .selection(let range) = selection.indices else { return text.count..<text.count }
    return text.distance(from: text.startIndex, to: range.lowerBound)..<text.distance(from: text.startIndex, to: range.upperBound)
  }

  /// The caret as a character offset (the end until the field reports a selection), and whether nothing is selected
  private var caret: (at: Int, collapsed: Bool) {
    guard let selection = ComposerSelection.clamp(selection, to: text, typed: typed),
          case .selection(let range) = selection.indices else { return (text.count, true) }
    return (text.distance(from: text.startIndex, to: range.upperBound), range.isEmpty)
  }

  private var slashSpan: SigilSpan? {
    guard watch == nil else { return nil }
    let c = caret
    return c.collapsed ? SlashCommands.commandAt(text, caret: c.at) : nil
  }

  private var mentionSpan: SigilSpan? {
    guard watch == nil else { return nil }
    let c = caret
    guard c.collapsed, files != nil || !personas.isEmpty else { return nil }
    return SlashCommands.mentionAt(text, caret: c.at)
  }

  /// The `/` token's hits, the list shown only with some: without one the slash stays plain text. The working modes
  /// beside a permission bean lead by name (Composer.tsx `hostActions`), then the agent's commands
  private var slashHits: [SlashHit] {
    guard let span = slashSpan else { return [] }
    let modes = SlashCommands.matchModes(ComposerControls.workingModes(session.controls) ?? [], name: modeName, query: span.query)
    return modes.map(SlashHit.mode) + SlashCommands.match(session.commands, query: span.query).map(SlashHit.command)
  }

  /// What the field paints as pills (PromptMarks.swift): the advertised commands and the summonable personas
  private var markCommands: [String] { session.commands.map(\.name) }
  private var markSummons: [String] { personas.map(\.name) }

  /// The input hint of the command the text names, while the list is not showing it
  private var commandHint: String? { watch == nil && slashHits.isEmpty ? SlashCommands.hint(session.commands, text: text) : nil }

  /// The `/` list, else the `@` list (the personas, then the files the engine found for the query), each only with hits
  @ViewBuilder private var suggestions: some View {
    let commands = slashHits
    if !commands.isEmpty {
      SuggestionList(items: commands, key: \.key, pick: pickCommand) { hit in
        switch hit {
        case .mode(let mode): ModeRow(mode: mode)
        case .command(let command): CommandRow(command: command)
        }
      }
    } else if let span = mentionSpan {
      let hits = MentionPersona.hits(personas, query: span.query) + (files?.hits ?? [])
      if !hits.isEmpty {
        SuggestionList(items: hits, key: \.uri, pick: pickMention) { hit in
          MentionRow(hit: hit, persona: MentionPersona.of(hit, in: personas))
        }
      }
    }
  }

  /// A command completes the token in place (`/name `); it goes out through the ordinary send, the agent runs it. A
  /// working mode is entered at once and its token leaves the draft
  private func pickCommand(_ hit: SlashHit) {
    guard let span = slashSpan else { return }
    switch hit {
    case .mode(let mode):
      apply(SlashCommands.dropCommand(text, span: span, caret: caret.at))
      onSetMode(mode.id)
    case .command(let command):
      apply(SlashCommands.complete(text, span: span, caret: caret.at, name: command.name))
    }
  }

  /// A persona is summoned by name; a file leaves the text and rides along as an attachment
  private func pickMention(_ hit: FileHit) {
    guard let span = mentionSpan else { return }
    if let persona = MentionPersona.of(hit, in: personas) {
      apply(SlashCommands.summon(text, name: persona.name, at: span.start, cut: caret.at - span.start))
      return
    }
    apply(SlashCommands.dropToken(text, span: span, caret: caret.at))
    if !staged.contains(where: { if case .file(let uri, _) = $0 { uri == hit.uri } else { false } }) {
      staged.append(.file(uri: hit.uri, name: hit.path))
    }
  }

  /// SummonMenu: `@name ` at the caret
  private func summon(_ persona: MentionPersona) {
    apply(SlashCommands.summon(text, name: persona.name, at: caret.at))
    focusField()
  }

  /// The edited prompt, the caret after what was written (set again once the field has taken the new text)
  private func apply(_ edit: PromptEdit) {
    typed = edit.text
    text = edit.text
    let at = min(edit.caret, text.count)
    selection = TextSelection(insertionPoint: text.index(text.startIndex, offsetBy: at))
    Task {
      guard text == edit.text else { return }
      selection = TextSelection(insertionPoint: text.index(text.startIndex, offsetBy: min(at, text.count)))
    }
  }

  /// The pasteboard's image, staged as a picked photo is (reading it asks the system's paste permission)
  private func pasteImage() {
    #if canImport(UIKit)
    let pasteboard = UIPasteboard.general
    let data = pasteboard.data(forPasteboardType: "public.png") ?? pasteboard.data(forPasteboardType: "public.jpeg")
      ?? pasteboard.image?.pngData()
    Task { await AttachmentImage.stage(data, in: $staged, actions: actions) }
    #endif
  }

  /// `-popup attach`, `-popup model` or `-popup model.2` (a bean's panel out; `attach.N` for `+`, `model.0.sidekick`
  /// for the sidekick's own beans and `model.N.sidekick` for one of their panels, and `attach.paste`
  /// offers the paste bean whatever the pasteboard holds) for screenshots; a `focus.` prefix
  /// (`-popup focus`, `-popup focus.model`) raises the keyboard first. With motion on both wait a moment after launch,
  /// so a recording shows them change. `-popup demo` plays every liquid transition in turn, for a recording read
  /// frame by frame; `-popup voice` speaks a message (`voice.edit` into the field, `voice.hold` leaves it open)
  private func startPopup() {
    guard !popupStarted, var popup = initialPopup else { return }
    popupStarted = true
    // A `.staged` suffix only has the chat seed the strip (`demo.staged`, `focus.model.staged`)
    if popup.hasSuffix(".staged") { popup = String(popup.dropLast(".staged".count)) }
    if popup.hasPrefix("voice") {
      Task {
        if motion { try? await Task.sleep(for: .seconds(1)) }
        voice.motion = motion
        voice.flies = voiceFlies
        await VoiceDemo.play(voice, then: popup == "voice.hold" ? nil : popup == "voice.edit" ? .edit : .send)
      }
      return
    }
    if popup == "demo" {
      Task { await demo() }
      return
    }
    // `-popup expand`: the draft in the whole-screen editor (`staged.expand` with the staged attachments the chat seeds)
    if popup == "expand" || popup == "staged.expand" {
      Task {
        if motion { try? await Task.sleep(for: .seconds(1)) }
        fullEditor = true
      }
      return
    }
    let focus = popup.hasPrefix("focus")
    if focus { popup = String(popup.dropFirst("focus".count).drop { $0 == "." }) }
    let parts = popup.split(separator: ".", maxSplits: 2).map(String.init)
    let chip = ["attach", "model"].contains(parts.first ?? "") ? parts.first : nil
    let stage = parts.count > 1 ? Int(parts[1]) ?? 0 : 0
    let deeper = parts.count > 2 ? parts[2] : nil
    Task {
      if motion { try? await Task.sleep(for: .seconds(1)) }
      if focus { focused = true }
      if motion, focus, chip != nil { try? await Task.sleep(for: .seconds(1)) }
      withAnimation(motion ? Motion.gooSpring : nil) {
        goo = chip
        gooStage = stage
        gooDeeper = deeper
      }
    }
  }

  /// The demo's steps, each after a pause: the model's beans, two panels in and out, one panel back and another bean
  /// tapped as soon as the beans take taps (the first panel's spring still settling), closing, `+`, then the same from
  /// the card, closing from an open panel; last the sidekick's beans where the agent has one: out in place of the
  /// lead's, their model list in and back, and closing from inside it
  private func demo() async {
    var steps: [(Double, () -> Void)] = [
      (1.0, { goo = "model" }), (1.2, { gooStage = 2 }), (1.4, { gooStage = 0 }), (1.2, { gooStage = 1 }),
      (1.4, { gooStage = 0 }), (1.2, { gooStage = 3 }), (1.4, { gooStage = 0 }), (0.5, { gooStage = 2 }),
      (1.4, { goo = nil; gooStage = 0 }), (1.4, { goo = "attach" }), (1.2, { goo = nil }), (1.2, { focused = true }),
      (1.4, { goo = "model" }), (1.2, { gooStage = 3 }), (1.4, { goo = nil; gooStage = 0 }), (1.4, { focused = false }),
    ]
    if ModelChoices(controls: session.controls, onSetConfig: { _, _ in }).sidekick != nil {
      steps += [(1.4, { goo = "model" }), (1.2, { gooDeeper = LiquidControls.sidekickLevel }), (1.4, { gooStage = 1 }),
                (1.4, { gooStage = 0 }), (1.2, { gooStage = 1 }), (1.4, { goo = nil; gooStage = 0 }), (1.0, { gooDeeper = nil })]
    }
    for (pause, step) in steps {
      try? await Task.sleep(for: .seconds(pause))
      withAnimation(motion ? Motion.gooSpring : nil) { step() }
    }
  }
}

/// Whether a composer's liquid picker is out, for the screen around it
struct ComposerPickerKey: PreferenceKey {
  static let defaultValue = false
  static func reduce(value: inout Bool, nextValue: () -> Bool) { value = value || nextValue() }
}

/// Whether the pasteboard holds an image, checked without reading it (which would ask the paste permission): on
/// launch, on a change made in the app, and on coming back from another app
struct PasteWatch: ViewModifier {
  @Binding var ready: Bool
  /// `-popup attach.paste`: offered whatever the pasteboard holds (screenshots)
  var forced = false
  @Environment(\.composerBare) private var bare

  func body(content: Content) -> some View {
    #if canImport(UIKit)
    if bare {
      content
    } else {
      content
        .onAppear(perform: check)
        .onReceive(NotificationCenter.default.publisher(for: UIPasteboard.changedNotification)) { _ in check() }
        .onReceive(NotificationCenter.default.publisher(for: UIApplication.didBecomeActiveNotification)) { _ in check() }
    }
    #else
    content
    #endif
  }

  private func check() {
    #if canImport(UIKit)
    ready = forced || UIPasteboard.general.hasImages
    #endif
  }
}

// MARK: - Project

/// The last component of a path, `~` for a bare home directory
func folderName(_ path: String) -> String {
  let parts = path.split(separator: "/")
  return parts.last.map(String.init) ?? path
}

// MARK: - Send

/// Send / stop in one: a solid circle set into the bar's end with a ring of the bar around it, as the system keyboard's
/// and Messages' send. Lit (the btn-1 fill, crisp) once there is something to send or a run to stop, a quiet chip fill
/// otherwise. Not glass: a white tint on Liquid Glass blooms into a soft glowing blob (tried and rejected), and the
/// bar's glass already frames it. The bar-tall slot keeps the bar's layout
struct SendButton: View {
  @Environment(\.motionEnabled) private var motion
  /// Syncing, stop rests unlit: the run it would stop may be over, and the engine's answer is a moment away
  @Environment(\.syncing) private var syncing
  var running: Bool
  var filled: Bool
  /// A staged video is still compressing: the draft can't go yet, and the button doesn't stop the turn meanwhile
  var waiting = false
  var action: () -> Void

  var body: some View {
    let on = !waiting && ((running && !syncing) || filled)
    let side = Metrics.barCtl - Metrics.s1 * 2
    Button(action: action) {
      Group {
        if running && !filled {
          RoundedRectangle(cornerRadius: Metrics.s0_5).frame(width: Metrics.barIcon / 2, height: Metrics.barIcon / 2)
        } else {
          Icon(.arrowUp, size: Metrics.iconCtl, strokeWidth: 2)
        }
      }
      .foregroundStyle(on ? Palette.btn1Fg : Palette.sendInk)
      .frame(width: side, height: side)
      .background(Circle().fill(on ? Palette.btn1Bg : Palette.chip))
      .animation(motion ? Motion.ease : nil, value: on)
      .frame(width: Metrics.barCtl, height: Metrics.barCtl)
      .contentShape(Circle())
    }
    .buttonStyle(PressButtonStyle())
    .disabled(!on)
    .accessibilityLabel(Text(web: running ? t("composer.stop") : t("composer.send")))
  }
}

/// A bare button that gives under the finger: the webview's hover `brightness(1.08)` as a press, with a slight sink
struct PressButtonStyle: ButtonStyle {
  @Environment(\.motionEnabled) private var motion
  func makeBody(configuration: Configuration) -> some View {
    configuration.label
      .brightness(configuration.isPressed ? Motion.pressBrightness : 0)
      .scaleEffect(configuration.isPressed && motion ? Motion.pressScale : 1)
      .animation(motion ? Motion.press : nil, value: configuration.isPressed)
  }
}

/// A vertical text field as tall as its lines up to `cap`, then scrolling inside. The field fills any finite height it
/// is offered and reports its lines only when offered none, so it is measured unconstrained and placed at the capped
/// height. The keyboard and a completion list can leave less than the cap above the toolbar.
struct FieldHeight: Layout {
  var cap: CGFloat

  func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
    guard let field = subviews.first else { return .zero }
    let lines = field.sizeThatFits(ProposedViewSize(width: proposal.width, height: nil))
    let available = max(TypeScale.field.lineHeight, proposal.height ?? cap)
    return CGSize(width: proposal.width ?? lines.width, height: min(lines.height, cap, available))
  }

  func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
    subviews.first?.place(at: bounds.origin, proposal: ProposedViewSize(bounds.size))
  }
}

/// Validates a SwiftUI `TextSelection` against the string it is about to be paired with, so iOS 18's vertical text
/// field never receives an index past the end, from another string, or inside a multi-byte scalar
enum ComposerSelection {
  /// What the field reads back. While nothing changed the text behind the field's back, its own report returns
  /// untouched: an IME composing pinyin counts its marked text, which the bound text does not hold yet, so clamping
  /// that caret to the text's end put it before the characters being typed
  static func forField(_ selection: TextSelection?, text: String, typed: String?) -> TextSelection? {
    if let typed, text == typed { return selection }
    return clamp(selection, to: text, typed: typed)
  }

  static func clamp(_ selection: TextSelection?, to text: String, typed: String?) -> TextSelection? {
    guard let selection else { return nil }
    if let typed, text != typed { return TextSelection(insertionPoint: text.endIndex) }
    switch selection.indices {
    case .selection(let range):
      return valid(range, in: text) ? selection : TextSelection(insertionPoint: text.endIndex)
    case .multiSelection(let ranges):
      return ranges.ranges.allSatisfy { valid($0, in: text) } ? selection : TextSelection(insertionPoint: text.endIndex)
    @unknown default:
      return TextSelection(insertionPoint: text.endIndex)
    }
  }

  private static func valid(_ range: Range<String.Index>, in text: String) -> Bool {
    range.lowerBound >= text.startIndex
      && range.upperBound <= text.endIndex
      && range.lowerBound <= range.upperBound
      && range.lowerBound.samePosition(in: text.unicodeScalars) != nil
      && range.upperBound.samePosition(in: text.unicodeScalars) != nil
  }
}
