import { readFileSync } from 'node:fs';
import { expect, it } from 'vitest';
import type { WebviewMsg } from '@acpira/shared/protocol';

// Classify the whole wire surface that can name a session, including list actions with a bare id.
// Some ids belong to another domain. Keep those explicit so a new id-based action cannot silently opt out.
type Targeted<M> = M extends { type: infer T }
  ? 'sessionId' extends keyof M ? T
    : 'id' extends keyof M ? T
      : T extends `${string}Session${string}` | 'editTurn' ? T : never
  : never;

// Only the first two groups may be forwarded to the source via sessionFeed. Other actions can have
// their own SSH host routes, but a session control grant must never grant those by implication.
const policy = {
  watched: [
    'send', 'stop', 'permission', 'answer', 'buildPlan', 'dequeue', 'sendQueued', 'steerQueued',
    'editQueued', 'cancelSubagent', 'stopCommand', 'stopAsyncTask',
  ],
  listed: ['renameSession'],
  transfer: ['handOverSession', 'takeOverSession'],
  outsideFeed: [
    'sideChat', 'editTurn', 'loadEarlier', 'resyncSessions', 'popoutSideChat', 'dockSideChat',
    'detachSideChat', 'handoffSideChat', 'sideChatHandoffReady', 'searchSessions', 'findInSessions',
    'projectDir', 'projectStatus', 'projectFile', 'projectEdit', 'scm', 'sessionChanges', 'sessionContext',
    'sessionContextItem', 'sessionContextRaw', 'diffSource', 'imageBlob', 'stageFile', 'openPlan',
    'setMode', 'setConfig', 'selectSession', 'deselectSession', 'newSession', 'suggestSessionTitle',
    'deleteSession', 'restoreSession', 'pinSession', 'archiveSession', 'setSessionUnread', 'setSessionCategory',
    'moveSession', 'forkSession', 'detachBranch', 'exportSession', 'sessionMarkdown', 'selectAccount',
    'addAccount', 'removeAccount', 'unlockCredentials', 'refreshQuota', 'compact', 'login', 'installAgent',
    'cancelInstall', 'installInTerminal', 'retry', 'retryTurn', 'reconnect', 'observeSubagent',
    'unobserveSubagent', 'goal', 'openInEditor', 'openFile', 'openBlob', 'pluginCard', 'pluginCommand',
    'pluginMenu', 'listNativeSessions', 'importNativeSession',
  ],
  unrelatedId: [
    'probeResult', 'copyImage', 'saveImage', 'menuCommand', 'terminalOpen', 'terminalInput', 'terminalResize',
    'terminalAck', 'terminalClose', 'terminalKill', 'pluginCall', 'pluginReload', 'providerProbe', 'categoryOp', 'voice',
  ],
} as const satisfies Record<string, readonly Targeted<WebviewMsg>[]>;

const actions = Object.values(policy).flat();
// Missing wire names appear in the type error at this assignment.
const missing: Record<Exclude<Targeted<WebviewMsg>, typeof actions[number]>, never> = {};

it('every addressed action has one session control policy', () => {
  expect(missing).toEqual({});
  expect(new Set(actions).size).toBe(actions.length);
});

it('the SSH action allowlists match the approved scope', () => {
  const read = (name: string) => readFileSync(new URL(`../rust/crates/acpira-host/src/session_manager/hosts/${name}.rs`, import.meta.url), 'utf8');
  const watched = read('feed').match(/fn controllable\b[^]*?\n\}/)?.[0];
  const listed = read('publisher').match(/let allowed = match &m \{([^]*?)\n *\};/)?.[1];
  const names = (body?: string) => [...(body ?? '').matchAll(/(?:WebviewMsg|W)::([A-Z])(\w+)/g)]
    .map(([, first, rest]) => first!.toLowerCase() + rest).sort();
  expect(names(watched)).toEqual([...policy.watched].sort());
  expect(names(listed)).toEqual([...policy.listed].sort());
});
