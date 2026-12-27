import { memo, useContext, useState, type ReactNode } from 'react';
import { Clock, MessagesSquare, MousePointerClick, Terminal } from 'lucide-react';
import { splitSessionTarget } from '@acpira/shared/sessionLinks';
import { toolImages } from '@acpira/shared/imageTools';
import type { ToolCallBlock } from '@acpira/shared/transcript';
import { Collapsible } from '../ui/Collapsible';
import { Disclosure, DisclosureRow } from '../ui/Disclosure';
import { EntranceOnce, Row, RowTarget } from '../ui/Row';
import { Shimmer } from '../ui/Shimmer';
import { t, useLocale } from '../i18n';
import { TOOL_ICON } from './icons';
import { DiffBlock } from '../markdown/CodeBlock';
import { ToolOutput } from './Terminal';
import { Aside, ComputerSteps, DiffStat, FileRef, ResultList } from './ToolCall';
import { sessionReadLabel, toolVerb } from './folding';
import { ToolLabel } from './ToolLabel';
import { SessionTitleContext } from '../markdown/fileLinks';
import { diffIndex, toolFiles, visibleToolContents } from './toolDetails';
import { useAutoFold } from './autoFold';
import { CommandOutcome } from './CommandOutcome';
import { commandDuration } from './commandDuration';
import { useLiveClock } from './TurnClock';
import { computerApp, computerEntryLabel, computerIcon } from './computerTools';
import { diffStatOf, editEntries, editReference, editSpan, fileName, filePath, groupNames, itemEntrance, sessionEntries, type GroupKind, type SessionEntry } from './processGroups';

const live = (block: ToolCallBlock) => block.status === 'pending' || block.status === 'in_progress';

// The files a head names: two by name, the rest as a count
function namesLabel(names: string[]): string {
  const sep = t('turns.nameSep');
  return names.length <= 2 ? names.join(sep) : t('turns.groupFiles', { names: names.slice(0, 2).join(sep), n: names.length });
}

// A run of consecutive reads, edits or session reads under one head: the verb, the files (sessions) it touched, an edit
// run's total change. A wait group is the checks of one background command: the head names the command, the body
// stacks what each check printed. A session group reads one session: the head names it and counts the turns read in the same text a
// read group counts its files with, one entry per turn.
// Entries hang on the head's rail; each takes its first call's entrance identity, so the row that was a single call
// before the group formed keeps still. The grouping array is rebuilt on every render, so compare its members
export const ToolGroup = memo(function ToolGroup({ kind, blocks, continuing = false }: { kind: GroupKind; blocks: ToolCallBlock[]; continuing?: boolean }) {
  // memo keeps a row from rendering again; the locale context still reaches it after a language change
  useLocale();
  const fold = useAutoFold();
  const current = [...blocks].reverse().find(live) ?? blocks.at(-1)!;
  const lead = useLead(kind, kind === 'wait' && current.targetMono === false);
  const titleOf = useContext(SessionTitleContext);
  const session = kind === 'session' ? splitSessionTarget(blocks[0]!.target).id : undefined;
  const names = kind === 'session' ? (session ? [titleOf?.(session) ?? session] : []) : kind === 'wait' || kind === 'computer' ? [] : groupNames(blocks);
  const stat = kind === 'edit' ? diffStatOf(blocks) : undefined;
  const reads = kind === 'session' ? sessionEntries(blocks) : undefined;
  // The count holds only when every turn read is listed; an open or long range leaves it out
  const turns = reads && reads.entries.every(e => e.read.type === 'turns' || e.read.type === 'outline') ? reads.turns : 0;
  const waitText = kind === 'wait' ? waitOutput(blocks) : '';
  const body = kind === 'wait' ? waitText && <ToolOutput block={blocks.at(-1)!} text={waitText} /> : <div className="tool-results flex flex-col">{kind === 'computer'
    ? blocks.map(block => <EntranceOnce key={block.id} id={itemEntrance(block.id)}><ComputerEntry block={block} /></EntranceOnce>)
    : kind === 'read'
    ? blocks.map(block => <EntranceOnce key={block.id} id={itemEntrance(block.id)}><ReadEntry block={block} /></EntranceOnce>)
    : kind === 'session'
      ? reads!.entries.map(entry => <EntranceOnce key={entry.key} id={`${itemEntrance(entry.blocks[0]!.id)}:${entry.key}`}><SessionReadEntry entry={entry} /></EntranceOnce>)
      : editEntries(blocks).map(entry => <EntranceOnce key={entry.key} id={itemEntrance(entry.blocks[0]!.id)}><EditEntry blocks={entry.blocks} /></EntranceOnce>)}
  </div>;
  // A wait group ends its head like a single check's row: the current check's outcome and the time spent checking
  const trailing = kind === 'wait' ? <WaitOutcome blocks={blocks} current={current} /> : stat && <DiffStat {...stat} />;
  const label = <>
    {/* A computer run reads as work on the app whichever call is current: 正在操作 记事本 */}
    <ToolLabel block={kind === 'computer' ? { ...current, verbKey: 'verb.computerAct' } : current} continuing={continuing} />
    {kind === 'wait' && current.target && <RowTarget mono={current.targetMono !== false}>{current.target}</RowTarget>}
    {kind === 'computer' && (() => {
      const app = computerApp(current);
      return <span className="flex min-w-0 items-baseline gap-1">{app && <RowTarget>{app}</RowTarget>}<Aside>{t('computer.steps', { n: blocks.length })}</Aside></span>;
    })()}
    {turns > 0 ? <TurnsTarget title={names[0]!} n={turns} /> : names.length > 0 && <RowTarget mono={kind !== 'session'}>{namesLabel(names)}</RowTarget>}
  </>;
  // Entries follow the head directly, so the head and its first entry keep the entries' own rhythm. Its calls' ids ride on a
  // box-less wrapper, so the context report lights the group for any of them (chat/reportLink.ts).
  // Checks that printed nothing have nothing to open: the head stays a plain row instead of a disclosure with an empty body
  return (
    <div data-calls={blocks.map(b => b.id).join(' ')} className="contents">{kind === 'wait' && !waitText
      ? <Row tone="action" lead={lead} trailing={trailing}>{label}</Row>
      : <Disclosure className="action-details" bodyClassName="pt-0" tone="action" lead={lead} trailing={trailing}
          indent={kind === 'wait'} rail={kind === 'wait' ? 'body' : kind === 'read' ? 'files' : 'rows'} open={fold?.open} onToggle={fold?.onToggle} body={body}>{label}</Disclosure>}
    </div>
  );
}, (a, b) => a.kind === b.kind && a.continuing === b.continuing && a.blocks.length === b.blocks.length && a.blocks.every((block, i) => block === b.blocks[i]));

// A session group's head text, "<title> 中的 3 段对话" in the read group's colour and wording: only the title truncates,
// so a long title never hides the count
const TITLE_SLOT = '\u0000';

function TurnsTarget({ title, n }: { title: string; n: number }) {
  const [before = '', after = ''] = t('turns.groupTurns', { title: TITLE_SLOT, n }).split(TITLE_SLOT);
  return <span className="flex min-w-0 items-baseline">
    <RowTarget>{before}{title}</RowTarget>
    <RowTarget className="shrink-0 whitespace-pre">{after}</RowTarget>
  </span>;
}

function useLead(kind: GroupKind, timer = false) {
  const Icon = kind === 'session' ? MessagesSquare : kind === 'wait' ? (timer ? Clock : Terminal) : kind === 'computer' ? MousePointerClick : TOOL_ICON[kind];
  return <Icon className="size-icon" strokeWidth={1.5} />;
}

// A read in a group: its file references, or the target while the call has none yet
function ReadEntry({ block }: { block: ToolCallBlock }) {
  const lead = useLead('read');
  const files = toolFiles(block);
  if (files.length) return <ResultList items={files} kind="read" rail={false} images={toolImages(block)} />;
  return <Row tone="action" dense lead={lead}><RowTarget mono className="text-fg-2"><Shimmer active={live(block)}>{block.target ?? toolVerb(block)}</Shimmer></RowTarget></Row>;
}

// One call of a computer run: what it did, under its own icon
function ComputerEntry({ block }: { block: ToolCallBlock }) {
  const Icon = computerIcon(block);
  return <Row tone="action" dense lead={<Icon className="size-icon" strokeWidth={1.5} />}>
    <RowTarget className="text-fg-2"><Shimmer active={live(block)}>{computerEntryLabel(block) ?? <ComputerSteps block={block} />}</Shimmer></RowTarget>
  </Row>;
}

// A wait group's body: what the checks printed, in call order, as one output card like a single command's, since each
// check returns only what is new since the last one
function waitOutput(blocks: ToolCallBlock[]): string {
  return blocks.flatMap(block => visibleToolContents(block).flatMap(item => item.type === 'text' && item.text.trim() ? [item.text.trimEnd()] : [])).join('\n');
}

// A wait group's outcome: the current check's ✓ / ✗ and the span from the first check's start to the last one's end,
// ticking in whole seconds while a check runs. Without host timestamps only the glyph shows
function WaitOutcome({ blocks, current }: { blocks: ToolCallBlock[]; current: ToolCallBlock }) {
  const startedAt = blocks[0]!.startedAt;
  const running = live(current) && current.observation !== 'unknown';
  const now = useLiveClock(running ? startedAt : undefined, blocks[0]!.id);
  const endedAt = running ? undefined : blocks.at(-1)!.endedAt;
  const duration = startedAt === undefined ? undefined
    : endedAt !== undefined ? commandDuration(endedAt - startedAt)
      : running ? commandDuration(now - startedAt, true) : undefined;
  return <CommandOutcome status={current.status} duration={duration} />;
}

// One entry of a session group: a turn, the outline, or an open / long range; one format for every entry
function SessionReadEntry({ entry }: { entry: SessionEntry }) {
  const lead = useLead('session');
  return <Row tone="action" dense lead={lead}>
    <RowTarget className="text-fg-2"><Shimmer active={entry.blocks.some(live)}>{sessionReadLabel(entry.read)}</Shimmer></RowTarget>
  </Row>;
}

// One file of an edit group: its first to last changed line and total change; the diffs open only on a click
function EditEntry({ blocks }: { blocks: ToolCallBlock[] }) {
  const lead = useLead('edit');
  const stat = diffStatOf(blocks);
  const span = editSpan(blocks);
  const file = editReference(blocks);
  const items = blocks.flatMap(block => visibleToolContents(block).map((item, i, all) => ({ block, item, nth: diffIndex(all, i) })))
    .filter(({ item }) => item.type === 'diff' || item.type === 'text');
  const target = <RowTarget mono className="text-fg-2"><Shimmer active={blocks.some(live)}>{fileName(blocks[0]!)}</Shimmer></RowTarget>;
  const label = file ? <FileRef hit={file.path} line={file.line} aside={span}>{target}</FileRef> : <span className="flex min-w-0 items-baseline gap-1">
    {target}
    {span && <Aside>{span}</Aside>}
  </span>;
  const trailing = stat && <DiffStat {...stat} />;
  if (!items.length) return <Row tone="action" dense lead={lead} trailing={trailing} title={filePath(blocks[0]!)}>{label}</Row>;
  return <EntryFold independentAction={!!file} lead={lead} trailing={trailing} body={<div className="flex flex-col gap-gap">{items.map(({ block, item, nth }, i) => item.type === 'diff'
    ? <DiffBlock key={i} lines={item.lines} source={item.source} path={item.source?.path ?? filePath(block)} locate={{ toolCallId: block.id, nth }} />
    : item.type === 'text' && <ToolOutput key={i} block={block} text={item.text} />)}</div>}>{label}</EntryFold>;
}

// An expandable entry with no rail root of its own, so the group's rail keeps running through its icon
function EntryFold({ lead, trailing, body, children, independentAction }: { lead?: ReactNode; trailing?: ReactNode; body: ReactNode; children: ReactNode; independentAction?: boolean }) {
  const [open, setOpen] = useState(false);
  return <Collapsible.Root open={open} onOpenChange={setOpen} render={<div className="group flex min-w-0 flex-col" data-open={open || undefined} />}>
    <DisclosureRow independentAction={independentAction} tone="action" dense lead={lead} trailing={trailing}>{children}</DisclosureRow>
    <Collapsible.Panel className="-mx-hit [&>div]:px-hit"><div className="pt-1 pb-1.5">{body}</div></Collapsible.Panel>
  </Collapsible.Root>;
}
