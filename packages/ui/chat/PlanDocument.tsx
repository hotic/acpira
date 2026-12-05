import { createContext, memo, useContext, useLayoutEffect, useMemo, useRef, useState, type MouseEvent } from 'react';
import { ArrowLeft, ExternalLink } from 'lucide-react';
import type { ConfigControl, PermissionBlock, PlanDocumentBlock, SessionControls, TextBlock } from '@acpira/shared/transcript';
import { groupModels } from '@acpira/shared/models';
import { chipTags, composerControls } from '@acpira/shared/composerControls';
import { Button, Chip, IconButton } from '../ui/Button';
import { Card } from '../ui/Card';
import { getLocale, t, useLocale } from '../i18n';
import { Popover } from '../ui/Popover';
import { PanelFooter, PanelHeader, OptionContent } from '../ui/Panel';
import { RadioGroup } from '../ui/RadioGroup';
import { useScrollFade } from '../ui/useScrollFade';
import { ModelOptions } from './ModelPicker';
import { ModelMark } from './ModelMark';
import { Prose } from '../markdown/Prose';
import { permissionOption } from './permissionOptions';
import { reviseOption } from './planReview';

type ExecutionModel = { configId: string; value: string };
export const PlanDocumentContext = createContext<{
  controls: SessionControls;
  hidden?: Record<string, string[]>;
  running: boolean;
  ready: boolean;
  theme?: 'dark' | 'light';
  permissions?: PermissionBlock[];
  build?: (planId: string, model?: ExecutionModel, optionId?: string) => void;
  open?: (plan: PlanDocumentBlock) => void;
}>({ controls: { modes: [], options: [] }, running: false, ready: false });

// Saved plans stay outside the process fold. Model selection is local until Build,
// so choosing an executor never changes the model generating the current plan.
export const PlanDocument = memo(function PlanDocument({ block, permission: suppliedPermission, onChoose }: {
  block: PlanDocumentBlock;
  permission?: PermissionBlock;
  onChoose: (blockId: string, optionId: string) => void;
}) {
  const locale = useLocale();
  const ctx = useContext(PlanDocumentContext);
  const permission = suppliedPermission ?? ctx.permissions?.find(p => p.planId === block.id);
  const [menuOpen, setMenuOpen] = useState(false);
  const [selected, setSelected] = useState<ExecutionModel>();
  const started = block.status === 'approved' || block.status === 'executing';
  // Skip executor picker model grouping once the plan has started building, and cache while waiting.
  const { model, choice, family, meta, executor } = useMemo(() => {
    if (started) return { model: undefined, choice: undefined, family: undefined, meta: undefined, executor: undefined };
    const foundModel = ctx.controls.options.find(c => c.category === 'model');
    const foundChoice = foundModel && selected?.configId === foundModel.id && foundModel.options.some(o => o.id === selected.value)
      ? selected : foundModel?.value ? { configId: foundModel.id, value: foundModel.value } : undefined;
    const foundFamily = foundModel && groupModels(foundModel.options).find(f => f.variants.some(v => v.id === foundChoice?.value));
    const foundVariant = foundFamily?.variants.find(v => v.id === foundChoice?.value);
    const foundMeta = chipTags(foundFamily, foundVariant, composerControls(ctx.controls.options).reasoning, [], t('composer.standard'))
      .map(tag => tag.label).join(' ') || undefined;
    // Match the composer chip; source identity remains in the expanded model list.
    const foundExecutor = foundFamily && foundVariant
      ? [foundFamily.name, foundMeta].filter(Boolean).join(' ')
      : foundModel?.options.find(o => o.id === foundChoice?.value)?.name;
    return { model: foundModel, choice: foundChoice, family: foundFamily, meta: foundMeta, executor: foundExecutor };
  }, [started, ctx.controls.options, selected, locale]);
  const busy = !ctx.ready || (ctx.running && !permission) || block.status === 'draft' || block.status === 'executing';
  const primary = permission?.options.find(o => o.kind === 'allow_once');
  // Revising is a message, as in Cursor: the card has no Revise button, and a send in the composer answers this option
  // and queues the words as the next prompt (Shell). It stays out of the extra approvals; Kimi's reject-and-exit is not
  // a revision and remains there
  const revise = permission && reviseOption(permission);
  const extra = permission?.options.filter(o => o.id !== primary?.id && o.id !== revise?.id) ?? [];
  const choose = (optionId: string) => {
    const option = permission?.options.find(o => o.id === optionId);
    if (option?.kind.startsWith('allow')) ctx.build?.(block.id, choice, optionId);
    else if (permission) onChoose(permission.id, optionId);
  };
  const canBuild = !busy && !!ctx.build && !!block.markdown;
  // No header, title or status word: the card is the plan itself, and the actions bar below shows it can still be
  // built. The leading `# Title` is dropped too; the card's accessible name and the plan file keep it
  const { title, body } = useMemo(() => planHeading(block), [block, locale]);
  // Stable TextBlock reference so Prose's memo skips re-parsing markdown across context/streaming updates.
  const proseBlock = useMemo<TextBlock | undefined>(() => body ? { type: 'text', markdown: body } : undefined, [body]);
  const fade = useScrollFade<HTMLDivElement>();
  return (
    <Card className="plan-document group/plan relative flex min-w-0 flex-col overflow-hidden" aria-label={title}
      data-plan-document={block.id} data-plan-status={block.status}>
      {/* Open-in-editor: the file viewer's glyph, placed and revealed like a code block's copy button */}
      <div className="absolute z-3 top-gap-half right-gap-half opacity-0 transition-opacity duration-(--code-copy-duration) ease-out group-hover/plan:opacity-100 group-focus-within/plan:opacity-100 [@media(hover:none)]:opacity-100 motion-reduce:transition-none">
        <IconButton size="sm" className="bg-bg-2 ring ring-conversation-line" title={t('plan.openFile')} aria-label={t('plan.openFile')}
          onClick={() => ctx.open?.(block)} disabled={!ctx.open}>
          <ExternalLink strokeWidth={1.5} />
        </IconButton>
      </div>
      {/* Body at the card's own inset; a long plan scrolls inside so the actions stay in reach */}
      {proseBlock && <div ref={fade} className="scroll-fade scroll-thin max-h-plan-body overflow-y-auto p-pad">
        <Prose block={proseBlock} />
      </div>}
      {!started && <div className="@container flex min-w-0 items-center justify-end gap-gap border-t border-line py-gap-half pr-gap-half pl-pad">
        <div className="ml-auto flex min-w-0 items-center gap-gap">
          {(model || extra.length > 0) && <Popover.Root open={menuOpen} onOpenChange={setMenuOpen}>
            <Popover.Trigger render={<Chip aria-label={t('plan.approvalsAria')} title={executor ?? t('plan.moreApprovals')}
              narrow="text" meta={meta} icon={family && <ModelMark family={family.name} brand={family.brand} />} data-plan-executor>
              {family?.name ?? executor ?? t('plan.approvals')}
            </Chip>} />
            <Popover.Portal><Popover.Positioner side="top" align="end" width={extra.length > 0 ? 'xl' : 'md'}><Popover.Popup>
              <BuildMenu model={model && { ...model, value: choice?.value ?? model.value }}
                hidden={model && ctx.hidden?.[model.id]} extra={extra} ready={ctx.ready} canBuild={canBuild}
                onSelect={value => model && setSelected({ configId: model.id, value })} onChoose={choose} close={() => setMenuOpen(false)} />
            </Popover.Popup></Popover.Positioner></Popover.Portal>
          </Popover.Root>}
          {/* The one primary action of the card: start with the chosen executor */}
          <Button variant="primary" className="h-ctl-sm shrink-0" disabled={!canBuild} data-plan-build
            onClick={() => ctx.build?.(block.id, choice, primary?.id)}>
            {primary ? permissionOption(primary, getLocale(), true).label : t('plan.build')}
          </Button>
        </div>
      </div>}
    </Card>
  );
});

const LEADING_H1 = /^#[ \t]+(.+?)[ \t]*#*[ \t]*(?:\r?\n|$)/;

// Header title and remaining body: the engine names a plan after its first `# heading` ("Plan" when it has none)
function planHeading(block: PlanDocumentBlock) {
  const markdown = block.markdown.trimStart();
  const h1 = LEADING_H1.exec(markdown);
  const body = h1 && h1[1] === block.title ? markdown.slice(h1[0].length).trim() : markdown.trim();
  return { title: block.title && block.title !== 'Plan' ? block.title : t('plan.title'), body };
}

// Additional permission choices retain their original ACP IDs and localize known labels. They
// live on a separate menu page so the model list remains a homogeneous list.
function BuildMenu({ model, hidden, extra, ready, canBuild, onSelect, onChoose, close }: {
  model?: ConfigControl;
  hidden?: string[];
  extra: PermissionBlock['options'];
  ready: boolean;
  canBuild: boolean;
  onSelect: (value: string) => void;
  onChoose: (optionId: string) => void;
  close: () => void;
}) {
  const [approvals, setApprovals] = useState(!model);
  const approvalList = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    if (approvals) approvalList.current?.querySelector<HTMLButtonElement>('button:not(:disabled)')?.focus({ preventScroll: true });
  }, [approvals]);
  const showPage = (event: MouseEvent<HTMLButtonElement>, next: boolean) => {
    // Keep focus inside the popup before removing the page's focused button.
    // Base UI otherwise restores focus to the popup after the new row receives it.
    event.currentTarget.closest<HTMLElement>('[role="dialog"]')?.focus({ preventScroll: true });
    setApprovals(next);
  };
  if (approvals) return <>
    <PanelHeader lead={model ? { label: t('plan.backToExecutor'), icon: <ArrowLeft />, onClick: event => showPage(event, false) } : undefined}>{t('plan.moreApprovals')}</PanelHeader>
    <RadioGroup.Root ref={approvalList} value={null} aria-label={t('plan.moreApprovals')} className="scroll-none flex max-h-pop flex-col overflow-y-auto">
      {extra.map(o => <RadioGroup.Item key={o.id} value={o.id} disabled={o.kind.startsWith('allow') ? !canBuild : !ready}
        onClick={() => { onChoose(o.id); close(); }}><OptionContent>{permissionOption(o, getLocale(), true).label}</OptionContent></RadioGroup.Item>)}
    </RadioGroup.Root>
  </>;
  return <>
    <PanelHeader>{t('plan.executor')}</PanelHeader>
    {model && <ModelOptions control={model} hidden={hidden} onSelect={onSelect} close={close} />}
    {extra.length > 0 && <PanelFooter onClick={event => showPage(event, true)}>{t('plan.moreApprovals')}</PanelFooter>}
  </>;
}
