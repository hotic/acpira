import { memo, useState, type ReactElement, type ReactNode } from 'react';
import { Ellipsis, History, Laptop, LockKeyhole, LogIn, PanelLeft, PanelRight, PictureInPicture2, Plus, Server, Settings2, UserRound } from 'lucide-react';
import type { AccountInfo, AgentId, AgentInfo, SessionCategories, SessionSummary, SessionView } from '@acpira/shared/transcript';
import type { PluginSessionView } from '@acpira/shared/plugins';
import type { NativeSessionsState } from '@acpira/shared/protocol';
import type { SessionScope } from '@acpira/shared/settings';
import { launchable } from '@acpira/shared/agentOrder';
import { parseRemoteFolder } from '@acpira/shared/remote';
import { t, useLocale } from '../i18n';
import { IconButton } from '../ui/Button';
import { QuietBadge, QuietBadgeButton } from '../ui/QuietBadge';
import { Popover } from '../ui/Popover';
import { DropdownMenu } from '../ui/DropdownMenu';
import { OptionContent, PanelHeader } from '../ui/Panel';
import { quotaSummary } from '../ui/QuotaBars';
import { AgentMark } from './AgentMark';
import { planName } from '../ui/AccountLabel';
import { AccountPanel, hasAccountMenu, localLoginNeeded, localStateText } from './AccountPanel';
import { SessionList, projectName } from './SessionList';
import { hasLiveBranchRoot } from './forkBranches';
import { projectOf as projectOfMeta } from './sessionTree';
import { shortcutLabel, useDesktop } from '../desktop';
import { cn } from '../ui/cn';
import { SessionMenu, Submenu } from './SessionMenu';
import { forkTargets } from './turnActionHelpers';
import type { ShellHandlers } from './shellHandlers';
import { SlotPieces } from '../plugins/Pieces';
import { PluginLead } from '../plugins/WorkspaceRows';
import { usePluginPieces } from '../pluginSlots';

export interface HeaderProps {
  title: string;
  // Pass a stable empty array when `sessionPanel !== 'hidden'` alongside `activeSession` so background session ticks skip Header.
  sessions: SessionSummary[];
  activeSession?: SessionSummary;
  // Precomputed live branch-root status from Shell (avoids reading an intentionally empty `sessions` list when docked)
  activeInBranch?: boolean;
  categories?: SessionCategories;
  agent: AgentInfo;
  agents: AgentInfo[];
  // Accounts across all agents; the panel filters to the current agent's
  accounts?: AccountInfo[];
  accountId?: string;
  activeSessionId?: string;
  remoteAuth?: boolean;
  runDevice?: SessionView['runDevice'];
  // Active SSH host session whose agent can run locally: offers "Take over on this computer" in the header pill and "…" menu
  canTakeOverLocal?: boolean;
  // Active session has at least one forkable reply: offers "Fork" in the header "…" menu
  canFork?: boolean;
  // This window's workspace folder and the list scope, handed on to the session list (see SessionListProps)
  workspace?: string;
  sessionScope?: SessionScope;
  // The import popover's current listing, handed on to the session list
  nativeSessions?: NativeSessionsState;
  on: Pick<ShellHandlers, 'selectSession' | 'newSession' | 'renameSession' | 'suggestSessionTitle' | 'deleteSession' | 'pinSession' | 'archiveSession' | 'setSessionUnread' | 'forkSession' | 'detachBranch' | 'moveSession' | 'exportSession' | 'copySession' | 'openInEditor' | 'selectAccount' | 'addAccount' | 'removeAccount' | 'refreshQuota' | 'unlockCredentials' | 'listNativeSessions' | 'importNativeSession' | 'searchSessions' | 'setSessionCategory' | 'categoryOp' | 'markAllRead' | 'takeOverLocal'>;
  onToggleDrawer?: () => void;
  drawerOpen?: boolean;
  sessionPanel?: 'hidden' | 'left' | 'right';
  sessionPanelDocked?: boolean;
  // The docked left column carries new session and settings itself (Shell's nav layout); the header leaves them out
  sessionNav?: boolean;
  // Desktop: whether the gear at a column's foot is in sight (default: with the session column); the files layout keeps it
  // under the explorer, so settings come to the header once that folds, apart from the plus
  gearDocked?: boolean;
  // Desktop: the session's project, named after the title
  cwd?: string;
  // Desktop: the name shown for `cwd` instead of its folder's (a chat's folder is no project)
  placeName?: string;
  // Desktop start page: shown in the project name's place, the dropdown that switches it (chat/StartPage.tsx ProjectPick)
  projectPick?: ReactNode;
  // Desktop: the plus opens the start page at once (the agent is picked there), as the column's own row does
  onNewIn?: () => void;
  // Swaps the chat for the settings page (webview-local view state)
  onOpenSettings?: () => void;
  // Desktop, a narrow window (the column a page over it): the title alone and centred, and the account and settings
  // move into "…"
  narrow?: boolean;
  // Metadata of a plugin-hosted virtual view (`plugin:<plugin>:<id>`): adds lead / subtitle and hides local session controls
  pluginView?: PluginSessionView;
  // Active session is a child branch / side chat with a live parent: offers one-click conversion back to a floating side window
  onFloatSideChat?: () => void;
  // Open a new sub-session floating window (optionally for a specific parent id from the history popover)
  onForkSideChat?: (agent: AgentId, sessionId?: string) => void;
  // History popover session list: float any branch row or show which children are currently open in floating panes
  onFloatSession?: (id: string) => void;
  floatingSideIds?: ReadonlySet<string>;
  // Folder-aware agent resolver handed to the history popover's SessionList so SSH fork menus match Header
  forkAgentsFor?: (cwd: string, hostSide?: boolean) => AgentInfo[];
}

// Header: a plain text title on the left (sharing the conversation flow's left edge), account / session history / new session icons on the right
// A narrow session panel gets a drawer toggle; collapsed navigation uses the history popover.
// The person icon is the account layer's home (login state, switching, adding) for the current agent only; agents without accounts have no person icon.
// The plus menu lists the enabled agents in the configured order (acpira.agentOrder / acpira.disabledAgents)
export const Header = memo(function Header({ title, sessions, activeSession, activeInBranch, categories, agent, agents, accounts, accountId, activeSessionId, remoteAuth, runDevice, canTakeOverLocal, canFork, workspace, sessionScope, nativeSessions, on, onToggleDrawer, onOpenSettings, drawerOpen, sessionPanel = 'hidden', sessionPanelDocked = false, sessionNav = false, gearDocked = sessionNav, cwd, placeName, projectPick, onNewIn, narrow, pluginView, onFloatSideChat, onForkSideChat, onFloatSession, floatingSideIds, forkAgentsFor }: HeaderProps) {
  useLocale();
  const desktop = useDesktop();
  const narrowDesk = desktop && !!narrow;
  const accountPieces = usePluginPieces('account.rows');
  const nativeAccounts = !runDevice && hasAccountMenu(agent);
  // Plugin agents use their plugin id. A read-only panel needs neither stored nor CLI-owned accounts.
  const pluginAccounts = !runDevice && !remoteAuth && accountPieces.some(p => p.plugin === agent.id);
  const [accountOpen, setAccountOpen] = useState(false);
  const [historyOpen, setHistoryOpen] = useState(false);
  const account = accounts?.find(a => a.id === accountId);
  // Tooltip: agent, account, with the remaining allowance appended once known ("Devin, s@x.io, Weekly 94%")
  const accountTitle = account ? [agent.name, account.label, account.quota && quotaSummary(account.quota)].filter(Boolean).join(t('common.metaSep')) : agent.name;
  // Desktop: the column's own new-session and settings entries come to the header while the column is folded. Both stay
  // mounted there and ease in and out with the column (desktop.css data-column-act) instead of popping in and out
  // `part` is the plugin style hook, on whichever box is the actions row's child: the wrapper on desktop, else the
  // button (`own`). Call sites spell the hook out on the button too, where test/pluginStyleHooks.test.ts looks for it
  const columnAct = (key: string, part: string, node: (own: boolean) => ReactNode, docked = sessionNav) => desktop
    ? <span key={key} data-column-act data-part={part} data-shown={!docked || undefined} inert={docked || undefined}><span>{node(false)}</span></span>
    : !docked && node(true);
  const settingsButton = onOpenSettings && columnAct('settings', 'header-settings', own => (
    <IconButton data-land="settings" data-part={own ? 'header-settings' : undefined} onClick={() => onOpenSettings()} title={t('session.settings')} aria-label={t('session.settings')}>
      <Settings2 strokeWidth={1.5} />
    </IconButton>
  ), gearDocked);
  const accountButton = (
    <Popover.Root open={accountOpen} onOpenChange={setAccountOpen}>
      <Popover.Trigger render={<IconButton data-part="header-account" title={accountTitle} aria-label={t('common.account')}><UserRound strokeWidth={1.5} /></IconButton>} />
      <Popover.Portal><Popover.Positioner side="bottom" align="end" width="md"><Popover.Popup>
        <AccountPanel agent={agent} session={activeSessionId} remoteAuth={remoteAuth} accounts={accounts?.filter(a => a.agent === agent.id) ?? []} accountId={accountId} close={() => setAccountOpen(false)}
          onSelectAccount={on.selectAccount} onAddAccount={on.addAccount} onRemoveAccount={on.removeAccount} onRefreshQuota={on.refreshQuota} onUnlockCredentials={on.unlockCredentials} />
      </Popover.Popup></Popover.Positioner></Popover.Portal>
    </Popover.Root>
  );
  // A narrow window: the account (a submenu naming the current one) and settings lead the "…" menu instead of standing
  // in the header. The submenu is the account panel's list without its quota bars and removal (both stay in settings)
  const menuLead = (): ReactElement[] => {
    const rows: ReactElement[] = [];
    if (nativeAccounts) {
      const mine = accounts?.filter(a => a.agent === agent.id) ?? [];
      const local = agent.localAccount;
      // Before the CLI's own login is found, its label is only the product name (AccountPanel's LocalAccountBody)
      const known = !!local && (local.label !== agent.name || !!local.detail);
      const item = (key: string, icon: ReactElement, label: string, onClick: () => void) => (
        <DropdownMenu.Item key={key} onClick={onClick}><OptionContent icon={icon}>{label}</OptionContent></DropdownMenu.Item>
      );
      rows.push(
        <Submenu key="account" icon={<UserRound strokeWidth={1.5} />} label={t('common.account')} value={local ? (known ? local.label : undefined) : account?.label}>
          {local
            ? [<DropdownMenu.Item key="local" disabled>
              <OptionContent icon={<UserRound strokeWidth={1.5} />} description={known && local.detail ? planName(local.detail) : undefined} checked={known}>
                {known ? local.label : localStateText(local)}
              </OptionContent>
            </DropdownMenu.Item>,
            // The CLI's own sign-in, as in the account panel: the disabled row above only names the state
            ...localLoginNeeded(local) ? [item('login', <LogIn strokeWidth={1.5} />, t('notice.goLogin'), () => on.addAccount(agent.id, 'login'))] : []]
            : [
              ...mine.map(a => (
                <DropdownMenu.Item key={a.id} onClick={() => on.selectAccount(a.id)}>
                  <OptionContent icon={<UserRound strokeWidth={1.5} />} description={a.badge ?? (a.detail && planName(a.detail))} checked={a.id === accountId} checkSlot>{a.label}</OptionContent>
                </DropdownMenu.Item>
              )),
              ...mine.length ? [] : [<DropdownMenu.Item key="none" disabled><OptionContent>{t('settings.agent.accounts.none')}</OptionContent></DropdownMenu.Item>],
              ...agent.credentialsLocked && on.unlockCredentials ? [item('unlock', <LockKeyhole strokeWidth={1.5} />, t('notice.unlock'), () => on.unlockCredentials!(agent.id))] : [],
              <DropdownMenu.Separator key="sep" className="my-1 h-px bg-line" />,
              item('add', <Plus strokeWidth={1.5} />, t('composer.addAccount'), () => on.addAccount(agent.id, 'auto')),
            ]}
        </Submenu>,
      );
    }
    if (onOpenSettings) {
      rows.push(
        <DropdownMenu.Item key="settings" onClick={() => onOpenSettings()}>
          <OptionContent icon={<Settings2 strokeWidth={1.5} />}>{t('session.settings')}</OptionContent>
          <span className="shrink-0 text-3 text-fg-3">{shortcutLabel(',')}</span>
        </DropdownMenu.Item>,
      );
    }
    return rows;
  };
  const activeSummary = activeSession ?? (activeSessionId ? sessions.find(s => s.id === activeSessionId) : undefined);
  // A standby copy comes via the workspace host, but its agent belongs to the device that published it.
  const remoteHost = cwd ? parseRemoteFolder(cwd)?.alias : undefined;
  const takeOverHere = canTakeOverLocal && activeSessionId && on.takeOverLocal
    ? () => on.takeOverLocal!(activeSessionId)
    : undefined;
  const machine = runDevice ? runDevice.name || t('host.sessionCopyAnother') : remoteHost ?? '';
  const location = runDevice ? 'peer' : 'remote';
  const live = runDevice?.state === 'live' || runDevice?.state === 'control';
  const locationHint = runDevice
    ? [live && remoteHost ? t('session.runLocation.machineLocalHint', { machine, host: remoteHost }) : machine, t(`session.follow.${runDevice.state}`)].join(t('common.metaSep'))
    : t('session.runLocation.remoteHint', { host: machine });
  const LocationIcon = runDevice ? Laptop : Server;
  const locationBadge = !pluginView && !projectPick && activeSessionId && machine ? (
    remoteAuth || runDevice ? (
      takeOverHere ? (
        <DropdownMenu.Root>
          <DropdownMenu.Trigger
            render={
              <QuietBadgeButton data-run-location={location} title={locationHint}
                icon={<LocationIcon className="size-3 shrink-0" strokeWidth={1.5} />}
                className="max-w-1/2 cursor-pointer transition-colors hover:bg-hover hover:text-fg-1 focus-visible:bg-hover focus-visible:text-fg-1 [&>span]:truncate">
                {machine}
              </QuietBadgeButton>
            }
          />
          <DropdownMenu.Portal><DropdownMenu.Positioner side="bottom" align="start" width="md"><DropdownMenu.Popup>
            <PanelHeader>{locationHint}</PanelHeader>
            <DropdownMenu.Item onClick={takeOverHere}>
              <OptionContent icon={<Laptop strokeWidth={1.5} />}>{t('session.takeOverLocal')}</OptionContent>
            </DropdownMenu.Item>
          </DropdownMenu.Popup></DropdownMenu.Positioner></DropdownMenu.Portal>
        </DropdownMenu.Root>
      ) : (
        <QuietBadge data-run-location={location} title={locationHint} className="max-w-1/2 [&>span]:truncate"
          icon={<LocationIcon className="size-3 shrink-0" strokeWidth={1.5} />}>
          {machine}
        </QuietBadge>
      )
    ) : (
      <QuietBadge data-run-location="local" title={t('session.runLocation.localHint', { host: machine })}
        icon={<Laptop className="size-3 shrink-0" strokeWidth={1.5} />}>
        {t('session.runLocation.local')}
      </QuietBadge>
    )
  ) : null;
  const viewLead = pluginView && (pluginView.lead || pluginView.subtitle) ? (
    <span className="flex shrink-0 items-center gap-gap">
      {pluginView.lead && <PluginLead lead={pluginView.lead} />}
      {pluginView.subtitle && <span className="text-2 font-medium text-fg-strong">{pluginView.subtitle}</span>}
    </span>
  ) : null;
  return (
    // Desktop: the window's title bar on the sheet (no rule under it, it moves the window), the title followed by its project
    <div data-part="header" data-sheet-header={desktop || undefined} data-drag-region={desktop || undefined}
      className={cn('flex h-hdr shrink-0 items-center gap-gap', desktop ? 'pt-(--hdr-drop) pr-(--sheet-trail) pl-(--sheet-lead)' : 'px-dock shadow-[inset_0_-1px_0_0_var(--line)]')}>
      {/* Desktop: the column's toggle sits on the pinned title row (chat/DesktopFrame.tsx) */}
      {!desktop && sessionPanel !== 'hidden' && !sessionPanelDocked && (
        <IconButton data-session-toggle onClick={onToggleDrawer} aria-expanded={drawerOpen} aria-label={t('session.history')} title={t('session.history')}>
          {sessionPanel === 'right' ? <PanelRight strokeWidth={1.5} /> : <PanelLeft strokeWidth={1.5} />}
        </IconButton>
      )}
      {narrowDesk
        // A narrow window: one line, centred in the room between the pinned title row and the buttons. The title alone,
        // with the start page's project dropdown after it as in a wide window. The agent and the project of a session
        // stay off it (the composer and the list page name them): a second line under the title crowded the bar
        ? <span className="flex min-w-0 flex-1 items-center justify-center gap-gap">
          {viewLead}
          <span className="min-w-0 truncate text-2 font-medium text-fg-strong">{title}</span>
          {projectPick}
          {runDevice && locationBadge}
        </span>
        : desktop && cwd
        ? <span className="flex min-w-0 flex-1 items-center gap-gap">
          {viewLead}
          <span className="min-w-0 truncate text-2 font-medium text-fg-strong">{title}</span>
          {projectPick ?? <span key={cwd} className="swap-in shrink-0 text-2 text-fg-3" title={cwd}>{placeName ?? projectName(cwd)}</span>}
          {locationBadge}
        </span>
        : <span className="flex min-w-0 flex-1 items-center gap-gap">
          {viewLead}
          <span className="min-w-0 truncate text-2 font-medium text-fg-strong">{title}</span>
          {locationBadge}
        </span>}
      {/* The icon is 6px smaller than the button box; the negative margin makes the right edge of the last icon bite into the page-margin line.
          Desktop: the last button's box ends on the cards' trailing edge instead, as the tool panel's toggle does on the panel's (desktop.css --sheet-trail) */}
      <div className={cn('flex shrink-0 items-center gap-0.5', !desktop && '-mr-1.5')}>
        {/* Plugin status pieces (plugins/Pieces.tsx) lead the header's actions */}
        <SlotPieces slot="statusbar" className="mr-gap-half flex items-center gap-1" />
        {/* New sessions start after choosing an agent from the plus menu. */}
        {onNewIn && columnAct('new', 'header-new', own => <IconButton data-land="agents" data-part={own ? 'header-new' : undefined} title={t('session.new')} aria-label={t('session.new')} onClick={onNewIn}><Plus strokeWidth={1.5} /></IconButton>)}
        {!sessionNav && !onNewIn && <DropdownMenu.Root>
          <DropdownMenu.Trigger render={<IconButton data-land="agents" data-part="header-new" title={t('session.new')} aria-label={t('session.new')}><Plus strokeWidth={1.5} /></IconButton>} />
          <DropdownMenu.Portal><DropdownMenu.Positioner side="bottom" align="end" width="md"><DropdownMenu.Popup>
            <div className="scroll-none flex max-h-pop flex-col overflow-y-auto">
              {launchable(agents).map(a => <DropdownMenu.Item key={a.id} onClick={() => on.newSession(a.id)}>
                <OptionContent icon={<AgentMark id={a.id} name={a.name} />}>{a.name}</OptionContent>
              </DropdownMenu.Item>)}
            </div>
          </DropdownMenu.Popup></DropdownMenu.Positioner></DropdownMenu.Portal>
        </DropdownMenu.Root>}
        {sessionPanel === 'hidden' && <Popover.Root open={historyOpen} onOpenChange={setHistoryOpen}>
          <Popover.Trigger render={<IconButton data-part="header-history" title={t('session.history')} aria-label={t('session.history')}><History strokeWidth={1.5} /></IconButton>} />
          <Popover.Portal><Popover.Positioner side="bottom" align="end" width="xl"><Popover.Popup initialFocus={interaction => interaction === 'keyboard'}>
            <SessionList sessions={sessions} agents={agents} forkAgentsFor={forkAgentsFor} activeId={activeSessionId} workspace={workspace} scope={sessionScope}
              onSelect={(id, location) => { on.selectSession(id, location); setHistoryOpen(false); }}
              onRename={on.renameSession} onSuggestTitle={on.suggestSessionTitle} onDelete={on.deleteSession} onPin={on.pinSession} onArchive={on.archiveSession} onUnread={on.setSessionUnread}
              onFork={on.forkSession ? (id, target, branch) => {
                const row = sessions.find(s => s.id === id);
                if (branch && onForkSideChat && (!row?.remoteRun || row.remoteSideChat)) onForkSideChat(target ?? row?.agent ?? agent.id, id);
                else on.forkSession!(id, undefined, target, branch);
                setHistoryOpen(false);
              } : undefined}
              onDetachBranch={on.detachBranch ? id => on.detachBranch!(id) : undefined} onFloatSideChat={onFloatSession ? id => { onFloatSession(id); setHistoryOpen(false); } : undefined} floatingSideIds={floatingSideIds} onMove={on.moveSession} onExport={on.exportSession} onCopy={on.copySession} onTakeOverLocal={on.takeOverLocal}
              activeAgent={agent.id} nativeSessions={nativeSessions} onListNative={on.listNativeSessions} onImportNative={on.importNativeSession}
              onSearch={on.searchSessions}
              categories={categories} onFile={on.setSessionCategory} onCategoryOp={on.categoryOp} onMarkAllRead={on.markAllRead}
              onNewInCategory={category => { on.newSession(agent.id, category); setHistoryOpen(false); }} />
          </Popover.Popup></Popover.Positioner></Popover.Portal>
        </Popover.Root>}
        {!pluginView && ((nativeAccounts && !narrowDesk) || (!nativeAccounts && pluginAccounts)) && accountButton}
        {!pluginView && activeSessionId && onFloatSideChat && (
          <IconButton data-part="header-float-side" title={t('sideChat.openFloating')} aria-label={t('sideChat.openFloating')} onClick={onFloatSideChat}>
            <PictureInPicture2 strokeWidth={1.5} />
          </IconButton>
        )}
        {/* The active session's "…" menu: omitted for hosted plugin views, which have no local session record */}
        {!pluginView && activeSessionId && (
          <SessionMenu
            session={activeSummary ?? { id: activeSessionId, title, agent: agent.id, cwd: '', updatedAt: '' }}
            align="end"
            lead={narrowDesk ? menuLead() : undefined}
            trigger={<IconButton data-part="header-more" title={t('session.more')} aria-label={t('session.more')}><Ellipsis strokeWidth={1.5} /></IconButton>}
            onOpenInEditor={on.openInEditor ? () => on.openInEditor!(activeSessionId) : undefined}
            onTakeOverLocal={takeOverHere}
            onPin={() => on.pinSession(activeSessionId, !(activeSummary?.pinned))}
            onUnread={on.setSessionUnread ? unread => on.setSessionUnread!(activeSessionId, unread) : undefined}
            onFork={canFork && (on.forkSession || onForkSideChat) ? (a, b) => {
              if (b && onForkSideChat) onForkSideChat(a ?? activeSummary?.agent ?? agent.id);
              else on.forkSession?.(activeSessionId, undefined, a, b);
            } : undefined}
            forkTargets={canFork && on.forkSession ? branch => forkTargets(
              branch && remoteAuth && onForkSideChat && forkAgentsFor && cwd ? forkAgentsFor(cwd, true) : agents, activeSummary?.agent ?? agent.id,
            ) : undefined}
            inBranch={activeInBranch ?? hasLiveBranchRoot(activeSummary, sessions, folder => projectOfMeta(categories?.projectMeta, folder))}
            onDetachBranch={on.detachBranch ? () => on.detachBranch!(activeSessionId) : undefined}
            onArchive={on.archiveSession ? archived => on.archiveSession!(activeSessionId, archived) : undefined}
            onExport={on.exportSession ? format => on.exportSession!(activeSessionId, format) : undefined}
            onCopy={on.copySession ? what => on.copySession!(activeSessionId, what) : undefined}
            onDelete={() => on.deleteSession(activeSessionId)}
          />
        )}
        {(!narrowDesk || !!pluginView) && settingsButton}
      </div>
    </div>
  );
});
