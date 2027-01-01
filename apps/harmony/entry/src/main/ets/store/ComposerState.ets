import { util } from '@kit.ArkTS';
import {
  AgentInfo, Attachment, ComposerHostMsg, ConfigControl, earlierTurns, QueuedPrompt, SessionControls, SessionView,
  SettingsView, SlashCommand, TurnSettings, viewWithTurns
} from '../wire/Wire';
import {
  base64, canEditPrompts, captureTurnSettings, controlsForTurn, editTurnConfig, editTurnRequest, isModelControl, openTurnControls, pendingPlanReview, TurnEdit
} from '../logic/Composing';
import { ComposerControls } from '../logic/ModelCatalog';
import { needsTakeOver } from '../logic/RunLocation';
import { MentionPersona, personasOf } from '../logic/SlashCommands';
import { ChatHost } from './ChatActions';
import { ComposerDraft, FileSearch, Goo } from './Composing';
import { fixtureView } from './Demo';
import { Outgoing } from './Outgoing';
import { t } from './L10n';

/** The new-session page's attachments and picks for the session it starts */
export interface StartExtras {
  attachments: Attachment[];
  controls?: SessionControls;
}

/** The built-in agent's id (providers.ts BUILTIN_AGENT_ID): the one with model sources */
const BUILTIN_AGENT = 'acpira';

/** The open chat, plus the settings and agents the composer's menus read. */
export interface ComposerHost extends ChatHost {
  readonly settings: SettingsView;
  readonly agents: AgentInfo[];
  readonly synced: boolean;
  attachmentBytes(blob: string): Promise<Uint8Array>;
  toast: string | undefined;
}

/** What the two composers hold and send: each chat's draft, queue and prompt edits, and the new-session page's picks. */
@ObservedV2
export class ComposerState {
  private readonly host: ComposerHost;
  private drafts: Map<string, ComposerDraft> = new Map<string, ComposerDraft>();
  private queueSeq: number = 0;
  private readingQueued: Set<string> = new Set<string>();
  readonly outgoing: Outgoing = new Outgoing();
  /** The `@` list's file search (`searchFiles` → `files`) */
  readonly files: FileSearch = new FileSearch((query: string, seq: number) => {
    if (!this.host.live) {
      return false;
    }
    this.host.post({ type: 'searchFiles', query: query, seq: seq });
    return true;
  });
  /** The liquid picker open over the composer */
  readonly goo: Goo = new Goo();
  /** The new-session page's picker and draft (its composer works before any session exists) */
  readonly newGoo: Goo = new Goo();
  readonly newDraft: ComposerDraft = new ComposerDraft();
  /** What a new session of an agent offers before it runs (`controls`), and the picks made on the new-session page */
  @Trace agentControls: Map<string, ConfigControl[]> = new Map<string, ConfigControl[]>();
  @Trace private draftModes: Map<string, SessionControls> = new Map<string, SessionControls>();
  @Trace agentCommands: Map<string, SlashCommand[]> = new Map<string, SlashCommand[]>();
  @Trace private newPicks: Map<string, TurnSettings> = new Map<string, TurnSettings>();
  @Trace private shapes: Map<string, Record<string, ConfigControl[]>> = new Map<string, Record<string, ConfigControl[]>>();
  private controlsAsked: Set<string> = new Set<string>();
  /** The new-session page's attachments and picks, held until the session they are for shows */
  private startExtras: StartExtras | undefined = undefined;

  constructor(host: ComposerHost) {
    this.host = host;
  }

  // What both composers read

  /** The personas `@` summons (settings → Subagents); none until the engine's settings name some */
  personas(cwd?: string): MentionPersona[] {
    return personasOf(this.host.settings, this.host.agents, (agent: string): ConfigControl[] | undefined => {
      const known = this.agentControls.get(this.draftKey(agent, cwd));
      if (known === undefined && this.host.synced) this.askControls(agent, cwd, true);
      return known;
    });
  }

  /** The agent's hidden model families by control id (settings → Agents → Models) */
  hiddenFor(agent: string): Map<string, string[]> {
    const out = new Map<string, string[]>();
    const forAgent = this.host.settings.hiddenOptions?.[agent];
    if (forAgent !== undefined) {
      Object.keys(forAgent).forEach((id: string) => out.set(id, forAgent[id]));
    }
    return out;
  }

  /** The auto-compact threshold the context ring marks (settings), none with auto-compaction off */
  get compactAt(): number | undefined {
    return this.host.settings.autoCompact && this.host.settings.compactAtTokens > 0 ? this.host.settings.compactAtTokens : undefined;
  }

  // The new-session page

  /**
   * The controls a new session of `agent` starts with (AppModel.controls(for:)): the page's picks, else the open chat's
   * when it is that agent's, else the engine's answer, else (demo) the showcase fixture's
   */
  controlsFor(agent: string, cwd?: string): SessionControls {
    this.askControls(agent, cwd);
    const key = this.draftKey(agent, cwd);
    const view = this.host.view;
    const demo = this.host.live ? undefined : fixtureView('showcase');
    const kept = view?.agent === agent && (!cwd?.startsWith('ssh://') || view.cwd === cwd) ? view.controls : demo?.agent === agent ? demo.controls : undefined;
    const catalog = this.agentControls.get(key);
    const modes = this.draftModes.get(key) ?? kept;
    const base: SessionControls = { modes: modes?.modes ?? [], modeId: modes?.modeId, modeConfigId: modes?.modeConfigId,
      options: catalog !== undefined && catalog.length > 0 ? catalog : kept?.options ?? [] };
    const pick = this.newPicks.get(key);
    if (pick === undefined) return base;
    const model = base.options.find(isModelControl);
    const id = model === undefined ? undefined : pick.config[model.id];
    if (id !== undefined && model !== undefined && id !== model.value && model.options.some((o) => o.id === id)) {
      const shape = this.shapes.get(key)?.[id] ?? [];
      base.options = base.options.filter((c: ConfigControl) => !this.modelParameter(c)).concat(shape.filter((c: ConfigControl) => this.modelParameter(c)));
    }
    return controlsForTurn(base, pick);
  }

  /** Remote draft previews and picks belong to the engine executing in that folder. */
  private draftKey(agent: string, cwd?: string): string {
    return cwd?.startsWith('ssh://') ? `${cwd}\n${agent}` : agent;
  }

  private askControls(agent: string, cwd?: string, cacheOnly: boolean = false): void {
    const key = this.draftKey(agent, cwd);
    // Only a draft pick should trigger a fresh CLI probe if the engine has no models for it yet.
    const request = cacheOnly ? `persona:${key}` : key;
    if (this.host.live && !this.controlsAsked.has(key) && !this.controlsAsked.has(request)) {
      this.controlsAsked.add(request);
      this.host.post({ type: 'controls', agent: agent, cwd: key === agent ? undefined : cwd });
    }
  }

  /**
   * The built-in agent with no model source yet, as the engine's answer shows it (an approval select, no model): its
   * first prompt can only fail, so a new session starts on it only when picked or when nothing else can start
   * (apps/ios AppModel `lacksModel`)
   */
  lacksModel(agent: string, cwd?: string): boolean {
    if (agent !== BUILTIN_AGENT) {
      return false;
    }
    this.askControls(agent, cwd);
    const key = this.draftKey(agent, cwd);
    const options = this.agentControls.get(key);
    return options !== undefined && options.length > 0 && !options.some(isModelControl);
  }

  commandsFor(agent: string, cwd?: string): SlashCommand[] {
    const view = this.host.view;
    return this.agentCommands.get(this.draftKey(agent, cwd)) ?? (view !== undefined && view.agent === agent && (!cwd?.startsWith('ssh://') || view.cwd === cwd) ? view.commands : undefined) ?? [];
  }

  setNewMode(agent: string, mode: string, cwd?: string): void {
    const key = this.draftKey(agent, cwd);
    const next = new Map<string, TurnSettings>(this.newPicks);
    next.set(key, { modeId: mode, config: next.get(key)?.config ?? {} });
    this.newPicks = next;
  }

  setNewConfig(agent: string, id: string, value: string, cwd?: string): void {
    const key = this.draftKey(agent, cwd);
    const shown = this.controlsFor(agent, cwd);
    const control = shown.options.find((c: ConfigControl) => c.id === id);
    if (control === undefined) return;
    const before = this.newPicks.get(key);
    const config: Record<string, string> = {};
    const switchModel = isModelControl(control) && control.value !== value;
    for (const c of shown.options) {
      const held = before?.config[c.id];
      if (held !== undefined && !(switchModel && this.modelParameter(c))) config[c.id] = held;
    }
    config[id] = value;
    const next = new Map<string, TurnSettings>(this.newPicks);
    next.set(key, { modeId: before?.modeId, config: config });
    this.newPicks = next;
  }

  /** The new-session page's send: its attachments ride with the first prompt and its picks are set on the session */
  prepareStart(agent: string, staged: Attachment[], cwd?: string): void {
    const key = this.draftKey(agent, cwd);
    const shown = this.controlsFor(agent, cwd);
    const pick = this.newPicks.get(key);
    const explicit: SessionControls = { modes: shown.modes, modeId: shown.modeId === pick?.modeId ? shown.modeId : undefined,
      options: shown.options.filter((c: ConfigControl) => c.value !== undefined && c.value === pick?.config[c.id]) };
    this.startExtras = { attachments: staged, controls: this.host.live ? explicit : shown };
  }

  private modelParameter(c: ConfigControl): boolean {
    return ComposerControls.isReasoning(c) || c.category === 'model_config' || c.category === 'speed';
  }

  firstSettings(): TurnSettings | undefined {
    const controls = this.startExtras?.controls;
    return controls === undefined ? undefined : captureTurnSettings(controls);
  }

  finishStart(): StartExtras | undefined {
    this.newPicks = new Map<string, TurnSettings>();
    return this.takeStartExtras();
  }

  /** The session the page asked for is here: the extras it prepared, taken once */
  takeStartExtras(): StartExtras | undefined {
    const extras = this.startExtras;
    this.startExtras = undefined;
    return extras;
  }

  /** Restores an unsent new-session draft if the wire closes before the engine creates the session */
  restoreFailedStart(text: string): void {
    const extras = this.takeStartExtras();
    if (this.newDraft.text.length === 0 && text.length > 0) {
      this.newDraft.text = text;
    }
    if (this.newDraft.staged.length === 0 && extras !== undefined && extras.attachments.length > 0) {
      this.newDraft.staged = extras.attachments;
    }
  }

  /** The page's picks where they differ from what the engine started the session with (AppModel+Engine apply) */
  applyPicks(id: string, picked: SessionControls | undefined, made: SessionControls | undefined): void {
    if (picked === undefined || made === undefined) {
      return;
    }
    if (picked.modeId !== undefined && picked.modeId !== made.modeId && made.modes.some((m) => m.id === picked.modeId)) {
      this.host.post({ type: 'setMode', sessionId: id, id: picked.modeId });
    }
    const modelChanged = picked.options.some((o: ConfigControl) =>
      isModelControl(o) && o.value !== made.options.find((m: ConfigControl) => m.id === o.id)?.value);
    picked.options.forEach((o: ConfigControl) => {
      const now = made.options.find((m: ConfigControl) => m.id === o.id);
      // A model switch can reset an equal effort or bring a control absent at startup: after it every pick goes again,
      // and the engine checks them against the new model
      if (o.value !== undefined && (modelChanged || (now !== undefined && now.value !== o.value))) {
        this.host.post({ type: 'setConfig', sessionId: id, configId: o.id, value: o.value });
      }
    });
  }

  /** Another engine: what new sessions of its agents offer is asked again, and the picks made for the last one go */
  forgetControlRequests(): void {
    this.controlsAsked.clear();
  }

  forgetNewSessionState(): void {
    this.outgoing.clear();
    this.forgetControlRequests();
    this.agentControls = new Map<string, ConfigControl[]>();
    this.agentCommands = new Map<string, SlashCommand[]>();
    this.draftModes = new Map<string, SessionControls>();
    this.newPicks = new Map<string, TurnSettings>();
    this.shapes = new Map<string, Record<string, ConfigControl[]>>();
  }

  // The open chat's composer

  /** The chat's draft, made on first use; a chat left behind keeps what was typed or staged */
  draftFor(id: string): ComposerDraft {
    const kept = this.drafts.get(id);
    if (kept !== undefined) {
      return kept;
    }
    const made = new ComposerDraft();
    this.drafts.set(id, made);
    return made;
  }

  /** A send while a turn runs joins it (Shell.tsx `steering`) */
  steering(): boolean {
    return this.host.settings.steerQueued && this.host.view?.canSteer === true && this.host.view?.running === true;
  }

  /**
   * The composer's send: a rewrite while a sent prompt is being edited, a revision while a plan waits on its card, else
   * a prompt (queued behind a running turn, joined to it with steering on)
   */
  send(text: string, staged: Attachment[]): void {
    const view = this.host.view;
    if (view === undefined || needsTakeOver(view)) {
      return;
    }
    const draft = this.draftFor(view.id);
    if (draft.edit !== undefined) {
      this.sendEdit(text, staged);
      return;
    }
    const body = text.trim();
    const review = pendingPlanReview(view.turns);
    const revise = review?.options?.find((o) => o.kind === 'reject_once' && !o.id.toLowerCase().includes('exit'));
    if (body.length > 0 && review !== undefined && revise !== undefined && review.id !== undefined) {
      // Revise answers the card, and the words go out as the next prompt after the rejection
      this.host.post({ type: 'permission', sessionId: view.id, blockId: review.id, optionId: revise.id });
    }
    if (!this.host.live && view.running) {
      const item: QueuedPrompt = { id: `q-${++this.queueSeq}`, text: body, attachments: staged.length > 0 ? staged : undefined };
      const next = viewWithTurns(view, view.turns);
      next.queued = (view.queued ?? []).concat([item]);
      this.host.showDemo(next);
      return;
    }
    this.host.send(text, staged);
  }

  setMode(mode: string): void {
    const view = this.host.view;
    if (view === undefined || needsTakeOver(view)) {
      return;
    }
    const edit = this.draftFor(view.id).edit;
    if (edit !== undefined) {
      // The editing composer's pickers act on the edit's own selections
      const controls: SessionControls = {
        modes: edit.controls.modes, modeId: mode, modeConfigId: edit.controls.modeConfigId, options: edit.controls.options
      };
      this.draftFor(view.id).edit = this.withControls(edit, controls);
      return;
    }
    if (this.host.live) {
      this.host.post({ type: 'setMode', sessionId: view.id, id: mode });
      return;
    }
    const controls = view.controls;
    if (controls !== undefined) {
      const next = viewWithTurns(view, view.turns);
      next.controls = { modes: controls.modes, modeId: mode, modeConfigId: controls.modeConfigId, options: controls.options };
      this.host.showDemo(next);
    }
  }

  setConfig(id: string, value: string): void {
    const view = this.host.view;
    if (view === undefined || needsTakeOver(view)) {
      return;
    }
    const edit = this.draftFor(view.id).edit;
    if (edit !== undefined) {
      this.draftFor(view.id).edit = this.withControls(edit, editTurnConfig(edit.controls, id, value));
      return;
    }
    if (this.host.live) {
      this.host.post({ type: 'setConfig', sessionId: view.id, configId: id, value: value });
      return;
    }
    if (view.controls !== undefined) {
      const next = viewWithTurns(view, view.turns);
      next.controls = editTurnConfig(view.controls, id, value);
      this.host.showDemo(next);
    }
  }

  private withControls(edit: TurnEdit, controls: SessionControls): TurnEdit {
    const out: TurnEdit = {
      turnIndex: edit.turnIndex, turnCount: edit.turnCount, original: edit.original, controls: controls,
      keptText: edit.keptText, keptStaged: edit.keptStaged
    };
    return out;
  }

  /** Text quoted from the transcript waits in the chat's composer as an annotation (QuoteToolbar's "Add to chat") */
  quote(text: string): void {
    const view = this.host.view;
    const trimmed = text.trim();
    if (view === undefined || trimmed.length === 0) {
      return;
    }
    const draft = this.draftFor(view.id);
    const item: Attachment = { kind: 'quote', text: trimmed };
    draft.staged = draft.staged.concat([item]);
  }

  // Queue

  /** Only a real, unclaimed row can be acted on. A menu may still be open when the engine starts sending it. */
  private queued(item: string): QueuedPrompt | undefined {
    if (needsTakeOver(this.host.view)) return undefined;
    return this.host.view?.queued?.find((q: QueuedPrompt) => q.id === item && q.sending !== true);
  }

  /** Send now: the running turn stops and the queued prompt goes at once; with steering on it joins the turn instead */
  sendQueued(item: string): void {
    const view = this.host.view;
    if (view === undefined || this.queued(item) === undefined) {
      return;
    }
    if (this.host.live) {
      this.host.post({ type: this.steering() ? 'steerQueued' : 'sendQueued', sessionId: view.id, id: item });
      return;
    }
    const prompt = this.takeQueued(item);
    if (prompt === undefined) {
      return;
    }
    const after = this.host.view as SessionView;
    const stopped = viewWithTurns(after, after.turns);
    stopped.running = false;
    this.host.showDemo(stopped);
    this.host.send(prompt.text, prompt.attachments ?? []);
  }

  /** A resend needs local bytes. Leave the prompt queued until every photo and pasted text can be put back. */
  async editQueued(item: string): Promise<void> {
    const view = this.host.view;
    const prompt = this.queued(item);
    if (view === undefined || prompt === undefined || this.readingQueued.has(item)) return;
    this.readingQueued.add(item);
    const staged: Attachment[] = [];
    try {
      for (const a of prompt.attachments ?? []) {
        if ((a.kind !== 'image' && a.kind !== 'text') || !a.blob?.includes('.')) {
          staged.push(a);
          continue;
        }
        if (this.host.view?.id !== view.id) return;
        try {
          const bytes = await this.host.attachmentBytes(a.blob);
          staged.push({ kind: a.kind, blob: base64(bytes), name: a.name, mimeType: a.mimeType, context: a.context });
        } catch (e) {
          const name = a.name ?? t(a.kind === 'image' ? 'common.image' : 'attach.pastedText');
          if (this.host.view?.id === view.id) this.host.toast = t('attach.loadFailed', new Map<string, string>([['name', name]]));
          return;
        }
      }
      // The queue may have drained or the chat changed during a read. Keep what was typed in the meantime.
      const draft = this.draftFor(view.id);
      if (this.host.view?.id !== view.id || draft.edit !== undefined || this.takeQueued(item) === undefined) return;
      if (prompt.text.length > 0) {
        draft.text = draft.text.trim().length === 0 ? prompt.text : `${prompt.text}\n\n${draft.text}`;
      }
      draft.staged = staged.concat(draft.staged);
      draft.focusKey++;
    } finally {
      this.readingQueued.delete(item);
    }
  }

  removeQueued(item: string): void {
    this.takeQueued(item);
  }

  private takeQueued(item: string): QueuedPrompt | undefined {
    const view = this.host.view;
    const prompt = this.queued(item);
    // Dequeue is not a replayable action on a disconnected wire.
    if (view === undefined || prompt === undefined || (this.host.live && !this.host.synced)) return undefined;
    if (this.host.live) {
      this.host.post({ type: 'dequeue', sessionId: view.id, id: item });
      return prompt;
    }
    const next = viewWithTurns(view, view.turns);
    const left = (view.queued ?? []).filter((q: QueuedPrompt) => q.id !== item);
    next.queued = left.length > 0 ? left : undefined;
    this.host.showDemo(next);
    return prompt;
  }

  // Prompt edits

  /**
   * Takes the sent prompt at `index` (counted from the session's first turn) into the composer; what the composer held
   * waits until the edit ends
   */
  beginEdit(index: number): void {
    const view = this.host.view;
    const ahead = earlierTurns(view);
    const prompt = view?.turns[index - ahead];
    if (view === undefined || prompt === undefined || prompt.role !== 'user' || prompt.auto === true || !canEditPrompts(view)) {
      return;
    }
    const draft = this.draftFor(view.id);
    const keptText = draft.edit?.keptText ?? draft.text;
    const keptStaged = draft.edit?.keptStaged ?? draft.staged;
    const live: SessionControls = view.controls ?? { modes: [], options: [] };
    draft.edit = {
      turnIndex: index, turnCount: ahead + view.turns.length, original: prompt, controls: openTurnControls(live, prompt.settings),
      keptText: keptText, keptStaged: keptStaged
    };
    draft.text = prompt.text ?? '';
    draft.staged = prompt.attachments ?? [];
    draft.focusKey++;
  }

  /** The edit dropped: the composer gets back what it held */
  cancelEdit(): void {
    const view = this.host.view;
    if (view === undefined) {
      return;
    }
    const draft = this.draftFor(view.id);
    const edit = draft.edit;
    if (edit === undefined) {
      return;
    }
    draft.edit = undefined;
    draft.text = edit.keptText;
    draft.staged = edit.keptStaged;
  }

  /** Send from the editing composer: the turn and everything after it give way to the rewrite (`editTurn`) */
  private sendEdit(text: string, staged: Attachment[]): void {
    const view = this.host.view;
    if (view === undefined) {
      return;
    }
    const draft = this.draftFor(view.id);
    const edit = draft.edit;
    if (edit === undefined) {
      return;
    }
    draft.edit = undefined;
    if (this.host.live) {
      const request = util.generateRandomUUID();
      draft.pending = { request: request, edit: edit, text: text, staged: staged };
      this.host.post({ type: 'editTurn', requestId: request, edit: editTurnRequest(view.id, edit, text, staged) });
      return;
    }
    const next = viewWithTurns(view, view.turns.slice(0, Math.max(0, edit.turnIndex - earlierTurns(view))));
    next.controls = edit.controls;
    this.host.showDemo(next);
    this.host.send(text, staged);
    // The composer clears itself after this returns, so the earlier draft comes back on the next pass
    setTimeout(() => this.restoreKept(draft, edit), 0);
  }

  private restoreKept(draft: ComposerDraft, edit: TurnEdit): void {
    if (draft.text.length === 0 && draft.staged.length === 0 && draft.edit === undefined) {
      draft.text = edit.keptText;
      draft.staged = edit.keptStaged;
    }
  }

  // The engine's replies

  /** The `@` search's files, an edit's answer, and what a new session of an agent offers */
  receive(message: ComposerHostMsg): void {
    if (message.type === 'files') {
      this.files.receive(message.seq ?? -1, message.files ?? []);
    } else if (message.type === 'editTurnResult') {
      this.editAnswered(message.requestId ?? '', message.error);
    } else if (message.type === 'controls' && message.agent !== undefined) {
      const key = this.draftKey(message.agent, message.cwd);
      const modes = new Map<string, SessionControls>(this.draftModes);
      if (message.modeState !== undefined) modes.set(key, message.modeState);
      else if ((message.controls?.length ?? 0) > 0) modes.delete(key);
      this.draftModes = modes;
      if (this.controlsAsked.has(key) && (message.controls?.length ?? 0) === 0 && !this.controlsAsked.has(`fresh:${key}`)) {
        this.controlsAsked.add(`fresh:${key}`);
        this.host.post({ type: 'controls', agent: message.agent, fresh: true, cwd: message.cwd });
      }
      const shapes = new Map<string, Record<string, ConfigControl[]>>(this.shapes);
      if (message.shapes !== undefined) shapes.set(key, message.shapes); else shapes.delete(key);
      this.shapes = shapes;
      const nextControls = message.controls ?? [];
      const prevControls = this.agentControls.get(key);
      if (nextControls.length > 0 || prevControls === undefined || prevControls.length === 0) {
        const controls = new Map<string, ConfigControl[]>(this.agentControls);
        controls.set(key, nextControls);
        this.agentControls = controls;
      }
      const nextCommands = message.commands ?? [];
      const prevCommands = this.agentCommands.get(key);
      if (nextCommands.length > 0 || prevCommands === undefined || prevCommands.length === 0) {
        const commands = new Map<string, SlashCommand[]>(this.agentCommands);
        commands.set(key, nextCommands);
        this.agentCommands = commands;
      }
    }
  }

  /** A refusal names why and puts the rewrite back; an accepted edit gives the composer its earlier draft */
  private editAnswered(request: string, error: string | undefined): void {
    this.drafts.forEach((draft: ComposerDraft) => {
      const pending = draft.pending;
      if (pending === undefined || pending.request !== request) {
        return;
      }
      draft.pending = undefined;
      if (error === undefined) {
        this.restoreKept(draft, pending.edit);
        return;
      }
      this.host.toast = error;
      if (draft.text.length === 0 && draft.staged.length === 0 && draft.edit === undefined) {
        draft.edit = pending.edit;
        draft.text = pending.text;
        draft.staged = pending.staged;
      }
    });
  }
}
