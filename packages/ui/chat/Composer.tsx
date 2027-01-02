import { memo, useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, type ClipboardEvent, type ComponentProps, type DragEvent, type KeyboardEvent, type ReactNode, type RefObject } from 'react';
import { Plus, Shrink, SquareDashedMousePointer, TextSelect, X } from 'lucide-react';
import type { ConfigControl, Draft, SessionControls, SessionOption, SlashCommand, Turn, Usage } from '@acpira/shared/transcript';
import type { EditorSelection, FileHit } from '@acpira/shared/protocol';
import type { HiddenMap } from '@acpira/shared/settings';
import { composerControls } from '@acpira/shared/composerControls';
import { visibleOptions } from '@acpira/shared/models';
import { MAX_TEXT_BYTES, lineRangeLabel } from '@acpira/shared/attachments';
import { collectPastedText } from '@acpira/shared/pastedText';
import { sessionLink } from '@acpira/shared/sessionLinks';
import { useAppearance } from '../appearance';
import { getLocale, t, useLocale } from '../i18n';
import { cn } from '../ui/cn';
import { Chip, IconButton } from '../ui/Button';
import { DropdownMenu, optionClass } from '../ui/DropdownMenu';
import { OptionContent } from '../ui/Panel';
import { WorkingBeam } from '../effects/WorkingBeam';
import { SendButton } from '../effects/SendButton';
import type { ModelMemory, ModelShapes } from '@acpira/shared/modelShapes';
import { DraftChips } from './Attachments';
import { CommandButtons } from '../plugins/CommandButtons';
import { collectDrafts, collectImageSources, hasPayload, hiddenText, imageSources, pastedText, pathlessWorkbenchDrag, typeInto, type Collected } from './drafts';
import { droppedPathResolver, hostDragPaths } from '../vscodeApi';
import { carriesDrafts, droppedDrafts, pastedSessions } from './pageDrag';
import { SessionTitleContext } from '../markdown/fileLinks';
import { MentionList, mentionAt, personaOfHit, useMentionHits, type MentionPersona } from './Mention';
import { PROMPT_COMMANDS, SlashList, commandAt, commandHint, completeCommand, isHostAction, promptCommand, promptMarks, removeCommand, useSlashHits, type HostAction, type PromptCommand, type SlashHit } from './Slash';
import { accessIcon, accessLabel, modeHint, modeIcon, modeLabel, modeName, type ModeIcon } from './modeIcons';
import { ModelControl, OptionControl, ReasoningControl } from './ModelPicker';
import { ContextRing } from './ContextUsage';
import { parkDraftText, useComposerDraft } from './useComposerDraft';
import { PromptRecall } from './promptHistory';
import { contextDrafts, copiedSelection, markContextSent, markSelectionSent, sameContext, sameRange, selectionDraft, selectionKey, useEditorSelection, useLiveContexts, type LiveContext } from './editorContext';
import { PromptInput } from './PromptInput';
import type { SqueezeLevel } from './useFitStage';
import { imeKey, useImeEmptyHold } from '../ui/ime';
import { hitShortcut } from '../keybindings';
import { SlotPieces } from '../plugins/Pieces';
import { useVoiceOn, voiceState } from '../voice';
import { useDictation, type Dictation } from './dictation';
import { useVoiceLead, VoiceBar, VoiceButton } from './VoiceBar';
import { autoWords } from './voiceText';

// motion.css acp-rewrite-in, and a frame to spare: the field drops data-rewritten once the wipe is over
const TURN_STARTS_WITHIN_MS = 2500;
const REWRITE_WIPE_MS = 600;

export interface ComposerProps {
  agentId?: string;
  running: boolean;
  // Something the stop reaches is still working, the turn or a summoned round it left running (defaults to `running`)
  stoppable?: boolean;
  // The built-in agent's sidekick is working a round: the model chip lights its half
  sidekickLive?: boolean;
  // Text + send locked for login / error / read-only. Starting still accepts a first prompt into the queue
  disabled?: boolean;
  // Keep the local text editable while send, stop, commands and session controls remain unavailable.
  draftOnly?: { placeholder: string; toolbar: ReactNode };
  // Mode / model chips stay inert until session/new has real controls
  controlsLocked?: boolean;
  theme: 'dark' | 'light';
  controls: SessionControls;
  turns?: Turn[];
  // Typed messages from this session only, oldest first; provided only to the main composer.
  promptHistory?: readonly string[];
  turnCount?: number;
  compacting?: boolean;
  // Option families hidden for the current agent (settings page): configOption id → family names
  hidden?: HiddenMap[string];
  usage?: Usage;
  // Slash commands the agent advertised for this session: the / completion list, and `compact` among them enables the context panel's button
  commands?: SlashCommand[];
  // The session this composer sends into: where a plugin command button runs (plugins/CommandButtons.tsx)
  sessionId?: string;
  // Auto-compact threshold: the ring fills against this budget when it is smaller than the agent's window
  compactAt?: number;
  // Workspace root: dropped and mentioned files are labeled relative to it
  cwd: string;
  onSend: (text: string, attachments: Draft[], invertSteer?: boolean) => void | Promise<void>;
  // A send while running steers into the turn instead of queueing (only the placeholder changes here)
  steer?: boolean;
  // A plan card waits on the user: a send revises that plan (only the placeholder changes here)
  revisePlan?: boolean;
  // Inline history editors keep their draft until the host accepts the resend.
  // Outside-dismiss editors omit the cancel button; `attachments` are bare chip items (with their own removal controls)
  // that open the draft row, `hasAttachments` says whether any are still retained, and `pillLead` marks whether they lead with a pill.
  edit?: { text: string; attachments?: ReactNode; hasAttachments: boolean; pillLead?: boolean; onCancel: () => void; dismissOnOutside?: boolean };
  // Where the unsent draft (text + attachments) is parked while another session is shown; the session id. Absent: nothing is kept across remounts
  draftKey?: string;
  // The session the main composer belongs to: the field (draft, chips, menus) starts over when it changes, while the frame
  // and its beam stay mounted
  resetKey?: string;
  onSearchFiles: (query: string) => Promise<FileHit[]>;
  // Something couldn't be attached; the shell shows it as a toast
  onNotice: (text: string) => void;
  onStop: () => void;
  onSetMode: (id: string) => void;
  // `also`: parameters to set once the pick has landed (a model picked together with its level)
  onSetConfig: (configId: string, value: string, also?: Record<string, string>) => void;
  // What the engine remembers of the agent's models: the model panel's rows carry their own level and Fast
  modelMemory?: ModelMemory;
  modelShapes?: ModelShapes;
  sidekickShapes?: ModelShapes;
  onCompact: () => void;
  onOpenReport?: () => void;
  // Session-level navigation is omitted from history and queued-message editors.
  toolbarStart?: ReactNode;
  // Opens an agent's model settings (defaults to this session's agent; the sidekick CLI rail passes the open CLI)
  onAddModel?: (agentId?: string) => void;
  // Whether the empty-composer "+ Add model" shortcut shows when no model control is present (only the built-in agent
  // takes user-added model sources; external CLIs only use `onAddModel` from the open model picker's header).
  canAddModel?: boolean;
  // The session's own composer (not an inline editor): it takes drafts pushed from outside (editor "Add to chat", transcript quotes)
  // and, with `shareSelection`, offers the editor's live selection as a toolbar chip that goes out with the next prompt
  main?: boolean;
  floating?: boolean;
  shareSelection?: boolean;
  // Cross-harness subagents the user defined: they lead the @ list, the one place a summon starts
  personas?: MentionPersona[];
  // Optional idle placeholder override (used by interactive plugin-hosted views)
  placeholder?: string;
  // Set false to disable file/image paste, drop, and @ file attachments (default: true)
  allowAttachments?: boolean;
}

// Composer has three layers: attachment chips (when any), the input area, and a toolbar row below.
// One layout for all ACP agents: mode on the left; context, model with reasoning, and send on the right.
// Attachments come from pasting / dropping (images, OS files, Explorer items) or from an @ mention that searches the workspace
// Keep the composer frame, beam, and toolbar mounted when the shown session changes so `composer.toolbar` plugin
// iframes survive session switches without reloading or flashing; only session-scoped draft/input state resets (`resetKey`).
export const Composer = memo(function Composer(p: ComposerProps) {
  const { composer } = useAppearance();
  const flush = !p.edit && composer === 'flush';
  const [beamActive, setBeamActive] = useState(false);
  return (
    <div className={cn(p.edit ? 'min-w-0' : flush ? 'pt-0' : 'px-dock pb-dock')}>
      <WorkingBeam active={beamActive} theme={p.theme} field={p.resetKey}>
        <ComposerField {...p} disabled={p.disabled || !!p.draftOnly} onBeam={setBeamActive} />
      </WorkingBeam>
    </div>
  );
});

// Memoized wrapper keeps attachment chips out of keystroke re-renders while still following locale changes.
const MemoDraftChips = memo(function MemoDraftChips(props: ComponentProps<typeof DraftChips>) {
  useLocale();
  return <DraftChips {...props} />;
});

// The agent's last words, where the names of the files and functions at hand are
function lastReplies(turns: Turn[] | undefined): string[] {
  const out: string[] = [];
  for (let i = (turns?.length ?? 0) - 1; i >= 0 && out.length < 6; i--) {
    const turn = turns![i]!;
    if (turn.role === 'agent') for (const b of turn.blocks) if (b.type === 'text') out.push(b.markdown);
  }
  return out;
}

const buildModeLabel = (o: SessionOption) => (o.id === 'default' ? t('composer.modeShort.build') : modeLabel(o));
const plainModeLabel = (o: SessionOption) => o.name;

const ComposerField = memo(function ComposerField({ onBeam, ...p }: ComposerProps & { onBeam: (active: boolean) => void }) {
  const locale = useLocale();
  const { composer } = useAppearance();
  const textarea = useRef<HTMLTextAreaElement>(null);
  const focusInput = useCallback(() => textarea.current?.focus(), []);
  // Text from a plugin: typed into the field, so the field's own undo takes it back; state alone where that fails
  const typedFallback = useRef<(value: string) => void>(() => {});
  const writeInput = useCallback((value: string, replace: boolean) => {
    const el = textarea.current;
    if (!el || (!value && !replace)) return;
    el.focus();
    if (replace) el.select();
    const [start, end] = replace ? [0, el.value.length] : [el.selectionStart, el.selectionEnd];
    const typed = value ? document.execCommand('insertText', false, value) : !el.value || document.execCommand('delete');
    if (!typed) typedFallback.current(el.value.slice(0, start) + value + el.value.slice(end));
  }, []);
  const textNow = useRef('');
  const draftsNow = useRef<Draft[]>([]);
  const commandNow = useRef<PromptCommand>(undefined);
  const emptyInput = useCallback(() => !commandNow.current && textNow.current.length === 0 && draftsNow.current.length === 0, []);
  const { text, setText: updateText, drafts, setDrafts, command: picked, setCommand } = useComposerDraft(
    p.draftKey, p.edit?.text, p.main ? { focus: focusInput, empty: emptyInput, write: writeInput } : undefined, p.floating,
  );
  // A start-page draft can move to a different agent. Never prefix a command the new session doesn't offer.
  const command = useMemo(() => picked && p.commands?.some(c => promptCommand(c) === picked) ? picked : undefined, [picked, p.commands]);
  commandNow.current = command;
  const removeTag = useCallback(() => { setCommand(undefined); focusInput(); }, [setCommand, focusInput]);
  typedFallback.current = updateText;
  textNow.current = text;
  draftsNow.current = drafts;
  const [recall] = useState(() => new PromptRecall());
  const setText = (value: string) => { recall.reset(); updateText(value); };
  const turnsNow = useRef(p.turns);
  turnsNow.current = p.turns;
  const dictationWords = () => {
    const { prefs, agents } = voiceState();
    return prefs.voiceAutoWords ? [...prefs.voiceWords, ...autoWords({ cwd: p.cwd, agents, replies: lastReplies(turnsNow.current) })] : prefs.voiceWords;
  };
  const { spoken, dictation } = useDictation({ field: textarea, resetKey: p.resetKey, words: dictationWords, write: updateText, onNotice: p.onNotice });
  const dictating = dictation.state !== 'idle';
  const voiceOn = useVoiceOn();
  const removeDrafts = useCallback((gone: number[]) => setDrafts(d => d.filter((_, j) => !gone.includes(j))), [setDrafts]);
  const updateDraft = useCallback((i: number, next: Draft) => setDrafts(d => d.map((x, j) => (j === i ? next : x))), [setDrafts]);
  // The editor's live selection: offered as a chip beside the mode, clicked away to leave it out of this prompt
  const live = useEditorSelection();
  const offered = p.main && p.shareSelection && !p.edit ? live : undefined;
  const [excluded, setExcluded] = useState<string>();
  const offeredOn = !!offered && selectionKey(offered) !== excluded;
  const offeredRef = useRef({ offered, offeredOn });
  offeredRef.current = { offered, offeredOn };
  const toggleOffered = useCallback(() => {
    const cur = offeredRef.current;
    if (!cur.offered) return;
    setExcluded(cur.offeredOn ? selectionKey(cur.offered) : undefined);
  }, []);
  // Other tools' live selections, one chip per source beside the editor's; clicking one leaves its current content out
  const liveContexts = useLiveContexts();
  const contexts = p.main && p.shareSelection && !p.edit ? liveContexts : NO_CONTEXTS;
  const [excludedContexts, setExcludedContexts] = useState<ReadonlySet<string>>(NO_EXCLUDED_CONTEXTS);
  // Keyed by source as well: two sources offering the same content are still switched apart
  const excludedKey = (c: LiveContext) => `${c.source.id}\n${c.key}`;
  const contextOn = (c: LiveContext) => !excludedContexts.has(excludedKey(c));
  // Two or more live chips fold to their icons on anything narrower than a wide editor tab, so the model name keeps its room
  const liveNarrow = (offered ? 1 : 0) + Math.min(contexts.length, MAX_CONTEXT_CHIPS + 1) > 1 ? 'icon-xl' : 'icon';
  const toggleContext = useCallback((c: LiveContext) => setExcludedContexts(cur => {
    const next = new Set(cur);
    if (!next.delete(`${c.source.id}\n${c.key}`)) next.add(`${c.source.id}\n${c.key}`);
    return next;
  }), []);
  const flush = !p.edit && composer === 'flush';
  // The beam lights up while the composer is focused (focus-within semantics), not while it's working.
  // Overlays portal to the shell root, so opening a menu blurs the composer; "a menu is open" therefore also counts as focused
  const [focused, setFocused] = useState(false);
  // The model chip cannot keep its name in the room left: the toolbar's icon chips drop their labels first, and below its
  // last form the optional icon chips go too, so the marks never run under the send button (useFitStage squeeze)
  const [squeeze, setSqueeze] = useState<SqueezeLevel>(0);
  const tight = squeeze === 2;
  const [openMenus, setOpenMenus] = useState(0);
  const onOpenChange = useCallback((open: boolean) => setOpenMenus(n => Math.max(0, n + (open ? 1 : -1))), []);
  const beamActive = focused || openMenus > 0;
  useLayoutEffect(() => { onBeam(beamActive); }, [onBeam, beamActive]);
  const dim = p.running || p.disabled;
  const textDisabled = p.disabled && !p.draftOnly;
  const parsedControls = useMemo(() => composerControls(p.controls.options), [p.controls.options]);
  const { models, permission } = parsedControls;
  // Current provider settings supersede learned parameters, including when a model's last level was removed.
  const pickerShapes = useMemo(() => p.controls.modelParams ? { ...p.modelShapes, ...p.controls.modelParams } : p.modelShapes, [p.controls.modelParams, p.modelShapes]);
  const canCompact = useMemo(() => !!p.commands?.some(c => c.name === 'compact'), [p.commands]);
  // Permission as a control of its own beside the modes (the built-in agent's approval): the permission chip is the one
  // solid chip, and a working mode is a pill picked from the / list
  const split = p.controls.modes.length > 0 && permission.length > 0;
  // Files are read asynchronously after a paste / drop; sending is held until every read has landed, so a message never leaves without its attachments
  const [reading, setReading] = useState(0);
  const [sending, setSending] = useState(false);
  // A tag still needs an objective or task. Sending a bare /goal would query the agent instead.
  const hasText = text.trim().length > 0;
  const hasContent = hasText || (!command && (drafts.length > 0 || !!p.edit?.hasAttachments));
  const imeHold = useImeEmptyHold(hasText, p.resetKey);
  const canSend = !p.disabled && !sending && reading === 0 && hasContent;
  // A follow-up uses the same send path as Enter; pending attachment reads / sends keep it from becoming a stop action.
  const showStop = (p.stoppable ?? p.running) && !hasContent && !command && reading === 0 && !sending;
  // Sent, and the turn it starts not reported yet: the field is empty but the row stays as it was, for send turns into stop
  // next. A message that starts no turn gives the microphone its place back after a while
  const [awaiting, setAwaiting] = useState(false);
  if (awaiting && (p.stoppable ?? p.running)) setAwaiting(false);
  useEffect(() => {
    if (!awaiting) return;
    const id = setTimeout(() => setAwaiting(false), TURN_STARTS_WITHIN_MS);
    return () => clearTimeout(id);
  }, [awaiting]);
  const sendingRef = useRef(false);
  const resetGen = useRef(0);
  const [lastReset, setLastReset] = useState(p.resetKey);
  const draftKeyRef = useRef(p.draftKey);
  draftKeyRef.current = p.draftKey;
  const sessionIdRef = useRef(p.sessionId);
  sessionIdRef.current = p.sessionId;
  // A plugin's draft command at work on the draft, then its text wiping in (motion.css composer-field[data-rewriting])
  const [rewrite, setRewrite] = useState<'busy' | 'done'>();
  const rewritten = useRef<ReturnType<typeof setTimeout>>(undefined);
  useEffect(() => () => clearTimeout(rewritten.current), []);
  // `from`: the draft the command was given. A session switched away from gets the text as that session's parked draft;
  // a draft that changed meanwhile is the user's and stays
  const onRewritten = (value: string, from: string, forSession?: string) => {
    const target = forSession ?? draftKeyRef.current;
    if (!textarea.current || (forSession !== undefined && forSession !== draftKeyRef.current)) {
      if (target) parkDraftText(target, value);
      return;
    }
    if (textNow.current.trim() !== from) return;
    writeInput(value, true);
    setRewrite('done');
    clearTimeout(rewritten.current);
    rewritten.current = setTimeout(() => setRewrite(undefined), REWRITE_WIPE_MS);
  };
  // A command button that takes no draft: its command alone, leaving the draft and its attachments where they are
  const sendBare = async (command: string) => {
    if (sendingRef.current || p.disabled || sending) return;
    const gen = resetGen.current;
    sendingRef.current = true;
    setSending(true);
    try {
      await p.onSend(command, []);
    } catch (e) {
      p.onNotice(e instanceof Error ? e.message : String(e));
    } finally {
      if (resetGen.current === gen) {
        sendingRef.current = false;
        setSending(false);
      }
    }
  };
  // `as`: what a command button sends in the draft's place, with the draft's attachments; `invertSteer`: ⌘Enter / Ctrl+Enter flips steer ↔ queue mid-turn
  const send = async (as?: string, invertSteer?: boolean) => {
    if (sendingRef.current || rewrite === 'busy' || (as === undefined ? !canSend : p.disabled || sending || reading > 0)) return;
    const gen = resetGen.current;
    sendingRef.current = true;
    setSending(true);
    try {
      const sel = offeredOn ? selectionDraft(offered, p.cwd) : undefined;
      const included = contexts.filter(contextOn);
      const offeredDrafts = [...(sel ? [sel] : []), ...included.flatMap(c => contextDrafts(c.source, c.items))]
        .filter(l => !drafts.some(d => sameRange(d, l) || sameContext(d, l)));
      await p.onSend(as ?? (command ? `/${command} ${text}` : text), [...drafts, ...offeredDrafts], invertSteer);
      if (offeredOn) markSelectionSent(offered);
      for (const c of included) markContextSent(c);
      if (resetGen.current === gen) {
        setText('');
        setCommand(undefined);
        setDrafts([]);
        setDismissed(undefined);
        setSlashDismissed(undefined);
        setAwaiting(true);
      }
    } catch (e) {
      p.onNotice(e instanceof Error ? e.message : String(e));
    } finally {
      if (resetGen.current === gen) {
        sendingRef.current = false;
        setSending(false);
      }
    }
  };

  // Stable callbacks for the memoized toolbar so typing never re-renders toolbar controls or plugin buttons.
  const sendRef = useRef(send);
  sendRef.current = send;
  const sendBareRef = useRef(sendBare);
  sendBareRef.current = sendBare;
  const onRewrittenRef = useRef(onRewritten);
  onRewrittenRef.current = onRewritten;
  const getDraft = useCallback(() => textNow.current, []);
  const getAttachments = useCallback(() => draftsNow.current, []);
  const onSendCommand = useCallback((as: string) => { void sendRef.current(as); }, []);
  const onSendBareCommand = useCallback((command: string) => { void sendBareRef.current(command); }, []);
  const onDraftRewritten = useCallback((value: string, from: string, forSession?: string) => { onRewrittenRef.current(value, from, forSession); }, []);
  const onRewritingChange = useCallback((busy: boolean, forSession?: string) => {
    if (forSession !== undefined && forSession !== sessionIdRef.current) return;
    setRewrite(busy ? 'busy' : undefined);
  }, []);
  // Sending while a dictation runs hears its last words out first; the text they end in is sent once it is in the draft
  const [sendSpoken, setSendSpoken] = useState(false);
  useEffect(() => {
    if (!sendSpoken) return;
    setSendSpoken(false);
    void sendRef.current();
  }, [sendSpoken]);
  const dictationRef = useRef(dictation);
  dictationRef.current = dictation;
  const onSendButton = useCallback(() => {
    if (dictationRef.current.state === 'idle') void sendRef.current();
    else dictationRef.current.stop(() => setSendSpoken(true));
  }, []);

  // Drop zone: the whole field lights up while something attachable hovers over it. Enter / leave are counted rather than trusting relatedTarget,
  // which is null for drags coming from outside the window
  const dragDepth = useRef(0);
  const [dragging, setDragging] = useState(false);
  const fieldRef = useRef<HTMLDivElement>(null);
  // Takes the read already started: a DataTransfer's files and data are only readable during its event
  const addFrom = async (collecting: Promise<Collected>) => {
    const gen = resetGen.current;
    setReading(n => n + 1);
    try {
      const { drafts: more, refused } = await collecting;
      if (resetGen.current !== gen) return;
      if (more.length) setDrafts(d => [...d, ...more.filter(m => m.kind !== 'file' || !!m.data || !d.some(x => x.kind === 'file' && x.uri === m.uri))]);
      if (refused.length) p.onNotice(refused.join(t('common.listSep')));
    } catch (e) {
      if (resetGen.current === gen) p.onNotice(t('composer.attachFailed', { error: e instanceof Error ? e.message : String(e) }));
    } finally {
      if (resetGen.current === gen) setReading(n => n - 1);
    }
  };
  const attachmentsOn = p.allowAttachments !== false;
  const takes = (dt: DataTransfer | null) => attachmentsOn && !p.disabled && (hasPayload(dt) || carriesDrafts(dt));
  const onDragEnter = (e: DragEvent) => { if (!takes(e.dataTransfer)) return; e.preventDefault(); dragDepth.current++; setDragging(true); };
  // A workbench drag without any readable path is still accepted (no highlight), so its drop can report what arrived instead of vanishing
  const pathless = (dt: DataTransfer | null) => (!attachmentsOn || p.disabled ? undefined : pathlessWorkbenchDrag(dt));
  const onDragOver = (e: DragEvent) => {
    if (!takes(e.dataTransfer) && !pathless(e.dataTransfer)) return;
    e.preventDefault();
    // A session row also moves between projects: over the composer it attaches
    if (carriesDrafts(e.dataTransfer)) e.dataTransfer.dropEffect = 'copy';
  };
  const onDragLeave = (e: DragEvent) => { if (!takes(e.dataTransfer)) return; if (--dragDepth.current <= 0) { dragDepth.current = 0; setDragging(false); } };
  // Plain text drags are left to the textarea's native handling; only attachable payloads are taken over
  const onDrop = (e: DragEvent) => {
    dragDepth.current = 0;
    setDragging(false);
    if (!attachmentsOn) return;
    // A session row or a Files tree entry: its drafts as they are, minus a link to this very session
    const page = p.disabled ? undefined : droppedDrafts(e.dataTransfer);
    if (page) {
      e.preventDefault();
      const own = p.sessionId && sessionLink(p.sessionId);
      void addFrom(Promise.resolve({ drafts: page.filter(d => !(d.kind === 'file' && d.uri === own)), refused: [] }));
      return;
    }
    const types = pathless(e.dataTransfer);
    if (types) {
      e.preventDefault();
      p.onNotice(t('attach.noPaths', { types: types.join(', ') || '—' }));
      return;
    }
    if (!takes(e.dataTransfer)) return;
    e.preventDefault();
    void addFrom(collectDrafts(e.dataTransfer, p.cwd, hostDragPaths()?.(), droppedPathResolver()));
  };
  // A paste can carry attachments and text together (a chat message copied with its screenshot, a web selection with images): both are kept.
  // Real files win over the <img> copies in the HTML flavour. Large text bypasses textarea layout entirely.
  const titleOf = useContext(SessionTitleContext);
  const onPaste = (e: ClipboardEvent) => {
    if (p.disabled) return;
    const dt = e.clipboardData;
    const files = attachmentsOn && hasPayload(dt) && dt.files.length > 0;
    const sources = !attachmentsOn || files ? [] : imageSources(dt);
    if (files) void addFrom(collectDrafts(dt, p.cwd));
    else if (sources.length) void addFrom(collectImageSources(sources));
    const pasted = pastedText(dt);
    // Text that is not the event's text/plain (taken from the HTML flavour) is typed here, the textarea would insert nothing
    const insert = pasted !== dt.getData('text/plain');
    if (!pasted.trim()) {
      // Nothing to type (or only the copied files' names): keep the textarea from inserting anything
      if (files || sources.length || insert) e.preventDefault();
      // Text the event withheld beside the files is read back and typed once it arrives
      void hiddenText(dt)?.then(text => { if (text.trim()) typeText(text, true); });
      return;
    }
    if (insert) e.preventDefault();
    if (typeText(pasted, insert)) e.preventDefault();
  };
  // Pasted text: lines copied from an editor come back as the range they were copied from (like Cursor's code references), large text
  // becomes an attachment, the rest is typed at the caret when `insert` is set or left to the textarea. True when the paste was taken
  const typeText = (pasted: string, insert: boolean): boolean => {
    if (attachmentsOn) {
      // A copied floor in this session is a reference too.
      const sessions = pastedSessions(pasted, titleOf);
      if (sessions) {
        setDrafts(current => [...current, ...sessions.filter(s => !current.some(d => d.kind === 'file' && s.kind === 'file' && d.uri === s.uri))]);
        return true;
      }
      const copied = copiedSelection(pasted);
      if (copied) {
        const sel = selectionDraft(copied, p.cwd);
        setDrafts(current => (current.some(d => sameRange(d, sel)) ? current : [...current, sel]));
        return true;
      }
      const name = t('attach.pastedText');
      const { draft, tooBig } = collectPastedText(pasted, name);
      if (tooBig) p.onNotice(t('attach.tooBigText', { name, kb: MAX_TEXT_BYTES >> 10 }));
      if (draft) setDrafts(current => [...current, draft]);
      if (draft || tooBig) return true;
    }
    if (insert) typeInto(textarea.current, pasted);
    return insert;
  };

  // @ mention: the span under the caret drives the file list (only with a collapsed selection); Esc parks it for that @ until the caret leaves or the message is sent
  const [caret, setCaret] = useState(0);
  const [collapsed, setCollapsed] = useState(true);
  const [dismissed, setDismissed] = useState<number>();
  const span = collapsed ? mentionAt(text, caret) : undefined;
  const mentioning = attachmentsOn && !!span && span.start !== dismissed && !p.disabled;
  const personas = p.personas;
  const { hits, ready, open: hasList, active, setActive, move } = useMentionHits(mentioning ? span.query : undefined, p.onSearchFiles, personas);
  // Arrows, Enter and Esc belong to the list only while it shows
  const mentionOpen = mentioning && hasList;
  // `@name ` at `at` (replacing `cut` characters there): a summon is text the agent reads, not an attachment
  const summon = (name: string, at: number, cut = 0) => {
    const before = text.slice(0, at);
    const lead = before && !/\s$/.test(before) ? ' ' : '';
    const token = `${lead}@${name} `;
    const next = before + token + text.slice(at + cut);
    setText(next);
    const end = at + token.length;
    setCaret(end);
    requestAnimationFrame(() => { textarea.current?.focus(); textarea.current?.setSelectionRange(end, end); });
  };
  const pick = (hit: FileHit) => {
    if (!span || !ready) return;
    const persona = personaOfHit(hit, personas);
    if (persona) { summon(persona.name, span.start, caret - span.start); return; }
    const next = text.slice(0, span.start) + text.slice(caret);
    setText(next);
    setCaret(span.start);
    setDrafts(d => (d.some(x => x.kind === 'file' && x.uri === hit.uri) ? d : [...d, { kind: 'file', uri: hit.uri, name: hit.path }]));
    requestAnimationFrame(() => textarea.current?.setSelectionRange(span.start, span.start));
  };
  // / command: a slash at the start or after whitespace with the caret in its token lists the commands the agent advertised for
  // this session, so a skill can also be called up mid-sentence like an @ mention. Most picks complete the token in place (`/name `)
  // — the command goes out through the ordinary send path and the agent runs it; the list is discovery, never a whitelist, so with
  // no match the slash stays plain text. The two lists stay mutually exclusive: the token under the caret starts with @ or /, never both
  const [slashDismissed, setSlashDismissed] = useState<number>();
  // Reset session-scoped composer state in place instead of remounting ComposerField so `composer.toolbar` plugin frames stay live
  if (p.resetKey !== lastReset) {
    resetGen.current += 1;
    setLastReset(p.resetKey);
    recall.reset();
    setExcluded(undefined);
    setExcludedContexts(NO_EXCLUDED_CONTEXTS);
    setFocused(false);
    setSqueeze(0);
    setOpenMenus(0);
    setReading(0);
    sendingRef.current = false;
    setSending(false);
    setAwaiting(false);
    clearTimeout(rewritten.current);
    setRewrite(undefined);
    dragDepth.current = 0;
    setDragging(false);
    setCaret(0);
    setCollapsed(true);
    setDismissed(undefined);
    setSlashDismissed(undefined);
  }
  const slashSpan = collapsed && !p.disabled ? commandAt(text, caret) : undefined;
  const slashLive = slashSpan && slashSpan.start !== slashDismissed ? slashSpan : undefined;
  // What the shell does itself leads the list by name: the working modes of an agent whose permission is its own control
  // (so no mode chip), and Compact wherever the context ring offers it. The agent's own `/compact` then leaves the list
  const hostActions: HostAction[] = useMemo(() => (p.main && !p.edit ? [
    ...(split && !p.controlsLocked ? p.controls.modes.slice(1).map(m => ({ id: m.id, label: modeName(m), description: modeHint(m), icon: modeIcon(m), run: () => p.onSetMode(m.id) })) : []),
    ...(canCompact && !p.running ? [{ id: 'compact', label: t('composer.action.compact'), description: t('composer.action.compactHint'), icon: Shrink, run: p.onCompact }] : []),
  ] : []), [p.main, p.edit, split, p.controlsLocked, p.controls.modes, p.onSetMode, canCompact, p.running, p.onCompact, locale]);
  const hostCompact = hostActions.some(a => a.id === 'compact');
  const listed = useMemo(() => (hostCompact ? p.commands?.filter(c => c.name !== 'compact') : p.commands), [p.commands, hostCompact]);
  const slash = useSlashHits(listed, slashLive?.query, hostActions);
  const slashOpen = !!slashLive && slash.hits.length > 0;
  const tagOf = (hit: SlashHit) => p.main && !p.edit && !isHostAction(hit) ? promptCommand(hit) : undefined;
  const pickCommand = (c: SlashHit) => {
    if (!slashSpan) return;
    // Host actions run immediately. A goal or swarm instead qualifies just the next send, even when picked
    // in the middle of a draft. Picking another replaces it rather than nesting slash commands.
    const tag = tagOf(c);
    if (tag || isHostAction(c)) {
      setText(removeCommand(text, slashSpan, caret));
      setCaret(slashSpan.start);
      requestAnimationFrame(() => textarea.current?.setSelectionRange(slashSpan.start, slashSpan.start));
      if (isHostAction(c)) c.run();
      else setCommand(tag);
      return;
    }
    const next = completeCommand(text, slashSpan, caret, c.name);
    setText(next.text);
    setCaret(next.caret);
    requestAnimationFrame(() => textarea.current?.setSelectionRange(next.caret, next.caret));
  };
  // The input hint of the command the text names, while its arguments are still empty (the open list already shows it in the row)
  const hint = !slashOpen && p.commands ? commandHint(p.commands, text, getLocale()) : undefined;
  // Every advertised `/name` token paints the command mark — leading or mid-sentence alike (Cursor / Codex do the same) —
  // and every `@name` of an enabled persona the summon mark
  const summons = useMemo(() => personas?.map(x => x.name) ?? [], [personas]);
  const marks = promptMarks(p.commands ?? [], summons, text);
  const modelToggle = useRef<(() => void) | undefined>(undefined);
  if (!models.length) modelToggle.current = undefined;
  const modelKeyState = useRef({ disabled: !!p.disabled, locked: !!p.controlsLocked, sending });
  modelKeyState.current = { disabled: !!p.disabled, locked: !!p.controlsLocked, sending };
  useEffect(() => {
    if (!p.main || p.edit) return;
    const onKey = (e: globalThis.KeyboardEvent) => {
      if (e.isComposing || e.defaultPrevented || !hitShortcut(e, 'openModelPicker')) return;
      if ((document.activeElement?.closest('[data-side-id]')?.getAttribute('data-side-id') ?? undefined) !== (p.floating ? p.sessionId : undefined)) return;
      const { disabled, locked, sending: busy } = modelKeyState.current;
      if (disabled || locked || busy || !modelToggle.current) return;
      if (fieldRef.current?.closest('[inert]') || document.querySelector('[role="dialog"]')) return;
      e.preventDefault();
      modelToggle.current();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [p.main, p.edit, p.floating, p.sessionId]);

  useEffect(() => {
    if (!p.main || p.edit || !voiceOn) return;
    const onKey = (e: globalThis.KeyboardEvent) => {
      if (e.isComposing || e.defaultPrevented || !hitShortcut(e, 'dictate')) return;
      if ((document.activeElement?.closest('[data-side-id]')?.getAttribute('data-side-id') ?? undefined) !== (p.floating ? p.sessionId : undefined)) return;
      if (modelKeyState.current.disabled || modelKeyState.current.sending) return;
      const { state, begin, stop } = dictationRef.current;
      if (fieldRef.current?.closest('[inert]') || document.querySelector('[role="dialog"]')) return;
      e.preventDefault();
      if (state !== 'idle') stop();
      else begin();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [p.main, p.edit, p.floating, p.sessionId, voiceOn]);

  // The recorder's keys, wherever the focus is in the field: Esc takes the words back, Enter in the text sends them
  const onRecorderKey = (e: KeyboardEvent<HTMLDivElement>) => {
    if (!dictating || imeKey(e.nativeEvent)) return;
    const sends = e.target === textarea.current && (hitShortcut(e.nativeEvent, 'sendMessage') || hitShortcut(e.nativeEvent, 'invertSteerSend'));
    if (e.key !== 'Escape' && !sends) return;
    e.preventDefault();
    e.stopPropagation();
    if (sends) onSendButton();
    else dictation.cancel();
  };

  const onKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    if (dictating || imeKey(e.nativeEvent)) return;
    if (slashOpen) {
      if (e.key === 'ArrowDown' || e.key === 'ArrowUp') { e.preventDefault(); slash.move(e.key === 'ArrowDown' ? 1 : -1); return; }
      if (e.key === 'Escape') { e.preventDefault(); setSlashDismissed(slashSpan!.start); return; }
      // Enter picks a tag even on an exact match. Ordinary exact commands still send in one keystroke.
      const hit = slash.hits[slash.active];
      if (e.key === 'Tab' || (e.key === 'Enter' && !e.shiftKey && hit && (isHostAction(hit) || tagOf(hit) || hit.name !== slashSpan!.query))) {
        e.preventDefault();
        if (hit) pickCommand(hit);
        return;
      }
    }
    if (mentionOpen) {
      if (e.key === 'ArrowDown' || e.key === 'ArrowUp') { e.preventDefault(); move(e.key === 'ArrowDown' ? 1 : -1); return; }
      if (e.key === 'Escape') { e.preventDefault(); setDismissed(span!.start); return; }
      // Local hits are pickable immediately. With only a pending file lookup, don't send a half-typed @.
      if ((e.key === 'Enter' && !e.shiftKey) || e.key === 'Tab') {
        if (!ready) { e.preventDefault(); return; }
        if (hits[active]) { e.preventDefault(); pick(hits[active]!); return; }
      }
    }
    // Shift+Tab (or user-customized cycleMode) cycles the session's working / permission mode
    if (p.main && !p.edit && !p.disabled && !p.controlsLocked && !sending && hitShortcut(e.nativeEvent, 'cycleMode')) {
      if (cycleComposerMode(p.controls, p.onSetMode, p.onSetConfig)) { e.preventDefault(); return; }
    }
    // Recall never steals selection / modified arrows, completion navigation, or cursor movement inside a message.
    const el = e.currentTarget;
    if (p.main && !p.edit && !command && !p.disabled && !sending && p.promptHistory &&
      (e.key === 'ArrowUp' || e.key === 'ArrowDown') && !e.shiftKey && !e.altKey && !e.ctrlKey && !e.metaKey &&
      el.selectionStart === el.selectionEnd && (el.selectionStart === 0 || el.selectionStart === text.length)) {
      const next = recall.move(p.promptHistory, text, e.key === 'ArrowUp' ? -1 : 1);
      if (next !== undefined) {
        e.preventDefault();
        updateText(next);
        setCaret(next.length);
        setCollapsed(true);
        // A recalled /command or @name is already complete; keep its list closed so arrows keep browsing history.
        setDismissed(mentionAt(next, next.length)?.start);
        setSlashDismissed(commandAt(next, next.length)?.start);
        requestAnimationFrame(() => textarea.current?.setSelectionRange(next.length, next.length));
        return;
      }
    }
    if (e.key === 'Escape' && p.edit && !sending) { e.preventDefault(); p.edit.onCancel(); return; }
    const modSend = hitShortcut(e.nativeEvent, 'invertSteerSend');
    const primarySend = hitShortcut(e.nativeEvent, 'sendMessage');
    if (modSend || primarySend) {
      e.preventDefault();
      if (canSend) void send(undefined, (modSend && !primarySend) || undefined);
    }
  };
  const syncCaret = (el: HTMLTextAreaElement) => {
    setCaret(el.selectionStart);
    setCollapsed(el.selectionStart === el.selectionEnd);
    if (dismissed !== undefined && !mentionAt(el.value, el.selectionStart)) setDismissed(undefined);
    if (slashDismissed !== undefined && !commandAt(el.value, el.selectionStart)) setSlashDismissed(undefined);
  };

  const imeHeld = imeHold.holding && !p.disabled && rewrite !== 'busy' && reading === 0;

  const field = (
    <div
      ref={fieldRef}
      data-busy={dim || undefined}
      data-rewriting={rewrite === 'busy' || undefined}
      data-rewritten={rewrite === 'done' || undefined}
      data-drag={dragging || undefined}
      data-focused={beamActive || undefined}
      data-land={p.main && !p.edit ? 'composer' : undefined}
      // The skins' `composer` hook (STYLE_HOOKS) is the field a person sees, not the dock's padding around it
      data-part={p.edit ? undefined : 'composer'}
      className={cn('composer-field flex flex-col', flush ? 'rounded-none' : 'rounded-lg')}
      onFocus={() => setFocused(true)}
      onBlur={e => { if (!e.currentTarget.contains(e.relatedTarget)) setFocused(false); }}
      onKeyDownCapture={onRecorderKey}
      onDragEnter={onDragEnter}
      onDragOver={onDragOver}
      onDragLeave={onDragLeave}
      onDrop={onDrop}
    >
      {/* Kept attachments of an edited prompt lead the same wrapping row as freshly pasted ones; inline editors match
          UserMessage's py-gap top inset while keeping px-draft-chip / px-pad so opening or closing an edit never shifts pills or thumbnails */}
      <MemoDraftChips drafts={drafts} before={p.edit?.hasAttachments ? p.edit.attachments : undefined}
        beforePill={p.edit?.hasAttachments ? p.edit.pillLead : undefined}
        className={p.edit ? 'pt-gap' : undefined}
        onRemove={removeDrafts}
        onUpdate={updateDraft} />
      <PromptInput
        key={p.resetKey}
        marks={marks}
        spoken={spoken}
        ref={textarea}
        data-main-composer={p.main && !p.floating && !p.edit ? '' : undefined}
        rows={1}
        value={text}
        disabled={textDisabled || sending}
        readOnly={rewrite === 'busy' || dictating}
        autoFocus={!!p.edit}
        aria-label={p.draftOnly?.placeholder ?? (p.edit ? t('history.edit') : t('composer.placeholder'))}
        onCompositionStart={imeHold.onCompositionStart}
        onCompositionEnd={imeHold.onCompositionEnd}
        onBlur={imeHold.onBlur}
        onChange={e => { imeHold.onTextChange(e.target.value, e.nativeEvent); setText(e.target.value); syncCaret(e.target); }}
        onKeyUp={e => syncCaret(e.currentTarget)}
        onClick={e => syncCaret(e.currentTarget)}
        onSelect={e => syncCaret(e.currentTarget)}
        onKeyDown={onKeyDown}
        onPaste={onPaste}
        placeholder={imeHeld ? '' : dictating ? t(dictation.state === 'starting' ? 'voice.starting' : 'voice.listening') : p.draftOnly ? p.draftOnly.placeholder : p.disabled ? t('composer.notReady') : command ? t(PROMPT_COMMANDS[command].placeholder)
          : p.placeholder ?? (p.revisePlan ? t('composer.placeholder.revisePlan') : p.running ? t(p.steer ? 'composer.placeholder.steer' : 'composer.placeholder.queue') : t('composer.placeholder'))}
        className={cn(
          // The text starts on the --pad line in every composer; inline editors also match UserMessage's py-gap / gap-gap
          // vertical rhythm so clicking to edit never nudges the text up or down. Do not transition color: toggling
          // textarea text-transparent when command/summon marks appear would ghost over the mirror layer for 150ms
          'min-w-0 resize-none bg-transparent px-composer-text pb-1 text-1 outline-none transition-[min-height]',
          p.edit ? 'pt-gap' : 'pt-2.5',
          'max-h-[calc(8*var(--text-1-lh))] placeholder:text-fg-3',
          // Queued / follow-up text while a turn runs stays at full strength; only an unready session dims the field
          textDisabled ? 'text-fg-3/60 placeholder:text-fg-3/60' : 'text-fg-strong',
        )}
      />
      {/* The hint sits under the text like a second, faint line: the agent's own wording for what to type after the command */}
      {hint && <div className="truncate px-composer-text pb-1 font-mono text-mono text-fg-3">{hint}</div>}
      {slashOpen && <SlashList anchor={fieldRef} hits={slash.hits} active={slash.active} onHover={slash.setActive} onPick={pickCommand} />}
      {mentionOpen && <MentionList anchor={fieldRef} hits={hits} personas={personas} active={active} ready={ready} onHover={setActive} onPick={pick} />}
      {/* The row is a container: below the sm tier (a 380 sidebar leaves ~324 here) the mode chip collapses to icon + caret so the option chips keep their room —
          the same move Cursor makes in a narrow sidebar; the editor panel is wide enough for the names */}
      {/* The row keeps a --ctl vertical floor so toolbar height stays consistent across densities and custom plugin slot
          controls; box-content keeps the floor off the padding (under border-box, min-h-ctl minus vertical padding left less than a chip) */}
      <ComposerToolbar
        draftToolbar={p.draftOnly?.toolbar}
        agentId={p.agentId}
        resetKey={p.resetKey}
        squeeze={squeeze}
        tight={tight}
        controlsDisabled={!!(p.disabled || p.controlsLocked || sending)}
        controlsLocked={!!p.controlsLocked}
        disabled={!!p.disabled}
        running={p.running}
        showStop={showStop && !imeHeld}
        sendFilled={(canSend && rewrite !== 'busy') || sending || ((awaiting || imeHeld) && !hasContent)}
        empty={!hasContent && !command && reading === 0 && !sendSpoken && !sending && !awaiting && !imeHeld}
        theme={p.theme}
        main={!!p.main}
        edit={!!p.edit}
        editCancel={p.edit && !p.edit.dismissOnOutside ? p.edit.onCancel : undefined}
        controls={p.controls}
        parsedControls={parsedControls}
        split={split}
        hidden={p.hidden}
        pickerShapes={pickerShapes}
        sidekickShapes={p.sidekickShapes}
        modelMemory={p.modelMemory}
        sidekickLive={!!p.sidekickLive}
        canCompact={canCompact}
        compacting={p.compacting}
        usage={p.usage}
        turns={p.turns}
        compactAt={p.compactAt}
        commands={p.commands}
        command={command}
        onRemoveCommand={removeTag}
        sessionId={p.sessionId}
        cwd={p.cwd}
        toolbarStart={p.toolbarStart}
        offered={offered}
        offeredOn={offeredOn}
        contexts={contexts}
        excludedContexts={excludedContexts}
        liveNarrow={liveNarrow}
        modelToggle={modelToggle}
        onSqueeze={setSqueeze}
        onOpenChange={onOpenChange}
        onSetMode={p.onSetMode}
        onSetConfig={p.onSetConfig}
        onCompact={p.onCompact}
        onOpenReport={p.onOpenReport}
        onAddModel={p.onAddModel}
        canAddModel={p.canAddModel}
        onNotice={p.onNotice}
        onStop={p.onStop}
        onSendClick={onSendButton}
        dictation={dictation}
        getDraft={getDraft}
        getAttachments={getAttachments}
        onSendCommand={onSendCommand}
        onSendBareCommand={onSendBareCommand}
        onDraftRewritten={onDraftRewritten}
        onRewritingChange={onRewritingChange}
        onToggleOffered={toggleOffered}
        onToggleContext={toggleContext}
      />
    </div>
  );

  return field;
});

type ParsedControls = ReturnType<typeof composerControls>;

interface ComposerToolbarProps {
  draftToolbar?: ReactNode;
  resetKey?: string;
  squeeze: SqueezeLevel;
  tight: boolean;
  controlsDisabled: boolean;
  controlsLocked: boolean;
  disabled: boolean;
  running: boolean;
  showStop: boolean;
  sendFilled: boolean;
  // Nothing to send and nothing on its way out: the microphone is the row's main button
  empty: boolean;
  theme: 'dark' | 'light';
  main: boolean;
  edit: boolean;
  editCancel?: () => void;
  agentId?: string;
  controls: SessionControls;
  parsedControls: ParsedControls;
  split: boolean;
  hidden?: HiddenMap[string];
  pickerShapes?: ModelShapes;
  sidekickShapes?: ModelShapes;
  modelMemory?: ModelMemory;
  sidekickLive: boolean;
  canCompact: boolean;
  compacting?: boolean;
  usage?: Usage;
  turns?: Turn[];
  compactAt?: number;
  commands?: SlashCommand[];
  command?: PromptCommand;
  onRemoveCommand: () => void;
  sessionId?: string;
  cwd: string;
  toolbarStart?: ReactNode;
  offered?: EditorSelection;
  offeredOn: boolean;
  contexts: LiveContext[];
  excludedContexts: ReadonlySet<string>;
  liveNarrow: LiveNarrow;
  modelToggle: RefObject<(() => void) | undefined>;
  onSqueeze: (level: SqueezeLevel) => void;
  onOpenChange: (open: boolean) => void;
  onSetMode: (id: string) => void;
  onSetConfig: (configId: string, value: string, also?: Record<string, string>) => void;
  onCompact: () => void;
  onOpenReport?: () => void;
  onAddModel?: (agentId?: string) => void;
  canAddModel?: boolean;
  onNotice: (text: string) => void;
  onStop: () => void;
  onSendClick: () => void;
  dictation: Dictation;
  getDraft: () => string;
  getAttachments: () => readonly Draft[];
  onSendCommand: (as: string) => void;
  onSendBareCommand: (command: string) => void;
  onDraftRewritten: (value: string, from: string, forSession?: string) => void;
  onRewritingChange: (busy: boolean, forSession?: string) => void;
  onToggleOffered: () => void;
  onToggleContext: (c: LiveContext) => void;
}

// Isolated from draft text / caret state so typing never re-renders the toolbar controls or model measurement chips.
const ComposerToolbar = memo(function ComposerToolbar(p: ComposerToolbarProps) {
  useLocale();
  const { tight } = p;
  const { models, reasoning, modelConfig, collaboration, permission, agent, sidekick, sidekickEffort, sidekickFast, other } = p.parsedControls;
  const pill = p.split ? p.controls.modes.find((m, i) => i > 0 && m.id === p.controls.modeId) : undefined;
  const tag = p.command && PROMPT_COMMANDS[p.command];
  const contextOn = (c: LiveContext) => !p.excludedContexts.has(`${c.source.id}\n${c.key}`);
  const flatOptions = useMemo(
    () => (models.length ? other : [...other, ...modelConfig, ...sidekick, ...sidekickEffort, ...sidekickFast]),
    [models.length, other, modelConfig, sidekick, sidekickEffort, sidekickFast],
  );
  const slotKey = p.resetKey ?? '';
  // The small takeover button sits on the card's 8px corner line even when the send glyph has a wider inset.
  const recording = p.dictation.state !== 'idle';
  const voiceOn = useVoiceOn();
  const row = useRef<HTMLDivElement>(null);
  const lead = useVoiceLead({ row, session: slotKey, empty: voiceOn && p.empty && !p.showStop, recording });
  const bar = cn('group/bar @container box-content flex min-h-ctl min-w-0 items-center gap-1 pl-pad pt-1 pb-corner-b',
    p.draftToolbar ? 'pr-2' : 'pr-composer-end');
  // Keep plugin frames mounted across session switches, including while the draft toolbar replaces the controls.
  const hidden = tight || !!p.draftToolbar;
  const pieces = !p.edit && p.main && (
    <SlotPieces key="pieces" slot="composer.toolbar" className={cn('flex shrink-0 items-center gap-1', hidden && 'hidden')} offscreen={hidden} />
  );
  if (p.draftToolbar) return <div className={bar}>{p.draftToolbar}{pieces}</div>;
  return (
    <div ref={row} className={cn(bar, 'voice-row')} data-squeezed={p.squeeze > 0 || undefined} data-recording={recording || undefined} data-voice-lead={lead || undefined}>
      <fieldset key={`left:${slotKey}`} disabled={p.controlsDisabled} className="m-0 flex min-w-0 shrink-0 items-center gap-1 border-0 p-0">
        {/* -ml-2 cancels the leading quiet chip's px-1.5 plus the ~2px optical margin inside 24x24 icon viewBoxes so
            the visible glyph aligns flush under the --pad text / caret line while its hover box sits in an 8px corner */}
        <div className="-ml-2 flex shrink-0 items-center gap-1">
          {/* Working mode first (Codex collaboration_mode: Build / Plan), then the permission modes; both are solid chips that never truncate */}
          {collaboration.map(c => (
            <ModeMenu key={c.id} controlId={c.id} title={c.name} value={c.value} onOpenChange={p.onOpenChange} onSetConfig={p.onSetConfig}
              modes={c.options} labelOf={buildModeLabel} />
          ))}
          {p.controls.modes.length > 0 && !p.split && (
            <ModeMenu title={t('composer.mode')} modes={p.controls.modes} value={p.controls.modeId} onOpenChange={p.onOpenChange} onSelect={p.onSetMode} />
          )}
          {/* A permission level offered as a config option (custom category `_permission_mode`) is a chip of its own.
              Beside it the modes have no chip: the first is the resting state, any other shows as a pill after the
              chip, where its coming and going moves nothing */}
          {permission.map(c => (
            <ModeMenu key={c.id} controlId={c.id} title={c.name} value={c.value} onOpenChange={p.onOpenChange} onSetConfig={p.onSetConfig} modes={c.options}
              labelOf={accessLabel} iconOf={accessIcon} />
          ))}
          {/* Main-thread agent persona (e.g. Claude `.claude/agents`): same single-line ModeMenu as Codex's working mode beside permissions */}
          {agent.map(c => (
            <ModeMenu key={c.id} controlId={c.id} title={c.name} value={c.value} onOpenChange={p.onOpenChange} onSetConfig={p.onSetConfig}
              modes={c.options} hidden={p.hidden?.[c.id]} labelOf={plainModeLabel} />
          ))}
          {pill && <ModePill icon={modeIcon(pill)} name={modeName(pill)} title={[pill.name, pill.description].filter(Boolean).join(t('common.metaSep'))}
            onExit={() => p.onSetMode(p.controls.modes[0]!.id)} />}
        </div>
      </fieldset>
      {tag && <ModePill icon={tag.icon} name={t(tag.label)} title={`/${p.command}`} exit={t('common.removeNamed', { name: t(tag.label) })} onExit={p.onRemoveCommand} />}
      {/* The live chips share one slot, however many sources there are, and give way first: the slot starts at its content
          width and its huge shrink factor takes the whole shortfall before the model side loses a pixel. Splitting the free
          width evenly instead let a long label push the model chip over the send button */}
      {(p.offered || p.contexts.length > 0) && !p.tight && <div className="flex min-w-0 max-w-fit flex-[0_1000_auto] items-center gap-1">
        {p.offered && <SelectionChip selection={p.offered} cwd={p.cwd} on={p.offeredOn} narrow={p.liveNarrow} onToggle={p.onToggleOffered} />}
        {p.contexts.length > MAX_CONTEXT_CHIPS
          ? <ContextsMenu contexts={p.contexts} on={contextOn} narrow={p.liveNarrow} onToggle={p.onToggleContext} onOpenChange={p.onOpenChange} />
          : p.contexts.map(c => <ContextChip key={c.source.id} context={c} on={contextOn(c)} narrow={p.liveNarrow} onToggle={() => p.onToggleContext(c)} />)}
      </div>}
      {!p.edit && !tight && p.toolbarStart}
      {!p.edit && p.main && !p.tight && (
        <CommandButtons key={slotKey} commands={p.commands} sessionId={p.sessionId} getDraft={p.getDraft} getAttachments={p.getAttachments} disabled={p.controlsDisabled}
          onSend={p.onSendCommand} onSendBare={p.onSendBareCommand} onDraft={p.onDraftRewritten} onRewriting={p.onRewritingChange} onNotice={p.onNotice} onOpenChange={p.onOpenChange} />
      )}
      {pieces}
      {/* flex-auto: the model side's base size is its content, so the live chips above shrink before it does */}
      <fieldset key={`right:${slotKey}`} disabled={p.controlsDisabled} className="m-0 flex min-w-0 flex-auto items-center gap-1 border-0 p-0">
        <div className="min-w-0 flex-1" />
        {flatOptions.map(c => (
          <OptionControl key={c.id} end control={c} hidden={p.hidden?.[c.id]} onSetConfig={p.onSetConfig} onOpenChange={p.onOpenChange} />
        ))}
        {p.usage && !p.tight && <ContextRing sessionId={p.sessionId} usage={p.usage} turns={p.turns} compacting={p.compacting} canCompact={p.canCompact} disabled={p.disabled} compactAt={p.compactAt} running={p.running} onCompact={p.onCompact} onOpenReport={p.onOpenReport} onOpenChange={p.onOpenChange} />}
        {models.map((c, i) => (
          <ModelControl key={c.id} control={c} agent={p.agentId} hidden={p.hidden?.[c.id]} reasoning={i === 0 ? reasoning : undefined}
            modelConfig={i === 0 ? modelConfig : undefined} sidekick={i === 0 ? sidekick[0] : undefined} sidekickEffort={i === 0 ? sidekickEffort[0] : undefined} sidekickFast={i === 0 ? sidekickFast[0] : undefined}
            sidekickLive={i === 0 && p.sidekickLive}
            onConfigure={i === 0 && p.main && !p.edit ? p.onAddModel : undefined}
            toggleRef={i === 0 && p.main && !p.edit ? p.modelToggle : undefined}
            hiddenConfig={p.hidden} onSqueeze={i === 0 ? p.onSqueeze : undefined}
            memory={i === 0 ? p.modelMemory : undefined} shapes={i === 0 ? p.pickerShapes : undefined} sidekickShapes={i === 0 ? p.sidekickShapes : undefined}
            onSetConfig={p.onSetConfig} onOpenChange={p.onOpenChange} />
        ))}
        {p.onAddModel && p.canAddModel !== false && p.main && !p.edit && !p.controlsLocked && !models.length && (
          <Chip caret={false} className="shrink-0" icon={<Plus strokeWidth={1.75} />} onClick={() => p.onAddModel!()}>{t('settings.providers.addModel')}</Chip>
        )}
        {!models.length && reasoning.map(c => (
          <ReasoningControl key={c.id} control={c} onSetConfig={p.onSetConfig} onOpenChange={p.onOpenChange} />
        ))}
      </fieldset>
      {p.editCancel && <IconButton size="sm" className="rounded-sm" title={t('history.cancel')} aria-label={t('history.cancel')} onClick={p.editCancel}><X /></IconButton>}
      {voiceOn && <>
        <VoiceButton dictation={p.dictation} disabled={p.disabled} lead={lead} />
        <VoiceBar dictation={p.dictation} />
      </>}
      {/* Last in the row: voice.css keeps it in place under the recorder. A take that began on the microphone in its place
          finds it lit from the start */}
      <SendButton running={p.showStop && !recording} filled={p.sendFilled || (lead && recording)} theme={p.theme} onClick={p.showStop && !recording ? p.onStop : p.onSendClick} />
    </div>
  );
});

// Cycles the composer's primary working / permission mode forward by one step (Shift+Tab). Working mode (Codex Build / Plan)
// wins when offered, else ACP modes, else a config-backed permission mode
export function cycleComposerMode(
  controls: SessionControls,
  onSetMode: (id: string) => void,
  onSetConfig: (configId: string, value: string) => void,
): boolean {
  const { collaboration, permission } = composerControls(controls.options);
  const step = (options: readonly SessionOption[], current?: string) => {
    if (options.length < 2) return undefined;
    const at = options.findIndex(o => o.id === current);
    return options[(at + 1) % options.length]!.id;
  };
  if (collaboration[0]) {
    const next = step(collaboration[0].options, collaboration[0].value);
    if (next !== undefined) { onSetConfig(collaboration[0].id, next); return true; }
  }
  const nextMode = step(controls.modes, controls.modeId);
  if (nextMode !== undefined) { onSetMode(nextMode); return true; }
  if (permission[0]) {
    const next = step(permission[0].options, permission[0].value);
    if (next !== undefined) { onSetConfig(permission[0].id, next); return true; }
  }
  return false;
}

// One mode chip and its menu: single-line rows with a glyph each, the agent's own name and description ride along as a tooltip.
// Chip and rows use the same short label (`modeLabel`); a permission control passes its own label and glyph
const ModeMenu = memo(function ModeMenu({ modes, hidden, value, title, controlId, onSelect, onSetConfig, onOpenChange, labelOf = modeLabel, iconOf = modeIcon }: {
  modes: SessionOption[];
  hidden?: string[];
  value?: string;
  title: string;
  controlId?: string;
  onSelect?: (id: string) => void;
  onSetConfig?: (id: string, value: string) => void;
  onOpenChange: (open: boolean) => void;
  // Codex's collaboration `default` is its Build mode, not the permission default beside it
  labelOf?: (mode: SessionOption) => string;
  iconOf?: (mode: SessionOption) => ModeIcon;
}) {
  useLocale();
  const shownModes = useMemo(() => (hidden ? visibleOptions(modes, hidden, value) : modes), [modes, hidden, value]);
  const pick = (id: string) => (onSelect ? onSelect(id) : controlId !== undefined ? onSetConfig?.(controlId, id) : undefined);
  const mode = shownModes.find(m => m.id === value);
  const ModeIcon = mode ? iconOf(mode) : undefined;
  return (
    <DropdownMenu.Root onOpenLifecycle={onOpenChange}>
      <DropdownMenu.Trigger render={<Chip data-part="composer-mode" className="shrink-0" narrow="icon"
        title={mode ? [mode.name, mode.description].filter(Boolean).join(t('common.metaSep')) : title}
        icon={ModeIcon && <ModeIcon strokeWidth={1.75} />}>
        {mode ? labelOf(mode) : title}
      </Chip>} />
      <DropdownMenu.Portal><DropdownMenu.Positioner side="top" width="sm"><DropdownMenu.Popup>
        <DropdownMenu.RadioGroup value={value} className="scroll-none flex max-h-pop flex-col overflow-y-auto">
          {shownModes.map(m => {
            const Icon = iconOf(m);
            const label = labelOf(m);
            return <DropdownMenu.RadioItem key={m.id} value={m.id} title={[label === m.name ? undefined : m.name, m.description].filter(Boolean).join(t('common.metaSep')) || undefined} onClick={() => pick(m.id)}>
              <OptionContent icon={<Icon strokeWidth={1.75} />} checked={m.id === value} checkSlot={!!mode}>{label}</OptionContent>
            </DropdownMenu.RadioItem>;
          })}
        </DropdownMenu.RadioGroup>
      </DropdownMenu.Popup></DropdownMenu.Positioner></DropdownMenu.Portal>
    </DropdownMenu.Root>
  );
});

// Working modes and one-send commands share a single hover fill. Only the glyph and × stay below the sm tier.
function ModePill({ icon: Icon, name, title, exit = t('composer.modeExit', { mode: name }), onExit }: {
  icon: ModeIcon; name: string; title: string; exit?: string; onExit: () => void;
}) {
  return (
    <span title={title}
      className="inline-flex h-ctl-sm shrink-0 animate-[acp-fade-in_var(--dur-open)_ease-out] items-center gap-1 rounded-sm px-1.5 text-3 text-fg-2 transition-colors hover:bg-active hover:text-fg-1">
      <Icon className="size-icon shrink-0" strokeWidth={1.75} />
      <span className="@max-sm:hidden group-data-[squeezed]/bar:hidden">{name}</span>
      <button type="button" title={exit} aria-label={exit} onClick={onExit}
        className="flex size-4 shrink-0 items-center justify-center rounded-xs text-fg-3 outline-none transition-colors hover:text-fg-strong focus-visible:text-fg-strong">
        <X className="size-3" strokeWidth={1.75} />
      </button>
    </span>
  );
}

const NO_CONTEXTS: LiveContext[] = [];
const NO_EXCLUDED_CONTEXTS: ReadonlySet<string> = new Set();
type LiveNarrow = 'icon' | 'icon-xl';
// Beyond this many sources the toolbar shows one count chip whose menu toggles each
const MAX_CONTEXT_CHIPS = 2;

// A source's chip label: its one item's label, or the source name with the item count
function contextLabel(c: LiveContext): string {
  return c.items.length === 1 ? c.items[0]!.label : t('composer.context.items', { source: c.source.name, n: c.items.length });
}

// Another tool's live selection in the toolbar, styled and folded like the editor's
function ContextChip({ context, on, narrow, onToggle }: { context: LiveContext; on: boolean; narrow: LiveNarrow; onToggle: () => void }) {
  const label = contextLabel(context);
  const hint = on ? t('composer.context.include') : t('composer.selection.excluded');
  return (
    <Chip caret={false} narrow={narrow} aria-pressed={on} onClick={onToggle}
      className={cn('min-w-0 max-w-fit flex-1', !on && 'opacity-50 hover:opacity-80')}
      title={`${context.source.name}: ${label}\n${hint}`} aria-label={`${context.source.name}: ${label}. ${hint}`}
      icon={<SquareDashedMousePointer strokeWidth={1.5} />}>
      <span className="min-w-0 truncate">{label}</span>
    </Chip>
  );
}

// More live sources than the toolbar holds: one chip with the count, its menu switching each source in or out
function ContextsMenu({ contexts, on, narrow, onToggle, onOpenChange }: {
  contexts: LiveContext[];
  narrow: LiveNarrow;
  on: (c: LiveContext) => boolean;
  onToggle: (c: LiveContext) => void;
  onOpenChange: (open: boolean) => void;
}) {
  const included = contexts.filter(on).length;
  return (
    <DropdownMenu.Root onOpenLifecycle={onOpenChange}>
      <DropdownMenu.Trigger render={<Chip caret={false} narrow={narrow} className={cn('min-w-0 max-w-fit flex-1', !included && 'opacity-50 hover:opacity-80')}
        title={t('composer.context.sources', { n: contexts.length })} icon={<SquareDashedMousePointer strokeWidth={1.5} />}>
        <span className="min-w-0 truncate">{t('composer.context.sources', { n: contexts.length })}</span>
      </Chip>} />
      <DropdownMenu.Portal><DropdownMenu.Positioner side="top" width="sm"><DropdownMenu.Popup>
        {contexts.map(c => (
          <DropdownMenu.CheckboxItem key={c.source.id} checked={on(c)} closeOnClick={false} onCheckedChange={() => onToggle(c)}
            render={<button type="button" />} nativeButton className={cn(optionClass)} title={`${c.source.name}: ${contextLabel(c)}`}>
            <OptionContent checked={on(c)} checkSlot
              description={c.items.length === 1 ? c.items[0]!.label : t('composer.context.count', { n: c.items.length })}>{c.source.name}</OptionContent>
          </DropdownMenu.CheckboxItem>
        ))}
      </DropdownMenu.Popup></DropdownMenu.Positioner></DropdownMenu.Portal>
    </DropdownMenu.Root>
  );
}

// The editor's live selection in the toolbar: `name (12-19)`, dimmed while left out. The name truncates first so the range stays readable
function SelectionChip({ selection, cwd, on, narrow, onToggle }: { selection: EditorSelection; cwd: string; on: boolean; narrow: LiveNarrow; onToggle: () => void }) {
  const draft = selectionDraft(selection, cwd);
  const range = lineRangeLabel(draft.startLine, draft.endLine);
  const hint = on ? t('composer.selection.include') : t('composer.selection.excluded');
  return (
    // Splits the free width with the right-hand controls (both basis 0, this one capped at its content) and folds to its icon
    // on a narrow toolbar, so a long file name never squeezes the model name
    <Chip caret={false} narrow={narrow} aria-pressed={on} onClick={onToggle}
      className={cn('min-w-0 max-w-fit flex-1', !on && 'opacity-50 hover:opacity-80')}
      title={`${draft.name} ${range}\n${hint}`} aria-label={`${draft.name} ${range}. ${hint}`}
      icon={<TextSelect strokeWidth={1.5} />}>
      <span className="flex min-w-0 gap-1">
        <span className="min-w-0 truncate">{draft.name.split('/').pop()}</span>
        <span className="shrink-0 text-fg-3">{range}</span>
      </span>
    </Chip>
  );
}
