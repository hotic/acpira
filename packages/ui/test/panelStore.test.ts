import { describe, expect, it } from 'vitest';
import { dedupeRecentPages } from '../panel/browserTabs';
import { FILES_TAB, allLiveTabs, anyModule, panel, panelState } from '../panel/store';
import { BROWSER_SLEEP_MS, browserSleepDelay, projectPath } from '../panel/ToolPanel';
import { setPluginSlots } from '../pluginSlots';
import { refreshMediaUrl } from '../panel/files';

describe('dedupeRecentPages', () => {
  it('refreshes media without making the cache token part of a blob file name', () => {
    const blob = new URL(refreshMediaUrl('acpira-app://localhost/blobs/s/clip.mp4', 2));
    expect(blob.pathname).toBe('/blobs/s/clip.mp4');
    expect(blob.searchParams.get('v')).toBe('2');
    const local = new URL(refreshMediaUrl('acpira-app://localhost/file?path=%2Ftmp%2Fclip.mp4', 2));
    expect(local.searchParams.get('path')).toBe('/tmp/clip.mp4');
    expect(local.searchParams.get('v')).toBe('2');
  });
  it('keeps a staged media source when its file tab is opened in an SSH project', () => {
    const root = 'ssh://host/work';
    const path = '/remote/data/sessions/s-media/c429caa26e072b19.mp4';
    const media = { kind: 'video' as const, src: 'acpira-app://localhost/blobs/s-media/c429caa26e072b19.mp4' };
    panel.setContext('s-media', root);
    panel.openFile(root, path);
    panel.openFile(root, path, undefined, media);
    expect(Object.values(panelState().views)).toContainEqual({ path, media });
    expect(Object.values(panelState().opened).flat()).toContainEqual({ path, media });
  });
  it('collapses repeated titles on the same loopback port, prefers running URLs, and caps at 5', () => {
    const pages = [
      { url: 'http://localhost:5199/lab/tour.preview.html?s=1', title: '设置里的界面导览入口' },
      { url: 'http://localhost:5199/lab/first.preview.html?v=1', title: '首次启动：导览与数据目录' },
      { url: 'http://localhost:5199/lab/first.preview.html?v=2', title: '首次启动：导览与数据目录' },
      { url: 'http://127.0.0.1:5199/lab/lightbox.preview.html?v=1', title: 'Lightbox 预览选型' },
      { url: 'http://localhost:5199/lab/lightbox.preview.html?v=2', title: 'Lightbox 预览选型' },
      { url: 'http://localhost:3000/', title: 'App A' },
      { url: 'http://localhost:3001/', title: 'App B' },
      { url: 'http://localhost:3002/', title: 'App C' },
    ];
    const running = new Set(['http://localhost:5199/lab/lightbox.preview.html?v=2']);
    const out = dedupeRecentPages(pages, running);
    expect(out).toHaveLength(5);
    expect(out.map(p => p.title)).toEqual([
      '设置里的界面导览入口',
      '首次启动：导览与数据目录',
      'Lightbox 预览选型',
      'App A',
      'App B',
    ]);
    // The running duplicate takes over the dead URL for the same title and port
    expect(out[2]!.url).toBe('http://localhost:5199/lab/lightbox.preview.html?v=2');
  });
});

describe('panel.setFiles hot-plugging', () => {
  it('removes the Files tab when switched off, keeps terminal and browser tabs, and restores Files when switched back on', () => {
    panel.setFiles(true);
    panel.setContext('s1', '/proj');
    expect(panelState().tabs.map(t => t.kind)).toEqual(['files']);

    // Unplugging Files with no other tabs open leaves a single new-tab launcher
    panel.setFiles(false);
    expect(panelState().files).toBe(false);
    expect(panelState().tabs).toHaveLength(1);
    expect(panelState().tabs[0]!.kind).toBe('new');

    // Opening a terminal replaces the launcher; closing the last terminal returns to a new-tab launcher
    const termId = panel.openTerminal('/proj', panelState().tabs[0]!.id);
    expect(panelState().tabs.map(t => t.kind)).toEqual(['terminal']);
    const browserId = panel.openBrowser('http://localhost:3000/');
    expect(panelState().tabs.map(t => t.kind)).toEqual(['terminal', 'browser']);

    // Plugging Files back in restores the permanent Files tab at the front while keeping terminal and browser tabs
    panel.setFiles(true);
    expect(panelState().tabs.map(t => t.id)).toEqual([FILES_TAB, termId, browserId]);

    // Unplugging again drops Files and keeps terminal and browser; closing both returns to the new-tab launcher
    panel.setFiles(false);
    expect(panelState().tabs.map(t => t.id)).toEqual([termId, browserId]);
    panel.close(termId);
    panel.close(browserId);
    expect(panelState().tabs).toHaveLength(1);
    expect(panelState().tabs[0]!.kind).toBe('new');

    // Unplugging all three modules closes the panel and prevents toggle from opening it
    panel.toggle(true);
    expect(panelState().open).toBe(true);
    panel.setModules({ files: false, terminal: false, browser: false });
    expect(panelState().open).toBe(false);
    panel.toggle(true);
    expect(panelState().open).toBe(false);

    // Restore default state
    panel.setModules({ files: true, terminal: true, browser: true });
  });
});

describe('plugin tab pieces', () => {
  const piece = (id: string, title = id) => ({ plugin: 'notes', id, slot: 'panel.tab' as const, title, html: `<p>${id}</p>` });

  it('open as tabs of their own, take the tab again when asked twice, and close when their plugin goes', () => {
    panel.setModules({ files: true, terminal: true, browser: true });
    panel.setContext('s-plugin', '/proj-plugin');
    setPluginSlots([piece('board', 'Board')]);
    const id = panel.openPlugin('notes', 'board', 'Board');
    expect(panelState().tabs.find(t => t.id === id)).toMatchObject({ kind: 'plugin', plugin: 'notes', piece: 'board', title: 'Board' });
    // The same piece again (from the new-tab page) takes the tab and drops the new-tab page it was picked on
    const page = panel.newTab();
    expect(panel.openPlugin('notes', 'board', 'Board', page)).toBe(id);
    expect(panelState().tabs.map(t => t.id)).toEqual([FILES_TAB, id]);
    expect(panelState().tab).toBe(id);
    // A new title follows; the piece gone (switched off, safe mode) takes its tab away
    setPluginSlots([piece('board', 'Kanban')]);
    panel.syncPlugins();
    expect(panelState().tabs.find(t => t.id === id)).toMatchObject({ title: 'Kanban' });
    setPluginSlots([]);
    panel.syncPlugins();
    expect(panelState().tabs.map(t => t.kind)).toEqual(['files']);
    expect(panelState().tab).toBe(FILES_TAB);
  });

  it('keep the panel usable with every built-in module switched off', () => {
    panel.setContext('s-plugin-2', '/proj-plugin-2');
    setPluginSlots([piece('board')]);
    panel.setModules({ files: false, terminal: false, browser: false });
    expect(anyModule(panelState())).toBe(true);
    panel.toggle(true);
    expect(panelState().open).toBe(true);
    panel.openPlugin('notes', 'board', 'board', panelState().tabs[0]!.id);
    expect(panelState().tabs.map(t => t.kind)).toEqual(['plugin']);
    setPluginSlots([]);
    panel.syncPlugins();
    expect(anyModule(panelState())).toBe(false);
    expect(panelState().open).toBe(false);
    panel.setModules({ files: true, terminal: true, browser: true });
  });

  it('keeps live tab mount order stable across project switches so iframes are never re-inserted', () => {
    panel.setScope('project');
    setPluginSlots([piece('board', 'Board')]);
    panel.setContext('s-ord-a', '/proj-ord-a');
    const aPlugin = panel.openPlugin('notes', 'board', 'Board');
    panel.setContext('s-ord-b', '/proj-ord-b');
    const bPlugin = panel.openPlugin('notes', 'board', 'Board');
    const order = (ids: string[]) => allLiveTabs(panelState()).map(t => t.id).filter(id => ids.includes(id));

    expect(order([aPlugin, bPlugin])).toEqual([aPlugin, bPlugin]);
    // Switching back and forth must not hoist the active slot's tab ahead of already-mounted background tabs
    panel.setContext('s-ord-a', '/proj-ord-a');
    expect(order([aPlugin, bPlugin])).toEqual([aPlugin, bPlugin]);
    panel.setContext('s-ord-b', '/proj-ord-b');
    expect(order([aPlugin, bPlugin])).toEqual([aPlugin, bPlugin]);

    // Closing a tab drops it without shifting surviving tabs; switching back still keeps order
    panel.close(bPlugin);
    panel.setContext('s-ord-a', '/proj-ord-a');
    panel.close(aPlugin);
    setPluginSlots([]);
    panel.syncPlugins();
  });
});

describe('file viewer tab close and tree toggle', () => {
  it('opens a file without the tree by default, toggles the tree on demand, and closes the panel when the last tab closes', () => {
    expect(projectPath('/proj', '~/.agents/plans/test.plan.md')).toBeUndefined();
    expect(projectPath('/proj', '/proj/src/a.ts')).toBe('src/a.ts');

    panel.setContext('s-close', '/proj-close');
    panel.toggle(false);
    panel.openFile('/proj-close', '/Users/dev/.agents/plans/test.plan.md');
    expect(panelState().open).toBe(true);
    expect(panelState().treeOpen).toBe(false);
    expect(panelState().views['/proj-close']).toEqual({ path: '/Users/dev/.agents/plans/test.plan.md' });

    panel.toggleTree();
    expect(panelState().treeOpen).toBe(true);

    // Closing the sole Files tab clears its view and collapses the panel
    panel.close(FILES_TAB);
    expect(panelState().open).toBe(false);
    expect(panelState().treeOpen).toBe(false);
    expect(panelState().views['/proj-close']).toBeNull();
  });

  it('closes the first Files tab beside other tabs like any tab and brings it back on a file link', () => {
    panel.setContext('s-files-close', '/proj-files-close');
    const browserId = panel.openBrowser('http://localhost:4100/');
    expect(panelState().tabs.map(t => t.id)).toEqual([FILES_TAB, browserId]);
    panel.select(FILES_TAB);
    panel.close(FILES_TAB);
    expect(panelState().tabs.map(t => t.id)).toEqual([browserId]);
    expect(panelState().tab).toBe(browserId);
    // Another project and back: the closed tab stays closed
    panel.setContext('s-files-other', '/proj-files-other');
    panel.setContext('s-files-close', '/proj-files-close');
    expect(panelState().tabs.map(t => t.id)).toEqual([browserId]);
    panel.openFile('/proj-files-close', 'src/a.ts');
    expect(panelState().tabs.map(t => t.id)).toEqual([FILES_TAB, browserId]);
    expect(panelState().tab).toBe(FILES_TAB);
    // The viewer's × gives the tab back to the tree and steps aside, keeping the tab
    panel.closeViewer(FILES_TAB);
    expect(panelState().tabs.map(t => t.id)).toEqual([FILES_TAB, browserId]);
    expect(panelState().tab).toBe(browserId);
    panel.close(browserId);
  });
});

describe('open_browser from a session that is not on screen', () => {
  it('files the page under the asking session\'s project and opens the panel once that project is shown', () => {
    panel.setScope('project');
    panel.setContext('s-a', '/proj-a');
    panel.setContext('s-b', '/proj-b');
    panel.toggle(false);
    const before = panelState().tabs;

    // Project A's agent asks while project B is on screen: nothing moves here
    expect(panel.openBrowserFor('s-a', '/proj-a', 'http://localhost:4300/')).toBe(false);
    expect(panelState().open).toBe(false);
    expect(panelState().tabs).toBe(before);

    // Back in project A the page is the selected tab and the panel is open; asked again there, the same tab takes it
    panel.setContext('s-a2', '/proj-a');
    const shown = panelState();
    expect(shown.open).toBe(true);
    expect(shown.tabs.find(t => t.id === shown.tab)).toMatchObject({ kind: 'browser', url: 'http://localhost:4300/' });
    expect(panel.openBrowserFor('s-a', '/proj-a', 'http://localhost:4300/app')).toBe(true);
    expect(panelState().tabs.filter(t => t.kind === 'browser' && t.url?.startsWith('http://localhost:4300/'))).toHaveLength(1);

    // Per session, a sibling session of the same project is another slot
    panel.setScope('session');
    expect(panel.openBrowserFor('s-a', '/proj-a', 'http://localhost:4301/')).toBe(false);
    expect(panelState().tabs.some(t => t.kind === 'browser' && t.url === 'http://localhost:4301/')).toBe(false);
    panel.setScope('project');
  });
});

describe('browser tab SSH host binding', () => {
  it('pins each browser tab to its own SSH folder so switching to a local session does not retarget it', () => {
    panel.setScope('project');
    const remoteRoot = 'ssh://asgard-gen1/work/gleip';
    panel.setContext('s-remote', remoteRoot);
    const remoteTab = panel.openBrowser('http://127.0.0.1:4268/');
    expect(panelState().tabs.find(t => t.id === remoteTab)).toMatchObject({ kind: 'browser', folder: remoteRoot });

    // Switch to a local project: the background remote tab keeps its own SSH folder
    panel.setContext('s-local', '/local/acpira');
    const localTab = panel.openBrowser('http://127.0.0.1:4268/');
    const live = allLiveTabs(panelState());
    expect(live.find(t => t.id === remoteTab)).toMatchObject({ kind: 'browser', folder: remoteRoot });
    expect(live.find(t => t.id === localTab)?.kind).toBe('browser');
    expect((live.find(t => t.id === localTab) as { folder?: string } | undefined)?.folder).toBeUndefined();

    // Background openBrowserFor for another SSH host pins that host's folder without touching the active slot
    expect(panel.openBrowserFor('s-remote-2', 'ssh://other-box/app', 'http://localhost:5173/')).toBe(false);
    const otherTab = allLiveTabs(panelState()).find(t => t.kind === 'browser' && t.url === 'http://localhost:5173/');
    expect(otherTab).toMatchObject({ kind: 'browser', folder: 'ssh://other-box/app' });

    panel.close(localTab);
  });
});

describe('browserSleepDelay', () => {
  it('never sleeps the active tab and only sleeps hidden background tabs after the grace window', () => {
    expect(browserSleepDelay(true)).toBeUndefined();
    expect(browserSleepDelay(false)).toBe(BROWSER_SLEEP_MS);
  });
});
