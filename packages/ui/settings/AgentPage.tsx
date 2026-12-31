import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { Ban, Check, ChevronDown, ChevronUp, Copy, Download, LockKeyhole, LogIn, Plus, RefreshCw, RotateCcw, Settings2, Terminal, WandSparkles, X } from 'lucide-react';
import type { AccountInfo, AgentInfo, ConfigControl } from '@acpira/shared/transcript';
import type { AccountAction, AgentInstallProgress } from '@acpira/shared/protocol';
import { inventoryVersion, type AgentHealthStage, type AgentInventory, type InventoryFile, type InventoryMcp, type InventoryScope, type InventorySkill } from '@acpira/shared/inventory';
import type { MsgKey } from '@acpira/shared/i18n/core';
import { PLAN_AUTO_APPROVE_AGENTS, type SettingsView } from '@acpira/shared/settings';
import { canRunHere, runsHereOnSsh, setSshLocal } from '@acpira/shared/remote';
import { familyLabel, isFastControl, isReasoningControl, SIDEKICK_CATEGORY, SIDEKICK_EFFORT_CATEGORY, SIDEKICK_FAST_CATEGORY } from '@acpira/shared/composerControls';
import { familyHidden, groupModels, hasEmbeddedEfforts, optionBrand, setFamilyVisible, variantLabel, type ModelFamily } from '@acpira/shared/models';
import { filterModels, MODEL_PREVIEW_LIMIT, prioritizeModels, setModelsVisible } from '@acpira/shared/modelCatalog';
import { Button, IconButton } from '../ui/Button';
import { AccountLabel } from '../ui/AccountLabel';
import { LocalAccountQuota, SavedAccountQuota } from '../ui/LocalAccountQuota';
import { KeyBox } from '../ui/KeyBox';
import { Shimmer } from '../ui/Shimmer';
import { StableText } from '../ui/StableText';
import { cn } from '../ui/cn';
import { Collapsible } from '../ui/Collapsible';
import { useScrollFade } from '../ui/useScrollFade';
import { t } from '../i18n';
import { AgentMark } from '../chat/AgentMark';
import { localLoginNeeded, useQuotaRefresh } from '../chat/AccountPanel';
import { remoteOffered } from '../remote/api';
import { ModelMark } from '../chat/ModelMark';
import {
  DialogBody, Dot, FactRow, Field, FormField, Group, inputBox, ItemRow, Meta, Note, PathText, SearchRow, Section, SectionAction, Select, SettingsDialog,
  Switch, Tabs, TextBox, pathSep, shortPath,
} from '../chrome/controls';
import { NODEJS_DOWNLOAD_URL, NodeInstallDialog } from '../chrome/NodeInstallDialog';
import type { SettingsEnv, SettingsHandlers } from './SettingsShell';
import { ProvidersSection, type ProvidersState } from './ProvidersSection';
import {
  BUILTIN_AGENT_ID, COMPACTION_STRATEGIES, compactionOf, FAST_MODEL_OFF, SCRATCH_PLACES, scratchPlaceOf, usableModels, WEB_SEARCH_BACKENDS, webSearchOf, type CompactionStrategy,
  type ProvidersView, type ScratchPlace, type WebSearchBackend,
} from '@acpira/shared/providers';

// One agent's settings, opened from its tile on the Plugins page as a tabbed dialog. A CLI agent: Overview (runtime facts,
// install, permissions, its config files), Models (the option families shown in the composer menus), Accounts (when it
// has an account layer), then its prompts, skills and MCP servers grouped by where they come from (the shared ~/.agents,
// this project, the agent's own files). The built-in agent: its model sources and its behaviour, plus those lists when
// it has any. Everything read from the CLI's own files is read-only here: rows open the file, Acpira never writes it
export type AgentTab = 'overview' | 'models' | 'accounts' | 'prompts' | 'skills' | 'mcp' | 'sources' | 'behavior';

const TAB_LABEL: Record<AgentTab, MsgKey> = {
  overview: 'settings.agentTab.overview', models: 'settings.agentTab.models', accounts: 'settings.agentTab.accounts', prompts: 'settings.agentTab.prompts',
  skills: 'settings.agentTab.skills', mcp: 'settings.agentTab.mcp', sources: 'settings.agentTab.sources', behavior: 'settings.agentTab.behavior',
};

export interface AgentSettingsProps {
  agent: AgentInfo;
  // Accounts of this agent only
  accounts: AccountInfo[];
  // This agent's latest in-app install, if any
  install?: AgentInstallProgress;
  // Display name of another agent currently installing on the same engine (blocks starting a second install)
  installingAgent?: string;
  // This agent's latest account action, if any (the API key field follows its check)
  accountAction?: AccountAction;
  inventory?: AgentInventory;
  // The select-type configOptions this agent offered in its latest session; undefined until one has been opened
  controls?: ConfigControl[];
  // The built-in agent's model sources (only its dialog shows them)
  providers?: ProvidersState;
  settings: SettingsView;
  env: SettingsEnv;
  on: SettingsHandlers;
  // The shared resources' own page (a shared card's head action)
  onShared?: () => void;
}

// Reasoning levels belong to the current model's picker, not agent-wide visibility settings; permission levels
// (`_permission_mode`), Fast switches (booleans or Devin's Standard / Fast select), and the built-in agent's sidekick
// controls are not model lists either (a plugin agent running it shows this tab)
export const modelControlsOf = (controls?: ConfigControl[]) => controls?.filter(c => !isReasoningControl(c) && c.type !== 'boolean'
  && c.category !== '_permission_mode' && !isFastControl(c)
  && c.category !== SIDEKICK_CATEGORY && c.category !== SIDEKICK_EFFORT_CATEGORY && c.category !== SIDEKICK_FAST_CATEGORY);

// The tabs an agent's dialog offers, with their counts once known. The built-in agent shows its prompts, skills and MCP
// tabs only when it has something there
export function agentTabs(agent: AgentInfo, inventory: AgentInventory | undefined, accounts: AccountInfo[], controls?: ConfigControl[]): { value: AgentTab; label: string; count?: number }[] {
  const tab = (value: AgentTab, count?: number) => ({ value, label: t(TAB_LABEL[value]), count });
  const lists = [
    tab('prompts', inventory?.rules.filter(r => r.exists).length),
    tab('skills', inventory?.skills.length),
    tab('mcp', inventory?.mcp.length),
  ];
  if (agent.id === BUILTIN_AGENT_ID) return [tab('sources'), tab('behavior'), ...lists.filter(l => (l.count ?? 0) > 0)];
  const models = modelControlsOf(controls)?.reduce((n, c) => n + groupModels(c.options).length, 0);
  return [
    tab('overview'),
    tab('models', models),
    ...(agent.accounts || agent.localAccount ? [tab('accounts', agent.accounts ? accounts.length : undefined)] : []),
    ...lists,
  ];
}

// The dialog: the agent's mark and name, its version (or that it is not installed) as the subtitle, its switch; the
// tab strip over the tab's blocks; a footer with the refresh and Done. One fixed height, so a tab switch never resizes it
export function AgentDialog(p: AgentSettingsProps & {
  // A composer shortcut lands directly on models / sources rather than the overview.
  initialTab?: AgentTab;
  // On and installed: one whose CLI is missing reads off, and its switch waits for the install
  enabled: boolean;
  // The last agent on cannot be switched off
  last: boolean;
  onEnabled: (on: boolean) => void;
  // The refresh is in flight: the button spins and ignores clicks
  busy?: boolean;
  onClose: () => void;
}) {
  const { agent, inventory } = p;
  const tabs = agentTabs(agent, inventory, p.accounts, p.controls);
  const [tab, setTab] = useState<AgentTab>(p.initialTab ?? tabs[0]!.value);
  // A tab that went away (the built-in agent's skills emptied) falls back to the first
  const shown = tabs.some(x => x.value === tab) ? tab : tabs[0]!.value;
  const version = inventoryVersion(inventory);
  const sub = agent.id === BUILTIN_AGENT_ID ? t('settings.plugins.bundled') : agent.nativeMissing ? t('settings.install.incomplete') : agent.available === false ? t('settings.plugins.notInstalled') : version;
  const refresh = t('settings.agent.refresh');
  // The engine pushes controls after a provider save. Only a manual refresh probes the sources' model lists.
  const [detect, setDetect] = useState(0);
  return (
    <SettingsDialog wide tall icon={<AgentMark id={agent.id} name={agent.name} />} title={agent.name} sub={sub} onClose={p.onClose}
      control={<Switch checked={p.enabled} disabled={(p.last && p.enabled) || agent.available === false} onChange={p.onEnabled} label={t('settings.agent.enabled', { agent: agent.name })} />}
      footer={<>
        {/* A footer button like Done, not bare text: the dialog's one other action, on the left */}
        <Button disabled={p.busy} onClick={() => { setDetect(n => n + 1); p.on.refreshAgent(agent.id); }} className="shrink-0 disabled:pointer-events-none disabled:opacity-60 [&_svg]:size-icon">
          <span className={cn('inline-flex', p.busy && 'animate-spin live-spin')}><RefreshCw strokeWidth={1.75} /></span>{refresh}
        </Button>
        <span className="flex-1" />
        <Button variant="primary" onClick={p.onClose}>{t('common.done')}</Button>
      </>}>
      <DialogBody>
        <Tabs label={t('settings.agent.title', { agent: agent.name })} items={tabs} value={shown} onChange={setTab} />
        <AgentSettings {...p} tab={shown} detect={detect} />
      </DialogBody>
    </SettingsDialog>
  );
}

// One tab's blocks. The reads it needs run while the dialog is open: the inventory once, the quotas every minute
export function AgentSettings({ agent, accounts, install, installingAgent, accountAction, inventory, controls, providers, settings, env, on, onShared, tab, detect, busy }: AgentSettingsProps & { tab: AgentTab; detect?: number; busy?: boolean }) {
  useEffect(() => { if (!inventory) on.refreshInventory(agent.id); }, [agent.id, inventory, on]);
  // Re-read when the dialog opens and whenever the set of accounts changes (a login finishes while it is open)
  const accountKey = accounts.map(a => a.id).join();
  const hasQuota = !!(agent.accounts || agent.localAccount);
  useEffect(() => {
    if (!hasQuota) return;
    on.refreshQuota?.(agent.id);
    if (agent.manualQuota) return;
    const timer = setInterval(() => on.refreshQuota?.(agent.id), 60_000);
    return () => clearInterval(timer);
  }, [agent.id, hasQuota, agent.manualQuota, accountKey, on]);
  // The built-in agent's behaviour lives in the same file as its sources
  useEffect(() => { if (agent.id === BUILTIN_AGENT_ID && !providers) on.providers?.(); }, [agent.id, providers, on]);

  const sources = { agent, inventory, env, on, onShared };
  switch (tab) {
    case 'overview': return <>
      {agent.install && agent.available === false && <InstallSection agent={agent} install={install} installingAgent={installingAgent} env={env} on={on} />}
      <AgentFacts agent={agent} inventory={inventory} env={env} on={on} />
      {agent.install && agent.available !== false && <InstallSection agent={agent} install={install} installingAgent={installingAgent} env={env} on={on} />}
      {PLAN_AUTO_APPROVE_AGENTS.includes(agent.id) && <PermissionsSection agent={agent} settings={settings} on={on} />}
      <SshHostSection agent={agent} settings={settings} on={on} />
      <ConfigSection files={inventory?.config} env={env} on={on} />
      {agent.id === 'antigravity' && <ForkCacheSection settings={settings} on={on} />}
    </>;
    case 'models': return <ModelsSection agent={agent} controls={modelControlsOf(controls)} nativeReasoning={!!controls?.some(isReasoningControl)} probing={busy} settings={settings} on={on} />;
    case 'accounts': return <>
      {agent.nativeMissing && agent.install && <InstallSection agent={agent} install={install} installingAgent={installingAgent} env={env} on={on} />}
      <AccountsTab agent={agent} accounts={accounts} action={accountAction} on={on} />
    </>;
    case 'prompts': return <PromptsTab {...sources} />;
    case 'skills': return <SkillsTab {...sources} />;
    case 'mcp': return <McpTab {...sources} />;
    case 'sources': return <ProvidersSection state={providers} on={on} detect={detect} />;
    case 'behavior': return <>
      <BehaviorTab state={providers} on={on} />
      <SshHostSection agent={agent} settings={settings} on={on} />
    </>;
  }
}

function AccountsTab({ agent, accounts, action, on }: { agent: AgentInfo; accounts: AccountInfo[]; action?: AccountAction; on: SettingsHandlers }) {
  const saved = accounts.filter(a => !a.plugin);
  const timestamps = agent.localAccount
    ? [agent.localAccount.quota?.fetchedAt]
    : saved.map(a => a.quota?.fetchedAt);
  const rateLimited = !agent.localAccount && saved.length > 0 && saved.every(a => a.quotaIssue === 'rate_limited');
  const { refreshing, disabled: refreshDisabled, refresh } = useQuotaRefresh(agent, timestamps, rateLimited, on.refreshQuota);
  const canRefresh = saved.length > 0 && !agent.credentialsLocked && !!on.refreshQuota;
  const canRefreshLocal = !!agent.localAccount && !localLoginNeeded(agent.localAccount) && agent.localAccount.status !== 'loading' && !!on.refreshQuota;
  return <>
    {/* The sign-in stands where the accounts section keeps "Add account": the section's one action, at its title's end */}
    {agent.localAccount && <Section title={t('quota.officialAccount')} desc={t('quota.local.desc')}
      action={localLoginNeeded(agent.localAccount)
        ? <SectionAction icon={<LogIn />} onClick={() => on.addAccount(agent.id)}>{t('notice.goLogin')}</SectionAction>
        : canRefreshLocal
          ? <SectionAction icon={<span className={cn('inline-flex', refreshing && 'animate-spin live-spin')}><RefreshCw /></span>} disabled={refreshDisabled} onClick={refresh}>{t('common.refresh')}</SectionAction>
          : undefined}>
      <ItemRow title={<AccountLabel label={agent.localAccount.label} detail={agent.localAccount.detail} />}
        extra={<LocalAccountQuota account={agent.localAccount} />} />
    </Section>}
    {agent.accounts && (
      <Section title={t('settings.agent.accounts')} count={accounts.length} desc={t('settings.agent.accounts.desc')}
        action={<div className="flex shrink-0 items-center gap-gap">
          {canRefresh && (
            <SectionAction
              className="mr-0"
              icon={<span className={cn('inline-flex', refreshing && 'animate-spin live-spin')}><RefreshCw /></span>}
              disabled={refreshDisabled}
              onClick={refresh}
            >{t('common.refresh')}</SectionAction>
          )}
          {!agent.nativeMissing && <SectionAction icon={<Plus />} onClick={() => on.addAccount(agent.id)}>{t('settings.agent.addAccount')}</SectionAction>}
        </div>}>
        {agent.credentialsLocked && <ItemRow lead={<LockKeyhole />} title={t('notice.locked.short')}
          trailing={on.unlockCredentials && <SectionAction onClick={() => on.unlockCredentials?.(agent.id)}>{t('notice.unlock')}</SectionAction>} />}
        {accounts.length === 0 && <Note>{t('settings.agent.accounts.none')}</Note>}
        {accounts.map(a => (
          <ItemRow
            key={a.id}
            title={<AccountLabel label={a.label} detail={a.detail} badge={a.badge} source={a.plugin} />}
            extra={(a.quota || a.quotaIssue) && <SavedAccountQuota account={a} />}
            // The bars run to the card's content edge; the hover-only remove stands on the title line above them
            extraWide
            // An account its plugin keeps (`removable: false`) has no remove button
            trailing={a.removable !== false &&
              <IconButton title={t('common.remove')} aria-label={t('common.removeNamed', { name: a.label })} onClick={() => on.removeAccount(a.id)} className="-mr-ctl-bleed text-fg-2 opacity-0 group-hover/row:opacity-100 focus-visible:opacity-100">
                <X strokeWidth={1.5} />
              </IconButton>
            }
          />
        ))}
        {agent.accountKeys && on.addAccountKey && <AccountKeyField agent={agent} action={action} onSave={on.addAccountKey} />}
      </Section>
    )}
  </>;
}

// The other way in beside the section's terminal sign-in (AgentInfo.accountKeys): a pasted API key, sent on paste and
// checked with the vendor before it is stored. Every key is an account of its own; one of an identity already saved
// replaces that account's credential (a rotated key). The second line follows the host-owned check, a refused key is
// explained by the toast, and the account row appears once it is stored
function AccountKeyField({ agent, action, onSave }: { agent: AgentInfo; action?: AccountAction; onSave: (agent: AgentInfo['id'], key: string) => void }) {
  const checking = action?.via === 'key' && action.status === 'pending';
  const label = t('settings.agent.accountKey');
  return (
    <Field label={label} desc={<StableText current={checking ? 'checking' : 'idle'} items={[
      { key: 'idle', text: t('settings.agent.accountKey.desc') },
      { key: 'checking', text: <Shimmer active={checking}>{t('settings.agent.accountKey.checking')}</Shimmer> },
    ]} />}>
      <KeyBox label={label} placeholder={t('settings.agent.accountKey.placeholder')} disabled={checking} sendOnPaste onSave={key => onSave(agent.id, key)} />
    </Field>
  );
}

// The built-in agent's behaviour, one list: the fast model, how it compacts, where it searches the web (with that
// backend's key); Raw mode's switch and system prompt in a block of their own. The approval level is the session's, in
// the composer's mode menu. Pending picks are layered over the file until their own replies land.
function BehaviorTab({ state, on }: { state?: ProvidersState; on: SettingsHandlers }) {
  if (!state) return <Group><Note shimmer>{t('settings.loading')}</Note></Group>;
  const view = { ...state.view, ...state.picks };
  return <>
    <Group>
      <FastModelField view={view} on={on} />
      <CompactionField view={view} on={on} />
      <WebSearchFields view={view} on={on} />
      <ScratchFolderField view={view} on={on} />
    </Group>
    <Section title={t('settings.agent.raw')} desc={t('settings.agent.rawPrompt.desc')}>
      <RawModeField view={view} on={on} />
      <div className="flex py-(--setting-row-pad)">
        <TextBox multiline value={state.view.rawSystemPrompt ?? ''} label={t('settings.agent.rawPrompt')} placeholder={t('settings.agent.rawPrompt.placeholder')}
          onCommit={text => on.providerAction?.({ kind: 'rawSystemPrompt', text: text.trim() ? text : undefined })} />
      </div>
    </Section>
  </>;
}

// The fast model (`fastModel` in providers.json): a cheap model for side jobs such as naming a session from its first
// message. Unset is automatic, and a pick no longer usable reads as automatic, as the agent treats it
function FastModelField({ view, on }: { view: ProvidersView; on: SettingsHandlers }) {
  const models = usableModels(view);
  const stored = view.fastModel ?? '';
  const value = stored === FAST_MODEL_OFF || models.some(m => m.pick === stored) ? stored : '';
  const name = (m: (typeof models)[number]) => m.model.name?.trim() || m.model.id;
  const names = models.map(name);
  const auto = models.find(m => m.pick === view.fastModelAuto);
  const options = [
    // Automatic and off carry a line glyph on the marks' column, so every row of the list leads with one.
    // Automatic names the model it lands on now
    { value: '', label: auto ? t('settings.agent.fastModel.autoModel', { model: name(auto) }) : t('settings.agent.fastModel.auto'), icon: <WandSparkles strokeWidth={1.5} /> },
    { value: FAST_MODEL_OFF, label: t('settings.agent.fastModel.off'), icon: <Ban strokeWidth={1.5} /> },
    // The model on the row; its source as the caption only when two sources offer the same name, one line otherwise
    ...models.map((m, i) => ({
      value: m.pick,
      label: names[i]!,
      ...(names.indexOf(names[i]!) !== names.lastIndexOf(names[i]!) ? { description: m.provider.name.trim() || m.provider.id } : {}),
      icon: <ModelMark family={names[i]!} brand={optionBrand({ id: m.model.id, name: names[i]! })} />,
      hint: m.pick,
    })),
  ];
  return (
    <Field label={t('settings.agent.fastModel')} desc={t('settings.agent.fastModel.desc')}>
      <Select options={options} value={value} label={t('settings.agent.fastModel')}
        onChange={v => { if (v !== value) on.providerAction?.({ kind: 'fastModel', pick: v || undefined }, true); }} />
    </Field>
  );
}

// How the history is compacted (`compaction`): a summary a model writes, or chunks of the finished turns that keep the
// user's messages and the final replies, with no model call
const COMPACTION_KEYS: Record<CompactionStrategy, { label: MsgKey; desc: MsgKey }> = {
  summary: { label: 'settings.agent.compaction.summary', desc: 'settings.agent.compaction.summary.desc' },
  chunk: { label: 'settings.agent.compaction.chunk', desc: 'settings.agent.compaction.chunk.desc' },
};

function CompactionField({ view, on }: { view: ProvidersView; on: SettingsHandlers }) {
  const strategy = compactionOf(view);
  return (
    // Both descriptions are laid out, so a pick never changes the row's height
    <Field label={t('settings.agent.compaction')} desc={<StableText current={strategy} items={COMPACTION_STRATEGIES.map(v => ({ key: v, text: t(COMPACTION_KEYS[v].desc) }))} />}>
      <Select options={COMPACTION_STRATEGIES.map(v => ({ value: v, label: t(COMPACTION_KEYS[v].label) }))} value={strategy} label={t('settings.agent.compaction')}
        onChange={v => { if (v !== strategy) on.providerAction?.({ kind: 'compaction', strategy: v }, true); }} />
    </Field>
  );
}

// Raw mode in the mode menu (`rawMode`): off by default, since it is for talking to a model with nothing around it.
// Open sessions pick up changes too; one already in Raw mode keeps it either way
function RawModeField({ view, on }: { view: ProvidersView; on: SettingsHandlers }) {
  return (
    <Field label={t('settings.agent.rawMode')} desc={t('settings.agent.rawMode.desc')}>
      <Switch checked={!!view.rawMode} onChange={v => on.providerAction?.({ kind: 'rawMode', on: v }, true)} label={t('settings.agent.rawMode')} />
    </Field>
  );
}

// Where sessions keep temp files (`scratchPlace`): a folder per project under Acpira's data folder by default, so nothing
// lands in the project; the project's `.acpira/tmp`; or the system's temp folder, for a synced or slow disk. Each
// session's folder goes with it, and one that has a folder keeps it; sessions opened from then on follow a pick
const SCRATCH_KEYS: Record<ScratchPlace, { label: MsgKey; desc: MsgKey }> = {
  data: { label: 'settings.agent.scratchFolder.data', desc: 'settings.agent.scratchFolder.data.desc' },
  project: { label: 'settings.agent.scratchFolder.project', desc: 'settings.agent.scratchFolder.project.desc' },
  off: { label: 'settings.agent.scratchFolder.off', desc: 'settings.agent.scratchFolder.off.desc' },
};

function ScratchFolderField({ view, on }: { view: ProvidersView; on: SettingsHandlers }) {
  const place = scratchPlaceOf(view);
  return (
    // Every description is laid out, so a pick never changes the row's height
    <Field label={t('settings.agent.scratchFolder')} desc={<StableText current={place} items={SCRATCH_PLACES.map(v => ({ key: v, text: t(SCRATCH_KEYS[v].desc) }))} />}>
      <Select options={SCRATCH_PLACES.map(v => ({ value: v, label: t(SCRATCH_KEYS[v].label) }))} value={place} label={t('settings.agent.scratchFolder')}
        onChange={v => { if (v !== place) on.providerAction?.({ kind: 'scratchPlace', place: v }, true); }} />
    </Field>
  );
}

// The websearch backend (`webSearch`): the free hosted endpoints, Jina Search with the user's key, or DeepSeek's Search
// API. Picking a keyed backend adds its key row under the picker (DeepSeek's only when it goes to DeepSeek's own API);
// a key goes to secrets.json and never comes back
const WEB_SEARCH_KEYS: Record<WebSearchBackend, { label: MsgKey; desc: MsgKey }> = {
  default: { label: 'settings.agent.webSearch.default', desc: 'settings.agent.webSearch.default.desc' },
  jina: { label: 'settings.agent.webSearch.jina', desc: 'settings.agent.webSearch.jina.desc' },
  deepseek: { label: 'settings.agent.webSearch.deepseek', desc: 'settings.agent.webSearch.deepseek.desc' },
};

// The key rows of the keyed backends
const WEB_KEY_FIELDS: Record<Exclude<WebSearchBackend, 'default'>, { label: MsgKey; placeholder: MsgKey }> = {
  jina: { label: 'settings.agent.webSearch.key', placeholder: 'settings.agent.webSearch.key.placeholder' },
  deepseek: { label: 'settings.agent.webSearch.deepseekKey', placeholder: 'settings.agent.webSearch.deepseekKey.placeholder' },
};

function WebSearchFields({ view, on }: { view: ProvidersView; on: SettingsHandlers }) {
  const backend = webSearchOf(view);
  return <>
    {/* Every description is laid out, so a pick never changes the picker row's height */}
    <Field label={t('settings.agent.webSearch')} desc={<StableText current={backend} items={WEB_SEARCH_BACKENDS.map(v => ({ key: v, text: t(WEB_SEARCH_KEYS[v].desc) }))} />}>
      <Select options={WEB_SEARCH_BACKENDS.map(v => ({ value: v, label: t(WEB_SEARCH_KEYS[v].label) }))} value={backend} label={t('settings.agent.webSearch')}
        onChange={v => { if (v !== backend) on.providerAction?.({ kind: 'webSearch', backend: v }, true); }} />
    </Field>
    {backend === 'jina' && <WebKeyField backend="jina" stored={!!view.webKeys?.includes('jina')} on={on} />}
    {backend === 'deepseek' && <DeepSeekRows view={view} on={on} />}
  </>;
}

// Where DeepSeek's search goes: DeepSeek's own API (with the key row below) or a model source that serves the same
// /v1/tools/search, such as a gateway, whose address and key are used. Sources with a key are offered, plus the one
// already picked
function DeepSeekRows({ view, on }: { view: ProvidersView; on: SettingsHandlers }) {
  const via = view.webSearchVia ?? '';
  const sources = view.providers.filter(p => p.hasKey || p.id === via);
  const options = [{ value: '', label: t('settings.agent.webSearch.via.official') }, ...sources.map(p => ({ value: p.id, label: p.name || p.id }))];
  return (
    <>
      <Field label={t('settings.agent.webSearch.via')} desc={t('settings.agent.webSearch.via.desc')}>
        <Select options={options} value={via} label={t('settings.agent.webSearch.via')}
          onChange={v => { if (v !== via) on.providerAction?.({ kind: 'webSearch', backend: 'deepseek', via: v }, true); }} />
      </Field>
      {via === '' && <WebKeyField backend="deepseek" stored={!!view.webKeys?.includes('deepseek')} on={on} />}
    </>
  );
}

// A keyed backend's key, in the right column like any control. The second line says whether one is stored, which is all
// the page ever learns about it
function WebKeyField({ backend, stored, on }: { backend: Exclude<WebSearchBackend, 'default'>; stored: boolean; on: SettingsHandlers }) {
  const label = t(WEB_KEY_FIELDS[backend].label);
  return (
    <Field label={label} desc={<span className="inline-flex items-center gap-1.5"><Dot ok={stored} warn={!stored} />{stored ? t('settings.providers.keySaved') : t('settings.agent.webSearch.noKey')}</span>}>
      <KeyBox label={label} placeholder={stored ? t('settings.providers.keyKept') : t(WEB_KEY_FIELDS[backend].placeholder)}
        onSave={key => on.providerAction?.({ kind: 'webSearch', backend, key })} />
    </Field>
  );
}

// Host-side permission handling for this agent; only Plan mode auto-approval so far
function PermissionsSection({ agent, settings, on }: { agent: AgentInfo; settings: SettingsView; on: SettingsHandlers }) {
  const enabled = settings.planAutoApprove.includes(agent.id);
  const toggle = (v: boolean) => on.setSetting('planAutoApprove', v
    ? [...settings.planAutoApprove, agent.id]
    : settings.planAutoApprove.filter(id => id !== agent.id));
  return (
    <Section title={t('settings.agent.permissions')} desc={t('settings.agent.permissions.desc')}>
      <Field label={t('settings.planAutoApprove')} desc={t('settings.planAutoApprove.desc', { agent: agent.name })}>
        <Switch checked={enabled} onChange={toggle} label={t('settings.planAutoApprove')} />
      </Field>
    </Section>
  );
}

// Opt-in local loopback forwarding of agy's Cloud Code requests so Gemini native forks can reuse prompt prefixes (off by default)
function ForkCacheSection({ settings, on }: { settings: SettingsView; on: SettingsHandlers }) {
  return (
    <Section title={t('settings.agent.forkCache')} desc={t('settings.agent.forkCache.sectionDesc')}>
      <Field label={t('settings.agent.forkCache.toggle')} desc={t('settings.agent.forkCache.desc')}>
        <Switch checked={settings.antigravityForkCache} onChange={v => on.setSetting('antigravityForkCache', v)} label={t('settings.agent.forkCache.toggle')} />
      </Field>
    </Section>
  );
}

// Where the agent runs in a folder on an SSH host (`sshLocalAgents`), for the agents that can run on this machine there
// (`canRunHere`): off, the host's own engine runs it like every other agent. Only where SSH hosts are offered (the
// desktop app). Every CLI keeps its sign-in here; only the built-in agent stops with this machine. A host may say
// otherwise for itself (its dialog, `ConnectionView.localAgents`) and then outranks this switch there
const SSH_LOCAL_DESC: Record<string, MsgKey> = { acpira: 'settings.agent.sshLocal.descBuiltin' };
function SshHostSection({ agent, settings, on }: { agent: AgentInfo; settings: SettingsView; on: SettingsHandlers }) {
  if (!canRunHere(agent) || !remoteOffered()) return null;
  const enabled = runsHereOnSsh(agent, settings.sshLocalAgents);
  const toggle = (v: boolean) => on.setSetting('sshLocalAgents', setSshLocal(settings.sshLocalAgents, agent, v));
  return (
    <Section title={t('settings.agent.sshHosts')} desc={t('settings.agent.sshHosts.desc')}>
      <Field label={t('settings.agent.sshLocal')} desc={t(SSH_LOCAL_DESC[agent.id] ?? 'settings.agent.sshLocal.descClaude')}>
        <Switch checked={enabled} onChange={toggle} label={t('settings.agent.sshLocal')} />
      </Field>
    </Section>
  );
}

// Runtime card: executable (with install state), version, adapter / engine for npm-packaged adapters, and the latest
// launch outcome. Only paths may truncate; the words around them keep their width
const HEALTH_LABEL: Record<AgentHealthStage, MsgKey> = {
  ready: 'settings.health.ready',
  spawn_failed: 'settings.health.spawnFailed',
  handshake_failed: 'settings.health.handshakeFailed',
  auth_required: 'settings.health.authRequired',
};

function AgentFacts({ agent, inventory: live, env, on }: { agent: AgentInfo; inventory?: AgentInventory; env: SettingsEnv; on: SettingsHandlers }) {
  // A rescan (the executable appeared or vanished, e.g. an install finished) keeps the last settled rows on screen, only the
  // executable shimmering, until the reply replaces them in one step. Dropping them collapsed the card to the probe's two
  // rows and grew it back half a second later, moving the install section under the reader (reported 2026-10-14)
  const [settled, setSettled] = useState(live && { inventory: live, searched: agent.searched });
  if (live && (settled?.inventory !== live || settled.searched !== agent.searched)) setSettled({ inventory: live, searched: agent.searched });
  const inventory = live ?? settled?.inventory;
  const searched = live ? agent.searched : settled?.searched ?? agent.searched;
  const [editingBinary, setEditingBinary] = useState(false);
  const canSetBinary = !!on.setAgentBinary && agent.id !== BUILTIN_AGENT_ID;
  const sep = t('common.metaSep');
  const adapter = inventory?.adapter?.adapter;
  const version = inventoryVersion(inventory);
  const versionName = inventory?.cliVersion ? agent.name : inventory?.runtime?.version ? inventory.runtime.name ?? agent.name : adapter?.name ?? agent.name;
  const engine = inventory?.adapter?.engine;
  const health = inventory?.health;
  const missingExecutable = agent.missing?.length
    ? t('settings.agent.notInstalled', { command: agent.missing.join(', ') })
    : t('settings.agent.executableMissing');
  // The adapter version can already be the one shown in the version row.
  const adapterText = adapter && version !== adapter.version
    ? (adapter.version ? t('settings.agent.version', { name: adapter.name, version: adapter.version }) : adapter.name)
    : undefined;
  const engineText = engine
    ? engine.override
      ? t('settings.fact.engineOverride', { name: engine.name, env: engine.overrideEnv ?? '', path: engine.override })
      : `${engine.version ? t('settings.agent.version', { name: engine.name, version: engine.version }) : engine.name}${sep}${engine.nativeMissing ? t('settings.fact.nativeMissing', { package: engine.nativeMissing }) : t('settings.fact.bundled')}`
    : undefined;
  return <>
    {/* A status of "sign-in required" carries the sign-in where the engine can start one without a session: the account
        layer's import / terminal login, or the official account's CLI login. Other agents sign in from the chat's notice,
        with the methods their ACP handshake offers */}
    <Section title={t('settings.agent.runtime')} desc={t('settings.agent.runtime.desc')}
      action={!agent.nativeMissing && health?.stage === 'auth_required' && (agent.accounts || agent.localAccount) && <SectionAction icon={<LogIn />} onClick={() => on.addAccount(agent.id)}>{t('notice.goLogin')}</SectionAction>}>
      <FactRow label={t('settings.fact.binary')} trailing={canSetBinary && (
        <SectionAction onClick={() => setEditingBinary(true)}>
          {t(inventory?.customBinary ? 'settings.agent.binaryChange' : 'settings.agent.binarySet')}
        </SectionAction>
      )}>
        {live === undefined
          ? <Shimmer className="font-sans">{t('settings.agent.probing')}</Shimmer>
          : live.binary
            ? <PathText path={live.binary} env={env} />
            : <span className="truncate" title={missingExecutable}>{missingExecutable}</span>}
      </FactRow>
      {!inventory?.binary && searched?.length ? <SearchedDirs dirs={searched} env={env} /> : null}
      {adapterText && <FactRow label={t('settings.fact.adapter')} title={adapter?.root}><span className="truncate">{adapterText}</span></FactRow>}
      {engineText && (
        <FactRow label={t('settings.fact.engine')} title={agent.nativeMissing ? engineText : engine?.nativeMissing ? t('settings.fact.nativeMissingHint', { package: engine.nativeMissing }) : engine?.override}>
          <span className="truncate">{engineText}</span>
        </FactRow>
      )}
      <FactRow label={t('settings.fact.version')}>
        {version ? t('settings.agent.version', { name: versionName, version })
          : t(inventory?.binary === null ? 'settings.plugins.notInstalled' : inventory ? 'settings.fact.versionUnknown' : 'settings.agent.probing')}
      </FactRow>
      {/* Always a row, like Version: the first probe's reply only replaces its text. A row that appeared with the reply
          grew the card and pushed the page down about a third of a second after it opened (reported 2026-10-14 on the
          README's built-in agent clip) */}
      <FactRow label={t('settings.fact.status')} title={health ? [health.at, health.error].filter(Boolean).join('\n') : undefined}>
        {health ? (
          <span className="truncate">{t(HEALTH_LABEL[health.stage])}{health.error && health.stage !== 'ready' ? `${sep}${health.error}` : ''}</span>
        ) : t('settings.fact.noLive')}
      </FactRow>
    </Section>
    {editingBinary && on.setAgentBinary && (
      <BinaryPathDialog
        agent={agent}
        current={inventory?.binary ?? null}
        custom={inventory?.customBinary}
        onBrowse={on.pickFile}
        onSave={path => on.setAgentBinary!(agent.id, path)}
        onClose={() => setEditingBinary(false)}
      />
    )}
  </>;
}

// Manual executable path override (written to ~/.acpira/agents.json). Built-in agents can reset back to automatic
// PATH / official-directory discovery; the desktop app also offers a native file picker via `onBrowse`
export function BinaryPathDialog({ agent, current, custom, onBrowse, onSave, onClose }: {
  agent: AgentInfo;
  current: string | null;
  custom?: string;
  onBrowse?: () => Promise<string | undefined>;
  onSave: (path?: string) => void;
  onClose: () => void;
}) {
  const [value, setValue] = useState(custom ?? current ?? '');
  const [picking, setPicking] = useState(false);
  const browse = () => {
    if (!onBrowse || picking) return;
    setPicking(true);
    void onBrowse().then(path => {
      if (path) setValue(path);
    }).finally(() => setPicking(false));
  };
  const trimmed = value.trim();
  const save = () => {
    if (trimmed || custom) onSave(trimmed || undefined);
    onClose();
  };
  const reset = () => {
    onSave(undefined);
    onClose();
  };
  return (
    <SettingsDialog icon={<AgentMark id={agent.id} name={agent.name} />} title={t('settings.agent.binaryDialogTitle')} sub={agent.name} onClose={onClose}
      footer={<>
        {custom && (
          <Button onClick={reset} className="shrink-0 [&_svg]:size-icon">
            <RotateCcw strokeWidth={1.75} />{t('settings.agent.binaryReset')}
          </Button>
        )}
        <span className="flex-1" />
        <Button onClick={onClose}>{t('common.cancel')}</Button>
        <Button variant="primary" onClick={save}>{t('common.save')}</Button>
      </>}>
      <DialogBody>
        <FormField label={t('settings.fact.binary')}>
          <div className="flex min-w-0 items-center gap-2">
            <input autoFocus value={value} aria-label={t('settings.fact.binary')}
              placeholder={current ?? agent.missing?.[0] ?? agent.id}
              spellCheck={false}
              onChange={e => setValue(e.target.value)}
              onKeyDown={e => { if (e.key === 'Enter' && !e.nativeEvent.isComposing) save(); }}
              className={cn(inputBox, 'h-ctl flex-1 bg-hover font-mono')} />
            {onBrowse && <Button disabled={picking} onClick={browse}>{t('settings.agent.binaryBrowse')}</Button>}
          </div>
        </FormField>
        <p className="m-0 px-(--form-label-inset) text-3 text-fg-3 [overflow-wrap:anywhere]">{t('settings.agent.binaryNote')}</p>
      </DialogBody>
    </SettingsDialog>
  );
}

// Where the host looked for a CLI it did not find: an install outside these directories needs its directory on PATH
function SearchedDirs({ dirs, env }: { dirs: string[]; env: SettingsEnv }) {
  const win = dirs.some(d => pathSep(d) === '\\') || pathSep(env.home) === '\\';
  const title = `${dirs.join('\n')}\n\n${t(win ? 'settings.agent.searchedHintWin' : 'settings.agent.searchedHint')}`;
  return (
    <FactRow label={t('settings.fact.searched')} title={title}>
      <span className="truncate">{dirs.map(d => shortPath(d, env)).join('  ')}</span>
    </FactRow>
  );
}

// Keep installation commands reachable after detection, including agents whose CLI is already installed. Install runs the
// line in the background on the engine's machine (the remote host of a Remote window) and streams its log here; the
// command row keeps a copy button and a terminal fallback for installers that want a person at the keyboard.
function InstallSection({ agent, install, installingAgent, env, on }: { agent: AgentInfo; install?: AgentInstallProgress; installingAgent?: string; env: SettingsEnv; on: SettingsHandlers }) {
  const { command, docs } = agent.install!;
  const repair = agent.nativeMissing;
  const running = install?.status === 'running';
  const busyLabel = !running && installingAgent ? t('settings.install.busy', { agent: installingAgent }) : undefined;
  const blocked = !!busyLabel;
  const [nodePrompt, setNodePrompt] = useState(false);
  const [askedFrom, setAskedFrom] = useState<AgentInstallProgress | null | undefined>(undefined);
  const [lastStatus, setLastStatus] = useState(install?.status);
  if (lastStatus !== install?.status) {
    const wasRunning = lastStatus === 'running';
    setLastStatus(install?.status);
    if (wasRunning && install?.status === 'failed' && install.missingNode) setNodePrompt(true);
    if (install?.status === 'running' || install?.status === 'success') setNodePrompt(false);
  }
  if (blocked && nodePrompt) setNodePrompt(false);
  if (askedFrom !== undefined && install !== askedFrom) {
    if (install?.status === 'failed' && install.missingNode) {
      setAskedFrom(undefined);
      setNodePrompt(true);
    } else if (install?.status === 'success' || install?.status === 'cancelled' || install?.status === 'failed') {
      setAskedFrom(undefined);
    }
  }
  const startInstall = () => {
    if (blocked) return;
    setAskedFrom(install ?? null);
    on.installAgent(agent.id);
  };
  const action = command && (running
    ? <SectionAction icon={<X />} onClick={() => on.cancelInstall?.(agent.id)} disabled={!on.cancelInstall}>{t('settings.install.cancel')}</SectionAction>
    : <SectionAction icon={<Download />} onClick={startInstall} disabled={blocked} title={busyLabel}>{t(repair ? 'settings.install.repair' : 'settings.install.run')}</SectionAction>);
  return <>
    <Section title={repair ? t('settings.install.incomplete') : t('settings.install.title', { agent: agent.name })}
      desc={repair ? t('host.nativeMissing', { agent: agent.name, package: repair }) : command ? t('settings.install.desc') : undefined}
      action={action}>
      {command && install && (
        <InstallProgressRow
          install={install}
          env={env}
          busyLabel={busyLabel}
          onPromptNode={install.status === 'failed' && install.missingNode ? () => setNodePrompt(true) : undefined}
        />
      )}
      {command && !repair && (
        <ItemRow
          title={t('settings.install.command')}
          desc={<span title={command}>{command}</span>}
          trailing={<span className="flex items-center gap-1">
            {on.installInTerminal && (
              <IconButton size="sm" title={t('settings.install.terminal')} aria-label={t('settings.install.terminal')} onClick={() => on.installInTerminal?.(agent.id)} disabled={running} className="text-fg-2">
                <Terminal strokeWidth={1.75} />
              </IconButton>
            )}
            <CopyButton text={command} />
          </span>}
        />
      )}
      {docs && <ItemRow title={t('settings.install.docs')} desc={hostOf(docs)} onOpen={() => on.openExternal(docs)} />}
    </Section>
    {nodePrompt && (
      <NodeInstallDialog
        agentName={agent.name}
        onConfirm={() => on.installAgent(agent.id, true)}
        onManual={() => on.openExternal(NODEJS_DOWNLOAD_URL)}
        onClose={() => setNodePrompt(false)}
      />
    )}
  </>;
}

const INSTALL_STATUS: Record<AgentInstallProgress['status'], MsgKey> = {
  running: 'settings.install.running',
  success: 'settings.install.success',
  failed: 'settings.install.failed',
  cancelled: 'settings.install.cancelled',
};

// The latest in-app install as one status line in every state, so streaming output never resizes the card: while it
// runs the line carries the installer's newest output in place, and a success keeps the route it took (proxy, npm
// prefix) there instead. The whole log waits behind a toggle in a box of fixed height and opens by itself when the
// install fails; a success has no log. Reported 2026-10-14: the log used to grow under the row line by line, up to the
// output cap, and fold away on success
function InstallProgressRow({ install, env, busyLabel, onPromptNode }: { install: AgentInstallProgress; env: SettingsEnv; busyLabel?: string; onPromptNode?: () => void }) {
  const { status } = install;
  const running = status === 'running';
  const [open, setOpen] = useState(status === 'failed');
  // A new run starts folded and a failure opens its log; otherwise the reader's own toggle holds
  const [seen, setSeen] = useState(status);
  if (seen !== status) {
    setSeen(status);
    if (status === 'running' || status === 'failed') setOpen(status === 'failed');
  }
  const label = t(INSTALL_STATUS[status]);
  const facts = [
    install.proxy && t('settings.install.proxy', { proxy: install.proxy }),
    install.prefix && t('settings.install.prefix', { dir: shortPath(install.prefix, env) }),
  ].filter(Boolean).join(t('common.metaSep'));
  // Skip a lone echoed `$ <cmd>` line when missingNode failed before the command ever ran, so the row does not unfold an
  // empty command box that only repeats the Install command row right below it
  const hasRealLog = !(install.missingNode && install.log.length === 1 && install.log[0]!.startsWith('$ '));
  const log = status !== 'success' && install.log.length > 0 && hasRealLog;
  const newest = running ? newestLine(install.log) : undefined;
  const detail = running ? newest || facts || undefined : status === 'failed' && install.error ? undefined : facts || undefined;
  return (
    <Collapsible.Root open={log && open} onOpenChange={setOpen}>
      <ItemRow
        // Top-aligned under an error or action so the status title stays anchored with the log toggle on the first line
        className={cn((install.error || onPromptNode) && 'items-start')}
        title={running ? <Shimmer>{label}</Shimmer> : <span className={cn(status === 'cancelled' ? 'text-fg-2' : 'text-fg-1')}>{label}</span>}
        desc={detail && <span title={detail}>{detail}</span>}
        extra={(install.error || onPromptNode) && <>
          {install.error && <p className="m-0 text-3 text-fg-3 [overflow-wrap:anywhere]">{install.error}</p>}
          {onPromptNode && (
            <div className="py-gap-half">
              <Button variant="primary" disabled={!!busyLabel} title={busyLabel} onClick={onPromptNode} className="disabled:pointer-events-none disabled:opacity-50">
                {t('settings.install.nodeConfirm')}
              </Button>
            </div>
          )}
        </>}
        // One text line tall: the button overflows into the row's padding, so the row keeps its height when a success
        // drops the toggle, and under an error it stays on the status line
        trailing={log && (
          <span className="flex h-(--text-2-lh) items-center">
            <IconButton title={t('settings.install.log')} aria-label={t('settings.install.log')} aria-expanded={open} onClick={() => setOpen(v => !v)} className="-mr-ctl-bleed text-fg-2">
              {open ? <ChevronUp strokeWidth={1.75} /> : <ChevronDown strokeWidth={1.75} />}
            </IconButton>
          </span>
        )}
      />
      {log && <Collapsible.Panel>
        <div className="flex flex-col gap-2 pb-(--setting-row-pad)">
          {facts && <p className="m-0 text-3 text-fg-3 [overflow-wrap:anywhere]">{facts}</p>}
          <InstallLog lines={install.log} fixed={running} />
        </div>
      </Collapsible.Panel>}
    </Collapsible.Root>
  );
}

// The installer's newest line with something on it; a blank line would read as a stall
function newestLine(lines: string[]): string | undefined {
  for (let i = lines.length - 1; i >= 0; i--) {
    const line = lines[i];
    if (line?.trim()) return line;
  }
  return undefined;
}

// The log tail in the command output frame: exactly --install-log-lines tall while the install runs, so lines stream
// inside it, and at most that once it ended. Kept scrolled to the newest line unless the reader scrolled up
function InstallLog({ lines, fixed }: { lines: string[]; fixed: boolean }) {
  const box = useRef<HTMLPreElement | null>(null);
  const pinned = useRef(true);
  const fade = useScrollFade<HTMLPreElement>();
  const setBox = useCallback((el: HTMLPreElement | null) => {
    box.current = el;
    return fade(el);
  }, [fade]);
  useLayoutEffect(() => {
    const el = box.current;
    if (el && pinned.current) el.scrollTop = el.scrollHeight;
  }, [lines]);
  return (
    <div className="code-output">
      <pre
        ref={setBox}
        tabIndex={0}
        aria-label={t('settings.install.log')}
        onScroll={e => { const el = e.currentTarget; pinned.current = el.scrollHeight - el.scrollTop - el.clientHeight < 4; }}
        className={cn('scroll-fade scroll-thin m-0 overflow-auto px-command-x py-command-y font-mono text-mono whitespace-pre-wrap text-fg-2 [overflow-wrap:anywhere]',
          fixed ? 'h-install-log' : 'max-h-install-log')}
      >{lines.join('\n')}</pre>
    </div>
  );
}

// Copies the line and confirms with a check for a moment
function CopyButton({ text }: { text: string }) {
  const [copied, setCopied] = useState(false);
  useEffect(() => {
    if (!copied) return;
    const h = setTimeout(() => setCopied(false), 1500);
    return () => clearTimeout(h);
  }, [copied]);
  const Icon = copied ? Check : Copy;
  return (
    <IconButton size="sm" title={t('common.copy')} aria-label={t('common.copy')} onClick={() => { void navigator.clipboard.writeText(text).then(() => setCopied(true)); }} className="-mr-ctl-sm-bleed text-fg-2">
      <Icon strokeWidth={1.5} />
    </IconButton>
  );
}

function hostOf(url: string): string {
  try { return new URL(url).host; } catch { return url; }
}

// Option families with a show / hide switch each; reasoning controls are excluded by the caller.
// The lists only ever come over ACP, so before the first session there is nothing to show. The family in use can be
// switched off too — the composer keeps the current value reachable on its own (visibleOptions). The search field with
// the master switch on top, then one block per group, rows with what the family spans. An adapter that classifies its
// sources gets one block per source (official or custom as the second line), so one provider's models switch together;
// every block head carries a switch over all its models, the search aside
function ModelsSection({ agent, controls, nativeReasoning, probing, settings, on }: { agent: AgentInfo; controls?: ConfigControl[]; nativeReasoning?: boolean; probing?: boolean; settings: SettingsView; on: SettingsHandlers }) {
  const [query, setQuery] = useState('');
  const [expanded, setExpanded] = useState(false);
  const catalogs = (controls ?? []).map(control => ({ control, families: prioritizeModels(groupModels(control.options, agent.id)) }));
  const total = catalogs.reduce((count, catalog) => count + catalog.families.length, 0);
  const hidden = settings.hiddenOptions[agent.id] ?? {};
  const enabled = catalogs.reduce((count, { control, families }) => count + families.filter(family => !familyHidden(family, hidden[control.id] ?? [])).length, 0);
  const save = (forAgent: Record<string, string[]>) => {
    for (const id of Object.keys(forAgent)) if (!forAgent[id]!.length) delete forAgent[id];
    const all = { ...settings.hiddenOptions, [agent.id]: forAgent };
    if (!Object.keys(forAgent).length) delete all[agent.id];
    on.setSetting('hiddenOptions', all);
  };
  const toggle = (c: ConfigControl, f: ModelFamily, show: boolean) => {
    const cur = hidden[c.id] ?? [];
    const next = setFamilyVisible(c.options, cur, f.key, show);
    save({ ...hidden, [c.id]: next });
  };
  const toggleAll = (show: boolean) => {
    const next = { ...hidden };
    for (const { control, families } of catalogs) next[control.id] = setModelsVisible(families, hidden[control.id] ?? [], show);
    save(next);
  };
  const searching = !!query.trim();
  let remaining = searching || expanded ? Infinity : MODEL_PREVIEW_LIMIT;
  let matched = 0;
  const visible = catalogs.map(catalog => {
    const found = filterModels(catalog.families, query);
    matched += found.length;
    const families = found.slice(0, remaining);
    remaining -= families.length;
    return { ...catalog, all: catalog.families, families, found };
  });
  const sep = t('common.metaSep');
  // What the family spans in words — its effort levels, Fast / Ultra Fast / Priority / 1M / Deprecated — the row's second line.
  // When the agent has a native reasoning control (or efforts only differ across free vs Priority defaults), omit baked defaults
  const summary = (f: ModelFamily) => {
    if (f.variants.length === 1) {
      const v = f.variants[0]!;
      if (v.name === f.name) return undefined;
      if (v.lead) return variantLabel(v, f, { standard: t('composer.standard') });
      const parts = [
        !nativeReasoning && v.effort,
        v.ultraFast ? 'Ultra Fast' : v.fast && 'Fast',
        v.priority && 'Priority',
        v.long && '1M',
        v.deprecated && 'Deprecated',
      ].filter(Boolean);
      return parts.join(sep) || (!nativeReasoning ? t('composer.standard') : undefined);
    }
    // Fusion is one row for all 210 pairs: the switch hides the whole feature, so the line says what it spans
    const fusion = f.fusion && t('composer.fusionSummary', { leads: f.fusion.leads.length, sidekicks: f.fusion.sidekicks.length });
    const levels = !f.fusion && !hasEmbeddedEfforts(f) && (nativeReasoning || f.hasPriority) ? [] : f.efforts.filter(Boolean);
    const parts = [
      fusion,
      levels.length > 0 && `${t('settings.providers.model.thinking')} ${levels.join(' / ')}`,
      f.hasFast && 'Fast',
      f.hasUltraFast && 'Ultra Fast',
      f.hasPriority && 'Priority',
      f.hasLong && t('settings.providers.model.ctx', { n: '1M' }),
      f.deprecated && 'Deprecated',
    ].filter(Boolean);
    return parts.join(sep) || undefined;
  };
  // An empty list under a probe in flight (the first one an unused agent gets on opening) loads rather than says none
  if (controls === undefined || (probing && !controls.length)) return <Section><Note shimmer>{t('settings.loading')}</Note></Section>;
  if (!controls.length) return <Section><Note>{t('settings.models.none')}</Note></Section>;
  // One block per group
  const groups = visible.flatMap(({ control: c, all, families, found }) => {
    if (!families.length) return [];
    // Translate standard categories; preserve names supplied by custom controls.
    const title = c.category === 'model' ? t('settings.models.selection')
      : c.category === 'collaboration_mode' ? t('settings.models.collaboration') : c.name;
    // Agent adapters classify model sources: one block per source, official ones first; unclassified ACP options retain
    // their own group. Counts cover the whole match, not just the rows the preview limit leaves
    const split = c.category === 'model' && all.some(f => f.sourceKind);
    const kindTitle = { official: t('settings.models.official'), custom: t('settings.models.custom') };
    const blocks: { key: string; title: string; desc?: string; keep: (f: ModelFamily) => boolean }[] = split
      ? [...(['official', 'custom'] as const).flatMap(kind => [...new Set(all.filter(f => f.sourceKind === kind).map(f => f.source))].map(source => ({
          key: `${kind}:${source ?? ''}`, title: source ?? kindTitle[kind], desc: source ? kindTitle[kind] : undefined,
          keep: (f: ModelFamily) => f.sourceKind === kind && f.source === source,
        }))), { key: 'other', title, keep: (f: ModelFamily) => !f.sourceKind }]
      : [{ key: c.id, title, keep: () => true }];
    return blocks.map(g => {
      const rows = families.filter(g.keep);
      const sources = [...new Set(rows.map(f => f.source).filter((s): s is string => !!s))];
      return { control: c, key: `${c.id}:${g.key}`, title: g.title, desc: g.desc ?? (sources.length > 0 ? sources.join(sep) : undefined),
        count: found.filter(g.keep).length, rows, members: all.filter(g.keep) };
    }).filter(g => g.rows.length);
  });
  // A block's switch: on while every model of the block is shown, flipping it shows or hides them all
  const toggleBlock = (c: ConfigControl, members: ModelFamily[], show: boolean) =>
    save({ ...hidden, [c.id]: setModelsVisible(members, hidden[c.id] ?? [], show) });
  return (
    <>
      <SearchRow value={query} onChange={setQuery}>
        <span className="sr-only" aria-live="polite">{t('settings.models.enabled', { count: enabled, total })}</span>
        <span className="flex items-center gap-2 text-2 text-fg-2" title={t('settings.models.enabled', { count: enabled, total })}>
          {t('settings.models.all')}
          <Switch checked={total > 0 && enabled === total} disabled={total === 0} onChange={toggleAll} label={t('settings.models.all')} />
        </span>
      </SearchRow>
      {groups.map(g => {
        const off = hidden[g.control.id] ?? [];
        return (
          <Section key={g.key} title={g.title} count={g.count} desc={g.desc}
            action={<Switch checked={g.members.every(f => !familyHidden(f, off))} onChange={v => toggleBlock(g.control, g.members, v)}
              label={t('settings.providers.allModels', { name: g.title })} />}>
            {g.rows.map(f => {
              const shown = !familyHidden(f, off);
              const name = familyLabel(g.control, f);
              return (
                <ItemRow key={f.key} title={name} desc={summary(f) || f.source}
                  trailing={<Switch checked={shown} onChange={v => toggle(g.control, f, v)} label={`${name}${sep}${f.source ?? g.control.name}`} />} />
              );
            })}
          </Section>
        );
      })}
      {searching && matched === 0 && <Group><Note>{t('settings.models.noResults')}</Note></Group>}
      {!searching && total > MODEL_PREVIEW_LIMIT && (
        <button type="button" aria-expanded={expanded} onClick={() => setExpanded(value => !value)}
          className="-ml-2 flex h-ctl items-center gap-1.5 self-start rounded-md px-2 text-2 text-fg-2 transition-colors hover:bg-hover hover:text-fg-1 [&_svg]:size-icon">
          {expanded ? <ChevronUp strokeWidth={1.75} /> : <ChevronDown strokeWidth={1.75} />}
          {expanded ? t('settings.models.showLess') : t('settings.models.showMore')}
        </button>
      )}
    </>
  );
}

// Where an item of the agent's lists comes from: the shared ~/.agents (linked or read natively), this project, or the
// agent's own files. Read off the path, which is all the inventory carries
type Origin = 'shared' | 'project' | 'own';
const ORIGINS: Origin[] = ['shared', 'project', 'own'];

function originOf(path: string, scope: InventoryScope, env: SettingsEnv): Origin {
  const sep = pathSep(env.home);
  const shared = `${env.home}${sep}.agents`;
  if (path === shared || path.startsWith(`${shared}/`) || path.startsWith(`${shared}\\`)) return 'shared';
  return scope === 'project' ? 'project' : 'own';
}

interface SourcesProps { agent: AgentInfo; inventory?: AgentInventory; env: SettingsEnv; on: SettingsHandlers; onShared?: () => void }

// One card per origin, in a fixed order: the head names the origin, counts its items and says where they live; the
// shared card's action leads to the Shared page, where those are edited
function ByOrigin<T>({ items, origin, place, row, empty, ...p }: SourcesProps & {
  items: T[] | undefined;
  origin: (x: T) => Origin;
  // Where an item lives, for the head's second line (deduplicated)
  place: (x: T) => string;
  row: (x: T) => ReactNode;
  empty: string;
}) {
  const groups = useMemo(() => ORIGINS.map(o => [o, (items ?? []).filter(x => origin(x) === o)] as const).filter(([, xs]) => xs.length > 0), [items, origin]);
  if (!items) return <Group><Note shimmer>{t('settings.loading')}</Note></Group>;
  if (!groups.length) return <Group><Note>{empty}</Note></Group>;
  const title = (o: Origin) => o === 'shared' ? t('settings.origin.shared') : o === 'project' ? t('settings.origin.project') : t('settings.origin.own', { agent: p.agent.name });
  return <>{groups.map(([o, xs]) => (
    <Section key={o} title={title(o)} count={xs.length}
      desc={[...new Set(xs.map(place))].map(path => shortPath(path, p.env)).join(t('common.listSep'))}
      action={o === 'shared' && p.onShared && <SectionAction icon={<Settings2 />} onClick={p.onShared}>{t('settings.origin.sharedAction')}</SectionAction>}>
      {xs.map(row)}
    </Section>
  ))}</>;
}

const dirName = (p: string) => p.slice(0, Math.max(p.lastIndexOf('/'), p.lastIndexOf('\\'), 0));
const baseName = (p: string) => p.slice(Math.max(p.lastIndexOf('/'), p.lastIndexOf('\\')) + 1);

// The prompt and rule files the agent reads; missing candidates stay listed, so where one would go stays visible
function PromptsTab(p: SourcesProps) {
  const files = useMemo(() => p.inventory && [...p.inventory.rules].sort((a, b) => Number(b.exists) - Number(a.exists)), [p.inventory]);
  const origin = useCallback((f: InventoryFile) => originOf(f.path, f.scope, p.env), [p.env]);
  return <ByOrigin {...p} items={files} origin={origin} place={f => dirName(f.path)} empty={t('settings.rules.none')}
    row={f => <ItemRow key={f.path} title={baseName(f.path)} desc={f.exists ? shortPath(f.path, p.env) : t('settings.file.notCreated', { path: shortPath(f.path, p.env) })}
      trailing={f.exists ? <Meta>{fmtSize(f.size ?? 0)}</Meta> : undefined} reserveOpen
      onOpen={f.exists ? () => p.on.openPath(f.path) : undefined} />} />;
}

// Skills grouped by where they were found (…/skills/<name>/SKILL.md → …/skills); a row opens its SKILL.md
const skillsRoot = (s: InventorySkill) => dirName(dirName(s.path));

function SkillsTab(p: SourcesProps) {
  const origin = useCallback((s: InventorySkill) => originOf(s.path, s.scope, p.env), [p.env]);
  return <ByOrigin {...p} items={p.inventory?.skills} origin={origin} place={skillsRoot} empty={t('settings.skills.none')}
    row={s => <ItemRow key={s.path} title={s.name} desc={s.description ?? shortPath(s.path, p.env)} onOpen={() => p.on.openPath(s.path)} />} />;
}

// The MCP servers the CLI reads from its own files (read-only). Injecting servers over ACP is not offered yet: the wire
// supports it, the UI does not
function McpTab(p: SourcesProps) {
  const origin = useCallback((m: InventoryMcp) => originOf(m.source, m.scope, p.env), [p.env]);
  return <ByOrigin {...p} items={p.inventory?.mcp} origin={origin} place={m => m.source} empty={t('settings.mcp.none')}
    row={m => <ItemRow key={`${m.source}:${m.name}`} title={m.name}
      desc={m.enabled ? m.target : `${t('settings.mcp.disabled')}${t('common.metaSep')}${m.target}`} onOpen={() => p.on.openPath(m.source)} />} />;
}

// Only list config files found on disk; each row opens the file in the editor
function ConfigSection({ files, env, on }: { files?: InventoryFile[]; env: SettingsEnv; on: SettingsHandlers }) {
  const existing = files?.filter(f => f.exists);
  if (!existing?.length) return null;
  return (
    <Section title={t('settings.agent.configFiles')} count={existing.length}>
      {existing.map(f => (
        <ItemRow key={f.path} title={baseName(f.path)} desc={shortPath(dirName(f.path), env)}
          trailing={<Meta>{fmtSize(f.size ?? 0)}</Meta>} onOpen={() => on.openPath(f.path)} />
      ))}
    </Section>
  );
}

function fmtSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(bytes < 10 * 1024 ? 1 : 0)} KB`;
  return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
}
