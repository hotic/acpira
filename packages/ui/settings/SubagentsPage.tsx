import { useEffect, useMemo, useRef, useState } from 'react';
import { Plus, Users } from 'lucide-react';
import type { AgentId, AgentInfo, ConfigControl } from '@acpira/shared/transcript';
import type { SettingsView } from '@acpira/shared/settings';
import { effortLabel } from '@acpira/shared/composerControls';
import type { ModelShapes } from '@acpira/shared/modelShapes';
import {
  COLLAB_STYLES, DUTY_BRIEFS, GROUP_MAX, GROUP_MEMBERS_MAX, PERSONA_MAX, sanitizeGroups, sanitizePersonas,
  type RelayMode, type SubagentDuty, type SubagentGroup, type SubagentPersona,
} from '@acpira/shared/subagents';
import { AgentMark } from '../chat/AgentMark';
import { Button } from '../ui/Button';
import { StableText } from '../ui/StableText';
import { t } from '../i18n';
import { DangerAction, DialogBody, Field, FormField, FormGrid, FormRows, ItemRow, Note, Section, SectionAction, Select, SettingsDialog, Switch, TextBox } from '../chrome/controls';
import type { SettingsPage } from './Nav';
import { DecisionModelFields } from './DecisionModelSection';
import { modelControlOf, PersonaModel } from './PersonaModel';
import type { ProvidersState } from './ProvidersSection';
import type { SettingsHandlers } from './SettingsShell';
import { orderById, SortableRows } from './SortableRows';

// The read-only mode the relay finds on the CLIs whose modes are recorded (docs/acp-agents-compat.md; null = none);
// any other CLI is tried at run time against acp/session/relay.rs READ_ONLY_MODES
const READ_ONLY: Partial<Record<AgentId, string | null>> = { codex: 'read-only', claude: 'plan', opencode: 'plan', dsh: null, droid: 'spec', hermes: null, omp: 'plan', fx: null };
// The persona's default access: following the caller first (a new persona's default), then least to most; the i18n keys
// are `subagents.page.<mode>` and `<mode>Desc`
const MODES: RelayMode[] = ['inherit', 'consult', 'work', 'bypass'];
// i18n keys `subagents.page.duty<Duty>` and `duty<Duty>Desc`
const DUTY_KEY: Record<SubagentDuty, 'General' | 'Peer' | 'Guided' | 'Scout' | 'Executor' | 'Reviewer'> = {
  general: 'General', peer: 'Peer', guided: 'Guided', scout: 'Scout', executor: 'Executor', reviewer: 'Reviewer',
};

// Picking a collaboration style clears legacy canned duty text (custom user text stays); reviewer also defaults access
// to read-only, while peer and guided leave the user's permission mode untouched
export function pickStyle(p: SubagentPersona, duty: SubagentDuty): Partial<SubagentPersona> {
  const legacyBrief = !!p.brief?.trim() && Object.values(DUTY_BRIEFS).includes(p.brief.trim());
  const clearLegacy = legacyBrief ? { brief: undefined } : {};
  if (duty === 'general') return { duty: undefined, ...clearLegacy };
  if (duty === 'reviewer') return { duty, mode: 'consult', ...clearLegacy };
  return { duty, ...clearLegacy };
}

interface PageProps {
  // The page shown: the lists, or the persona / group opened from them
  page: Extract<SettingsPage, { kind: 'subagents' }>;
  // A drill-in: one step on the settings' back / forward trail
  onPage: (page: SettingsPage) => void;
  // The page shown gives way without a step (its persona was deleted, or never came back from the host)
  onReplace: (page: SettingsPage) => void;
  settings: SettingsView;
  agents: AgentInfo[];
  // Per agent, the configOptions of its latest session: the model / effort choices
  controls: Partial<Record<AgentId, ConfigControl[]>>;
  // Per agent, the parameters each model came with in its sessions: a picked model's own effort levels
  shapes?: Partial<Record<AgentId, ModelShapes>>;
  // Model sources and decision-model settings (shared across all agents, stored in providers.json)
  providers?: ProvidersState;
  on: SettingsHandlers;
}

// Settings → Orchestration: the cross-harness personas any session can summon (`ask_agent`, or `@name` in the composer),
// then the groups of them one call summons together, and the host-wide decision model for hooks, plugins and skill routing.
// Plain lists first; everything about one entry is one click in. Every edit writes the whole list back
export function SubagentsPage({ page, onPage, onReplace, settings, agents, controls, shapes, providers, on }: PageProps) {
  useEffect(() => { if (!providers) on.providers?.(); }, [providers, on]);
  const list = settings.subagents;
  const unavailable = (p: SubagentPersona) => settings.unavailableSubagents?.includes(p.id) ?? false;
  const groups = settings.subagentGroups ?? [];
  const open = page.persona;
  const toList = () => onReplace({ kind: 'subagents' });
  // A persona just added: its page opens once the stored list brings it back, and is not closed while it is on its way
  const [adding, setAdding] = useState<string>();
  // Hold a freshly committed order locally until the host snapshot carrying it arrives
  const [pendingOrder, setPendingOrder] = useState<string[]>();
  useEffect(() => setPendingOrder(undefined), [list]);
  const ordered = useMemo(() => (pendingOrder ? orderById(list, pendingOrder) : list), [list, pendingOrder]);
  const save = (next: SubagentPersona[]) => (on.saveSubagents ? on.saveSubagents(list, next) : on.setSetting('subagents', next));
  const commitOrder = (ids: string[]) => {
    const next = orderById(ordered, ids);
    if (next.map(p => p.id).join('\0') === ordered.map(p => p.id).join('\0')) return;
    setPendingOrder(next.map(p => p.id));
    save(next);
  };
  const current = ordered.find(p => p.id === open);
  // A persona deleted (or renamed into another id) elsewhere closes its page
  useEffect(() => { if (open && !current && adding !== open) toList(); }, [open, current, adding]);
  // The stored list is back after an add: the wait is over either way; without the new persona (the host gave it
  // another id) its page has nothing to show
  const shownList = useRef(list);
  useEffect(() => {
    if (shownList.current === list) return;
    shownList.current = list;
    if (!adding) return;
    if (open === adding && !list.some(p => p.id === adding)) toList();
    setAdding(undefined);
  }, [list, adding, open]);
  const full = ordered.length >= PERSONA_MAX;
  const add = () => {
    // Unknown availability (the engine's first probe still running) counts as available, as on every other page
    const agent = agents.find(a => a.available !== false)?.id ?? agents[0]?.id;
    if (!agent || full) return;
    // The id comes from the name the way the host derives it, so the page knows what to open when the list comes back
    const next = sanitizePersonas([...ordered, { name: uniqueName(t('subagents.page.newName'), ordered), agent, mode: 'inherit', duty: 'peer', when: '', enabled: true }]);
    const id = next[next.length - 1]!.id;
    save(next);
    setAdding(id);
    onPage({ kind: 'subagents', persona: id });
  };
  const group = useGroupList(groups, ordered, on, page.group, onPage, toList);
  const update = (id: string, patch: Partial<SubagentPersona>) => save(ordered.map(p => (p.id === id ? { ...p, ...patch } : p)));
  const saveGroups = (next: SubagentGroup[]) => group.save(next);
  // A dialog's close is a step back to the lists on the trail
  const close = () => toList();
  const dialogOpen = !!open || !!page.group;
  return <>
    <Section title={t('subagents.page.list')} desc={t('subagents.page.listDesc')}
      action={<SectionAction icon={<Plus />} disabled={full || adding !== undefined} onClick={add}>{t('subagents.page.add')}</SectionAction>}>
      {ordered.length === 0 && <Note>{t('subagents.page.empty')}</Note>}
      {ordered.length > 0 && (
        <SortableRows
          items={ordered}
          canDrag={adding === undefined && !dialogOpen && ordered.length > 1}
          dataAttr="data-persona-row"
          onReorder={commitOrder}
          renderRow={(p, { dragging, keyShortcuts }) => {
            const blocked = unavailable(p);
            return <ItemRow onEdit={() => onPage({ kind: 'subagents', persona: p.id })} editLabel={p.name}
              dragging={dragging} editKeyShortcuts={keyShortcuts} dim={blocked}
              lead={<AgentMark id={p.agent} name={p.name} />} title={p.name} desc={metaOf(p, agents, controls[p.agent], blocked)}
              trailing={<span data-no-drag className="flex shrink-0 items-center"><Switch checked={p.enabled} disabled={blocked}
                label={t('subagents.page.enabledNamed', { name: p.name })} onChange={enabled => update(p.id, { enabled })} /></span>} />;
          }}
        />
      )}
    </Section>
    {/* A group needs subagents to hold, so it can be added only once there is one; without the save handler (no host
        to merge into the file) the list is shown but not edited */}
    <Section title={t('subagents.groups.list')} desc={t('subagents.groups.listDesc')}
      action={on.saveSubagentGroups && <SectionAction icon={<Plus />} disabled={!group.canAdd} onClick={group.add}>{t('subagents.page.add')}</SectionAction>}>
      {group.ordered.length === 0 && <Note>{t('subagents.groups.empty')}</Note>}
      {group.ordered.length > 0 && (
        <SortableRows
          items={group.ordered}
          canDrag={!!on.saveSubagentGroups && group.adding === undefined && !dialogOpen && group.ordered.length > 1}
          dataAttr="data-group-row"
          onReorder={group.commitOrder}
          renderRow={(g, { dragging, keyShortcuts }) => (
            <ItemRow onEdit={on.saveSubagentGroups ? () => onPage({ kind: 'subagents', group: g.id }) : undefined} editLabel={g.name}
              dragging={dragging} editKeyShortcuts={keyShortcuts}
              lead={<Users />} title={g.name} desc={membersOf(g, ordered)}
              trailing={on.saveSubagentGroups && <span data-no-drag className="flex shrink-0 items-center"><Switch checked={g.enabled} label={t('subagents.page.enabledNamed', { name: g.name })}
                onChange={enabled => saveGroups(group.ordered.map(x => (x.id === g.id ? { ...x, enabled } : x)))} /></span>} />
          )}
        />
      )}
    </Section>
    {providers?.view.decisionKeys && (
      <Section title={t('decision.title')} desc={t('decision.desc')}>
        <DecisionModelFields view={{ ...providers.view, ...providers.picks }} saved={providers.view} probes={providers.probes} on={on} />
      </Section>
    )}
    {current && <PersonaDialog key={current.id} persona={current} unavailable={unavailable(current)} agents={agents} controls={controls[current.agent]} shapes={shapes?.[current.agent]} onClose={close}
      onChange={patch => update(current.id, patch)} onDelete={() => { toList(); save(ordered.filter(p => p.id !== current.id)); }} />}
    {group.current && (() => {
      const g = group.current;
      return <GroupDialog group={g} personas={ordered} unavailable={unavailable} agents={agents} onClose={close}
        onChange={patch => saveGroups(group.ordered.map(x => (x.id === g.id ? { ...x, ...patch } : x)))}
        onDelete={() => { toList(); saveGroups(group.ordered.filter(x => x.id !== g.id)); }} />;
    })()}
  </>;
}

// The group list's state, as the persona list keeps its own: the open group, and a group just added whose page opens
// once the stored list brings it back
function useGroupList(groups: SubagentGroup[], personas: SubagentPersona[], on: SettingsHandlers, open: string | undefined,
  onPage: (page: SettingsPage) => void, toList: () => void) {
  const [adding, setAdding] = useState<string>();
  const [pendingOrder, setPendingOrder] = useState<string[]>();
  useEffect(() => setPendingOrder(undefined), [groups]);
  const ordered = useMemo(() => (pendingOrder ? orderById(groups, pendingOrder) : groups), [groups, pendingOrder]);
  const save = (next: SubagentGroup[]) => on.saveSubagentGroups?.(groups, next);
  const commitOrder = (ids: string[]) => {
    const next = orderById(ordered, ids);
    if (next.map(g => g.id).join('\0') === ordered.map(g => g.id).join('\0')) return;
    setPendingOrder(next.map(g => g.id));
    save(next);
  };
  const current = ordered.find(g => g.id === open);
  useEffect(() => { if (open && !current && adding !== open) toList(); }, [open, current, adding]);
  const shown = useRef(groups);
  useEffect(() => {
    if (shown.current === groups) return;
    shown.current = groups;
    if (!adding) return;
    if (open === adding && !groups.some(g => g.id === adding)) toList();
    setAdding(undefined);
  }, [groups, adding, open]);
  const canAdd = personas.length > 0 && ordered.length < GROUP_MAX && adding === undefined;
  const add = () => {
    if (!canAdd) return;
    const next = sanitizeGroups([...ordered, { name: uniqueName(t('subagents.groups.newName'), ordered), members: [], when: '', enabled: true }], personas);
    const id = next[next.length - 1]!.id;
    save(next);
    setAdding(id);
    onPage({ kind: 'subagents', group: id });
  };
  return { current, ordered, adding, save, commitOrder, add, canAdd };
}

// A group row's second line: its members by name, in the order their rounds start
function membersOf(g: SubagentGroup, personas: SubagentPersona[]): string {
  const names = g.members.map(m => personas.find(p => p.id === m)?.name ?? m);
  return names.length ? names.join(t('common.listSep')) : t('subagents.groups.noMembers');
}

// One group in a dialog: its name and when to summon it on the form, then every subagent with a switch for membership
// (members join at the end, and once the group is full the others' switches wait until one leaves)
function GroupDialog({ group: g, personas, unavailable, agents, onClose, onChange, onDelete }: {
  group: SubagentGroup;
  personas: SubagentPersona[];
  unavailable: (p: SubagentPersona) => boolean;
  agents: AgentInfo[];
  onClose: () => void;
  onChange: (patch: Partial<SubagentGroup>) => void;
  onDelete: () => void;
}) {
  const full = g.members.length >= GROUP_MEMBERS_MAX;
  const toggle = (id: string, member: boolean) => onChange({ members: member ? [...g.members, id] : g.members.filter(m => m !== id) });
  return (
    <SettingsDialog icon={<Users />} title={g.name} sub={t('subagents.groups.kind')} onClose={onClose}
      control={<Switch checked={g.enabled} label={t('subagents.page.enabled')} onChange={enabled => onChange({ enabled })} />}
      footer={<>
        <DangerAction onClick={onDelete}>{t('subagents.page.delete')}</DangerAction>
        <span className="flex-1" />
        <Button variant="primary" onClick={onClose}>{t('common.done')}</Button>
      </>}>
      <DialogBody className="p-0">
        <FormGrid>
          <FormField label={t('subagents.page.name')} hint={t('subagents.groups.nameDesc')} className="col-span-full">
            <TextBox value={g.name} label={t('subagents.page.name')} className="w-full" onCommit={name => name.trim() && onChange({ name })} />
          </FormField>
          <FormField label={t('subagents.page.when')} hint={t('subagents.groups.whenDesc')} className="col-span-full">
            <TextBox multiline value={g.when} label={t('subagents.page.when')} placeholder={t('subagents.groups.whenPlaceholder')}
              onCommit={when => onChange({ when })} />
          </FormField>
        </FormGrid>
        <div className="flex flex-col px-pad pb-pad">
          <Section title={t('subagents.groups.members')} count={g.members.length} desc={t('subagents.groups.membersDesc', { n: GROUP_MEMBERS_MAX })}>
            {personas.map(p => {
              const member = g.members.includes(p.id);
              const blocked = unavailable(p);
              return <ItemRow key={p.id} dim={blocked} lead={<AgentMark id={p.agent} name={p.name} />} title={p.name}
                desc={blocked ? t('host.executorUnavailable') : agents.find(a => a.id === p.agent)?.name ?? p.agent}
                trailing={<Switch checked={member} disabled={!member && full} label={p.name} onChange={on => toggle(p.id, on)} />} />;
            })}
          </Section>
        </div>
      </DialogBody>
    </SettingsDialog>
  );
}

// One subagent in a dialog: the switch in its head, the fields on the form (each edit is saved as it is made), then how
// its read-only access works and the handoff switches as rows. The footer deletes it or closes
function PersonaDialog({ persona: p, unavailable, agents, controls, shapes, onClose, onChange, onDelete }: {
  persona: SubagentPersona;
  unavailable: boolean;
  agents: AgentInfo[];
  controls?: ConfigControl[];
  shapes?: ModelShapes;
  onClose: () => void;
  onChange: (patch: Partial<SubagentPersona>) => void;
  onDelete: () => void;
}) {
  return (
    <SettingsDialog icon={<AgentMark id={p.agent} name={p.name} />} title={p.name} sub={unavailable ? t('host.executorUnavailable') : t('subagents.page.kind')} onClose={onClose}
      control={<Switch checked={p.enabled} disabled={unavailable} label={t('subagents.page.enabled')} onChange={enabled => onChange({ enabled })} />}
      footer={<>
        <DangerAction onClick={onDelete}>{t('subagents.page.delete')}</DangerAction>
        <span className="flex-1" />
        <Button variant="primary" onClick={onClose}>{t('common.done')}</Button>
      </>}>
      <PersonaForm persona={p} agents={agents} controls={controls} shapes={shapes} onChange={onChange} />
    </SettingsDialog>
  );
}

// Form body of PersonaDialog, split out so SSR unit tests can render it directly without the dialog portal
export function PersonaForm({ persona: p, agents, controls, shapes, onChange }: {
  persona: SubagentPersona;
  agents: AgentInfo[];
  controls?: ConfigControl[];
  shapes?: ModelShapes;
  onChange: (patch: Partial<SubagentPersona>) => void;
}) {
  const readOnly = READ_ONLY[p.agent];
  const readOnlyText = readOnly ? t('subagents.page.readOnlyMode', { mode: readOnly })
    : readOnly === null ? t('subagents.page.readOnlyNone') : t('subagents.page.readOnlyUnknown');
  const style: SubagentDuty = p.duty ?? 'general';
  // Keep legacy scout / executor selectable if already stored on disk, without cluttering new personas
  const styles: SubagentDuty[] = COLLAB_STYLES.includes(style) ? COLLAB_STYLES : [...COLLAB_STYLES, style];
  // Routing hints and standing instructions stay hidden for built-in collaboration presets unless custom text is stored
  const showWhen = style === 'general' || !!p.when.trim();
  const showBrief = style === 'general' || !!p.brief?.trim();
  const hintLine = 'px-(--form-label-inset) text-3 text-fg-3';
  return (
    <div className="scroll-thin flex min-h-0 flex-col overflow-y-auto">
      <FormGrid>
        <FormField label={t('subagents.page.name')} hint={t('subagents.page.nameDesc')} className="col-span-full">
          <TextBox value={p.name} label={t('subagents.page.name')} className="w-full" onCommit={name => name.trim() && onChange({ name })} />
        </FormField>
        <FormField label={t('subagents.page.agent')}>
          <Select label={t('subagents.page.agent')} value={p.agent} className="w-full"
            options={agents.map(a => ({ value: a.id, label: a.name, icon: <AgentMark id={a.id} name={a.name} />, disabled: a.available === false }))}
            onChange={agent => onChange({ agent, model: undefined, effort: undefined, speed: undefined })} />
        </FormField>
        <FormField label={t('subagents.page.model')} hint={controls === undefined ? t('settings.loading') : undefined}>
          <PersonaModel key={p.agent} persona={p} controls={controls} shapes={shapes} onChange={onChange} />
        </FormField>
        <FormField label={t('subagents.page.duty')} className="col-span-full">
          <Select<SubagentDuty> label={t('subagents.page.duty')} value={style} className="w-full"
            options={styles.map(d => ({ value: d, label: t(`subagents.page.duty${DUTY_KEY[d]}`), description: t(`subagents.page.duty${DUTY_KEY[d]}Desc`) }))}
            onChange={duty => onChange(pickStyle(p, duty))} />
          {/* Every collaboration style's consequence laid out, so switching never jumps the fields below */}
          <StableText className={hintLine} current={style} items={styles.map(d => ({ key: d, text: t(`subagents.page.duty${DUTY_KEY[d]}Desc`) }))} />
        </FormField>
        <FormField label={t('subagents.page.mode')} className="col-span-full">
          <Select<RelayMode> label={t('subagents.page.mode')} value={p.mode} className="w-full"
            options={MODES.map(m => ({ value: m, label: t(`subagents.page.${m}`) }))}
            onChange={mode => onChange({ mode })} />
          {/* Every mode's consequence laid out, so a pick never moves the fields below */}
          <StableText className={hintLine} current={p.mode} items={MODES.map(m => ({ key: m, text: t(`subagents.page.${m}Desc`) }))} />
        </FormField>
        {showWhen && (
          <FormField label={t('subagents.page.when')} hint={t('subagents.page.whenDesc')} className="col-span-full">
            <TextBox value={p.when} label={t('subagents.page.when')} placeholder={t('subagents.page.whenPlaceholder')} className="w-full"
              onCommit={when => onChange({ when: when.trim() })} />
          </FormField>
        )}
        {showBrief && (
          <FormField label={t('subagents.page.brief')} hint={t('subagents.page.briefDesc')} className="col-span-full">
            <TextBox multiline value={p.brief ?? ''} label={t('subagents.page.brief')} placeholder={t('subagents.page.briefPlaceholder')}
              onCommit={brief => onChange({ brief: brief.trim() || undefined })} />
          </FormField>
        )}
      </FormGrid>
      <FormRows>
        {p.mode === 'consult' && (
          <Field label={t('subagents.page.readOnly')} desc={<span className={readOnly === null ? 'text-warn' : undefined}>{readOnlyText}</span>} />
        )}
        {/* Every new conversation starts with the handoff pack; a call can still pass `changes` either way */}
        <Field label={t('subagents.page.changes')} desc={t('subagents.page.changesDesc')}>
          <Switch checked={p.changes === true} label={t('subagents.page.changes')} onChange={on => onChange({ changes: on || undefined })} />
        </Field>
        {/* Round 1 attaches the parent session's latest raw user message as background intent; caller may still override */}
        <Field label={t('subagents.page.userRequest')} desc={t('subagents.page.userRequestDesc')}>
          <Switch checked={p.userRequest === true} label={t('subagents.page.userRequest')} onChange={on => onChange({ userRequest: on || undefined })} />
        </Field>
      </FormRows>
    </div>
  );
}

// Match the dialog's model name; keep the stored id visible until the CLI lists it.
function metaOf(p: SubagentPersona, agents: AgentInfo[], controls: ConfigControl[] | undefined, unavailable: boolean): string {
  const cli = agents.find(a => a.id === p.agent)?.name ?? p.agent;
  const model = p.model && (modelControlOf(controls)?.options.find(o => o.id === p.model)?.name ?? p.model);
  return [
    unavailable && t('host.executorUnavailable'), cli, model,
    p.effort && effortLabel({ id: p.effort, name: p.effort }),
    p.speed === 'fast' ? 'Fast' : p.speed === 'ultrafast' && 'Ultra Fast',
    p.duty && p.duty !== 'general' && t(`subagents.page.duty${DUTY_KEY[p.duty]}`),
    t(`subagents.page.${p.mode}`),
  ].filter(Boolean).join(t('common.metaSep'));
}

function uniqueName(base: string, list: { name: string }[]): string {
  let name = base;
  for (let n = 2; list.some(p => p.name === name); n++) name = `${base} ${n}`;
  return name;
}
