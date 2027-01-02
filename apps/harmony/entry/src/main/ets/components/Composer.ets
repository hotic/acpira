import { common } from '@kit.AbilityKit';
import { Attachment, FileHit, SessionControls, SessionOption, SlashCommand, Usage } from '../wire/Wire';
import { Cmp, Metrics, Type } from '../design/Tokens';
import { draftBytes, MESSAGE_BYTES, PastedText } from '../logic/Composing';
import { pastedSessionFiles } from '../logic/SessionLinks';
import { WatchDraft } from '../logic/RunLocation';
import { ComposerControls } from '../logic/ModelCatalog';
import { ModelChoices } from '../logic/ModelChoices';
import { modeIcon, modeName } from '../logic/Modes';
import { MentionPersona, PromptEdit, SigilSpan, SlashCommands } from '../logic/SlashCommands';
import { insertDictated } from '../logic/VoiceLogic';
import { AttachSource, ComposerDraft, FileSearch, Goo } from '../store/Composing';
import { attachmentsTooBig, pickFiles, pickPhotos, takePhoto } from '../store/AttachPickers';
import { dictationFailureText } from '../store/Dictation';
import { offlineModels } from '../store/OfflineModels';
import { t } from '../store/L10n';
import { VoiceDraft, VoiceEnd, VoicePhase } from '../store/VoiceDraft';
import { FlightRect, voiceFlight } from '../store/VoiceFlight';
import { AgentMark, Lucide } from './Glyphs';
import { CardButton, ContextRing, FastGlyph, SendButton } from './composer/ComposerBits';
import { PhotoAttachmentPicker, PhotoPickerSession } from './composer/PhotoAttachmentPicker';
import { StagedStrip } from './composer/Staged';
import { CommandList, MentionList } from './composer/Suggestions';
import { RecorderFace, VoiceBubbleView, VoiceSendSlot, WaveButton } from './composer/VoiceBar';

// The phone composer (apps/ios Chat/Composer.swift, apps/android ui/Composer.kt). At rest one bar: `+` and the model's
// mark at its start, the field, the context ring and send at its end (dim with nothing to send, stop while a turn runs).
// Typing (focused, or a draft waiting) the bar grows into one card: the field across the whole width over a row of the
// chips and send, so the text is never squeezed between controls. The chips keep the bottom-left corner and send the
// bottom-right one, the card grows up around them, and the field stays the same view throughout, so focus holds. `+`
// and the mark are liquid chips whose beans the screen draws over its page (composer/GooLayer.ets).

const EMPTY_HIDDEN: Map<string, string[]> = new Map<string, string[]>();

@ComponentV2
export struct Composer {
  /** The chat's draft (AppModel.draftFor), or the new-session page's */
  @Param draft: ComposerDraft = new ComposerDraft();
  /** The resized page above the IME. Keep the same TextArea mounted when rotating. */
  @Param pageHeight: number = 0;
  @Local cardWidth: number = 0;
  /** A hint of the screen's own; empty for the chat's (new / follow-up while idle, queue while a turn runs) */
  @Param placeholder: string = '';
  @Param watch: WatchDraft | undefined = undefined;
  @Param locked: boolean = false;
  @Event onTakeOver: () => void = () => {};
  @Param running: boolean = false;
  @Param agentId: string = '';
  @Param controls: SessionControls | undefined = undefined;
  /** The agent's hidden model families by control id, which thin the model chip's lists */
  @Param hidden: Map<string, string[]> = EMPTY_HIDDEN;
  @Param usage: Usage | undefined = undefined;
  @Param compactAt: number | undefined = undefined;
  @Param commands: SlashCommand[] = [];
  @Param personas: MentionPersona[] = [];
  /** The `@` file search; none hides files from the list */
  @Param files: FileSearch | undefined = undefined;
  /** The screen's liquid picker, whose beans the screen's GooLayer draws */
  @Param goo: Goo = new Goo();
  /** Screenshots (`-popup` on iOS): focus, context, quotes, expand, voice, voice.hold */
  @Param popup: string = '';
  /** Local voice input toggle, vocabulary hints, session scope, motion and foreground state */
  @Param voiceInput: boolean = true;
  @Param voiceWords: string[] = [];
  @Param voiceScope: string = '';
  /** Next turn index for voice flight landing match; -1 disables flight (edit or plan revision) */
  @Param flightFrom: number = 0;
  @Param motion: boolean = true;
  @Param away: boolean = false;
  @Event onToast: ((message: string) => void) | undefined = undefined;
  @Event onSend: (text: string, staged: Attachment[]) => void = () => {};
  @Event sessionTitle: (id: string) => string = (id: string): string => id;
  @Event onStop: () => void = () => {};
  @Event onCompact: () => void = () => {};
  /** A working mode entered from the `/` list, or the resting one when the pill leaves it */
  @Event onSetMode: (mode: string) => void = () => {};
  /** The card form, opened at once on a tap rather than waiting for focus to land */
  @Local card: boolean = false;
  /** The caret (and selection end) the `/` and `@` tokens are read at; -1 before the field reports one */
  @Local selStart: number = -1;
  @Local selEnd: number = -1;
  /** The field's laid-out height and the strip's, for the expand corner */
  @Local fieldHeight: number = 0;
  @Local stripHeight: number = 0;
  /** The draft is open in the whole-screen editor */
  @Local fullEditor: boolean = false;
  @Local photos: PhotoPickerSession | undefined = undefined;
  /** The pill's width with its margins, so the field at rest starts after it */
  @Local pillWidth: number = 0;
  @Local voice: VoiceDraft = new VoiceDraft();
  private controller: TextAreaController = new TextAreaController();
  private fullController: TextAreaController = new TextAreaController();
  private mentionTimer: number = -1;
  /** The text as the field last wrote it; any other change puts the caret at the end */
  private typed: string = '';
  private lastTakenId: number = 0;
  private voiceStart: number = -1;
  private voiceEnd: number = -1;
  private voiceRect: FlightRect | undefined = undefined;

  aboutToAppear(): void {
    this.card = this.popup === 'focus' || this.popup === 'edit';
    this.fullEditor = !this.watching && this.popup === 'expand';
    this.voice.motion = this.motion;
    this.closePickers();
    if (!this.watching && !this.locked && (this.popup === 'voice' || this.popup === 'voice.hold')) {
      this.voice.seedDemo(this.voiceScope, '帮我看一下登录页为什么在平板上会闪一下，然后把那个加载动画改成骨架屏，改完跑一遍测试。');
    }
  }

  aboutToDisappear(): void {
    clearTimeout(this.mentionTimer);
    this.voice.dispose();
  }

  @Computed
  get watching(): boolean {
    return this.watch !== undefined;
  }

  @Monitor('watching', 'locked')
  closePickers(): void {
    if (!this.watching && !this.locked) return;
    this.goo.close();
    this.goo.source = undefined;
    this.fullEditor = false;
    this.photos = undefined;
    this.voiceStart = -1; this.voiceEnd = -1;
    this.voice.drop(true);
    clearTimeout(this.mentionTimer);
    this.files?.close();
  }

  @Monitor('voiceScope')
  onScopeChange(): void {
    // Switching sessions immediately cancels any active or dropping dictation so partial words can never cross chats.
    if (this.voice.on || this.voice.phase === VoicePhase.Dropping) {
      this.voiceStart = -1; this.voiceEnd = -1;
      this.voice.drop(true);
    }
  }

  @Monitor('voiceInput')
  onVoiceToggle(): void {
    if (!this.voiceInput && this.voice.on) this.voice.drop();
  }

  @Monitor('motion')
  onMotionChange(): void {
    this.voice.motion = this.motion;
  }

  @Monitor('away')
  onAwayChange(): void {
    // App backgrounded mid-dictation: stop listening and keep words in the draft field instead of auto-sending.
    if (this.away && this.voice.on) this.voice.finish(VoiceEnd.Edit);
  }

  @Monitor('voice.taken')
  onVoiceTaken(): void {
    const taken = this.voice.taken;
    if (taken === undefined || taken.id === this.lastTakenId) return;
    this.lastTakenId = taken.id;
    const len = this.d().text.length;
    const start = this.voiceStart >= 0 ? this.voiceStart : len;
    const end = this.voiceEnd >= 0 ? this.voiceEnd : len;
    this.voiceStart = -1; this.voiceEnd = -1;
    if (taken.scope !== this.voiceScope || this.watching || this.locked) return;
    const merged = insertDictated(this.d().text, start, end, taken.text);
    if (taken.end === VoiceEnd.Send) {
      if (draftBytes(merged.text, this.d().staged) <= MESSAGE_BYTES) {
        const staged = this.d().staged;
        const isNew = this.voiceScope === '__new__';
        if (this.voiceRect !== undefined && !this.running && !this.filled() && (isNew || this.flightFrom >= 0)) {
          voiceFlight.launch(merged.text, this.flightFrom, this.voiceScope, isNew, this.voiceRect, this.motion);
        }
        this.voiceRect = undefined;
        this.typed = ''; this.d().text = ''; this.d().staged = [];
        this.onSend(merged.text, staged);
        return;
      }
      this.toast(attachmentsTooBig());
    }
    this.typed = merged.text; this.d().text = merged.text;
    this.selStart = merged.caret; this.selEnd = merged.caret;
    if (!this.away) {
      this.focusField();
      setTimeout(() => this.controller.caretPosition(merged.caret), 0);
    }
  }

  @Monitor('voice.failureSeq')
  onVoiceFailure(): void {
    if (this.voice.failure !== undefined) {
      this.toast(dictationFailureText(this.voice.failure));
    }
  }

  private d(): ComposerDraft {
    return this.draft;
  }

  private filled(): boolean {
    return this.d().text.trim().length > 0 || this.d().staged.length > 0;
  }

  private expanded(): boolean {
    return !this.voice.on && (this.watching || this.card || this.filled());
  }

  private voiceEnabled(): boolean {
    return offlineModels.usable && this.voiceInput && !this.watching && !this.locked;
  }

  private voiceBeside(): boolean {
    return this.voiceEnabled() && (this.running || this.filled());
  }

  private voiceSlot(): boolean {
    return this.voiceEnabled() && !this.filled() && !this.running && !this.voice.on;
  }

  private voiceCanSend(): boolean {
    return this.voice.phase === VoicePhase.Listening && this.voice.said.trim().length > 0;
  }

  private voiceBubbleRoom(): number {
    return this.cardWidth > 0 ? Math.max(Cmp.bar * 3, this.cardWidth - Metrics.bubbleInset) : 0;
  }

  private startVoice(): void {
    if (!this.voiceEnabled() || this.voice.on) {
      return;
    }
    const len = this.d().text.length;
    this.voiceStart = this.selStart >= 0 && this.selEnd >= 0 ? Math.min(this.selStart, this.selEnd) : len;
    this.voiceEnd = this.selStart >= 0 && this.selEnd >= 0 ? Math.max(this.selStart, this.selEnd) : len;
    this.goo.close();
    this.card = false;
    try {
      this.getUIContext().getFocusController().clearFocus();
    } catch (e) {
      // Focus controller unavailable in Previewer
    }
    this.voice.motion = this.motion;
    const words = this.voiceWords.concat(this.personas.map((p: MentionPersona): string => p.name));
    const context = this.getUIContext().getHostContext() as common.UIAbilityContext | undefined;
    this.voice.start(this.voiceScope, words, context);
  }

  private sendVoice(): void {
    if (!this.voiceCanSend()) {
      return;
    }
    this.voice.finish(VoiceEnd.Send);
  }

  /** The hint as drawn: its first sentence, cut before the `@` tip, on one line */
  private hint(): string {
    if (this.watch !== undefined) return t(this.watch.canTakeOver ? 'composer.placeholder.takeOver' : 'composer.placeholder.draft');
    const hint = this.placeholder.length > 0 ? this.placeholder :
      this.running ? t('composer.placeholder.queue') : t('composer.placeholder');
    return (hint.split('@')[0] ?? hint).trim();
  }

  private choices(): ModelChoices {
    return new ModelChoices(this.controls, this.hidden, () => {}, this.agentId);
  }

  private showsModel(): boolean {
    return this.choices().any;
  }

  @Monitor('draft.focusKey')
  onFocusKey(): void {
    this.focusField();
  }

  @Monitor('draft.text')
  onDraftText(): void {
    // A restored draft or a taken-back queue item: the caret goes to the end
    if (this.d().text !== this.typed) {
      this.typed = this.d().text;
      this.selStart = -1;
      this.selEnd = -1;
    }
  }

  @Monitor('goo.source')
  onSource(): void {
    const goo = this.goo;
    const source = goo.source;
    if (source === undefined) {
      return;
    }
    goo.source = undefined;
    if (source === AttachSource.Photos) {
      this.photos = PhotoPickerSession.create();
      if (this.photos) return;
    }
    const context = this.getUIContext().getHostContext() as Context;
    const warn = (message: string): void => this.toast(message);
    const picked: Promise<Attachment[]> = source === AttachSource.Photos ? pickPhotos(warn) :
      source === AttachSource.Camera ? takePhoto(context, warn) : pickFiles(context, warn);
    picked.then((more: Attachment[]) => this.stage(more)).catch(() => {});
  }

  /** Picked attachments join the strip while the draft still fits one message */
  private stage(more: Attachment[]): void {
    if (more.length === 0) {
      return;
    }
    const next = this.d().staged.concat(more);
    if (draftBytes(this.d().text, next) > MESSAGE_BYTES) {
      this.toast(attachmentsTooBig());
      return;
    }
    this.d().staged = next;
  }

  private toast(message: string): void {
    if (this.onToast !== undefined) {
      this.onToast(message);
      return;
    }
    try {
      this.getUIContext().getPromptAction().showToast({ message: message });
    } catch (e) {
      // No toast host (the Previewer)
    }
  }

  /** The bar's tap and every other way in: the card opens at once and the field asks for the keyboard */
  private focusField(): void {
    this.card = true;
    setTimeout(() => {
      focusControl.requestFocus('composer.field');
    }, 0);
  }

  private send(): void {
    if (this.watching || this.locked) return;
    const d = this.d();
    if (this.running && !this.filled()) {
      this.onStop();
      return;
    }
    if (draftBytes(d.text, d.staged) > MESSAGE_BYTES) {
      this.toast(attachmentsTooBig());
      return;
    }
    const text = d.text;
    const staged = d.staged;
    // Cleared before the send, which may put an edit's kept draft back
    this.typed = '';
    d.text = '';
    d.staged = [];
    this.onSend(text, staged);
  }

  // Commands and mentions

  private caret(): number {
    const len = this.d().text.length;
    return this.selStart < 0 || this.selEnd > len ? len : this.selEnd;
  }

  private collapsed(): boolean {
    return this.selStart < 0 || this.selStart === this.selEnd || this.selEnd > this.d().text.length;
  }

  private slashSpan(): SigilSpan | undefined {
    return !this.watching && !this.voice.on && this.collapsed() ? SlashCommands.commandAt(this.d().text, this.caret()) : undefined;
  }

  private mentionSpan(): SigilSpan | undefined {
    if (this.watching || this.voice.on || !this.collapsed() || (this.files === undefined && this.personas.length === 0)) {
      return undefined;
    }
    return SlashCommands.mentionAt(this.d().text, this.caret());
  }

  private slashHits(): SlashCommand[] {
    const span = this.slashSpan();
    return span !== undefined ? SlashCommands.match(this.commands, span.query) : [];
  }

  /** The working modes beside a permission bean the `/` list leads with (Composer.tsx `hostActions`) */
  private modeHits(): SessionOption[] {
    const span = this.slashSpan();
    const modes = ComposerControls.workingModes(this.controls) ?? [];
    return span !== undefined && modes.length > 0 ? SlashCommands.matchModes(modes, modeName, span.query) : [];
  }

  /** The working mode in force: the bar's pill */
  private pill(): SessionOption | undefined {
    return ComposerControls.workingMode(this.controls);
  }

  private mentionHits(): FileHit[] {
    const span = this.mentionSpan();
    if (span === undefined) {
      return [];
    }
    return SlashCommands.personaHits(this.personas, span.query).concat(this.files?.hits ?? []);
  }

  /** The input hint of the command the text names, while the list is not showing it */
  private commandHint(): string | undefined {
    return !this.watching && this.slashHits().length === 0 && this.modeHits().length === 0 ? SlashCommands.hint(this.commands, this.d().text) :
      undefined;
  }

  /** Mention.tsx useMentionHits: the query goes out a moment after the last keystroke; the list closing drops it */
  private refreshMentions(): void {
    const files = this.files;
    if (files === undefined) {
      return;
    }
    clearTimeout(this.mentionTimer);
    const span = this.mentionSpan();
    if (span === undefined) {
      files.close();
      return;
    }
    const query = span.query;
    this.mentionTimer = setTimeout(() => files.search(query), Cmp.mentionDebounceMs);
  }

  private pickCommand(command: SlashCommand): void {
    const span = this.slashSpan();
    if (span !== undefined) {
      this.apply(SlashCommands.complete(this.d().text, span, this.caret(), command.name));
    }
  }

  /** A working mode is entered at once and its token leaves the draft */
  private pickMode(mode: SessionOption): void {
    const span = this.slashSpan();
    if (span !== undefined) {
      this.apply(SlashCommands.dropCommand(this.d().text, span, this.caret()));
      this.onSetMode(mode.id);
    }
  }

  /** A persona is summoned by name; a file leaves the text and rides along as an attachment */
  private pickMention(hit: FileHit): void {
    const span = this.mentionSpan();
    if (span === undefined) {
      return;
    }
    const at = this.caret();
    const persona = SlashCommands.personaOf(hit, this.personas);
    if (persona !== undefined) {
      this.apply(SlashCommands.summon(this.d().text, persona.name, span.start, at - span.start));
      return;
    }
    this.apply(SlashCommands.dropToken(this.d().text, span, at));
    if (!this.d().staged.some((a: Attachment) => a.kind === 'file' && a.uri === hit.uri)) {
      const file: Attachment = { kind: 'file', uri: hit.uri, name: hit.path };
      this.d().staged = this.d().staged.concat([file]);
    }
  }

  /** SummonMenu: `@name ` at the caret */
  summon(persona: MentionPersona): void {
    this.apply(SlashCommands.summon(this.d().text, persona.name, this.caret(), 0));
    this.focusField();
  }

  /** The edited prompt, the caret after what was written */
  private apply(edit: PromptEdit): void {
    this.typed = edit.text;
    this.d().text = edit.text;
    const at = Math.min(edit.caret, edit.text.length);
    this.selStart = at;
    this.selEnd = at;
    setTimeout(() => this.controller.caretPosition(at), 0);
    this.files?.close();
  }

  /** Consume session links before the long-text fallback. Leave mixed prose to the field. */
  private paste(value: string, event: PasteEvent): void {
    const files = pastedSessionFiles(value, (id: string): string => this.sessionTitle(id));
    if (files !== undefined) {
      event.preventDefault?.();
      this.stage(files.filter((f: Attachment) => !this.d().staged.some((a: Attachment) => a.kind === 'file' && a.uri === f.uri)));
      return;
    }
    const kind = PastedText.classify(value);
    if (kind === 'inline') {
      return;
    }
    if (event.preventDefault !== undefined) {
      event.preventDefault();
    }
    const name = t('attach.pastedText');
    if (kind === 'attachment') {
      this.d().staged = this.d().staged.concat([PastedText.attachment(value, name)]);
    } else {
      this.toast(t('attach.tooBigFile', new Map<string, string>([['name', name], ['mb', `${PastedText.maxBytes / 1048576}`]])));
    }
  }

  build() {
    Column({ space: Cmp.s1_5 }) {
      // Floating recognized words bubble over the bar (tapping moves them into the field for editing)
      if (this.voice.phase !== VoicePhase.Off && this.voice.words.length > 0) {
        VoiceBubbleView({
          draft: this.voice,
          room: this.voiceBubbleRoom(),
          motion: this.motion,
          instant: this.popup === 'voice' || this.popup === 'voice.hold',
          onEdit: () => this.voice.finish(VoiceEnd.Edit),
          onBubbleBounds: (x: number, y: number, w: number, h: number) => { this.voiceRect = { x: x, y: y, w: w, h: h }; }
        })
          .margin({ bottom: Cmp.gooGap - Cmp.s1_5 })
      }
      // The `/` list, else the `@` list, each only with hits
      if (this.slashHits().length > 0 || this.modeHits().length > 0) {
        CommandList({
          modes: this.modeHits(), items: this.slashHits(), pick: (c: SlashCommand) => this.pickCommand(c),
          pickMode: (m: SessionOption) => this.pickMode(m)
        })
      } else if (this.mentionHits().length > 0) {
        MentionList({
          items: this.mentionHits(), personas: this.personas,
          pick: (hit: FileHit) => this.pickMention(hit)
        })
      }
      Stack({ alignContent: Alignment.BottomStart }) {
        Column() {
          // Staged attachments ride inside the card over the text; hidden while recording so the bar stays compact
          if (!this.voice.on && !this.inlineBar() && this.d().staged.length > 0) {
            StagedStrip({ draft: this.d(), popup: this.popup })
              .padding({ left: Cmp.s3 + Metrics.s1, top: Metrics.s1 })
              .onAreaChange((_: Area, now: Area) => {
                this.stripHeight = now.height as number;
              })
          }
          this.field()
          this.watchToolbar()
        }
        .width('100%')
        // While a picker is out the card's text and strip recede with the page; recording hides them in place
        .opacity(this.voice.on ? 0 : this.goo.open !== undefined ? Cmp.gooRecede : 1)
        .accessibilityLevel(this.voice.on ? 'no-hide-descendants' : 'auto')
        .blur(this.goo.open !== undefined && this.expanded() ? Metrics.s1 : 0)
        .hitTestBehavior(this.voice.on ? HitTestMode.None : HitTestMode.Default)
        .animation({ duration: this.motion ? Cmp.quickMs : 0 })
        if (!this.voice.on && this.inlineBar() && this.d().staged.length > 0) {
          StagedStrip({ draft: this.d(), popup: this.popup, tileSide: Cmp.bar - Metrics.s2 })
            .width(Cmp.stagedTile * 2)
            .position({ left: this.leadingControls() + Metrics.s1, top: Metrics.s1 })
            .opacity(this.voice.on ? 0 : this.goo.open !== undefined ? Cmp.gooRecede : 1)
            .hitTestBehavior(this.voice.on ? HitTestMode.None : HitTestMode.Default)
        }
        if (!this.watching) {
          Row() {
            this.attachChip()
            if (this.showsModel()) {
              this.modelChip()
            }
            if (this.pill() !== undefined) {
              this.modePill()
            }
          }
          .margin({ left: this.expanded() ? Metrics.s1 : 0, bottom: this.expanded() ? Metrics.s1 : 0 })
          .opacity(this.voice.on ? 0 : 1)
          .accessibilityLevel(this.voice.on ? 'no-hide-descendants' : 'auto')
          .hitTestBehavior(this.voice.on ? HitTestMode.None : HitTestMode.Default)
          .animation({ duration: this.motion ? Cmp.quickMs : 0 })
          .onAreaChange((_: Area, now: Area) => {
            this.goo.attachLeft = now.globalPosition.x as number;
            this.goo.modelLeft = (now.globalPosition.x as number) + Cmp.bar;
            this.goo.modelChip = this.showsModel();
            this.goo.chipTop = now.globalPosition.y as number;
          })
          // ArkUI hit-tests the custom component wrapper separately from its inner Row.
          RecorderFace({
            draft: this.voice, motion: this.motion,
            onCancel: () => { this.voiceStart = -1; this.voiceEnd = -1; this.voice.drop(); },
            onStop: () => this.voice.finish(VoiceEnd.Edit)
          })
            .hitTestBehavior(this.voice.on ? HitTestMode.Default : HitTestMode.None)
            .accessibilityLevel(this.voice.on ? 'auto' : 'no-hide-descendants')
          Row() {
            if (!this.voice.on) {
              if (this.usage !== undefined && this.usage.size > 0) {
                ContextRing({
                  usage: this.usage, canCompact: this.commands.some((c: SlashCommand) => c.name === 'compact'),
                  compactAt: this.compactAt, running: this.running, startOpen: this.popup === 'context',
                  onCompact: () => this.onCompact()
                })
              }
              if (this.voiceBeside()) {
                WaveButton({ tag: 'composer.voiceBeside', onTap: () => this.startVoice() })
              }
            }
            VoiceSendSlot({
              wave: this.voiceSlot(),
              running: this.running && !this.voice.on,
              filled: this.voice.on ? this.voiceCanSend() : this.filled(),
              motion: this.motion,
              onVoice: () => this.startVoice(),
              onSend: () => {
                if (this.voice.on) {
                  this.sendVoice();
                } else {
                  this.send();
                }
              }
            })
          }
          .position({ right: this.expanded() ? Metrics.s1 : 0, bottom: this.expanded() ? Metrics.s1 : 0 })
          .opacity(this.goo.open !== undefined ? Cmp.gooRecede : 1)
        }
        // The expand corner at the card's top trailing side, on the first line under the strip
        if (this.offersExpand()) {
          Stack() {
            Lucide({ name: 'maximize2', tint: $r('app.color.cmp_fg2'), extent: Metrics.icon })
          }
          .id('composer.expand')
          .width(Cmp.s3 * 2 + Metrics.icon)
          .height(Cmp.fieldLine)
          .position({ right: this.inlineBar() ? this.trailingControls() : 0,
            top: this.inlineBar() ? Metrics.s1 + (Cmp.bar - Cmp.fieldLine) / 2 :
              (this.d().staged.length > 0 ? this.stripHeight : 0) + this.fieldTop() })
          .opacity(this.goo.open !== undefined ? Cmp.gooRecede : 1)
          .accessibilityText(t('mobile.composer.expand'))
          .transition(TransitionEffect.OPACITY)
          .onClick(() => {
            this.fullEditor = true;
          })
        }
      }
      .width('100%')
      .bindContentCover(this.photos !== undefined, this.photoPicker(), {
        backgroundColor: $r('app.color.bg0'),
        onWillDismiss: (action: DismissContentCoverAction) => {
          if (this.photos?.preview) this.photos.controller.exitPhotoBrowser();
          else action.dismiss();
        },
        onDisappear: () => { this.photos = undefined; }
      })
      .backgroundColor($r('app.color.bg1'))
      .borderRadius(this.expanded() ? Metrics.rComposer : Cmp.bar / 2)
      .border({ width: Metrics.hairline, color: $r('app.color.line') })
      .shadow({ radius: Cmp.shadow, color: $r('app.color.line'), offsetY: Cmp.s0_5 })
      .animation({ curve: Curve.Friction, duration: this.motion ? Cmp.quickMs * 2 : 0 })
      .onClick(() => {
        if (!this.voice.on) {
          this.focusField();
        }
      })
    }
    .constraintSize({ maxWidth: Metrics.contentW })
    .width('100%')
    .onAreaChange((_: Area, now: Area) => { this.cardWidth = Number(now.width); })
    .bindContentCover(this.fullEditor, this.expandedEditor(), {
      modalTransition: ModalTransition.DEFAULT,
      backgroundColor: $r('app.color.bg0'),
      onDisappear: () => {
        this.fullEditor = false;
      }
    })
  }

  @Builder
  watchToolbar() {
    // Keep the draft field mounted across live, snapshot and disconnected updates.
    if (this.watch !== undefined) {
      Row({ space: Metrics.s2 }) {
        Lucide({ name: this.watch.state === 'disconnected' ? 'unplug' : 'eye', tint: $r('app.color.cmp_fg2'), extent: Metrics.icon })
        Column() {
          Text(t(`session.follow.${this.watch.state}`))
            .fontSize(Type.text3)
            .minFontSize(Type.text4)
            .maxFontSize(Type.text3)
            .fontColor($r('app.color.cmp_fg2'))
            .maxLines(this.watch.state === 'disconnected' ? 2 : 1)
            .textOverflow({ overflow: TextOverflow.Ellipsis })
          Text(this.watch.machine)
            .fontSize(Type.text4)
            .fontColor($r('app.color.fg3'))
            .maxLines(1)
            .textOverflow({ overflow: TextOverflow.Ellipsis })
        }
        .alignItems(HorizontalAlign.Start)
        .layoutWeight(1)
        if (this.watch.canTakeOver) {
          CardButton({ label: t('notice.takeOver'), primary: true, onTap: () => this.onTakeOver() })
            .id('composer.takeOver')
        }
      }
      .id('composer.watch')
      .width('100%')
      .constraintSize({ minHeight: Cmp.bar })
      .padding({ left: Cmp.s3 + Metrics.s1 * 2, right: Metrics.s2 })
      .margin({ bottom: Metrics.s1 })
    }
  }

  @Builder
  photoPicker() {
    if (this.photos !== undefined) {
      PhotoAttachmentPicker({
        session: this.photos,
        close: () => { this.photos = undefined; },
        add: (uris: string[], originals: boolean) => {
          this.photos = undefined;
          pickPhotos((message: string) => this.toast(message), uris, originals).then((more: Attachment[]) => this.stage(more));
        }
      })
    }
  }

  private inlineBar(): boolean {
    return !this.watching && this.expanded() && this.pageHeight > 0 && this.pageHeight < Cmp.bar * 5 && this.cardWidth >= Cmp.bar * 10;
  }

  private lineCap(): number {
    if (!this.expanded()) return 1;
    if (this.inlineBar()) return Cmp.fieldLine * 2 > Cmp.bar ? 1 : 2;
    const staged = this.d().staged.length > 0;
    const most = staged ? Cmp.stagedLines : Cmp.maxLines;
    if (this.pageHeight <= 0) return most;
    const strip = staged ? Cmp.stagedTile + Cmp.s1_5 + Metrics.s1 : 0;
    return Math.min(most, Math.max(1, Math.floor((this.pageHeight * Cmp.composerShare - strip) / Cmp.fieldLine)));
  }

  /** The field's top inset: the text centred in the bar, or below the staged strip */
  private fieldTop(): number {
    if (this.inlineBar()) return Metrics.s1;
    return (!this.voice.on && this.d().staged.length > 0) ? Metrics.s2 : (Cmp.bar - Cmp.fieldLine) / 2;
  }

  private offersExpand(): boolean {
    return !this.watching && !this.voice.on && this.expanded() && this.d().text.length > 0 &&
      this.fieldHeight >= Cmp.fieldLine * Math.min(Cmp.expandLines, this.lineCap()) - Metrics.hairline;
  }

  private leadingControls(): number {
    return (this.showsModel() ? Cmp.bar * 2 : Cmp.bar) + (this.pill() !== undefined ? this.pillWidth : 0) + Metrics.s1;
  }

  private trailingControls(): number {
    return Cmp.bar * (this.voiceBeside() && !this.voice.on ? 2 : 1) + Metrics.s1 + (this.usage !== undefined && this.usage.size > 0 ? Cmp.ctlSm : 0);
  }

  private padStart(): number {
    if (this.inlineBar()) return this.leadingControls() + Metrics.s2 + (this.d().staged.length > 0 ? Cmp.stagedTile * 2 : 0);
    if (this.expanded()) {
      return Cmp.s3 + Metrics.s1 * 2;
    }
    return this.leadingControls();
  }

  private padEnd(): number {
    if (this.expanded()) {
      return Cmp.s3 + Metrics.icon + Metrics.s1 + (this.inlineBar() ? this.trailingControls() : 0);
    }
    return this.trailingControls();
  }

  /** The field with its hint drawn over it in both forms, and the command's input hint under it */
  @Builder
  field() {
    Column() {
      Stack({ alignContent: Alignment.TopStart }) {
        TextArea({ text: this.d().text, controller: this.controller, placeholder: '' })
          .id('composer.field')
          .fontSize(Cmp.field)
          .lineHeight(Cmp.fieldLine)
          .fontColor($r('app.color.fg_strong'))
          .caretColor($r('app.color.fg_strong'))
          .backgroundColor(Color.Transparent)
          .borderRadius(0)
          .padding(0)
          .enterKeyType(EnterKeyType.NEW_LINE)
          .maxLines(this.lineCap())
          .constraintSize({ minHeight: Cmp.fieldLine, maxHeight: Cmp.fieldLine * this.lineCap() })
          // At rest the field takes no touches: the bar's tap focuses it
          .hitTestBehavior(this.expanded() ? HitTestMode.Default : HitTestMode.Transparent)
          .width('100%')
          .onChange((value: string) => {
            this.typed = value;
            this.d().text = value;
            this.refreshMentions();
          })
          .onTextSelectionChange((start: number, end: number) => {
            this.selStart = start;
            this.selEnd = end;
            this.refreshMentions();
          })
          .onPaste((value: string, event: PasteEvent) => this.paste(value, event))
          .onFocus(() => {
            this.card = true;
          })
          .onBlur(() => {
            this.card = false;
          })
          .onAreaChange((_: Area, now: Area) => {
            this.fieldHeight = now.height as number;
          })
        if (this.d().text.length === 0) {
          Text(this.hint())
            .fontSize(Cmp.field)
            .lineHeight(Cmp.fieldLine)
            .fontWeight(FontWeight.Medium)
            .fontColor($r('app.color.bar_hint'))
            .maxLines(1)
            .textOverflow({ overflow: TextOverflow.Ellipsis })
            .hitTestBehavior(HitTestMode.None)
            .width('100%')
        }
      }
      .width('100%')
      .constraintSize({ minHeight: this.inlineBar() ? Cmp.bar : Cmp.fieldLine })
      .alignContent(this.inlineBar() ? Alignment.Start : Alignment.TopStart)
      if (this.commandHint() !== undefined) {
        Text(this.commandHint())
          .fontSize(Type.mono)
          .fontFamily('monospace')
          .fontColor($r('app.color.fg3'))
          .maxLines(1)
      }
    }
    .alignItems(HorizontalAlign.Start)
    .padding({
      left: this.padStart(), right: this.padEnd(), top: this.fieldTop(),
      bottom: this.watching || this.inlineBar() ? Metrics.s1 : this.expanded() ? Metrics.s1 + Cmp.bar + Metrics.s1 : (Cmp.bar - Cmp.fieldLine) / 2
    })
    .width('100%')
  }

  /** `+`, turned × while its beans are out, ‹ over a panel */
  @Builder
  attachChip() {
    Stack() {
      if (this.goo.open === 'attach' && this.goo.stage > 0) {
        Lucide({ name: 'chevronLeft', tint: $r('app.color.fg1'), extent: Cmp.barIcon })
      } else {
        Lucide({ name: 'plus', tint: $r('app.color.fg1'), extent: Cmp.barIcon })
          .rotate({ angle: this.goo.open === 'attach' ? Cmp.plusTurn : 0 })
          .animation({ duration: Cmp.quickMs })
      }
    }
    .id('composer.attach')
    .width(Cmp.bar)
    .height(Cmp.bar)
    .accessibilityText(t('mobile.attach'))
    .onClick(() => this.goo.toggle('attach'))
  }

  /** The model's mark alone, Fast as a bolt on its shoulder; × over the beans, ‹ over a panel or the sidekick's level */
  @Builder
  modelChip() {
    Stack() {
      if (this.goo.open === 'model') {
        Lucide({
          name: this.goo.stage > 0 || this.goo.deeper !== undefined ? 'chevronLeft' : 'x',
          tint: $r('app.color.fg1'), extent: Cmp.gooBack
        })
      } else {
        Stack({ alignContent: Alignment.TopEnd }) {
          if (this.choices().cur !== undefined) {
            AgentMark({
              agent: this.choices().cur?.brand ?? '', name: this.choices().cur?.name ?? '', tint: $r('app.color.fg1'),
              extent: Cmp.barIcon
            })
          } else {
            Lucide({ name: 'slidersHorizontal', tint: $r('app.color.fg1'), extent: Cmp.barIcon })
          }
          if (this.choices().fastOn) {
            FastGlyph({ on: true, extent: Cmp.chevron, ultra: this.choices().ultraFastOn })
              .translate({ x: Metrics.s1, y: -Metrics.s1 })
          }
        }
        .width(Cmp.barIcon)
        .height(Cmp.barIcon)
      }
    }
    .id('composer.model')
    .width(Cmp.bar)
    .height(Cmp.bar)
    .accessibilityText(this.choices().cur?.name ?? t('stats.model'))
    .onClick(() => this.goo.toggle('model'))
  }

  /**
   * The working mode in force, after the chips (Composer.tsx ModePill): outlined where the chips are plain, so it reads
   * as a token and not a third picker. The whole pill leaves the mode (a phone's × alone is too small to hit), and the
   * bar's height takes the tap
   */
  @Builder
  modePill() {
    Stack() {
      Row({ space: Metrics.s1 }) {
        Lucide({ name: modeIcon(this.pill()!), tint: $r('app.color.fg1'), extent: Metrics.icon })
        Text(modeName(this.pill()!))
          .fontSize(Type.text2)
          .fontColor($r('app.color.fg1'))
          .maxLines(1)
        Lucide({ name: 'x', tint: $r('app.color.fg3'), extent: Cmp.chevron })
      }
      .height(Cmp.rowDense)
      .padding({ left: Metrics.s2, right: Cmp.s1_5 })
      .borderRadius(Cmp.rowDense / 2)
      .border({ width: Metrics.hairline, color: $r('app.color.conversation_line') })
    }
    .id('composer.modePill')
    .height(Cmp.bar)
    .margin({ left: Metrics.s1, right: Metrics.s1 })
    .accessibilityText(t('composer.modeExit', new Map<string, string>([['mode', modeName(this.pill()!)]])))
    .onAreaChange((_: Area, now: Area) => {
      this.pillWidth = (now.width as number) + Metrics.s1 * 2;
    })
    .onClick(() => {
      const rest = this.controls?.modes[0];
      if (rest !== undefined) {
        this.onSetMode(rest.id);
      }
    })
  }

  /**
   * The whole-screen editor (ExpandedComposer.swift): the same draft over the whole page, its attachments over the
   * text, collapse in the bar and send at the corner it holds in the card
   */
  @Builder
  expandedEditor() {
    Column({ space: Metrics.s2 }) {
      if (!this.inlineBar()) {
        Row() {
          Blank()
          this.collapseButton()
        }
        .width('100%')
        .padding({ left: Metrics.pad, right: Metrics.s1 })
      }
      if (!this.inlineBar() && this.d().staged.length > 0) {
        StagedStrip({ draft: this.d() })
          .padding({ left: Metrics.pad, right: Metrics.pad })
      }
      TextArea({ text: this.d().text, controller: this.fullController })
        .fontSize(Cmp.field)
        .lineHeight(Cmp.fieldLine)
        .fontColor($r('app.color.fg_strong'))
        .caretColor($r('app.color.fg_strong'))
        .backgroundColor(Color.Transparent)
        .borderRadius(0)
        .padding({ left: Metrics.pad, right: Metrics.pad })
        .defaultFocus(true)
        .layoutWeight(1)
        .onChange((value: string) => {
          this.typed = value;
          this.d().text = value;
        })
        .onPaste((value: string, event: PasteEvent) => this.paste(value, event))
      Row() {
        if (!this.voice.on && this.inlineBar() && this.d().staged.length > 0) {
          StagedStrip({ draft: this.d(), tileSide: Cmp.bar - Metrics.s2 })
            .layoutWeight(1)
        } else {
          Blank()
        }
        if (this.inlineBar()) {
          this.collapseButton()
        }
        SendButton({ running: false, filled: this.filled(), action: () => {
          this.fullEditor = false;
          this.send();
        } })
      }
      .width('100%')
      .padding({ left: Metrics.pad, right: Metrics.pad, top: Metrics.s2, bottom: Metrics.s2 })
    }
    .width('100%')
    .height('100%')
    .backgroundColor($r('app.color.bg0'))
    .expandSafeArea([SafeAreaType.SYSTEM], [SafeAreaEdge.BOTTOM])
  }

  @Builder
  collapseButton() {
    Stack() {
      Lucide({ name: 'minimize2', tint: $r('app.color.fg1'), extent: Metrics.iconCtl })
    }
    .width(Metrics.ctl)
    .height(Metrics.ctl)
    .accessibilityText(t('mobile.composer.collapse'))
    .onClick(() => {
      this.fullEditor = false;
      this.focusField();
    })
  }
}
