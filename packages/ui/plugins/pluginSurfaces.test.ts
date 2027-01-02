import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { pluginViewId, type PluginMentionSource, type PluginRowGroup, type PluginSessionView } from '@acpira/shared/plugins';
import type { UserTurn } from '@acpira/shared/transcript';
import { setLocale } from '../i18n';
import { UserMessage } from '../chat/Turns';
import { dropDraft, parkedDraft, writeMainComposer } from '../chat/useComposerDraft';
import { PluginViewGate } from './PluginViewGate';
import { WorkspacePreview, WorkspaceRows, combinePluginState, previewAvatars } from './WorkspaceRows';
import { deliverPluginHostMsg } from './hostMessages';
import { getPluginMentions, getPluginRows, normalizeFolderKey, setPluginMentions, setPluginRows } from './pluginSurfaces';

setLocale('en');

describe('pluginSurfaces store & helpers', () => {
  it('normalizes trailing path separators while keeping roots', () => {
    expect(normalizeFolderKey('/Users/dev/app/')).toBe('/Users/dev/app');
    expect(normalizeFolderKey('/')).toBe('/');
    expect(normalizeFolderKey('C:\\')).toBe('C:\\');
    expect(normalizeFolderKey('ssh://box/srv/app/')).toBe('ssh://box/srv/app');
  });

  it('reuses unchanged row group references across identical pushes', () => {
    const group: PluginRowGroup = {
      plugin: 'board',
      folder: '/Users/dev/app',
      rows: [{ id: 'r1', title: 'Alpha', view: 'v1' }],
    };
    setPluginRows([group]);
    const first = getPluginRows();
    setPluginRows([{ plugin: 'board', folder: '/Users/dev/app', rows: [{ id: 'r1', title: 'Alpha', view: 'v1' }] }]);
    expect(getPluginRows()).toBe(first);
    setPluginRows([]);
  });

  it('reuses unchanged mention source references across identical pushes', () => {
    const src: PluginMentionSource = {
      plugin: 'tracker',
      pluginName: 'Issue Tracker',
      id: 'issues',
      label: 'Issues',
      aliases: ['issue'],
      items: [{ id: 'ISS-42', label: 'ISS-42', detail: 'Drag preview' }],
    };
    setPluginMentions([src]);
    const first = getPluginMentions();
    setPluginMentions([{
      plugin: 'tracker',
      pluginName: 'Issue Tracker',
      id: 'issues',
      label: 'Issues',
      aliases: ['issue'],
      items: [{ id: 'ISS-42', label: 'ISS-42', detail: 'Drag preview' }],
    }]);
    expect(getPluginMentions()).toBe(first);
    setPluginMentions([]);
  });

  it('routes pluginRows and pluginMentions host messages through deliverPluginHostMsg', () => {
    const group: PluginRowGroup = {
      plugin: 'board',
      folder: '/Users/dev/app',
      rows: [{ id: 'r1', title: 'Alpha', view: 'v1' }],
    };
    const src: PluginMentionSource = {
      plugin: 'tracker',
      pluginName: 'Issue Tracker',
      id: 'issues',
      label: 'Issues',
      items: [{ id: 'ISS-1', label: 'ISS-1' }],
    };
    deliverPluginHostMsg({ type: 'pluginRows', groups: [group] });
    deliverPluginHostMsg({ type: 'pluginMentions', sources: [src] });
    expect(getPluginRows()).toEqual([group]);
    expect(getPluginMentions()).toEqual([src]);
    deliverPluginHostMsg({ type: 'pluginRows', groups: [] });
    deliverPluginHostMsg({ type: 'pluginMentions', sources: [] });
  });
});

describe('WorkspaceRows & WorkspacePreview', () => {
  const groups: PluginRowGroup[] = [
    {
      plugin: 'board',
      folder: '/Users/dev/app',
      rows: [
        {
          id: 'p1',
          lead: { kind: 'icon', icon: 'workflow' },
          title: 'Pipeline',
          suffix: 'P-1',
          children: [
            {
              id: 'c1',
              lead: { kind: 'avatar', text: 'A', hue: 210, ring: 'working' },
              name: 'Alice',
              title: 'Build',
              state: 'working',
              view: 'v1',
            },
            {
              id: 'c2',
              lead: { kind: 'avatar', text: 'B', hue: 40, ring: 'waiting' },
              name: 'Bob',
              title: 'Review',
              suffix: 'Ready',
              suffixTone: 'strong',
              state: 'waiting',
              view: 'v2',
            },
            { id: 'c3', title: 'Approval', state: 'locked', dim: true },
          ],
        },
      ],
    },
  ];

  it('renders parent, nested branch children, rings, lock fallback, and selected state', () => {
    const html = renderToStaticMarkup(createElement(WorkspaceRows, {
      groups,
      indent: 'project',
      activeId: pluginViewId('board', 'v1'),
      terms: [],
      onSelect: () => {},
    }));
    expect(html).toContain('branch-tree plugin-row-tree');
    expect(html).toContain('data-indented="true"');
    expect(html).toContain('data-plugin-row="board:p1"');
    expect(html).toContain('data-plugin-row="board:c1"');
    expect(html).toContain('aria-selected="true"');
    expect(html).toContain('data-ring="working"');
    expect(html).toContain('data-ring="waiting"');
    expect(html).toContain('Alice');
    expect(html).toContain('Ready');
    expect(html).toContain('Approval');
  });

  it('collects distinct preview avatars and combines collapsed aggregate state', () => {
    const avatars = previewAvatars(groups);
    expect(avatars.map(a => a.text)).toEqual(['A', 'B']);
    const previewHtml = renderToStaticMarkup(createElement(WorkspacePreview, { groups }));
    expect(previewHtml).toContain('plugin-preview-stack');
    expect(combinePluginState(undefined, groups)).toEqual({ state: 'working' });
    expect(combinePluginState({ state: 'unread' }, groups)).toEqual({ state: 'working' });
  });
});

describe('PluginViewGate & UserMessage author', () => {
  it('renders the composer gate line and primary action button', () => {
    const pluginView: PluginSessionView = {
      plugin: 'board',
      id: 'v2',
      gate: { line: 'Read-only preview until claimed', action: { label: 'Claim' } },
    };
    const html = renderToStaticMarkup(createElement(PluginViewGate, { pluginView }));
    expect(html).toContain('data-part="composer"');
    expect(html).toContain('data-plugin-gate="true"');
    expect(html).toContain('Read-only preview until claimed');
    expect(html).toContain('Claim');
  });

  it('renders UserMessage author badge when turn.author is present', () => {
    const turn: UserTurn = {
      role: 'user',
      author: { name: 'Alice', text: 'AL', hue: 200 },
      text: 'Passing this along',
    };
    const html = renderToStaticMarkup(createElement(UserMessage, { turn, index: 0 }));
    expect(html).toContain('data-turn-author="true"');
    expect(html).toContain('Alice');
    expect(html).toContain('AL');
    expect(html).toContain('Passing this along');
  });

  it('renders inline reference pills in UserMessage prose and omits duplicated top chips', () => {
    const turn: UserTurn = {
      role: 'user',
      text: 'Use @fileA.md format to do @fileB.md',
      attachments: [
        { kind: 'file', uri: 'file:///Users/dev/fileA.md', name: 'fileA.md' },
        { kind: 'file', uri: 'file:///Users/dev/fileB.md', name: 'fileB.md' },
        { kind: 'file', uri: 'file:///Users/dev/extra.md', name: 'extra.md' },
      ],
    };
    const html = renderToStaticMarkup(createElement(UserMessage, { turn, index: 0 }));
    expect(html).toContain('@fileA.md');
    expect(html).toContain('@fileB.md');
    expect(html).toContain('bg-reference/15');
    // Unplaced attachment still renders in the top attachment row, while inline ones are not duplicated there
    expect(html).toContain('extra.md');
    expect(html.match(/fileA\.md/g)?.length).toBe(1);
    expect(html.match(/fileB\.md/g)?.length).toBe(1);
  });
});

describe('writeMainComposer parking and attachments', () => {
  it('parks text and attachments for an off-screen session and merges or replaces cleanly', () => {
    const sid = 'session-park-test';
    dropDraft(sid);
    writeMainComposer('Start ', false, sid, [{ kind: 'text', name: 'bundle.md', text: '# Handoff' }]);
    expect(parkedDraft(sid)).toEqual({
      text: 'Start ',
      drafts: [{ kind: 'text', name: 'bundle.md', text: '# Handoff' }],
    });
    writeMainComposer('now', false, sid);
    expect(parkedDraft(sid)).toEqual({
      text: 'Start now',
      drafts: [{ kind: 'text', name: 'bundle.md', text: '# Handoff' }],
    });
    writeMainComposer('Fresh', true, sid, []);
    expect(parkedDraft(sid)).toEqual({ text: 'Fresh', drafts: [] });
    dropDraft(sid);
  });
});
