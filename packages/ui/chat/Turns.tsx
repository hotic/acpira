import { SideReceipt } from './side/Receipt';
import { Fragment, createContext, memo, useCallback, useContext, useEffect, useId, useLayoutEffect, useMemo, useRef, useState, type ClipboardEvent, type ReactNode, type RefObject } from 'react';
import { Check, ChevronRight, Compass, FileText, Hand, Info, ListTodo, MessageCircleQuestion, ShieldAlert, ShieldX, Shrink, TriangleAlert, X } from 'lucide-react';
import type { AgentBlock, AgentTurn, CompactionBlock, FailureAction, NoticeBlock, PermissionBlock, SlashCommand, SteerBlock, ToolCallBlock, ToolKind, TurnSettings, UserTurn } from '@acpira/shared/transcript';
import type { SubagentSummary } from '@acpira/shared/subagents';
import { isSessionTool } from '@acpira/shared/sessionLinks';
import { useAppearance, type Appearance } from '../appearance';
import { getLocale, t, useLocale } from '../i18n';
import { commandSegments } from './PromptInput';
import { attachmentToClipboardEntry, writeInlineClipboard, type InlineClipboardEntry } from './inlineClipboard';
import { allPromptMarks, draftIdentity, findInlineRefs, referencedIndices, type UnifiedMark } from './inlineRefs';
import { absorbedNotices, hasTurnStats, revisedPlanEnd, turnOutcome } from './turnOutcome';
import { EntranceOnce, Row, RowLabel, RowTarget, RowEntranceContext, RowLeadsContext, EntranceScopeContext, QuietEntranceContext } from '../ui/Row';
import { Button } from '../ui/Button';
import { SectionBoundary } from '../ui/SectionBoundary';
import { Disclosure } from '../ui/Disclosure';
import { Collapsible, LazyPanelContext } from '../ui/Collapsible';
import { useStableList } from '../ui/useStableList';
import { Orb } from '../effects/Orb';
import { cn } from '../ui/cn';
import { useScrollFade } from '../ui/useScrollFade';
import { TOOL_ICON } from './icons';
import { Thought } from './Thought';
import { Plan } from './Plan';
import { ToolCall, ToolResult } from './ToolCall';
import { RetryRow } from './RetryRow';
import { ToolGroup } from './ToolGroup';
import { blockItemId, blockSettled, continuingToolItem, foldStates, groupProcess, hasProcessResult, isDelegation, itemEntrance, itemSettled, processParts, type FoldPart, type ProcessItem } from './processGroups';
import { useTailWindow } from './tailWindow';
import { firstTailPart, ProcessChunks } from './ProcessChunks';
import { AutoFoldContext, AutoFoldItem, AutoFoldStore } from './autoFold';
import { useFollowing } from './useBottomFollow';
import { Prose } from '../markdown/Prose';
import { AgentImage } from '../markdown/AgentImage';
import { FileMenu } from '../markdown/ImageMenu';
import { Permission } from './Permission';
import { QuestionRecord } from './Questions';
import { BlobUrlContext, OpenBlobContext, OpenSessionContext, OpenToolFileContext, WorkflowProgressContext, parseFileLink } from '../markdown/fileLinks';
import { Lightbox } from '../markdown/Lightbox';
import { PlanDocument } from './PlanDocument';
import { attachmentsPillLead, openFor, TurnAttachments, useTextPeek } from './Attachments';
import { clockStart, elapsedDuration, foldActivity, splitCodexBlocks, visibleSteps } from './folding';
import { GoalRow } from './Goal';
import { rememberFold, rememberedFold } from './foldMemory';
import { ProcessHistory } from './ProcessHistory';
import { compactionForDisplay } from './compactionDisplay';
import { splitPlanSections, type PlanSection } from './planSections';
import { PluginCard, shownCards } from '../plugins/PluginCard';
import { PluginAvatar } from '../plugins/WorkspaceRows';
import { TurnActions } from './TurnActions';
import { LiveElapsed } from './TurnClock';
import { FoldCaption } from './FoldCaption';
import { SubagentGroup } from './subagents/SubagentGroup';
import { breadcrumb, delegatedIds, nodesByTurn, placeNodes, subagentTitle, workflowProgress } from './subagents/subagentState';
import { Surface, surfaceVariants } from '../ui/Surface';

// Advertised slash commands and summonable persona names for prompt cards nested inside agent turns
// (SteeredMessage) or child transcripts (SubagentInspector), where Thread's per-row props do not reach.
export interface PromptMarkSource {
  commands?: readonly SlashCommand[];
  summons?: readonly string[];
}

export const PromptMarksContext = createContext<PromptMarkSource | undefined>(undefined);

// User message: color block / right-aligned bubble / plain text; ones Acpira sends automatically (/compact) render nothing,
// since the reply's compaction row already says what happened.
// Attachments (image thumbnails / file pills) sit above the text inside the same bubble.
// Clicking the card opens its inline editor, which also gives the full text for copying; no separate hover actions.
// Sticking within the exchange is the caller's job (`HistoryMessage` wraps it), so the editor can take the card's place without a layout jump;
// The height cap and inner scrolling stay identical before and after sticking, preserving the reading position.
// Trailing blank lines are not displayed; the turn keeps its original text.
export function UserMessage({ turn, blobUrl, onEdit, commands, summons }: {
  turn: UserTurn; index: number; blobUrl?: (blob: string) => string; onEdit?: () => void; commands?: readonly SlashCommand[];
  // Names of the enabled subagent personas: their `@name` tokens get the summon pill
  summons?: readonly string[];
}) {
  const inherited = useContext(PromptMarksContext);
  const { userMessage } = useAppearance();
  const fade = useScrollFade<HTMLDivElement>();
  const openFile = useContext(OpenToolFileContext);
  const openBlob = useContext(OpenBlobContext);
  const openSession = useContext(OpenSessionContext);
  const peek = useTextPeek();
  const [lightbox, setLightbox] = useState<{ src: string; name?: string; mimeType?: string; openInEditor?: () => void }>();
  if (turn.auto) return null;
  // The same marks the composer painted while this was being typed; a recorded command keeps its pill
  // even after the agent stops advertising it. Inline attachment references paint in prose and leave the top row.
  const shown = turn.text.trimEnd();
  const attachments = turn.attachments ?? [];
  const inlineRefs = findInlineRefs(shown, attachments);
  const inlineIdx = referencedIndices(shown, attachments);
  const trayAttachments = inlineIdx.size ? attachments.filter((_, i) => !inlineIdx.has(i)) : attachments;
  const marks: UnifiedMark[] = allPromptMarks(commands ?? inherited?.commands ?? [], summons ?? inherited?.summons ?? [], inlineRefs, shown);
  if (turn.command && shown.startsWith(`/${turn.command}`) && marks[0]?.start !== 0)
    marks.unshift({ start: 0, name: turn.command, kind: 'command' });
  const pillLead = trayAttachments.length > 0 && attachmentsPillLead(trayAttachments);
  const refThumb = (mark: UnifiedMark): string | undefined => {
    const att = mark.refIndex !== undefined ? attachments[mark.refIndex] : undefined;
    return att?.kind === 'image' && att.blob && blobUrl ? blobUrl(att.blob) : undefined;
  };
  const onRefClick = (mark: UnifiedMark) => {
    const att = mark.refIndex !== undefined ? attachments[mark.refIndex] : undefined;
    if (!att) return;
    if (att.kind === 'image') {
      const src = att.blob && blobUrl ? blobUrl(att.blob) : undefined;
      if (src) setLightbox({ src, name: att.name, mimeType: att.mimeType, openInEditor: att.blob && openBlob ? () => openBlob(att.blob!) : undefined });
      return;
    }
    if (att.kind === 'quote') {
      peek.open(t('mention.quoteLabel'), att.text, att.comment);
      return;
    }
    openFor(att, { blobUrl, openFile, openSession, peek })?.();
  };
  const onCopyMessage = (e: ClipboardEvent<HTMLDivElement>) => {
    if (!inlineRefs.length) return;
    const sel = window.getSelection();
    if (!sel || sel.isCollapsed || !sel.rangeCount) return;
    const rawRange = sel.getRangeAt(0);
    if (!rawRange.intersectsNode(e.currentTarget)) return;
    const range = rawRange.cloneRange();
    if (!e.currentTarget.contains(rawRange.commonAncestorContainer)) {
      if (!e.currentTarget.contains(range.startContainer)) range.setStart(e.currentTarget, 0);
      if (!e.currentTarget.contains(range.endContainer)) range.setEnd(e.currentTarget, e.currentTarget.childNodes.length);
      if (rawRange.toString().trim() !== range.toString().trim()) return;
    }
    const closestBtn = (node: Node) => (node instanceof Element ? node : node.parentElement)?.closest('[data-inline-ref-index]');
    const startBtn = closestBtn(range.startContainer);
    const endBtn = closestBtn(range.endContainer);
    if (startBtn && e.currentTarget.contains(startBtn)) range.setStartBefore(startBtn);
    if (endBtn && e.currentTarget.contains(endBtn)) range.setEndAfter(endBtn);
    const frag = range.cloneContents();
    const buttons = frag.querySelectorAll<HTMLElement>('[data-inline-ref-index]');
    if (!buttons.length) return;
    const seen = new Set<string>();
    const entries: InlineClipboardEntry[] = [];
    for (const btn of buttons) {
      const token = btn.getAttribute('data-inline-token') ?? btn.textContent ?? '';
      const idx = Number(btn.getAttribute('data-inline-ref-index'));
      const att = Number.isInteger(idx) ? attachments[idx] : undefined;
      if (att) {
        const id = draftIdentity(att);
        if (!seen.has(id)) {
          seen.add(id);
          const entry = attachmentToClipboardEntry(att, blobUrl);
          if (entry) entries.push(entry);
        }
      }
      btn.replaceWith(document.createTextNode(token));
    }
    const plain = frag.textContent ?? '';
    if (!plain) return;
    e.preventDefault();
    if (entries.length) writeInlineClipboard(e.clipboardData, plain, entries);
    else e.clipboardData.setData('text/plain', plain);
  };
  return (
    <div className={cn('flex w-full min-w-0 flex-col', userMessage === 'bubble' && 'self-end max-w-[88%]')}>
      <Surface
        tone={userMessage !== 'plain' ? 'message' : undefined}
        onClick={onEdit ? e => {
          // Preserve text selection and attachment preview controls inside the card.
          if ((e.target as HTMLElement).closest('button, a, [role="dialog"]') || window.getSelection()?.toString()) return;
          onEdit();
        } : undefined}
        className={cn(
          'relative flex w-full shrink-0 flex-col px-pad text-1 text-fg-1 [overflow-wrap:anywhere]',
          // Cards stick within an exchange; the opaque surface fill matches the inline editor and stops replies bleeding through.
          userMessage !== 'plain' && 'user-message-card py-gap',
          // An editable prompt opens on click; like the composer, its border stays quiet on hover and only lifts once editing starts.
          onEdit && 'cursor-pointer',
          userMessage === 'plain' && 'bg-bg-0 py-gap font-medium',
        )}
      >
        {turn.author && (
          <div data-turn-author className="mb-1 flex items-center gap-1.5 text-3 font-medium text-fg-2">
            <PluginAvatar
              text={turn.author.text ?? turn.author.name[0] ?? '?'}
              hue={turn.author.hue}
              image={turn.author.image}
              size="sm"
            />
            <span className="min-w-0 truncate">{turn.author.name}</span>
          </div>
        )}
        {/* Attachments and text share one scrollport, so thumbnails scroll away instead of holding a fixed share of the cap;
            expand the scrollport by --mark-overhang without shifting content so overhanging command / attachment pills are never clipped */}
        <div ref={fade} className={cn(
          'scroll-fade scroll-thin flex max-h-(--user-message-max) min-h-0 flex-col gap-gap overflow-y-auto [--scroll-fade-size:var(--text-1-lh)] [overflow-anchor:none]',
          (marks.length > 0 || pillLead) && '-mx-mark-overhang px-mark-overhang',
          marks.length > 0 && '-my-0.5 py-0.5',
        )}>
          {trayAttachments.length ? <TurnAttachments attachments={trayAttachments} blobUrl={blobUrl} /> : null}
          {shown && <div onCopy={inlineRefs.length ? onCopyMessage : undefined} className="shrink-0 whitespace-pre-wrap">{marks.length ? commandSegments(shown, marks, { onRefClick, refThumb }) : shown}</div>}
        </div>
        {lightbox && <Lightbox {...lightbox} onClose={() => setLightbox(undefined)} />}
        {peek.card}
      </Surface>
    </div>
  );
}

// A prompt the user steered into the running turn: the same card as a sent message, inside the turn's process at the point
// it joined the loop (the turn is still one run, so nothing before it reads as finished). The fold's body is split around
// the card and only the parts between fold, so a closed fold never hides what the user said and the card slides under
// the fold head with the closing parts instead of being drawn a second time outside them.
// It is not an exchange of its own, so it neither sticks nor opens the history editor.
// Inline and lifted it has the same width as the original prompt card, so opening or closing the fold never resizes it
function SteeredMessage({ block }: { block: SteerBlock }) {
  const blobUrl = useContext(BlobUrlContext);
  const turn = useMemo<UserTurn>(() => ({ role: 'user', text: block.text, ...(block.attachments ? { attachments: block.attachments } : {}) }), [block]);
  if (block.id.startsWith('side:')) return <SideReceipt id={block.id} text={block.text} />;
  // A steered prompt belongs to the current exchange, but its card is still a user message.
  // Cancel the agent content inset so it shares the same edges as the original prompt card.
  return <div title={t('turns.steered')} className="steered-message -mx-pad flex min-w-0 flex-col"><UserMessage turn={turn} index={0} blobUrl={blobUrl} /></div>;
}

type OnPermission = (blockId: string, optionId: string) => void;

// AIR sessionFailure notices: the turn scopes which rows may offer their actions (the last settled turn,
// never while streaming) and which notice the turn's own error card already explains — that one is
// suppressed here instead of reporting the same failure twice
interface NoticeActions {
  onAction?: (action: FailureAction) => void;
  showActions?: boolean;
  suppressId?: string;
  // Error notices folded into the turn's outcome row (`absorbedNotices`); they render there, not as rows of their own
  absorbed?: NoticeBlock[];
}
const NoticeActionContext = createContext<NoticeActions | undefined>(undefined);

// Lines under a row with a lead start at the label column, past the lead slot and its gap
const UNDER_LABEL = 'pl-indent';

// Workspace hook notices (`acp/session/hooks.rs`) carry this id prefix; they get the gate's shield glyph
const HOOK_NOTICE = 'hooks:';

// Details under an open notice: `- path` lines become file rows that open the file, the rest stays verbatim
function NoticeDetails({ text }: { text: string }) {
  const openFile = useContext(OpenToolFileContext);
  return (
    <div className="flex min-w-0 flex-col text-3 text-fg-3">
      {text.trimEnd().split('\n').map((line, i) => {
        const item = /^\s*-\s+(\S+)$/.exec(line)?.[1];
        const file = item ? parseFileLink(item) : undefined;
        if (!file) return <span key={i} className="whitespace-pre-wrap [overflow-wrap:anywhere]">{line || '\u00a0'}</span>;
        const open = openFile && (() => openFile(file.path, file.line));
        return (
          <span key={i} className="flex min-w-0 items-center gap-gap text-fg-2">
            <FileText className="size-icon shrink-0 text-fg-3" strokeWidth={1.5} />
            {open
              ? <FileMenu path={file.path} line={file.line}>
                  <button type="button" title={file.path} onClick={open} className="min-w-0 cursor-pointer truncate text-left font-mono text-mono hover:text-fg-1 hover:underline focus-visible:underline">{item}</button>
                </FileMenu>
              : <span className="min-w-0 truncate font-mono text-mono">{item}</span>}
          </span>
        );
      })}
    </div>
  );
}

// One row per failure id. A notice with details folds like a thought (picked as E in `lab/hook-gate-pick.preview.html`):
// the title alone on the folded line (the row opens, so no summary beside it), the full details on the rail once opened.
// An error opens by default and marks only its glyph with the warn tone; a bare warning or info keeps the quiet color.
// The adapter's own actions render as small secondary buttons under the fold, in payload order
export function NoticeRow({ block }: { block: NoticeBlock }) {
  const ctx = useContext(NoticeActionContext);
  // A run of provider retries is an action row with its attempt log, not a notice
  if (block.retry) return <RetryRow log={block.retry} />;
  if (block.id === ctx?.suppressId || ctx?.absorbed?.includes(block)) return null;
  const error = block.severity === 'error';
  const buttons = error && ctx?.showActions && ctx.onAction ? block.actions : [];
  // An ACP info notice (a stopped background task, a rerouted model) only informs: no warning triangle
  const Glyph = block.id.startsWith(HOOK_NOTICE) ? (error ? ShieldX : ShieldAlert) : block.info ? Info : TriangleAlert;
  const lead = <Glyph className={cn('size-icon', error && 'text-warn')} strokeWidth={1.5} />;
  return (
    <div className="flex min-w-0 flex-col gap-0.5">
      {block.details
        ? <Disclosure className={cn(error && 'rail-tint')} lead={lead} defaultOpen={error} body={<NoticeDetails text={block.details} />}>
            <span className="min-w-0 truncate" title={block.title}>{block.title}</span>
          </Disclosure>
        : <Row lead={lead} className={cn('min-w-0 items-start lead-top', error ? 'text-fg-2' : 'text-fg-3')}>
            <span className="min-w-0 whitespace-pre-wrap [overflow-wrap:anywhere]">{block.title}</span>
          </Row>}
      {buttons.length > 0 && (
        <div className={cn('flex flex-wrap gap-gap pt-1', UNDER_LABEL)}>
          {buttons.map(a => (
            <Button key={a} variant="secondary" className="h-ctl-sm px-2 text-3" onClick={() => ctx?.onAction?.(a)}>
              {a === 'retry' ? t('common.retry') : a === 'new_session' ? t('notice.continueNew') : t('notice.goLogin')}
            </Button>
          ))}
        </div>
      )}
    </div>
  );
}

function sameSet<T>(a: ReadonlySet<T> | undefined, b: ReadonlySet<T> | undefined): boolean {
  if (a === b) return true;
  if (!a || !b || a.size !== b.size) return false;
  for (const x of a) if (!b.has(x)) return false;
  return true;
}

// Agent message: consecutive "lines" (thought / plan / tool, commands included) are grouped together; prose / permission cards each stand alone as blocks.
// Each turn's activity owns its Orb (observed subagent transcripts included); detailed rows show their own verbs with static icons.
// Memoized: the host pushes the whole view on every stream chunk and `reuse` keeps finished turns by reference, so only the live turn renders.
// `memoryKey` names the turn for fold memory (session + turn); without one the fold state lives only in the component.
export const AgentMessage = memo(function AgentMessage({ turn, index, running, onPermission, compacting, memoryKey, turnIndex, last, partial, settings, subagents, allSubagents, onInspect, actions = true, onFailureAction, joined }: {
  turn: AgentTurn; index: number; running: boolean; onPermission: OnPermission; compacting?: boolean; memoryKey?: string; turnIndex: number; last: boolean; partial?: boolean; settings?: TurnSettings;
  // Nodes anchored to this turn plus the session-wide list (breadcrumbs/descendant counts may cross turns)
  subagents?: SubagentSummary[]; allSubagents?: SubagentSummary[]; onInspect?: (id: string) => void;
  // Off for a turn a hidden continue carries on (`isContinue` in Shell.tsx); fork also needs `TurnActionsContext.fork`
  actions?: boolean;
  // AIR sessionFailure notice actions (retry / sign in / new session), available on the last settled turn
  onFailureAction?: (action: FailureAction) => void;
  // Continues the turn above (a hidden continue, or the subagent report row): one row gap instead of a message gap.
  // 'rows': cancel the message gap before a leading row. A process head after reports adds its own half gap (chat.css).
  joined?: boolean | 'rows';
}) {
  // memo keeps a row from rendering again; the locale context still reaches it after a language change
  useLocale();
  const absorbed = useMemo(() => absorbedNotices(turn), [turn]);
  // A turn the plan card's Revise ended shows as settled rather than stopped (`revisedPlanEnd`)
  const settled = useMemo(() => revisedPlanEnd(turn) ? { ...turn, stop: undefined } : turn, [turn]);
  const base = compacting ? compactionForDisplay(settled, running) : settled;
  // Absorbed notices leave the block list, so an empty line group cannot leave a stray gap behind
  const raw = useMemo(() => absorbed.length ? { ...base, blocks: base.blocks.filter(b => b.type !== 'notice' || !absorbed.includes(b)) } : base, [base, absorbed]);
  // Everything but the section split reads the turn without its delegation rows
  const shown = useMemo(() => raw.blocks.some(b => b.type === 'tool_call' && b.subagentId !== undefined)
    ? { ...raw, blocks: raw.blocks.filter(b => b.type !== 'tool_call' || b.subagentId === undefined) } : raw, [raw]);
  // Subagent rows sit where they were delegated: a placed delegation row (tool call with `subagentId`) stays in the
  // turn's one process, and its node plus that node's same-turn descendants render at that point (`DelegatedSubagents`).
  // Nodes with no delegation row in this turn trail the content as before. Delegation rows never render as tools.
  const placedRef = useRef<Set<string> | undefined>(undefined);
  const placed = useMemo(() => {
    const next = subagents?.length && onInspect ? delegatedIds(raw.blocks, subagents, partial) : undefined;
    const prev = placedRef.current;
    if (sameSet(prev, next)) return prev;
    placedRef.current = next;
    return next;
  }, [raw.blocks, subagents, onInspect, partial]);
  const { byId: placedNodes, rest: restNodes } = useMemo(() => placed?.size ? placeNodes(subagents!, placed) : { byId: undefined, rest: subagents }, [placed, subagents]);
  const sectionsRef = useRef<PlanSection[] | undefined>(undefined);
  const sections = useMemo(() => {
    const next = splitPlanSections(raw.blocks, placed, sectionsRef.current);
    sectionsRef.current = next;
    return next;
  }, [raw.blocks, placed]);
  // Reuse per-stretch AgentTurn objects for finished earlier stretches so memoized AgentContent skips them while a later stretch streams.
  const sectionTurnsRef = useRef<Map<string, AgentTurn> | undefined>(undefined);
  const sectionTurns = useMemo(() => {
    const prev = sectionTurnsRef.current;
    let next: Map<string, AgentTurn> | undefined;
    const out = sections.map((section, i) => {
      const firstSection = i === 0;
      const lastSection = i === sections.length - 1;
      const startedAt = firstSection ? shown.startedAt : section.startedAt;
      const respondedAt = firstSection ? shown.respondedAt : section.startedAt;
      const endedAt = lastSection ? shown.endedAt : section.endedAt;
      const old = !lastSection ? prev?.get(section.key) : undefined;
      if (old && old.blocks === section.blocks && old.startedAt === startedAt
        && old.respondedAt === respondedAt && old.endedAt === endedAt
        && old.observation === shown.observation) {
        (next ??= new Map()).set(section.key, old);
        return old;
      }
      // Only the continuation owns live activity and the turn outcome. Each stretch reads its own boundary timestamps
      // (undefined on legacy records, so an untimed split still shows bare Done instead of repeating the whole turn)
      const turnObj: AgentTurn = {
        ...shown,
        blocks: section.blocks,
        ...(!lastSection ? { stop: undefined, error: undefined, command: undefined, retry: undefined } : {}),
        startedAt,
        respondedAt,
        endedAt,
      };
      if (!lastSection) (next ??= new Map()).set(section.key, turnObj);
      return turnObj;
    });
    sectionTurnsRef.current = next;
    return out;
  }, [sections, shown]);
  // Plugin cards follow the reply once the turn has ended: `plugin_activate` returns at once and the agent goes on
  // working, so a card offered mid-turn read as a stop in the work. The offering call stays a row of the process
  const cards = running ? undefined : shownCards(turn.pluginCards);
  const delegations = useMemo<Delegations | undefined>(() => placedNodes && onInspect
    ? { byId: placedNodes, all: allSubagents ?? subagents!, onInspect, onPermission } : undefined,
  [placedNodes, allSubagents, subagents, onInspect, onPermission]);
  const workflows = useMemo(() => workflowProgress(subagents), [subagents]);
  // A /compact reply that so far holds only its compaction row: that row shimmers in place, so no generic Working row above it
  const compactionOnly = !!compacting && shown.blocks.length > 0 && shown.blocks.every(b => b.type === 'compaction');
  // What the reply opens with: a row (the working / fold head, a thought or tool line) or its prose
  const { fold } = useAppearance();
  const rowFirst = running || (fold === 'codex' ? shown.blocks.some(b => b.type !== 'text') : shown.blocks[0]?.type !== 'text');
  const entranceScope = useId();
  const entrance = useMemo(() => ({ live: running, scope: memoryKey ?? entranceScope }), [running, memoryKey, entranceScope]);
  const noticeActions = useMemo<NoticeActions>(() => ({
    onAction: onFailureAction,
    showActions: last && !running,
    ...(turn.error?.failureId !== undefined ? { suppressId: turn.error.failureId } : {}),
    ...(absorbed.length ? { absorbed } : {}),
  }), [onFailureAction, last, running, turn.error?.failureId, absorbed]);
  // A settled turn mounts fold bodies on first open; a live one keeps them mounted (its finished items narrow this again,
  // `ProcessBlocks`) so streamed content stays in step while closed
  return <LazyPanelContext.Provider value={!running}><EntranceScopeContext.Provider value={entrance}><RowEntranceContext.Provider value={running}><NoticeActionContext.Provider value={noticeActions}><WorkflowProgressContext.Provider value={workflows}><DelegationContext.Provider value={delegations}><div data-part="agent-message" data-turn={turnIndex} className={cn('group/turn flex min-w-0 flex-col gap-gap px-pad [--row:var(--chat-row)]', joined === 'rows' && rowFirst ? '-mt-msg' : joined && '-mt-msg-join')}>
    {sections.map((section, i) => {
      const lastSection = i === sections.length - 1;
      const content = sectionTurns[i]!;
      // A plan approval renders on its card. A section holding nothing else while the card waits has no working row to
      // show: the Codex fold head there used to say "awaiting approval" under the card that already asks for it
      const visible = section.blocks.some(b => b.type !== 'permission' || !b.planId);
      const planWait = section.blocks.some(b => b.type === 'permission' && !!b.planId);
      return <Fragment key={section.key}>
        {(visible || (lastSection && ((running && !planWait) || outcomeOf(shown)))) && <AgentContent turn={content} index={index}
          running={lastSection && running} compactionOnly={compactionOnly} onPermission={onPermission}
          memoryKey={memoryKey && (i === 0 ? memoryKey : `${memoryKey}:after-plan:${section.key}`)}
          subagents={lastSection ? restNodes : undefined} allSubagents={lastSection ? allSubagents : undefined} onInspect={onInspect} />}
        {section.plan && <PlanDocument block={section.plan}
          permission={shown.blocks.find((b): b is PermissionBlock => b.type === 'permission' && b.planId === section.plan!.id)} onChoose={onPermission} />}
      </Fragment>;
    })}
    {/* Plugins an agent offered in this turn (plugin_activate): after the reply, clickable for good */}
    {cards?.map(card => <SectionBoundary key={card.id} name="plugin-card" resetKey={card.id}><PluginCard card={card} /></SectionBoundary>)}
    {/* A reply that failed before producing anything still offers the fork: another agent can take the message over.
        One stopped before anything streamed keeps its stats (`hasTurnStats`) */}
    {actions && !running && !compacting && (hasTurnStats(turn) || turn.stop === 'error') && <TurnActions turn={turn} turnIndex={turnIndex} settings={settings} />}
  </div></DelegationContext.Provider></WorkflowProgressContext.Provider></NoticeActionContext.Provider></RowEntranceContext.Provider></EntranceScopeContext.Provider></LazyPanelContext.Provider>;
});

interface SubagentSlots {
  subagents?: SubagentSummary[];
  allSubagents?: SubagentSummary[];
  onInspect?: (id: string) => void;
}

const AgentContent = memo(function AgentContent({ turn, index, running, compactionOnly, onPermission, memoryKey, subagents, allSubagents, onInspect }: { turn: AgentTurn; index: number; running: boolean; compactionOnly?: boolean; onPermission: OnPermission; memoryKey?: string } & SubagentSlots) {
  useLocale();
  const { fold } = useAppearance();
  const working = running && !compactionOnly;
  if (fold === 'codex') return <CodexMessage turn={turn} running={running} working={working} onPermission={onPermission} memoryKey={memoryKey} subagents={subagents} allSubagents={allSubagents} onInspect={onInspect} />;
  return <FlatMessage turn={turn} running={running} working={working} fold={fold} onPermission={onPermission} subagents={subagents} allSubagents={allSubagents} onInspect={onInspect} />;
});

// Every fold mode but codex: lines and standalone blocks in transcript order
function FlatMessage({ turn, running, working, fold, onPermission, subagents, allSubagents, onInspect }: { turn: AgentTurn; running: boolean; working: boolean; fold: Appearance['fold']; onPermission: OnPermission } & SubagentSlots) {
  // Plan approvals live on the plan card and the open question card above the composer; neither takes a slot in the message
  const groups = groupBlocks(turn.blocks.filter(b => (b.type !== 'permission' || !b.planId) && (b.type !== 'question' || !!b.outcome)));
  const box = useRef<HTMLDivElement>(null);
  // The window counts blocks: a lines group of many blocks is trimmed inside, keeping its items' keys
  const tail = useTailWindow(groups.reduce((n, g) => n + groupSize(g), 0), running, box);
  let at = 0;
  return (
    <div ref={box} className="flex min-w-0 flex-col gap-gap">
      <Activity turn={turn} running={working} />
      <QuietEntranceContext.Provider value={tail.quiet}>
        {groups.map((g, gi) => {
          const size = groupSize(g);
          const skip = Math.max(0, tail.start - at);
          at += size;
          if (skip >= size) return null;
          return (
            <div key={g.kind === 'subagents' ? g.id : g.kind === 'block' && 'id' in g.block && g.block.id ? g.block.id : `g${gi}`}>
              {g.kind === 'lines'
                ? <Lines blocks={g.blocks} fold={fold} running={running} skip={skip} />
                : g.kind === 'subagents' ? <DelegatedSubagents ids={g.ids} />
                : <Block block={g.block} onPermission={onPermission} />}
            </div>
          );
        })}
      </QuietEntranceContext.Provider>
      {subagents !== undefined && subagents.length > 0 && onInspect !== undefined && (
        <>
          <SubagentGroup nodes={subagents} all={allSubagents ?? subagents} onInspect={onInspect} />
          <ChildPermissions nodes={subagents} all={allSubagents ?? subagents} onPermission={onPermission} />
        </>
      )}
      {!running && outcomeOf(turn) && (
        <div>
          <Outcome turn={turn} />
        </div>
      )}
    </div>
  );
}

// The nodes placed at this turn's delegation rows, so the process can draw them where each delegation sits
interface Delegations { byId: Map<string, SubagentSummary[]>; all: SubagentSummary[]; onInspect: (id: string) => void; onPermission: OnPermission }
const DelegationContext = createContext<Delegations | undefined>(undefined);

// The subagent rows of one delegation point (a parallel launch is one point), read from the turn's placed nodes
const DelegatedSubagents = memo(function DelegatedSubagents({ ids }: { ids: string[] }) {
  useLocale();
  const ctx = useContext(DelegationContext);
  if (!ctx) return null;
  return <PlacedSubagents nodes={ids.flatMap(id => ctx.byId.get(id) ?? [])} all={ctx.all} onInspect={ctx.onInspect} onPermission={ctx.onPermission} />;
});

// Subagent rows at their delegation point, with any pending child approvals right under them
function PlacedSubagents({ nodes, all, onInspect, onPermission }: { nodes: SubagentSummary[]; all: SubagentSummary[]; onInspect: (id: string) => void; onPermission: OnPermission }) {
  if (!nodes.length) return null;
  return <div className="flex flex-col gap-gap">
    <SubagentGroup nodes={nodes} all={all} onInspect={onInspect} />
    <ChildPermissions nodes={nodes} all={all} onPermission={onPermission} />
  </div>;
}

// A summoned child's approval sits right under its row, its edge at the row's label: the row already names who asks,
// so the card's title block and provenance line would be mostly empty space. Choices, deny-by-default and the
// command text are the full card's
function SummonedApproval({ block, onChoose }: { block: PermissionBlock; onChoose: (optionId: string) => void }) {
  return (
    <div className="ml-[calc(var(--spacing-lead)+var(--spacing-gap))] min-w-0">
      <Permission compact block={block} onChoose={onChoose} />
    </div>
  );
}

// A child's pending approval shows in the turn that delegated it, labeled with the chain it came from
function ChildPermissions({ nodes, all, onPermission }: { nodes: SubagentSummary[]; all: SubagentSummary[]; onPermission: OnPermission }) {
  const cards = nodes.flatMap(n => (n.permissions ?? []).map(b => ({ n, b })));
  if (!cards.length) return null;
  return (
    <>
      {cards.map(({ n, b }) => n.harness && !b.planId
        ? <SummonedApproval key={b.id} block={b} onChoose={id => onPermission(b.id, id)} />
        : (
        <Fragment key={b.id}>
          <Row dense className="text-3 text-fg-3">
            <span>{t('subagents.provenance', { path: breadcrumb(n.id, all).map(x => subagentTitle(x, t)).join(' › ') })}</span>
          </Row>
          <Permission block={b} onChoose={id => onPermission(b.id, id)} />
        </Fragment>
      ))}
    </>
  );
}

// How the turn ended, when that is worth a line: it stopped short (error / refusal / a limit / stopped by hand), or it ended normally with nothing to show.
// Nothing for a normal end with content, nor for turns persisted before `stop` existed
function outcomeOf(turn: AgentTurn): string | undefined {
  return turnOutcome(turn, getLocale());
}

// One faint row closing the message: a warning glyph for the short stops, none for "stopped" / "no reply"; the error's own words ride along as the target.
// Error notices absorbed into the outcome follow as quiet detail lines at the label column
function Outcome({ turn }: { turn: AgentTurn }) {
  const absorbed = useContext(NoticeActionContext)?.absorbed;
  const warn = turn.stop !== 'cancelled' && turn.stop !== 'end_turn';
  const lead = !warn ? undefined : <TriangleAlert className="size-icon" strokeWidth={1.5} />;
  const row = (
    <Row lead={lead} className="text-fg-3">
      <RowLabel>{outcomeOf(turn)}</RowLabel>
      {turn.stop === 'error' && turn.error?.message && <RowTarget className="text-fg-3">{turn.error.message}</RowTarget>}
    </Row>
  );
  if (!absorbed?.length) return row;
  return (
    <div className="flex min-w-0 flex-col gap-0.5">
      {row}
      {absorbed.map(n => (
        <p key={n.id} className={cn('m-0 min-w-0 whitespace-pre-wrap text-3 text-fg-3 [overflow-wrap:anywhere]', lead && UNDER_LABEL)}>
          {n.details ? `${n.title}\n${n.details}` : n.title}
        </p>
      ))}
    </div>
  );
}

// A pending user decision suspends the animation until the turn can continue. Only a closed process
// names the step it hides; the open and flat layouts show that step on its own row.
function liveActivity(turn: AgentTurn, folded?: { blocks: AgentBlock[]; replying: boolean }): {
  label: string; title?: string; target?: string; mono?: boolean; active: boolean; quiet?: boolean; lead: ReactNode;
} {
  if (turn.blocks.some(b => b.type === 'permission' && !b.planId)) {
    return { label: t('host.awaitingApproval'), active: false, lead: <Hand className="size-icon" strokeWidth={1.5} /> };
  }
  // A plan approval waits on its own card (Build / Revise there, revising through the composer), so the turn reads as
  // done: the flat Working row steps aside (`quiet`) and the Codex head names the plan instead of a pending approval
  if (turn.blocks.some(b => b.type === 'permission')) {
    return { label: t('plan.awaitingBuild'), active: false, quiet: true, lead: <ListTodo className="size-icon" strokeWidth={1.5} /> };
  }
  if (turn.blocks.some(b => b.type === 'question' && !b.outcome)) {
    return { label: t('host.awaitingAnswers'), active: false, lead: <MessageCircleQuestion className="size-icon" strokeWidth={1.5} /> };
  }
  const lead = <Orb kind="think" />;
  // A provider retry (network blip, overload) relabels the working row, unless the turn's retry row already says so
  const retry = turn.retry;
  if (retry && (folded || !turn.blocks.some(b => b.type === 'notice' && b.retry?.status === 'in_progress'))) {
    const label = retry.attempt !== undefined && retry.max !== undefined
      ? t('turns.retryingAttempt', { attempt: retry.attempt, max: retry.max }) : t('turns.retrying');
    return { label, title: retry.detail, active: true, lead };
  }
  if (folded) {
    // The reply streams outside the process and supersedes any tool the agent left pending.
    if (folded.replying) return { label: t('host.replying'), active: true, lead };
    const step = foldActivity({ ...turn, blocks: folded.blocks });
    // Keep the last reported outcome between calls instead of flashing Working.
    return { ...step, label: step.kind === 'think' ? t('host.thinking') : step.label, active: !!step.active, lead, title: step.target && `${step.label} ${step.target}` };
  }
  return { label: t('host.working'), active: true, lead };
}

function Activity({ turn, running: working }: { turn: AgentTurn; running: boolean }) {
  const activity = liveActivity(turn);
  // A quiet activity retires the row like a finished turn, with the same exit transition
  const running = working && !activity.quiet;
  const [present, setPresent] = useState(running);
  const ref = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    if (running) { setPresent(true); return; }
    if (!present) return;
    // Retire the row only after its native exit transition finishes. Motion-off
    // produces no transitions and removes it immediately; no artificial delay is used.
    const animations = ref.current?.getAnimations() ?? [];
    if (!animations.length) { setPresent(false); return; }
    let disposed = false;
    void Promise.allSettled(animations.map(animation => animation.finished)).then(() => {
      if (!disposed) setPresent(false);
    });
    return () => { disposed = true; };
  }, [running, present]);
  const since = clockStart(turn);
  if (!running && !present) return null;
  return (
    // Fade the complete label before collapsing its slot; clipping the row at the
    // same time would cut the text away during the first few frames of the exit.
    // The negative closing margin removes the parent's gap together with the row.
    <div ref={ref} data-activity inert={!running} className={cn(
      'grid transition-[grid-template-rows,opacity,margin-bottom] duration-(--dur-open) ease-out',
      running ? 'grid-rows-[minmax(0,1fr)] opacity-100' : 'grid-rows-[minmax(0,0fr)] opacity-0 -mb-gap [transition-delay:var(--dur-open),0s,var(--dur-open)]',
    )}>
      <div className="min-h-0 overflow-hidden">
        <Row lead={activity.lead} className="font-medium" title={activity.title}>
          <RowLabel shimmer={activity.active}>{activity.label}</RowLabel>
          {running && since !== undefined && <LiveElapsed since={since} />}
        </Row>
      </div>
    </div>
  );
}

const LINE_TYPES = new Set(['thought', 'plan', 'tool_call', 'compaction', 'notice', 'goal']);
type Group = { kind: 'lines'; blocks: AgentBlock[] } | { kind: 'block'; block: AgentBlock } | { kind: 'subagents'; id: string; ids: string[] };

// Blocks a group stands for, which is what the tail window counts
const groupSize = (g: Group) => g.kind === 'lines' ? g.blocks.length : g.kind === 'subagents' ? g.ids.length : 1;

// Runs of line blocks share a group, other blocks stand alone, and back-to-back delegations (a parallel launch) are one
// group that draws their subagent rows
function groupBlocks(blocks: AgentBlock[]): Group[] {
  const out: Group[] = [];
  for (const b of blocks) {
    const last = out[out.length - 1];
    if (isDelegation(b)) {
      if (last?.kind === 'subagents') last.ids.push(b.subagentId);
      else out.push({ kind: 'subagents', id: b.id, ids: [b.subagentId] });
    } else if (LINE_TYPES.has(b.type)) {
      if (last?.kind === 'lines') last.blocks.push(b);
      else out.push({ kind: 'lines', blocks: [b] });
    } else out.push({ kind: 'block', block: b });
  }
  return out;
}

// A group of lines in cursor mode: runs of finished read-only actions (read / search / fetch, ≥ 2) fold into one expandable row, everything else stays flat
// `skip` leaves out the group's first blocks while a live turn's earlier history is still mounting (`tailWindow.ts`);
// items keep their keys from the whole group. Finished lines mount their fold bodies only while open
function Lines({ blocks, fold, skip = 0 }: { blocks: AgentBlock[]; fold: Appearance['fold']; running: boolean; skip?: number }) {
  const lazy = useContext(LazyPanelContext);
  const items = fold === 'cursor' ? foldReadOnly(blocks) : blocks.map(b => ({ kind: 'one' as const, block: b }));
  let at = 0;
  return (
    <div className="process-rows flex min-w-0 flex-col gap-0.5">
      {items.map((it, i) => {
        at += it.kind === 'one' ? 1 : it.blocks.length;
        if (at <= skip) return null;
        return it.kind === 'one'
          ? <LazyPanelContext.Provider key={i} value={lazy || blockSettled(it.block)}><LineBlock block={it.block} /></LazyPanelContext.Provider>
          : <LazyPanelContext.Provider key={it.blocks[0]!.id} value={true}><CursorFold blocks={it.blocks} /></LazyPanelContext.Provider>;
      })}
    </div>
  );
}

type LineItem = { kind: 'one'; block: AgentBlock } | { kind: 'fold'; blocks: ToolCallBlock[] };

const READ_ONLY: ReadonlySet<ToolKind> = new Set<ToolKind>(['read', 'search', 'fetch']);

// Acpira's session tools (`other` to the engine) only look things up too
function isFoldableRead(b: AgentBlock): b is ToolCallBlock {
  return b.type === 'tool_call' && (READ_ONLY.has(b.kind) || isSessionTool(b)) && b.status !== 'in_progress' && b.status !== 'pending';
}

function foldReadOnly(blocks: AgentBlock[]): LineItem[] {
  const out: LineItem[] = [];
  let run: ToolCallBlock[] = [];
  const flush = () => {
    if (run.length >= 2) out.push({ kind: 'fold', blocks: run });
    else for (const b of run) out.push({ kind: 'one', block: b });
    run = [];
  };
  for (const b of blocks) {
    if (isFoldableRead(b)) run.push(b);
    else { flush(); out.push({ kind: 'one', block: b }); }
  }
  flush();
  return out;
}

// Disclosure shared by fold rows: lead-slot rules match other rows, the trailing chevron rotates 90° when open;
// the body isn't indented — expanded rows align vertically with the head row, and open/close alone marks the hierarchy
function FoldRow({ icon, children, body, open, onToggle }: { icon: ReactNode; children: ReactNode; body: ReactNode; open?: boolean; onToggle?: (open: boolean) => void }) {
  const [innerOpen, setInnerOpen] = useState(false);
  const expanded = open ?? innerOpen;
  return (
    <Disclosure tone="action" className="action-details"
      lead={icon}
      indent={false}
      open={expanded}
      onToggle={next => { setInnerOpen(next); onToggle?.(next); }}
      trailing={<ChevronRight className="size-3 transition-transform group-data-[open]:rotate-90" strokeWidth={1.75} />}
      body={<ProcessHistory>{body}</ProcessHistory>}
    >
      {children}
    </Disclosure>
  );
}

// Cursor mode: all read → "read N files", all search → "searched N times", mixed → "explored N places".
// Its calls' ids ride on a box-less wrapper: a closed fold mounts none of its rows, and the context report then lights
// the fold's head for any of them (chat/reportLink.ts)
function CursorFold({ blocks }: { blocks: ToolCallBlock[] }) {
  const kinds = new Set(blocks.map(b => b.kind));
  const only = kinds.size === 1 ? blocks[0]!.kind : undefined;
  const files = new Set(blocks.map(b => b.target).filter(Boolean)).size || blocks.length;
  const label = only === 'read' ? t('turns.readFiles', { n: files }) : only === 'search' ? t('turns.searched', { n: blocks.length }) : t('turns.explored', { n: blocks.length });
  const Icon = only ? TOOL_ICON[only] : Compass;
  return (
    <div data-calls={blocks.map(b => b.id).join(' ')} className="contents"><FoldRow icon={<Icon className="size-icon" strokeWidth={1.5} />} body={<ProcessBlocks blocks={blocks} />}>
      <span>{label}</span>
    </FoldRow></div>
  );
}

// One process area per turn, a fold from the first moment: its head carries the Orb and the Working label, and the
// thoughts before any tool call are its children, open by default (a separate Working row above a sibling Thinking
// row read as the same status twice, and swapping it for the fold head at the first tool replayed the entrance).
// Permission cards stay outside; the latest reply remains visible while it streams.
// `working` is false while a /compact reply shows only its compaction row, which retires the head the same way a settled turn does
function CodexMessage({ turn, running, working = running, onPermission, memoryKey, subagents, allSubagents, onInspect }: { turn: AgentTurn; running: boolean; working?: boolean; onPermission: OnPermission; memoryKey?: string } & SubagentSlots) {
  const { process, reply, permissions, notices, goalsLead, goals, compactions } = useMemo(() => splitCodexBlocks(turn.blocks, running), [turn.blocks, running]);
  const appearance = useAppearance();
  // Steps hidden in Appearance drop out before grouping and never surface in the folded head.
  const stableProcess = useStableList(useMemo(() => visibleSteps(process, appearance), [process, appearance]));
  const hasTools = useMemo(() => turn.blocks.some(block => block.type === 'tool_call'), [turn.blocks]);
  // The process folds away only once the reply has finished drawing, not when its last chunk arrived
  const [replyBusy, setReplyBusy] = useState(false);
  return (
    <div className="flex min-w-0 flex-col gap-gap">
      {goalsLead.map((b, i) => <GoalRow key={`goal${i}`} block={b} />)}
      <CodexFold turn={turn} blocks={stableProcess} running={working} replying={!!reply.at(-1)?.streaming} replyBusy={replyBusy && reply.length > 0} hasTools={hasTools} memoryKey={memoryKey} />
      {notices.map(b => <NoticeRow key={b.id} block={b} />)}
      {subagents !== undefined && subagents.length > 0 && onInspect !== undefined && (
        <>
          <SubagentGroup nodes={subagents} all={allSubagents ?? subagents} onInspect={onInspect} />
          <ChildPermissions nodes={subagents} all={allSubagents ?? subagents} onPermission={onPermission} />
        </>
      )}
      {reply.map((block, i) => <Prose key={i} block={block} onBusy={i === reply.length - 1 ? setReplyBusy : undefined} />)}
      {/* A compaction run after the reply was written: a status row under it, outside the fold */}
      {compactions.map(block => <Compaction key={block.id} block={block} />)}
      {/* Later milestones (paused / met / cleared …) close the reply they followed */}
      {goals.map((b, i) => <GoalRow key={`goal${i}`} block={b} />)}
      {permissions.filter(block => !block.planId).map(block => <Permission key={block.id} block={block} onChoose={id => onPermission(block.id, id)} />)}
      {!running && outcomeOf(turn) && <Outcome turn={turn} />}
    </div>
  );
}

const EMPTY_ITEMS: ProcessItem[] = [];
const EMPTY_PARTS: FoldPart[] = [];
const EMPTY_SET: ReadonlySet<string> = new Set();
const waitStateCache = new WeakMap<AgentTurn, number>();

function waitState(turn: AgentTurn): number {
  const cached = waitStateCache.get(turn);
  if (cached !== undefined) return cached;
  let mask = 0;
  for (let i = 0; i < turn.blocks.length; i++) {
    const b = turn.blocks[i]!;
    if (b.type === 'permission') mask |= b.planId ? 2 : 1;
    else if (b.type === 'question' && !b.outcome) mask |= 4;
  }
  waitStateCache.set(turn, mask);
  return mask;
}

// The process fold follows the run: open while the turn works and while its reply is still drawing, closed once
// both are done, however the turn was mounted (a live session opened mid-turn shows what it is doing). A reader
// scrolled away from the bottom holds every automatic close until they return. A manual toggle always wins; it is
// written to fold memory under `memoryKey`, so a rebuilt message (or a reloaded webview) keeps what the reader chose.
const CodexFold = memo(function CodexFold({ turn, blocks, running, replying, replyBusy, hasTools, memoryKey }: { turn: AgentTurn; blocks: AgentBlock[]; running: boolean; replying: boolean; replyBusy: boolean; hasTools: boolean; memoryKey?: string }) {
  useLocale();
  const recall = (key: string | undefined) => ({ key, manual: key ? rememberedFold(key) : undefined });
  const [choice, setChoice] = useState(() => recall(memoryKey));
  // A key that changes under a mounted fold (a turn that gains its start time) re-reads memory instead of keeping a stranger's choice
  if (choice.key !== memoryKey) setChoice(recall(memoryKey));
  const manual = choice.key === memoryKey ? choice.manual : undefined;
  const toggle = useCallback((next: boolean) => { setChoice({ key: memoryKey, manual: next }); if (memoryKey) rememberFold(memoryKey, next); }, [memoryKey]);
  const following = useFollowing();
  const quiet = useContext(QuietEntranceContext);
  const { keepProcess, stepIcons } = useAppearance();
  const held = useRef(false);
  const live = running || replyBusy || (!following && held.current);
  held.current = live;
  // `keepProcess` never closes the fold on its own; the rows inside still follow the run
  const auto = live || keepProcess === 'on';
  // A turn that ends with no process worth a head (a plain reply, or only a compaction status) retires the head row
  // once the reply finishes drawing (`!live`), the same boundary a process fold waits on before closing.
  const emptyProcess = !hasTools && !blocks.some(b => b.type !== 'compaction');
  const retired = !live && emptyProcess;
  const open = retired || (manual ?? auto);
  const everOpen = useRef(open);
  if (open) everOpen.current = true;
  // Defer grouping restored steps until the fold opens unless their order relative to exposed cards is needed.
  const activeProcess = running || everOpen.current || blocks.some(b => b.type === 'steer' || isDelegation(b)
    || (b.type === 'tool_call' && hasProcessResult(b)));
  const prevItems = useRef<ProcessItem[] | undefined>(undefined);
  const items = useMemo(() => {
    if (!activeProcess) { prevItems.current = undefined; return EMPTY_ITEMS; }
    const next = groupProcess(blocks, prevItems.current);
    prevItems.current = next;
    return next;
  }, [activeProcess, blocks]);
  const continuing = continuingToolItem(items, running && turn.blocks.at(-1) === blocks.at(-1));
  const store = useProcessFolds(items, manual === undefined && keepProcess === 'off', live, following, memoryKey);
  const activity = liveActivity(turn, running && !open ? { blocks, replying } : undefined);
  const since = clockStart(turn);
  const CompletionIcon = turn.stop === 'cancelled' ? X : outcomeOf(turn) ? TriangleAlert : Check;
  // A plain-reply head retires straight from its Working look without flashing a Done check while the reply drains or fades.
  const showWorking = running || emptyProcess;
  const leadIcon = showWorking ? activity.lead : <CompletionIcon className="size-icon" strokeWidth={1.5} />;
  const label = showWorking ? activity.label : outcomeOf(turn) ?? t('turns.done');
  // A turn that rounds to 0s shows the bare Done label, matching the live counter that stays hidden for its first second
  const elapsed = !running && turn.startedAt !== undefined && turn.endedAt !== undefined && (since === undefined || turn.endedAt - since >= 500)
    ? elapsedDuration(turn)
    : undefined;
  // Cards between foldable sections keep their position in the DOM throughout a toggle.
  const prevParts = useRef<FoldPart[] | undefined>(undefined);
  const parts = useMemo(() => {
    if (!activeProcess) { prevParts.current = undefined; return EMPTY_PARTS; }
    const next = processParts(items, prevParts.current);
    prevParts.current = next;
    return next;
  }, [activeProcess, items]);
  const restoreFrom = running && open && following && quiet.current ? firstTailPart(parts) : undefined;
  // The reply retains the full prose gap under a card (chat.css).
  const isCard = (part: FoldPart | undefined) => part?.type === 'steer' || part?.type === 'result';
  const cardTail = open ? isCard(parts.at(-1)) : parts.some(isCard);
  // A steered prompt that ends what the fold shows reads as a prompt: the reply under it takes the message gap (chat.css).
  // Closed, only the non-items parts stay in view
  const steerTail = (open ? parts : parts.filter(part => part.type !== 'items')).at(-1)?.type === 'steer';
  // Only an open fold whose last part is an items panel actually renders `pb-1.5` (chat.css `[data-panel-tail]`).
  const panelTail = open && !retired && blocks.length > 0 && parts.at(-1)?.type === 'items';
  const firstPanel = parts.findIndex(part => part.type === 'items');
  const foldable = activeProcess ? firstPanel !== -1 : blocks.length > 0;
  // A fold opened by hand is read from its head; a working turn's, or one that mounts open, from its end too
  const bornOpen = useRef(open).current;
  const mounted = useRef(!retired);
  if (!retired) mounted.current = true;
  if (!mounted.current && blocks.length === 0) return null;
  const head = (
    <Collapsible.Trigger render={<Row as="button" interactive lead={leadIcon} title={(showWorking && activity.title) || label} className={showWorking ? surfaceVariants({ tone: 'status' }) : undefined} />}>
      <FoldCaption label={retired ? t('host.working') : label} target={activity.target} mono={activity.mono}
        shimmer={(running || (emptyProcess && live)) && activity.active} quiet={quiet.current || retired} />
      {elapsed && !retired && <span className="min-w-0 truncate text-fg-3" title={elapsed}>{elapsed}</span>}
      {/* The clock stops while the plan card waits on the user */}
      {running && !activity.quiet && since !== undefined && <LiveElapsed since={since} />}
      {foldable && <ChevronRight className={cn('size-3 shrink-0 self-center transition-transform', open && 'rotate-90')} strokeWidth={1.75} />}
    </Collapsible.Trigger>
  );
  return (
    <Collapsible.Root open={open} onOpenChange={toggle} className={cn(
      'group flex min-w-0 flex-col transition-[margin-bottom] duration-(--dur-open) ease-out',
      // The root is the reply stack's flex item; an inner margin cannot cancel its sibling gap.
      retired && blocks.length === 0 && '-mb-gap [transition-delay:var(--dur-open)]',
      quiet.current && 'transition-none',
    )} data-open={open || undefined} data-panel-tail={panelTail || undefined} data-card-tail={cardTail || undefined} data-steer-tail={steerTail || undefined} data-retired={retired || undefined} data-has-blocks={blocks.length > 0 || undefined} data-quiet={quiet.current || undefined} data-process-fold>
      {mounted.current && (
        // The clip reserves the head's hit area like the panel below; a flex column stretches the button to the full row
        <div inert={retired} data-fold-head className={cn('-mx-hit grid transition-[grid-template-rows,opacity] duration-(--dur-open) ease-out',
          retired ? 'grid-rows-[minmax(0,0fr)] opacity-0 [transition-delay:var(--dur-open),0s]' : 'grid-rows-[minmax(0,1fr)] opacity-100',
          quiet.current && 'transition-none')}>
          <div className="flex min-h-0 flex-col overflow-hidden px-hit"><EntranceOnce id="fold-head">{head}</EntranceOnce></div>
        </div>
      )}
      {blocks.length > 0 && (
        // The head keeps its status mark either way; the steps under it drop their icons with Appearance `stepIcons`
        <RowLeadsContext.Provider value={stepIcons === 'on'}>
          <AutoFoldContext.Provider value={store}>
            {activeProcess ? parts.map((part, i) => {
              // A steered prompt keeps the process prose gap open or closed: between two parts while they show, under
              // the head (or the previous card) once they have folded away
              if (part.type === 'steer') return (
                <div key={part.id} data-card-part className="flex min-w-0 flex-col pt-(--process-prose-gap)">
                  <EntranceOnce id={itemEntrance(part.id)}><SteeredMessage block={part.block} /></EntranceOnce>
                </div>
              );
              // The subagent rows of a delegation sit the same way: in the stream while the parts show, under the head
              // once they have folded away, and never as a fold of their own (each row enters by itself, as before)
              if (part.type === 'subagents') return (
                <div key={part.id} data-card-part className="flex min-w-0 flex-col pt-(--process-prose-gap)"><DelegatedSubagents ids={part.ids} /></div>
              );
              if (part.type === 'result') return (
                <div key={part.id} data-result-part className="min-w-0 pt-gap"><ToolResult block={part.block} /></div>
              );
              // The padding folds with its part: the prose gap after a card, the tail on the last. The first part gets none, so
              // the head and the first row stand one row pitch apart like the rows below them
              const partContinuing = continuing !== undefined && part.items.at(-1)?.id === continuing ? continuing : undefined;
              const body = (
                <div data-under-head={(!retired && i === 0) || undefined} className={cn(!retired && i > 0 && 'pt-(--process-prose-gap)', !retired && i === parts.length - 1 && 'pb-1.5')}>
                  <ProcessHistory>
                    <ProcessChunks items={part.items} open={open} tail={running || bornOpen} growing={running && i === parts.length - 1}
                      restore={restoreFrom === undefined ? undefined : i < restoreFrom ? 'above' : 'tail'} continuing={partContinuing} renderRows={ProcessChunkRows} />
                  </ProcessHistory>
                </div>
              );
              // Nested rows extend their hit area beyond the text column; the clip reserves the turn padding (wider than
              // the hit outset) so they keep their edges. The first part is the root's panel, the rest follow it
              return i === firstPanel
                ? <Collapsible.Panel key={part.id} className="-mx-pad [&>div]:px-pad">{body}</Collapsible.Panel>
                : <Collapsible.Section key={part.id} open={open} className="-mx-pad [&>div]:px-pad">{body}</Collapsible.Section>;
            }) : <Collapsible.Panel key={blockItemId(blocks[0]!, 0)} className="-mx-pad [&>div]:px-pad">{null}</Collapsible.Panel>}
          </AutoFoldContext.Provider>
        </RowLeadsContext.Provider>
      )}
    </Collapsible.Root>
  );
}, (prev, next) =>
  prev.blocks === next.blocks
  && prev.running === next.running
  && prev.replying === next.replying
  && prev.replyBusy === next.replyBusy
  // A trailing reply/approval seals the last tool phase without changing the process list itself.
  && (prev.turn.blocks.at(-1) === prev.blocks.at(-1)) === (next.turn.blocks.at(-1) === next.blocks.at(-1))
  && prev.hasTools === next.hasTools
  && prev.memoryKey === next.memoryKey
  && clockStart(prev.turn) === clockStart(next.turn)
  && prev.turn.startedAt === next.turn.startedAt
  && prev.turn.stop === next.turn.stop
  && prev.turn.endedAt === next.turn.endedAt
  && prev.turn.observation === next.turn.observation
  && prev.turn.retry === next.turn.retry
  && prev.turn.error === next.turn.error
  && waitState(prev.turn) === waitState(next.turn));

// The outer fold's close (--dur-close) and a frame or two: rows inside hold still until it has finished
const SETTLE_MS = 400;

// The folds of a turn's process items, by `foldStates`. When the turn's fold closes on its own the rows hold still
// until that close has run (`settle`); a manual toggle is remembered per row
function useProcessFolds(items: ProcessItem[], settle: boolean, live: boolean, following: boolean, memoryKey: string | undefined): AutoFoldStore {
  const { autoExpand } = useAppearance();
  const quiet = useContext(QuietEntranceContext);
  const [rows] = useState(() => new Map<string, boolean>());
  const [store] = useState(() => new AutoFoldStore(() => {}));
  store.toggle = (id, next) => {
    rows.set(id, next);
    store.set(id, next);
    if (memoryKey) rememberFold(`${memoryKey}:${id}`, next);
  };
  const [, wake] = useState(0);
  const doneAt = useRef<Map<string, number> | undefined>(undefined);
  const held = useRef<ReadonlySet<string>>(EMPTY_SET);
  const settleUntil = useRef(0);
  const wasLive = useRef(live);
  const now = performance.now();
  if (wasLive.current && !live && settle && !quiet.current) settleUntil.current = now + SETTLE_MS;
  wasLive.current = live;
  const running = live || now < settleUntil.current;
  // Finished items restored on mount or catch-up are long done, not fresh work to open and close after a dwell.
  const first = doneAt.current === undefined || quiet.current;
  const { folds, open, wake: due } = foldStates({
    items, now, live: running, autoExpand: autoExpand === 'on', following, doneAt: doneAt.current ??= new Map(), first, held: held.current,
    manual: id => rows.get(id) ?? (memoryKey ? rememberedFold(`${memoryKey}:${id}`) : undefined),
  });
  const next = running && !live ? Math.min(due, settleUntil.current) : due;
  held.current = open;
  // Written before the rows render; rows that skip rendering (memoized on their block) hear it after commit
  store.write(folds);
  useLayoutEffect(() => store.notify());
  useEffect(() => {
    if (next === Infinity) return;
    const timer = setTimeout(() => wake(n => n + 1), Math.max(0, next - performance.now()));
    return () => clearTimeout(timer);
  }, [next]);
  return store;
}

const ProcessChunkRows = memo(function ProcessChunkRows({ items, continuing }: { items: ProcessItem[]; continuing?: string }) {
  useLocale();
  return <ProcessBlocks items={items} continuing={continuing} externalResult />;
});

const ProcessRow = memo(function ProcessRow({ item, lazy, continuing, externalResult }: {
  item: ProcessItem;
  lazy: boolean;
  continuing: boolean;
  externalResult?: boolean;
}) {
  useLocale();
  return (
    <EntranceOnce id={itemEntrance(item.id)}>
      <LazyPanelContext.Provider value={lazy || itemSettled(item)}>
        <AutoFoldItem id={item.id}>{item.type === 'group'
          ? item.kind === 'read' ? <ToolCall block={item.blocks[0]!} grouped readGroup={item.blocks} continuing={continuing} />
            : <ToolGroup kind={item.kind} blocks={item.blocks} continuing={continuing} />
          : item.block.type === 'tool_call' ? <ToolCall block={item.block} grouped continuing={continuing} externalResult={externalResult} />
          : item.block.type === 'text' ? <Prose block={item.block} />
          : <LineBlock block={item.block} />}</AutoFoldItem>
      </LazyPanelContext.Provider>
    </EntranceOnce>
  );
});

// Process details retain static icons; only the currently running verb shimmers. Each item enters once under its
// own id at the list level, whatever row component draws it: a single call that becomes a group keeps its first
// call's id, and a remounted transcript replays nothing. Unkeyed blocks take their transcript position
// A finished item mounts its fold bodies only while open, in a live turn too: only what still streams keeps a closed
// body mounted (a 700-block live turn held ~35k nodes, 9k with this)
function ProcessBlocks({ blocks, items, continuing, externalResult }: { blocks?: AgentBlock[]; items?: ProcessItem[]; continuing?: string; externalResult?: boolean }) {
  const lazy = useContext(LazyPanelContext);
  return (items ?? groupProcess(blocks!)).map(item => (
    <ProcessRow key={item.id} item={item} lazy={lazy} continuing={item.id === continuing} externalResult={externalResult} />
  ));
}

const LineBlock = memo(function LineBlock({ block }: { block: AgentBlock }) {
  useLocale();
  if (block.type === 'notice') return <NoticeRow block={block} />;
  if (block.type === 'goal') return <GoalRow block={block} />;
  if (block.type === 'thought') return <Thought block={block} />;
  if (block.type === 'plan') return <Plan block={block} />;
  if (block.type === 'tool_call') return <ToolCall block={block} />;
  if (block.type === 'compaction') return <Compaction block={block} />;
  if (block.type === 'steer') return <SteeredMessage block={block} />;
  if (block.type === 'image') return <AgentImage image={block} />;
  // The open card is pinned above the composer by the shell; only a resolved one has a place in the message
  if (block.type === 'question') return block.outcome ? <QuestionRecord block={block} /> : null;
  return null;
});

// Context compaction is an action row like a tool call: same lead slot (the context panel's compact icon), and the
// live status shimmers in place until the agent reports the outcome, while the icon's four arrows keep pushing inward. The host turns structured compaction_update and
// adapter prose (rust `compaction_text`) into the same block, so every agent shares this one presentation.
export function Compaction({ block }: { block: CompactionBlock }) {
  const row = useRef<HTMLElement>(null);
  const phase = useCompactionPhase(block, row);
  // A completion still waiting for the arrows' rest beat keeps the running look, so label and icon change together
  const running = block.status === 'in_progress' || phase === 'finishing';
  const label = running ? t('turns.compacting') : block.status === 'completed' ? t('turns.compacted') : block.status === 'failed' ? t('turns.compactFailed') : t('turns.compactCancelled');
  const Icon = block.status === 'failed' ? TriangleAlert : Shrink;
  return (
    <Row ref={row} tone="action" className={cn(phase === 'settling' && 'compaction-settle')} lead={<Icon className={cn('size-icon', running && 'compacting-icon')} strokeWidth={1.5} />}>
      <RowLabel shimmer={running}>{label}</RowLabel>
      {block.status === 'failed' && block.error && <RowTarget className="text-fg-3">{block.error}</RowTarget>}
    </Row>
  );
}

// Compaction ids seen running in this webview. Kept at module level because the row may remount between the running
// and the completed render (the turn's process grouping changes when it ends), and a component ref would lose it.
const compactingSeen = new Set<string>();
// `acp-compact-in` timing in motion.css: one 1.4 s cycle, the last arrow (0.36 s delay) back at rest from 1.2 s in,
// so every arrow sits at rest from 1.2 s to the cycle's end. The settle starts there and from that rest pose.
const COMPACTING_CYCLE_MS = 1400;
const COMPACTING_REST_MS = 1200;
// `compaction-settle` length, after which the class is dropped again
const COMPACTION_SETTLE_MS = 900;

type CompactionPhase = 'idle' | 'finishing' | 'settling';

// Drives the completion beat of a compaction watched while running: `finishing` lets the running loop play on until
// all four arrows are at rest, then `settling` clamps them shut once. Restored history (never seen running) stays
// `idle`, and the id leaves the set on its first settle, so a later remount does not replay it. The class is removed
// afterwards: a hidden webview restarts every CSS animation when it is shown again.
function useCompactionPhase(block: CompactionBlock, row: RefObject<HTMLElement | null>): CompactionPhase {
  const [phase, setPhase] = useState<CompactionPhase>('idle');
  useLayoutEffect(() => {
    if (block.status === 'in_progress') { compactingSeen.add(block.id); return; }
    if (!compactingSeen.delete(block.id) || block.status !== 'completed') return;
    // The running loop on this element, if it survived to here (absent after a remount or with motion off)
    const loop = row.current?.querySelector('.compacting-icon path')?.getAnimations()[0];
    const at = typeof loop?.currentTime === 'number' ? loop.currentTime % COMPACTING_CYCLE_MS : undefined;
    const wait = at === undefined || at >= COMPACTING_REST_MS ? 0 : COMPACTING_REST_MS - at;
    setPhase(wait ? 'finishing' : 'settling');
    const timers = [
      setTimeout(() => setPhase('settling'), wait),
      setTimeout(() => setPhase('idle'), wait + COMPACTION_SETTLE_MS),
    ];
    return () => timers.forEach(clearTimeout);
  }, [block.id, block.status, row]);
  return phase;
}

function Block({ block, onPermission }: { block: AgentBlock; onPermission: OnPermission }) {
  if (block.type === 'text') return <Prose block={block} />;
  if (block.type === 'steer') return <SteeredMessage block={block} />;
  if (block.type === 'permission') return block.planId ? null : <Permission block={block} onChoose={id => onPermission(block.id, id)} />;
  return <LineBlock block={block} />;
}
