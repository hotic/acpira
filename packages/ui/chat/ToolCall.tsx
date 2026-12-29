import { FileText, Globe, Square } from 'lucide-react';
import { memo, useContext, useState, type ReactNode } from 'react';
import type { AsyncTaskInfo, AsyncTaskState, ImageRef, ToolCallBlock } from '@acpira/shared/transcript';
import type { MsgKey } from '@acpira/shared/i18n/core';
import { imageMimeOf } from '@acpira/shared/attachments';
import { toolTodoEntries } from '@acpira/shared/todoTools';
import { isImageGenTool, isImageResultBlock, isShowVideoTool, isShowWidgetTool, toolImages, toolTexts } from '@acpira/shared/imageTools';
import { useAppearance } from '../appearance';
import { LazyPanelContext } from '../ui/Collapsible';
import { Disclosure } from '../ui/Disclosure';
import { EntranceOnce, Row, RowEntranceContext, RowTarget } from '../ui/Row';
import { cn } from '../ui/cn';
import { Shimmer } from '../ui/Shimmer';
import { IconButton } from '../ui/Button';
import { t, useLocale } from '../i18n';
import { toolIcon } from './icons';
import { PlanDetails } from './Plan';
import { CodeSurface, DiffBlock } from '../markdown/CodeBlock';
import { AgentImage } from '../markdown/AgentImage';
import { FileMenu } from '../markdown/ImageMenu';
import { GeneratedImages } from './GeneratedImage';
import { ShownWidget } from './AgentWidget';
import { ShownVideos } from './AgentVideo';
import { TerminalOutput, ToolOutput } from './Terminal';
import { clampTarget, isSkillTool, isWorkflowRun, toolTarget, toolVerb } from './folding';
import { computerApp, computerNote, computerStepParts, computerSteps, isComputerTool } from './computerTools';
import { namesLabel, ToolLabel } from './ToolLabel';
import { AsyncTaskStopContext, CommandStopContext, OpenToolFileContext, SessionTitleContext, SkillDescriptionContext, ToolFileActionsContext, WorkflowProgressContext } from '../markdown/fileLinks';
import { isSessionTool, splitSessionTarget } from '@acpira/shared/sessionLinks';
import { compactTokens } from './goalText';
import { diffIndex, fileReference, rowImage, splitHit, toolFiles, visibleToolContents } from './toolDetails';
import { useToolSeconds } from './useToolSeconds';
import { CommandOutcome } from './CommandOutcome';
import { commandDuration } from './commandDuration';
import { formatScheduleMeta, isScheduleTool } from './scheduleTime';
import { RecyclePauseContext } from './exchangeRecycle';
import { useAutoFold } from './autoFold';
import { editReference, editSpan, groupNames, itemEntrance } from './processGroups';

export { OpenToolFileContext } from '../markdown/fileLinks';

// One tool call = one expandable row, command execution included (the row names the program, the card below holds the full command and its output).
// Three modes: text only / with icon / icon + meta. No Orb while running: icon mode uses the same static icon as the completed state, with the verb shimmering.
// Bodies (diff / list) are not indented — they align with the row's left edge, like Codex; a command card is indented to the label
// column and hangs from the row icon on a connected rail
// Memoized on the block reference: a live turn re-renders on every chunk, and only the tool that changed should pay for it.
// The rows enter once per tool id: the branch below changes shape as the call progresses, and a remount must not replay it.
// The id rides on a box-less wrapper for the context report to find the row by (chat/reportLink.ts)
export const ToolCall = memo(function ToolCall({ block, readGroup, grouped = false, continuing = false, externalResult = false }: {
  block: ToolCallBlock; readGroup?: ToolCallBlock[]; grouped?: boolean; continuing?: boolean; externalResult?: boolean;
}) {
  // memo keeps a row from rendering again; the locale context still reaches it after a language change
  useLocale();
  const calls = readGroup ? readGroup.map(b => b.id).join(' ') : block.id;
  return <div ref={block.kind === 'read' ? markReadEntrance : undefined} data-calls={calls} data-row-card={(!externalResult && rowCard(block)) || undefined} className="contents">
    <EntranceOnce id={`${block.id}:tool`}><ToolCallRows block={block} readGroup={readGroup} grouped={grouped} continuing={continuing} externalResult={externalResult} /></EntranceOnce>
  </div>;
});

// Refs run after the commit has inserted its siblings. Mark only the tool already following this
// new list, so a later stream update never waits for an earlier entrance to finish.
function markReadEntrance(call: HTMLDivElement | null) {
  const list = call?.firstElementChild;
  if (!call || !list?.matches('.read-list[data-open]') || !list.querySelector(':scope > .process-row-enter')) return;
  call.dataset.readEnter = list.classList.contains('read-group') ? 'group' : 'list';
  const next = call.nextElementSibling;
  if (next?.hasAttribute('data-calls')) next.setAttribute('data-after-read', '');
}

// A row whose result card hangs under it (generated or shown images, a video, a widget): the item after it stands a
// prose gap off the card (chat.css [data-row-card]).
const rowCard = (block: ToolCallBlock) => block.status === 'completed' && isImageResultBlock(block);

export function ToolResult({ block }: { block: ToolCallBlock }) {
  if (isShowWidgetTool(block)) return <ShownWidget block={block} />;
  if (isShowVideoTool(block)) return <ShownVideos block={block} />;
  return <GeneratedImages block={block} />;
}

function ToolCallRows({ block, readGroup, grouped, continuing, externalResult }: { block: ToolCallBlock; readGroup?: ToolCallBlock[]; grouped: boolean; continuing: boolean; externalResult: boolean }) {
  const { toolLine, toolInput } = useAppearance();
  const running = block.status === 'in_progress' && block.observation !== 'unknown';
  const execute = block.kind === 'execute';
  const mcp = !!block.mcpServer && !block.verbKey;
  const timed = execute || mcp;
  const seconds = useToolSeconds(block);
  // A shell command the agent handed over verbatim: the row shows it on one line (truncated to the row), the card wraps it whole.
  // Title-derived targets may be prose, and background wait / kill rows name another command, so both stay on the row
  const command = execute && block.targetMono && !block.verbKey && block.target?.trim() ? clampTarget(block.target) : undefined;
  // Compact JSON arguments shown at the top of an expanded MCP card only when the user opts in under Appearance > Process
  const mcpInput = mcp && toolInput === 'on' && block.toolInput?.trim() ? block.toolInput.trimEnd() : undefined;
  const files = toolFiles(block);
  const images = block.kind === 'read' ? toolImages(block) : undefined;
  const visibleContent = visibleToolContents(block);
  const Icon = toolIcon(block);
  const todos = toolTodoEntries(block);
  const fold = useAutoFold();

  const lead = <Icon className="size-icon" strokeWidth={1.5} />;

  // An AIR async task owns this row while it runs: the state tag replaces the generic status icon, and
  // a stoppable task gets a stop button that posts _session/async_task/stop through the host
  const task = block.asyncTask;
  const workflow = isWorkflowRun(block);
  const stopTask = useContext(AsyncTaskStopContext);
  const live = task !== undefined && (task.state === 'running' || task.state === 'paused');
  const stoppable = live && task.canStop && task.stopRequested !== true && stopTask !== undefined;
  const taskTag = task && (
    <span className={cn('inline-flex shrink-0 items-center gap-1 whitespace-nowrap',
      task.state === 'failed' ? 'text-danger' : task.state === 'completed' ? 'text-ok' : 'text-fg-3')}>
      {task.stopRequested ? t('asyncTask.stopping') : t(TASK_STATE_KEY[task.state])}
      {workflow && live && <WorkflowCount taskId={task.id} />}
    </span>
  );
  const taskStop = stoppable && (
    // Small variant: inside process rows --ctl-sm equals the row height, so the hover square never outgrows the line
    <IconButton
      size="sm"
      aria-label={t('asyncTask.stop')}
      title={t('asyncTask.stop')}
      className="-mr-1 [&_svg]:size-3"
      onClick={e => { e.stopPropagation(); stopTask(task.id); }}
    >
      <Square strokeWidth={1.5} />
    </IconButton>
  );

  // A command still running gets the same stop square: it ends that command's process and the turn goes on. Hidden
  // once pressed, until the row settles, so a second press has nothing to land on
  const stopCommand = useContext(CommandStopContext);
  const [commandStopped, setCommandStopped] = useState(false);
  const commandStop = command && running && !task && stopCommand !== undefined && !commandStopped && (
    <IconButton
      size="sm"
      aria-label={t('command.stop')}
      title={t('command.stop')}
      className="[&_svg]:size-3"
      onClick={e => { e.stopPropagation(); setCommandStopped(true); stopCommand(block.id); }}
    >
      <Square strokeWidth={1.5} />
    </IconButton>
  );

  // The diff stat is not decoration — every harness shows it — so it escapes the toolLine axis; 'rich' adds the rest of the meta
  const stat = block.diffStat && <DiffStat {...block.diffStat} />;
  // Schedule rows align their timer / cadence into the same right-hand time track as command durations
  const scheduleMeta = isScheduleTool(block) && block.meta ? formatScheduleMeta(block.meta) : undefined;
  const scheduleTag = scheduleMeta && (
    <span className={cn(scheduleMeta.mono && 'font-mono text-mono')} title={scheduleMeta.text !== scheduleMeta.raw ? scheduleMeta.raw : undefined}>
      {scheduleMeta.text}
    </span>
  );
  // Commands always end their row with the outcome and run time; an async task's state tag stands in for the glyph.
  // A live command ticks in whole seconds, a finished one reads its host timestamps, and no timer means no duration
  const duration = seconds === undefined ? undefined
    : block.startedAt !== undefined && block.endedAt !== undefined ? commandDuration(block.endedAt - block.startedAt)
      : commandDuration(seconds * 1000, true);
  const trailing = timed
    ? <>
        {toolLine === 'rich' && block.meta && <span>{block.meta}</span>}
        {taskTag}
        {taskStop}
        <CommandOutcome status={block.status} duration={duration} glyph={!task} stop={commandStop} />
      </>
    : toolLine === 'rich'
      ? <>
          {stat || scheduleTag || (block.meta && <span>{block.meta}</span>)}
          {taskTag}
          {taskStop}
          <CommandOutcome status={block.status} />
        </>
      : (stat || scheduleTag || taskTag || taskStop ? <>{stat}{scheduleTag}{taskTag}{taskStop}</> : undefined);

  // An edit names where it landed, first to last changed line, the way a read names its range
  const span = block.kind === 'edit' ? editSpan([block]) : undefined;
  const editFile = block.kind === 'edit' ? editReference([block]) : undefined;
  const targetName = toolTarget(block);
  const target = isSessionTool(block) ? <SessionToolTarget block={block} /> : isSkillTool(block) ? <SkillTarget block={block} />
    : isComputerTool(block) ? <ComputerTarget block={block} /> : mcp ? <McpTarget block={block} /> : <RowTarget mono={block.targetMono}>{targetName}</RowTarget>;
  const label = <>
    <ToolLabel block={block} continuing={continuing} />
    {command
      ? <RowTarget mono>{command}</RowTarget>
      : (targetName || mcp) && !(block.kind === 'read' && files.length) && (editFile
        ? <FileRef hit={editFile.path} line={editFile.line} aside={span}>{target}</FileRef>
        : span ? <span className="flex min-w-0 items-baseline gap-1">{target}<Aside>{span}</Aside></span> : target)}
  </>;
  if (readGroup) {
    const current = [...readGroup].reverse().find(b => b.status === 'pending' || b.status === 'in_progress') ?? readGroup.at(-1)!;
    const names = groupNames(readGroup);
    return <Disclosure className="action-details read-list read-group" tone="action" lead={<FileText className="size-icon" strokeWidth={1.5} />}
      indent={false} rail="files" open={fold?.open} onToggle={fold?.onToggle}
      body={open => <ReadFiles block={block} group={readGroup} open={open} />}>
      <ToolLabel block={current} continuing={continuing} />
      {names.length > 0 && <RowTarget mono>{namesLabel(names)}</RowTarget>}
    </Disclosure>;
  }
  if (todos !== undefined) return <PlanDetails entries={todos} label={label} trailing={trailing} />;
  // A skill load is one row naming the skill; only a failure opens to its message below
  if (isSkillTool(block) && !(block.status === 'failed' && visibleContent.length)) return <Row tone="action" lead={lead} trailing={trailing}>{label}</Row>;
  // Image generation's revised prompt opens on demand. The show tools' receipts are for the model only.
  const result: boolean = isImageResultBlock(block);
  if (result && !(isShowVideoTool(block) && block.status === 'failed')) {
    const text = isImageGenTool(block) && toolTexts(block);
    const row = text
      ? <Disclosure className="action-details" tone="action" lead={lead} trailing={trailing} indent={false} rail={false}
          body={<CodeSurface className="text-fg-2 whitespace-pre-wrap">{text}</CodeSurface>}>{label}</Disclosure>
      : <Row tone="action" lead={lead} trailing={trailing}>{label}</Row>;
    return externalResult ? row : <div className="flex flex-col gap-gap">{row}<ToolResult block={block} /></div>;
  }
  // A Claude workflow run: the launch receipt is written for the model (transcript dir, resume instructions), so the row
  // opens to the run's own report instead; its agents are the subagent rows after the turn's content
  if (task && workflow) {
    const script = workflowScript(block);
    return hasTaskMeta(task, script)
      ? <Disclosure className="action-details" bodyClassName="pt-gap-half" tone="action" lead={lead} trailing={trailing}
          open={fold?.open} onToggle={fold?.onToggle} body={<TaskMeta task={task} script={script} />}>{label}</Disclosure>
      : <Row tone="action" lead={lead} trailing={trailing}>{label}</Row>;
  }
  // Search hits open on demand; read references remain visible inside the process.
  if (files.length && block.kind === 'search') return (
    <Disclosure className="action-details" tone="action" lead={lead} trailing={trailing} indent={false} rail="files" open={fold?.open} onToggle={fold?.onToggle}
      body={<ResultList items={files} kind={block.kind} />}>
      {label}
    </Disclosure>
  );
  // A read of one file is one row: the verb, then the file reference with its range
  if (files.length === 1 && block.kind === 'read') {
    const { main, aside } = splitHit(files[0]!);
    return <Row tone="action" lead={lead} trailing={trailing} title={files[0]}>
      {label}<FileRef hit={files[0]!} aside={aside} image={images?.[0]}><RowTarget mono className="text-fg-2">{main}</RowTarget></FileRef>
    </Row>;
  }
  // Read and search responses expose references only, including failures and empty results.
  if (files.length) return (
    <Disclosure className="action-details read-list" tone="action" lead={lead} trailing={trailing} fixedOpen
      indent={false} rail="files" body={<ReadFiles block={block} open />}>{label}</Disclosure>
  );
  // File-less responses must not fall through to the generic raw-output disclosure. A verbatim command is the exception
  // to the no-content rule: its card already holds the command, so a running one opens before any output arrives and
  // the output streams into the open card (the process fold's auto-open relies on this too)
  if (block.kind === 'read' || block.kind === 'search' || (block.kind === 'edit' && !visibleContent.length && !task)
    || (grouped && !block.content && !command && !mcpInput)) return <Row tone="action" lead={lead} trailing={trailing}>{label}</Row>;

  // Opening a process fold reveals action rows; outputs only expand on an explicit click.
  // A command card sits in the label column on the row's rail; the space after it stays outside the rail so the end dot meets the card.
  // A tool that returned only text (or an MCP call showing its input JSON) gets the same card; diffs, lists and images stay full width
  const lazyEdit = block.kind === 'edit' && !task;
  if (execute || (mcpInput && !visibleContent.length) || (visibleContent.length && visibleContent.every(item => item.type === 'text'))) {
    const row = (
      <Disclosure independentAction={!!editFile} className="action-details data-open:mb-command-after" bodyClassName="pt-gap-half" tone="action" lead={lead} trailing={trailing} defaultOpen={execute && !grouped && running}
        open={fold?.open} onToggle={fold?.onToggle}
        body={() => <><TaskMeta task={block.asyncTask} /><ToolBody block={block} items={visibleContent} command={command} input={mcpInput} /></>}>
        {label}
      </Disclosure>
    );
    return lazyEdit ? <LazyPanelContext.Provider value={true}>{row}</LazyPanelContext.Provider> : row;
  }
  const row = (
    <Disclosure independentAction={!!editFile} className="action-details" tone="action" lead={lead} trailing={trailing} indent={false} rail={block.content?.type === 'list' ? 'rows' : false} open={fold?.open} onToggle={fold?.onToggle}
      body={() => <><TaskMeta task={block.asyncTask} /><ToolBody block={block} items={visibleContent} input={mcpInput} /></>}>
      {label}
    </Disclosure>
  );
  return lazyEdit ? <LazyPanelContext.Provider value={true}>{row}</LazyPanelContext.Provider> : row;
}

// A multi-file read and the group it becomes share one panel. Keep its last visible contents while it
// closes: adding the next call to a shrinking grid would kick the rows below it down before they rise.
function ReadFiles({ block, group, open }: { block: ToolCallBlock; group?: ToolCallBlock[]; open: boolean }) {
  const content = group ?? block;
  const [fromSingle] = useState(!group);
  const [shown, setShown] = useState(open ? content : null);
  if (open && shown !== content) setShown(content);
  if (!shown) return null;
  return <EntranceOnce id={`${block.id}:files`}>{Array.isArray(shown) ? <ReadEntries blocks={shown} fromSingle={fromSingle} />
    : <ResultList items={toolFiles(shown)} kind="read" images={toolImages(shown)} />}</EntranceOnce>;
}

// The panel itself reveals its initial rows. Only calls appended to a visible list enter separately.
function ReadEntries({ blocks, fromSingle }: { blocks: ToolCallBlock[]; fromSingle: boolean }) {
  const reveal = useContext(RowEntranceContext);
  const [initial] = useState(() => new Set(blocks.map(b => b.id)));
  return <div className="tool-results flex flex-col" data-read-reveal={reveal || undefined}>{blocks.map(block => {
    const first = initial.has(block.id);
    // A list already on screen keeps its height when it gains a fold. Grow only the new calls.
    const append = !first || (fromSingle && block !== blocks[0]);
    const entry = <ReadEntry block={block} />;
    return <EntranceOnce key={block.id} id={itemEntrance(block.id)} skip={first}>
      {append ? <div className="read-append">{entry}</div> : entry}
    </EntranceOnce>;
  })}</div>;
}

function ReadEntry({ block }: { block: ToolCallBlock }) {
  const files = toolFiles(block);
  if (files.length) return <ResultList items={files} kind="read" rail={false} images={toolImages(block)} />;
  const live = block.status === 'pending' || block.status === 'in_progress';
  return <Row tone="action" dense lead={<FileText className="size-icon" strokeWidth={1.5} />}>
    <RowTarget mono className="text-fg-2"><Shimmer active={live}>{block.target ?? toolVerb(block)}</Shimmer></RowTarget>
  </Row>;
}

const TASK_STATE_KEY: Record<AsyncTaskState, MsgKey> = {
  running: 'asyncTask.running',
  paused: 'asyncTask.paused',
  completed: 'asyncTask.completed',
  failed: 'asyncTask.failed',
  stopped: 'asyncTask.stopped',
};

// Finished / total agents beside a running workflow's state tag. The only reader of the turn's workflow counts, so a
// progress frame re-renders this span rather than the tool row
function WorkflowCount({ taskId }: { taskId: string }) {
  const count = useContext(WorkflowProgressContext).get(taskId);
  return count && count.total > 0 ? <span className="tabular-nums">· {count.done}/{count.total}</span> : null;
}

// The launch receipt names the run's script ("Script file: <path>"), the one line in it worth a click
function workflowScript(block: ToolCallBlock): string | undefined {
  return /^Script file: (.+)$/m.exec(toolTexts(block))?.[1]?.trim() || undefined;
}

// Usage as one line; a zero count says nothing while a run is starting up
function taskUsage(task: AsyncTaskInfo): string {
  const u = task.usage;
  return [
    u?.totalTokens ? t('asyncTask.tokens', { n: compactTokens(u.totalTokens) }) : undefined,
    u?.toolUses ? t('asyncTask.toolUses', { n: u.toolUses }) : undefined,
    u?.durationMs !== undefined ? commandDuration(u.durationMs) : undefined,
  ].filter(Boolean).join(' · ');
}

function hasTaskMeta(task: AsyncTaskInfo, script?: string): boolean {
  const workflow = task.taskType === 'workflow';
  return !!(task.summary || (!workflow && task.lastToolName) || taskUsage(task) || (workflow && task.outputFilePath) || script);
}

// An AIR async task's own report, under its tool row: latest summary, the tool it was last on,
// and usage when the adapter reports it. A plain background task's output file stays hidden: the card already
// shows the command, and the raw temp path was a full line of noise.
// A workflow run's "last tool" is the label of whichever agent reported last, which its subagent rows already show, so
// it gives way to the run's script and output as two short links
function TaskMeta({ task, script }: { task: AsyncTaskInfo | undefined; script?: string }) {
  if (!task || !hasTaskMeta(task, script)) return null;
  const workflow = task.taskType === 'workflow';
  const usage = taskUsage(task);
  const files = workflow
    ? ([['asyncTask.script', script], ['asyncTask.output', task.outputFilePath]] as const).filter(([, path]) => path)
    : [];
  return (
    <div className="flex min-w-0 flex-col gap-1 text-3 text-fg-3">
      {task.summary && <span className="whitespace-pre-wrap [overflow-wrap:anywhere]">{task.summary}</span>}
      {!workflow && task.lastToolName && <span>{task.lastToolName}</span>}
      {usage && <span>{usage}</span>}
      {files.length > 0 && <span className="flex min-w-0 items-baseline gap-gap">
        {files.map(([key, path]) => <TaskFile key={key} path={path!}>{t(key)}</TaskFile>)}
      </span>}
    </div>
  );
}

function TaskFile({ path, children }: { path: string; children: ReactNode }) {
  const openFile = useContext(OpenToolFileContext);
  return openFile
    ? <FileMenu path={path}>
        <button type="button" title={path} className="min-w-0 cursor-pointer text-left hover:underline focus-visible:underline"
          onClick={() => openFile(path)}>{children}</button>
      </FileMenu>
    : <span className="min-w-0" title={path}>{children}</span>;
}

function ToolBody({ block, items, command, input }: { block: ToolCallBlock; items: ReturnType<typeof visibleToolContents>; command?: string; input?: string }) {
  const pause = useContext(RecyclePauseContext);
  // Command output owns the execute body; an image it produced (screenshot tools) renders below the text
  if (block.kind === 'execute') {
    const images = block.contents?.filter((i): i is Extract<typeof i, { type: 'image' }> => i.type === 'image') ?? [];
    return <div className="flex flex-col gap-gap"><TerminalOutput block={block} command={command} />{images.map((i, n) => <AgentImage key={n} image={i} />)}</div>;
  }
  // Text-only results (or an MCP call with input JSON and no output yet) read as one output card
  const texts = items.filter((i): i is Extract<typeof i, { type: 'text' }> => i.type === 'text');
  if (!items.length && input) return <ToolOutput block={block} input={input} />;
  if (items.length && texts.length === items.length) return <ToolOutput block={block} text={texts.map(i => i.text).join('\n')} input={input} />;
  // Several content items in one update (e.g. two diffs with a receipt line between them) render stacked in wire order —
  // each diff keeps its own file path, `content` alone would only ever show the first
  if (items.length > 1) {
    return <div className="flex flex-col gap-gap">
      {input && <ToolOutput block={block} input={input} />}
      {items.map((item, i) => {
        if (item.type === 'diff') return <DiffBlock key={i} lines={item.lines} source={item.source} path={item.source?.path ?? block.locations?.[0]?.path ?? block.target}
          locate={{ toolCallId: block.id, nth: diffIndex(items, i) }} mountAll={pause} />;
        if (item.type === 'list') return <ResultList key={i} items={item.items} kind={block.kind} />;
        if (item.type === 'image') return <AgentImage key={i} image={item} />;
        return <ToolOutput key={i} block={block} text={item.text} />;
      })}
    </div>;
  }
  const c = items[0];
  if (!c || c.type === 'text') return null;
  const single = c.type === 'diff'
    ? <DiffBlock lines={c.lines} source={c.source} path={block.locations?.[0]?.path ?? block.target} locate={{ toolCallId: block.id, nth: 0 }} mountAll={pause} />
    : c.type === 'list' ? <ResultList items={c.items} kind={block.kind} />
    : <AgentImage image={c} />;
  return input ? <div className="flex flex-col gap-gap"><ToolOutput block={block} input={input} />{single}</div> : single;
}

// Result rows share the parent's connected icon rail, with a faint line/host suffix.
export function ResultList({ items, kind, rail = true, images }: { items: string[]; kind: ToolCallBlock['kind']; rail?: boolean; images?: ImageRef[] }) {
  const Icon = kind === 'fetch' ? Globe : FileText;
  return (
    <div className={cn('flex flex-col', rail && 'tool-results')}>
      {items.map((it, i) => {
        const { main, aside } = splitHit(it);
        const lead = <Icon className="size-icon" strokeWidth={1.5} />;
        const target = <RowTarget mono={kind !== 'fetch'} className="text-fg-2">{main}</RowTarget>;
        if (kind === 'read' || kind === 'search') {
          return <FileResultRow key={it} hit={it} lead={lead} aside={aside} image={rowImage(it, i, items, images)}>{target}</FileResultRow>;
        }
        return (
          <Row tone="action" key={it} dense lead={lead} trailing={aside} title={it}>
            {target}
          </Row>
        );
      })}
    </div>
  );
}

// File rows preview an image in the Lightbox on left-click, or open the file in the editor; right-click offers file and path actions.
function FileResultRow({ hit, lead, aside, image, children }: { hit: string; lead: ReactNode; aside?: string; image?: ImageRef; children: ReactNode }) {
  return <Row tone="action" dense lead={lead} title={hit}><FileRef hit={hit} aside={aside} image={image}>{children}</FileRef></Row>;
}

export function FileRef({ hit, line, aside, image, children }: { hit: string; line?: number; aside?: string; image?: ImageRef; children: ReactNode }) {
  const openFile = useContext(OpenToolFileContext);
  const actions = useContext(ToolFileActionsContext);
  const file = fileReference(hit);
  const targetLine = line ?? file.line;
  const isImg = targetLine === undefined && (!!image?.blob || !!imageMimeOf(file.path));
  const onClick = isImg && actions?.previewImage
    ? () => actions.previewImage!(file.path, image?.blob, image?.mimeType)
    : openFile ? () => openFile(file.path, targetLine) : undefined;
  const asideEl = aside && <Aside>{aside}</Aside>;
  if (!onClick) return <span className="flex min-w-0 items-baseline gap-1">{children}{asideEl}</span>;
  return (
    <FileMenu path={file.path} line={targetLine}>
      <button type="button" title={hit} className="group/ref pointer-events-auto flex min-w-0 max-w-full items-baseline gap-1 cursor-pointer text-left"
        onClick={onClick}>
        {/* Only the file name underlines on hover / focus; the line range beside it stays plain */}
        <span className="flex min-w-0 group-hover/ref:underline group-focus-visible/ref:underline">{children}</span>{asideEl}
      </button>
    </FileMenu>
  );
}

// A faint note beside a target: a line range, a hit's line
// search_sessions / read_session: the session they name as its title (the list's, read here so only these rows follow the
// list), then the turns read or the query searched
function SessionToolTarget({ block }: { block: ToolCallBlock }) {
  const titleOf = useContext(SessionTitleContext);
  const { id } = splitSessionTarget(block.target);
  const rest = toolTarget(block);
  if (!id) return <RowTarget>{rest}</RowTarget>;
  return (
    <span className="flex min-w-0 items-baseline gap-1">
      <RowTarget>{titleOf?.(id) ?? id}</RowTarget>
      {rest && <Aside>{rest}</Aside>}
    </span>
  );
}

// A computer row: the app, then for an act what its steps did, which truncates first
function ComputerTarget({ block }: { block: ToolCallBlock }) {
  const app = computerApp(block);
  const steps = block.verbKey === 'verb.computerAct' && computerSteps(block).length > 0;
  const note = !steps && block.verbKey === 'verb.computerAct' ? computerNote(block) : undefined;
  if (!app && note) return <RowTarget>{note}</RowTarget>;
  return (
    <span className="flex min-w-0 items-baseline gap-1">
      {app && <RowTarget className="shrink-0">{app}</RowTarget>}
      {steps && <RowTarget className="text-fg-2"><ComputerSteps block={block} /></RowTarget>}
      {note && <RowTarget className="text-fg-2">{note}</RowTarget>}
    </span>
  );
}

// An act's steps without quotes: the verbs in the row's dim ink, what they acted on a step brighter
export function ComputerSteps({ block }: { block: ToolCallBlock }) {
  const sep = t('turns.nameSep');
  return <>{computerSteps(block).map(computerStepParts).map((part, i) => <span key={i}>
    {i > 0 && sep}{part.verb}{part.what !== undefined && <> <span className="text-fg-1">{part.what}</span></>}
  </span>)}</>;
}

// An MCP call puts the tool name first and its server as a muted aside that yields before the tool name when tight
function McpTarget({ block }: { block: ToolCallBlock }) {
  const name = toolTarget(block);
  const mono = block.targetMono ?? (!!name && !name.includes(' '));
  return (
    <span className="flex min-w-0 items-baseline gap-1">
      {name && <RowTarget mono={mono}>{name}</RowTarget>}
      <Aside shrink={false} className="mcp-server min-w-0 truncate">{block.mcpServer}</Aside>
    </span>
  );
}

// A skill row's name: hover tells what the skill does (the description its slash command was advertised with), a click
// opens its SKILL.md when the agent said where it is
function SkillTarget({ block }: { block: ToolCallBlock }) {
  const describe = useContext(SkillDescriptionContext);
  const name = <RowTarget><span title={block.target ? describe?.(block.target) : undefined}>{block.target}</span></RowTarget>;
  const path = block.locations?.[0]?.path;
  return path ? <FileRef hit={path}>{name}</FileRef> : name;
}

// A note beside a target (line range, host): a size smaller, in the row's own ink, so a row reads in one grey
export function Aside({ children, shrink = true, className }: { children: ReactNode; shrink?: boolean; className?: string }) {
  return <span className={cn('whitespace-nowrap text-3 tabular-nums', shrink && 'shrink-0', className)}>{children}</span>;
}

// Only the sides that changed: a zero count carries nothing, and a red "−0" was the loudest thing in the row. The red
// is toned down to the green's weight; elsewhere --danger keeps full strength
export function DiffStat({ add, del }: { add: number; del: number }) {
  if (!add && !del) return null;
  return <span className="inline-flex gap-1">{add > 0 && <span className="text-ok">+{add}</span>}{del > 0 && <span className="text-danger/80">−{del}</span>}</span>;
}
