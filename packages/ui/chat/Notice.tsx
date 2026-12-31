import { Fragment, useEffect, useState, type ReactNode } from 'react';
import { Download, ExternalLink, Eye, KeyRound, Laptop, RotateCw, SquareTerminal, Unplug, UserRound } from 'lucide-react';
import type { AccountInfo, AgentInfo, AuthMethodInfo, SessionStatus, SessionView, ViewNote } from '@acpira/shared/transcript';
import type { AccountAction, AddAccountVia, AgentInstallProgress } from '@acpira/shared/protocol';
import { Button, IconButton } from '../ui/Button';
import { DropdownMenu } from '../ui/DropdownMenu';
import { OptionContent } from '../ui/Panel';
import { Row, RowEntranceContext } from '../ui/Row';
import { Orb } from '../effects/Orb';
import { CopyDetail, DOCK_BUTTON, DockCard } from './Alert';
import { t, tOr, useLocale } from '../i18n';
import { planName } from '../ui/AccountLabel';
import { KeyBox } from '../ui/KeyBox';
import { NODEJS_DOWNLOAD_URL, NodeInstallDialog } from '../chrome/NodeInstallDialog';

// ACP sign-in methods that only read a key from the CLI's own environment (droid's FACTORY_API_KEY), with nowhere to
// type one: where the account layer takes a pasted key (AgentInfo.accountKeys), that way stands in for them
const ENV_KEY_METHODS: Record<string, string> = { droid: 'factory-api-key' };

export interface NoticeProps {
  status: SessionStatus;
  error?: string;
  errorNote?: ViewNote;
  agent: AgentInfo;
  authMethods?: AuthMethodInfo[];
  // Accounts saved for this agent (only for agents on the account layer) and the one bound to the current session
  accounts?: AccountInfo[];
  accountId?: string;
  accountAction?: AccountAction;
  onLogin: (methodId?: string) => void;
  onRetry: () => void;
  onNewSession?: () => void;
  onSelectAccount: (id: string) => void;
  onAddAccount: (via: AddAccountVia) => void;
  // AgentInfo.accountKeys: check a pasted API key with the vendor and store it as an account; the engine binds this
  // session to it once stored
  onAddAccountKey?: (key: string) => void;
  // AgentInfo.credentialsLocked: unlock the credential store in a terminal (the sessions then reconnect by themselves)
  onUnlock?: () => void;
  // SessionView.canTakeOver: an error from a session lock held by another Acpira instance's agent (taking over ends it), or a
  // read-only copy of a session another Acpira engine has open (taking over asks that engine to hand it over)
  onTakeOver?: () => void;
  // A session on an SSH host's engine whose agent could run on this machine instead (`canRunHere`): offered beside
  // a failure or a sign-in, since the host may lack the CLI, its login or a route to the vendor
  onRunHere?: () => void;
  // Session runs on an SSH host's engine: terminal auth methods lead browser OAuth, which cannot open on a headless host
  remoteAuth?: boolean;
  // SSH host alias when running on a host engine, so install / login notices name which machine is affected
  remoteHost?: string;
  // Missing-CLI install on whichever engine owns the session (local or SSH host)
  install?: AgentInstallProgress;
  // Another agent currently installing on this engine (blocks starting a second install)
  installingAgent?: string;
  onInstall?: (installNode?: boolean) => void;
  onCancelInstall?: () => void;
  onInstallInTerminal?: () => void;
  onOpenExternal?: (url: string) => void;
}

// How long a session may be starting before the connecting row shows
const CONNECTING_DELAY_MS = 400;

// True once `on` has held for CONNECTING_DELAY_MS; false again as soon as it drops
function useLate(on: boolean): boolean {
  const [late, setLate] = useState(false);
  useEffect(() => {
    if (!on) { setLate(false); return; }
    const timer = setTimeout(() => setLate(true), CONNECTING_DELAY_MS);
    return () => clearTimeout(timer);
  }, [on]);
  return on && late;
}

// One way out of the state: the primary button, a secondary button, or a row of the "other ways" menu
interface Way {
  key: string;
  label: string;
  icon?: ReactNode;
  // Faint text at the row's end (who handles sign-in; why it is greyed out)
  hint?: string;
  title?: string;
  disabled?: boolean;
  run: () => void;
}

const rowIcon = (Icon: typeof UserRound) => <Icon strokeWidth={1.5} />;

function newestLine(log: string[]): string | undefined {
  for (let i = log.length - 1; i >= 0; i--) {
    const line = log[i]!.trim();
    if (line) return line;
  }
  return undefined;
}

// Floats over the thread's lower edge rather than taking a slot in DockStack, so opening a stored session never shrinks
// the thread viewport or pushes its history up while the CLI starts
export function ConnectingNotice({ status, agent }: { status: SessionStatus; agent: AgentInfo }) {
  const late = useLate(status === 'starting');
  // A warm agent answers within a few frames: the row only comes up once starting has taken a moment, so switching agents
  // on the start page does not flash it (reported 2026-10-23)
  if (status !== 'starting' || !late) return null;
  const label = t('notice.connecting', { agent: agent.name });
  // Stand on the dock's leading edge with the cards and picker below. Only the connection glyph loops;
  // the complete status fades in together and its label stays still.
  return (
    <div className="pointer-events-none px-dock pb-gap-half" data-session-connecting>
      <RowEntranceContext.Provider value={false}>
        <Row key={agent.id} lead={<span aria-hidden="true"><Orb kind="fetch" /></span>} className="fade-in px-1.5" role="status" aria-live="polite" aria-atomic="true" title={label}>
          <span className="truncate">{label}</span>
        </Row>
      </RowEntranceContext.Provider>
    </div>
  );
}

// A live viewer keeps the draft field. Only its toolbar changes when the session becomes writable.
export function WatchStatus({ device, onTakeOver }: { device: NonNullable<SessionView['runDevice']>; onTakeOver?: () => void }) {
  useLocale();
  const machine = device.name || t('host.sessionCopyAnother');
  const status = t(`session.follow.${device.state}`);
  const Icon = device.state === 'disconnected' ? Unplug : Eye;
  return (
    <Row className="min-w-0 flex-1 text-3 [&>.row-lead]:w-icon" lead={<Icon className="size-icon" strokeWidth={1.5} />}
      trailing={onTakeOver && <Button size="sm" variant="primary" onClick={onTakeOver}>{t('notice.takeOver')}</Button>}>
      <span role="status" className="max-w-full shrink-0 truncate" title={status}>{status}</span>
      <span className="truncate text-fg-3" title={machine}>{machine}</span>
    </Row>
  );
}

// Render a structured engine notice in this page's locale, falling back to `error` for older hosts or unknown keys.
function resolveViewNote(note: ViewNote | undefined, fallback: string | undefined): string | undefined {
  if (!note) return fallback;
  if (note.key === 'host.sessionCopy' && !note.params?.machine?.trim()) {
    return t('host.sessionCopy', { machine: t('host.sessionCopyAnother') });
  }
  return tOr(note.key, fallback ?? '', note.params) || fallback;
}

// A bar pinned above the composer while the session isn't ready: login required / error / read-only / closed. Renders nothing when ready or starting.
// Every state shares chat/Alert's DockCard: a title and one line of text, then the other ways behind one menu (a single
// other way stays a plain button), the one primary action last, and retry as an icon when it is not the primary; progress
// and failure feedback replace the text line instead of stacking more lines. Below the notice container tier the
// actions drop into a footer strip so the title keeps its width.
// For agents on the account layer, the main login paths are "import the local CLI login / sign in a new account in the terminal" — credentials from these two are saved;
// the agent's own login methods leave credential persistence to the CLI rather than creating a separate Acpira account.
// Once an import found no local login, signing in in the terminal becomes the primary and import stays greyed out in the menu.
// A locked credential store (the macOS keychain in an SSH session) keeps the saved logins unreadable, so importing or signing in again
// would only duplicate them: unlocking is the one action then
export function Notice({ status: sessionStatus, error: sessionError, errorNote, agent, authMethods, accounts, accountId, accountAction, onLogin, onRetry, onNewSession, onSelectAccount, onAddAccount, onAddAccountKey, onUnlock, onTakeOver, onRunHere, remoteAuth, remoteHost, install, installingAgent, onInstall, onCancelInstall, onInstallInTerminal, onOpenExternal }: NoticeProps) {
  useLocale();
  // An already open sign-in notice may outlive the installation that started the session.
  const repair = agent.nativeMissing;
  const status = repair && sessionStatus === 'auth_required' ? 'error' : sessionStatus;
  const error = repair && status === 'error' && !onTakeOver
    ? t('host.nativeMissing', { agent: agent.name, package: repair }) : sessionError;
  // The pasted-key way open: the box takes the actions' place until the key is sent or the way is cancelled
  const [keying, setKeying] = useState(false);
  // Confirmation dialog when an npm-based install failed because Node.js is missing
  const [nodePrompt, setNodePrompt] = useState(false);
  const [askedFrom, setAskedFrom] = useState<AgentInstallProgress | null | undefined>(undefined);
  const [lastStatus, setLastStatus] = useState(install?.status);
  // Another session or a state change closes transient panels: they belong to the agent / notice they opened for
  useEffect(() => { setKeying(false); setNodePrompt(false); setAskedFrom(undefined); }, [status, agent.id]);
  if (lastStatus !== install?.status) {
    const wasRunning = lastStatus === 'running';
    setLastStatus(install?.status);
    if (wasRunning && install?.status === 'failed' && install.missingNode) setNodePrompt(true);
    if (install?.status === 'running' || install?.status === 'success') setNodePrompt(false);
  }
  if (askedFrom !== undefined && install !== askedFrom) {
    if (install?.status === 'failed' && install.missingNode) {
      setAskedFrom(undefined);
      setNodePrompt(true);
    } else if (install?.status === 'success' || install?.status === 'cancelled' || install?.status === 'failed') {
      setAskedFrom(undefined);
    }
  }
  if (status === 'ready' || status === 'starting') return null;
  const withAccounts = !!agent.accounts;
  const locked = status === 'auth_required' && withAccounts && !!agent.credentialsLocked;
  const action = status === 'auth_required' && accountAction?.agent === agent.id ? accountAction : undefined;
  const takeOver = status === 'error' || status === 'readonly' ? onTakeOver : undefined;
  const installCommand = status === 'error' && !takeOver && agent.available === false && onInstall ? agent.install?.command : undefined;
  const installing = !!installCommand && install?.status === 'running';
  // Terminal waits outlive a closed terminal and page reloads. Keep the ways out usable: another login, import or
  // unlock supersedes the old terminal wait; duplicate imports are still ignored by the host.
  // DockCard disables the entire action fieldset when busy, including Cancel.
  const busy = (action?.status === 'pending' && action.via === 'import') || (installing && !onCancelInstall);
  const unlockFeedback = (a: AccountAction) => a.status === 'pending' ? t('notice.unlockWaiting')
    : a.status === 'error' ? t('notice.unlockFailed', { error: a.error ?? t('notice.error.unknown') })
      // Success needs no line: the sessions reconnect and this bar goes away
      : a.status === 'success' ? undefined : t('notice.unlock.cancelled');
  const feedback = action && (action.via === 'unlock' ? unlockFeedback(action)
    : action.status === 'pending' ? t(action.via === 'import' ? 'notice.importing' : action.via === 'key' ? 'settings.agent.accountKey.checking' : 'notice.loginWaiting')
      : action.status === 'error' ? t('notice.accountFailed', { error: action.error ?? t('notice.error.unknown') })
        // Success is global per agent and persists across sessions/windows: if a session still shows auth_required,
        // fall back to the regular sign-in prompt instead of displaying a stale "Account saved" line
        : action.status === 'success' ? undefined
          : t(`notice.account.${action.status}`));
  // The protocol names sign-in methods in English; known ones get a localized name, the rest keep what the agent sent
  const methodName = (m: AuthMethodInfo) => tOr(`notice.method.${agent.id}:${m.id}`, m.name);

  const retry: Way = { key: 'retry', label: t('common.retry'), run: onRetry };
  const continueNew: Way | undefined = onNewSession && { key: 'new', label: t('notice.continueNew'), run: () => onNewSession() };
  const runHere: Way[] = onRunHere ? [{ key: 'here', label: t('notice.runHere', { agent: agent.name }), icon: rowIcon(Laptop), run: onRunHere }] : [];
  let primary: Way | undefined;
  // Groups of the other ways, a rule between non-empty groups in the menu
  let groups: Way[][] = [];
  let showRetry = false;
  if (locked) {
    if (onUnlock) primary = { key: 'unlock', label: t('notice.unlock'), run: onUnlock };
    groups = [runHere];
    showRetry = true;
  } else if (status === 'auth_required' && withAccounts) {
    const noLocal = action?.via === 'import' && action.status === 'missing';
    const importing = busy && action?.via === 'import';
    const importWay: Way = { key: 'import', label: t(importing ? 'notice.importingShort' : 'notice.importCli'), icon: rowIcon(Download), run: () => onAddAccount('import'),
      ...noLocal && { disabled: true, hint: t('notice.importNone') } };
    const terminalWay: Way = { key: 'terminal', label: t('notice.terminalLogin'), icon: rowIcon(SquareTerminal), run: () => onAddAccount('login') };
    // The key reaches this engine's account layer only: a session on an SSH host signs in on the host
    const keyWay: Way | undefined = agent.accountKeys && onAddAccountKey && !remoteAuth
      ? { key: 'apiKey', label: t('settings.agent.accountKey'), icon: rowIcon(KeyRound), run: () => setKeying(true) }
      : undefined;
    primary = noLocal ? terminalWay : importWay;
    groups = [
      (accounts ?? []).filter(a => a.id !== accountId).map(a => ({ key: `account:${a.id}`, label: a.label, icon: rowIcon(UserRound), hint: a.badge ?? (a.detail && planName(a.detail)), title: a.badge ? a.plugin : a.detail, run: () => onSelectAccount(a.id) })),
      [noLocal ? importWay : terminalWay, ...keyWay ? [keyWay] : []],
      (authMethods ?? []).filter(m => !(keyWay && ENV_KEY_METHODS[agent.id] === m.id)).map(m => ({ key: `method:${m.id}`, label: methodName(m), icon: rowIcon(m.terminal ? SquareTerminal : KeyRound), hint: t('notice.cliLoginTag'), title: [m.description, t('notice.cliLoginHint')].filter(Boolean).join('\n'), run: () => onLogin(m.id) })),
      runHere,
    ];
    showRetry = true;
  } else if (status === 'auth_required') {
    const ordered = remoteAuth
      ? [...(authMethods ?? [])].sort((a, b) => Number(!a.terminal) - Number(!b.terminal))
      : authMethods ?? [];
    const methods = ordered.map(m => ({ key: `method:${m.id}`, label: methodName(m), icon: rowIcon(m.terminal ? SquareTerminal : KeyRound), title: m.description, run: () => onLogin(m.id) }));
    primary = methods[0] ?? { key: 'login', label: t('notice.goLogin'), run: () => onLogin() };
    groups = [methods.slice(1), runHere];
    showRetry = true;
  } else if (status === 'readonly' || status === 'closed') {
    primary = takeOver ? { key: 'takeOver', label: t('notice.takeOver'), run: takeOver } : continueNew;
    if (takeOver && continueNew) groups = [[continueNew]];
  } else if (takeOver) {
    primary = { key: 'takeOver', label: t('notice.takeOver'), run: takeOver };
    showRetry = true;
  } else if (installCommand && onInstall) {
    const missingNode = install?.status === 'failed' && !!install.missingNode;
    const busyLabel = !installing && installingAgent ? t('settings.install.busy', { agent: installingAgent }) : undefined;
    const blocked = !!busyLabel;
    if (blocked && nodePrompt) setNodePrompt(false);
    const triggerInstall = () => {
      if (blocked) return;
      setAskedFrom(install ?? null);
      onInstall();
    };
    const installWay: Way = {
      key: 'install', label: t(repair ? 'settings.install.repair' : 'settings.install.run'),
      disabled: blocked, title: busyLabel ?? (repair ? undefined : installCommand), run: triggerInstall,
    };
    const terminal: Way[] = !repair && !installing && onInstallInTerminal
      ? [{ key: 'installTerminal', label: t('settings.install.terminal'), icon: rowIcon(SquareTerminal), title: installCommand, run: onInstallInTerminal }]
      : [];
    if (installing && onCancelInstall) {
      primary = { key: 'cancelInstall', label: t('settings.install.cancel'), run: onCancelInstall };
      groups = [runHere];
    } else if (missingNode) {
      primary = { key: 'installNode', label: t('settings.install.nodeConfirm'), disabled: blocked, title: busyLabel, run: () => setNodePrompt(true) };
      groups = [
        [
          { ...installWay, icon: rowIcon(Download) },
          ...(onOpenExternal ? [{ key: 'nodeManual', label: t('settings.install.nodeManual'), icon: rowIcon(ExternalLink), run: () => onOpenExternal(NODEJS_DOWNLOAD_URL) }] : []),
          ...terminal,
        ],
        runHere,
      ];
    } else {
      primary = installWay;
      groups = [terminal, runHere];
    }
    showRetry = !installing;
  } else {
    primary = retry;
    groups = [runHere];
  }
  const others = groups.filter(g => g.length > 0);
  const otherCount = others.reduce((n, g) => n + g.length, 0);

  const body = locked
    ? { title: t('notice.locked.title', { agent: agent.name }), text: t(onUnlock ? 'notice.locked.text' : 'mobile.notice.unlockOnComputer') }
    : status === 'auth_required'
    ? {
        title: remoteHost ? t('notice.login.titleOnHost', { agent: agent.name, host: remoteHost }) : t('notice.login.title', { agent: agent.name }),
        text: withAccounts ? t('notice.login.accounts') : authMethods?.length ? undefined : t('notice.login.terminal'),
      }
    : status === 'error' && takeOver
      ? { title: t('notice.takeOver.title'), text: t('notice.takeOver.text') }
    : installCommand
      ? installing
        ? { title: remoteHost ? t('settings.install.runningOnHost', { host: remoteHost }) : t('settings.install.running'), text: newestLine(install.log) ?? installCommand }
        : install?.status === 'failed'
          ? { title: t('settings.install.failed'), text: install.error ?? newestLine(install.log) ?? error ?? installCommand }
          : install?.status === 'cancelled'
            ? { title: t('settings.install.cancelled'), text: error ?? installCommand }
            : { title: remoteHost ? t('settings.install.titleOnHost', { agent: agent.name, host: remoteHost }) : repair ? t('settings.install.incomplete') : t('settings.install.title', { agent: agent.name }), text: error ?? installCommand }
    : status === 'readonly'
      ? { title: t('notice.readonly.title'), text: resolveViewNote(errorNote, error) ?? t('notice.readonly.text') }
      : status === 'closed'
        ? { title: t('notice.closed.title'), text: t('notice.closed.text') }
        : { title: t('notice.error.title'), text: error ?? t('notice.error.unknown') };
  // The agent's own error text (English, whatever the locale) only takes the text line when nothing localized explains the
  // state; next to a localized explanation it sits behind "Copy details" in the title row, as on chat/Alert
  const installLog = installCommand && install?.status === 'failed' && install.log.length > 0 ? install.log.join('\n') : undefined;
  const detail = installLog ?? (error && (status === 'auth_required' || (status === 'error' && takeOver)) ? error : undefined);
  // Bound individual methods as well as the group: adapter labels can be arbitrarily long.
  // No vertical padding: a one-line label must stay exactly ctl-sm tall, level with the "other ways" trigger beside it;
  // only a wrapped label grows the button.
  const methodButton = `${DOCK_BUTTON} h-auto min-h-ctl-sm min-w-0 max-w-full whitespace-normal [overflow-wrap:anywhere]`;
  if (keying && status === 'auth_required' && withAccounts && onAddAccountKey) {
    const close = () => setKeying(false);
    return (
      <DockCard
        title={body.title}
        text={t('notice.pasteKey.text')}
        alt={<Button className={DOCK_BUTTON} onClick={close}>{t('common.cancel')}</Button>}
        actions={<KeyBox label={t('settings.agent.accountKey')} placeholder={t('settings.agent.accountKey.placeholder')} size="sm" autoFocus sendOnPaste
          onSave={key => { onAddAccountKey(key); close(); }} onCancel={close} />}
      />
    );
  }
  return <>
    <DockCard
      title={body.title}
      detail={detail && <CopyDetail text={detail} label="" />}
      text={feedback ?? body.text}
      textRole={feedback || installing ? 'status' : undefined}
      busy={busy}
      alt={otherCount === 1
        ? others[0]!.map(w => <Button key={w.key} className={methodButton} title={w.title} disabled={w.disabled} onClick={w.run}>{w.label}</Button>)
        : otherCount > 1 && <OtherWays groups={others} />}
      actions={primary && <Button variant="primary" className={`${methodButton} disabled:pointer-events-none disabled:opacity-50`} disabled={primary.disabled} title={primary.title} onClick={primary.run}>{primary.label}</Button>}
      trail={showRetry && <IconButton size="sm" aria-label={retry.label} title={retry.label} onClick={onRetry}><RotateCw strokeWidth={1.5} /></IconButton>}
    />
    {nodePrompt && installCommand && onInstall && (
      <NodeInstallDialog
        agentName={agent.name}
        onConfirm={() => onInstall(true)}
        onManual={onOpenExternal ? () => onOpenExternal(NODEJS_DOWNLOAD_URL) : undefined}
        onClose={() => setNodePrompt(false)}
      />
    )}
  </>;
}

// The other ways behind one secondary button, end-aligned under it: one-line rows with an icon, and the row's consequence
// (a saved account's plan, CLI-managed sign-in, why import is greyed out) as faint text at its end
function OtherWays({ groups }: { groups: Way[][] }) {
  return (
    <DropdownMenu.Root>
      <DropdownMenu.Trigger render={<Button caret className={DOCK_BUTTON}>{t('notice.moreWays')}</Button>} />
      <DropdownMenu.Portal><DropdownMenu.Positioner width="lg" align="end"><DropdownMenu.Popup>
        {groups.map((group, i) => <Fragment key={group[0]!.key}>
          {i > 0 && <DropdownMenu.Separator className="my-1 h-px bg-line" />}
          {group.map(w => (
            <DropdownMenu.Item key={w.key} title={w.title} disabled={w.disabled} onClick={w.run}>
              <OptionContent icon={w.icon}>{w.label}</OptionContent>
              {w.hint && <span className="min-w-0 max-w-1/2 shrink truncate text-3 text-fg-3">{w.hint}</span>}
            </DropdownMenu.Item>
          ))}
        </Fragment>)}
      </DropdownMenu.Popup></DropdownMenu.Positioner></DropdownMenu.Portal>
    </DropdownMenu.Root>
  );
}
