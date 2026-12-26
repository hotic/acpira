import { describe, expect, it } from 'vitest';
import { AGENT_CPU_CAP, CODE_FONT_SIZE, DEFAULT_SETTINGS, inWorkspace, isSharedSetting, sanitizeSetting, UI_FONT_SIZE } from '../settings';

// settings.json is hand-editable and the setSetting message can come from any webview script: every appearance value is checked before it is used
describe('sanitizeSetting (appearance)', () => {
  it('theme / diffMarkers accept only their enums', () => {
    expect(sanitizeSetting('theme', 'light')).toBe('light');
    expect(sanitizeSetting('theme', 'dark')).toBe('dark');
    expect(sanitizeSetting('theme', 'system')).toBe('auto');
    expect(sanitizeSetting('theme', 3)).toBe('auto');
    expect(sanitizeSetting('diffMarkers', 'signs')).toBe('signs');
    expect(sanitizeSetting('diffMarkers', 'plusminus')).toBe('color');
  });

  it('font sizes are whole pixels clamped to their bounds, defaults otherwise', () => {
    expect(sanitizeSetting('uiFontSize', 14.4)).toBe(14);
    expect(sanitizeSetting('uiFontSize', 2)).toBe(UI_FONT_SIZE.min);
    expect(sanitizeSetting('uiFontSize', 99)).toBe(UI_FONT_SIZE.max);
    expect(sanitizeSetting('uiFontSize', '14')).toBe(UI_FONT_SIZE.default);
    expect(sanitizeSetting('codeFontSize', NaN)).toBe(CODE_FONT_SIZE.default);
    expect(sanitizeSetting('codeFontSize', 0)).toBe(CODE_FONT_SIZE.min);
  });

  it('the agent CPU cap is a whole percentage between 10 and 100, 80 otherwise', () => {
    expect(sanitizeSetting('agentCpuCap', 60)).toBe(60);
    expect(sanitizeSetting('agentCpuCap', 72.6)).toBe(73);
    expect(sanitizeSetting('agentCpuCap', 0)).toBe(AGENT_CPU_CAP.min);
    expect(sanitizeSetting('agentCpuCap', 250)).toBe(AGENT_CPU_CAP.max);
    expect(sanitizeSetting('agentCpuCap', '50')).toBe(80);
    expect(DEFAULT_SETTINGS.agentCpuCap).toBe(80);
  });

  it('agentPriority accepts belowNormal / normal, defaults to belowNormal, and is shared', () => {
    expect(DEFAULT_SETTINGS.agentPriority).toBe('belowNormal');
    expect(sanitizeSetting('agentPriority', 'belowNormal')).toBe('belowNormal');
    expect(sanitizeSetting('agentPriority', 'normal')).toBe('normal');
    for (const bad of ['high', 'Normal', null, 1]) expect(sanitizeSetting('agentPriority', bad)).toBe('belowNormal');
    expect(isSharedSetting('agentPriority')).toBe(true);
  });

  it('secretsStore accepts file / keyring / auto, defaults to file, and is shared', () => {
    expect(DEFAULT_SETTINGS.secretsStore).toBe('file');
    expect(sanitizeSetting('secretsStore', 'file')).toBe('file');
    expect(sanitizeSetting('secretsStore', 'keyring')).toBe('keyring');
    expect(sanitizeSetting('secretsStore', 'auto')).toBe('auto');
    for (const bad of ['plain', 'Keyring', null, 1]) expect(sanitizeSetting('secretsStore', bad)).toBe('file');
    expect(isSharedSetting('secretsStore')).toBe(true);
  });

  // Mirrors acpira_shared::settings::proxy_setting: the engine and the page must agree on what a value means
  it('the proxy is auto, off or a normalized proxy URL; anything else reads as auto', () => {
    expect(DEFAULT_SETTINGS.proxy).toBe('auto');
    expect(sanitizeSetting('proxy', undefined)).toBe('auto');
    expect(sanitizeSetting('proxy', ' AUTO ')).toBe('auto');
    expect(sanitizeSetting('proxy', 'Direct')).toBe('off');
    expect(sanitizeSetting('proxy', 'http://127.0.0.1:7897/')).toBe('http://127.0.0.1:7897');
    expect(sanitizeSetting('proxy', '127.0.0.1:7890')).toBe('http://127.0.0.1:7890');
    expect(sanitizeSetting('proxy', 'socks5h://u:p@proxy:1080')).toBe('socks5h://u:p@proxy:1080');
    for (const bad of ['ftp://x:21', 'http://:8080', 'http://host:1/path', 'not a proxy']) expect(sanitizeSetting('proxy', bad)).toBe('auto');
    expect(sanitizeSetting('proxy', 7890)).toBe('auto');
  });

  it('ignores legacy built-in model hiding without changing other controls or agents', () => {
    const legacy = { acpira: { model: ['["1","Qwen3.8-Flash-Next"]'], effort: ['Low'] }, codex: { model: ['GPT'] } };
    expect(sanitizeSetting('hiddenOptions', legacy)).toEqual({ acpira: { effort: ['Low'] }, codex: { model: ['GPT'] } });
    expect(legacy.acpira.model).toEqual(['["1","Qwen3.8-Flash-Next"]']);
    expect(sanitizeSetting('hiddenOptions', { acpira: { model: ['Qwen'] } })).toEqual({});
    expect(sanitizeSetting('hiddenOptions', { codex: { model: [1] } })).toEqual({});
  });

  it('fontSmoothing is a boolean', () => {
    expect(sanitizeSetting('fontSmoothing', true)).toBe(true);
    expect(sanitizeSetting('fontSmoothing', 'yes')).toBe(DEFAULT_SETTINGS.fontSmoothing);
  });

  it('files open with a listed editor or the system default', () => {
    expect(sanitizeSetting('openFilesWith', 'zed')).toBe('zed');
    for (const bad of ['vim', 'Code', null, 1]) expect(sanitizeSetting('openFilesWith', bad)).toBe('system');
  });

  it('the desktop layout is chat or files, chat by default, and shared', () => {
    expect(sanitizeSetting('desktopLayout', 'files')).toBe('files');
    for (const bad of ['editor', 'Files', null, true]) expect(sanitizeSetting('desktopLayout', bad)).toBe('chat');
    expect(isSharedSetting('desktopLayout')).toBe(true);
  });

  it('the panel scope is project, session or global, project by default, and shared', () => {
    expect(sanitizeSetting('panelScope', 'session')).toBe('session');
    expect(sanitizeSetting('panelScope', 'global')).toBe('global');
    for (const bad of ['workspace', 'Project', null, true]) expect(sanitizeSetting('panelScope', bad)).toBe('project');
    expect(isSharedSetting('panelScope')).toBe(true);
  });

  it('panelFiles, panelTerminal and panelBrowser are shared boolean settings, true by default', () => {
    for (const k of ['panelFiles', 'panelTerminal', 'panelBrowser'] as const) {
      expect(DEFAULT_SETTINGS[k]).toBe(true);
      expect(sanitizeSetting(k, false)).toBe(false);
      expect(sanitizeSetting(k, 'no')).toBe(true);
      expect(isSharedSetting(k)).toBe(true);
    }
  });

  it('sessionScope accepts workspace / all and defaults to workspace; a session is in a workspace when its cwd is that folder', () => {
    expect(sanitizeSetting('sessionScope', 'all')).toBe('all');
    expect(sanitizeSetting('sessionScope', 'workspace')).toBe('workspace');
    expect(sanitizeSetting('sessionScope', 'project')).toBe('workspace');
    expect(sanitizeSetting('sessionScope', undefined)).toBe('workspace');
    expect(inWorkspace({ cwd: '/w/a' }, '/w/a')).toBe(true);
    expect(inWorkspace({ cwd: '/w/a/sub' }, '/w/a')).toBe(false);
    expect(inWorkspace({ cwd: '/w/b' }, '/w/a')).toBe(false);
  });

  it('sshLocalAgents keeps explicit boolean overrides and migrates legacy arrays', () => {
    expect(DEFAULT_SETTINGS.sshLocalAgents).toEqual({});
    expect(sanitizeSetting('sshLocalAgents', undefined)).toEqual({});
    expect(sanitizeSetting('sshLocalAgents', { ' claude ': false, acpira: true, bad: 'yes', '': true })).toEqual({ claude: false, acpira: true });
    expect(sanitizeSetting('sshLocalAgents', ['claude', 'antigravity'])).toEqual({});
    expect(sanitizeSetting('sshLocalAgents', ['acpira', 'antigravity'])).toEqual({ acpira: true });
  });

  it('antigravityForkCache is a shared boolean setting, false by default', () => {
    expect(DEFAULT_SETTINGS.antigravityForkCache).toBe(false);
    expect(sanitizeSetting('antigravityForkCache', true)).toBe(true);
    expect(sanitizeSetting('antigravityForkCache', 'yes')).toBe(false);
    expect(isSharedSetting('antigravityForkCache')).toBe(true);
  });

  it('sideHandoffMode accepts send / composer, defaults to send, and is shared', () => {
    expect(DEFAULT_SETTINGS.sideHandoffMode).toBe('send');
    expect(sanitizeSetting('sideHandoffMode', 'composer')).toBe('composer');
    expect(sanitizeSetting('sideHandoffMode', 'send')).toBe('send');
    for (const bad of ['draft', 'Composer', null, true]) expect(sanitizeSetting('sideHandoffMode', bad)).toBe('send');
    expect(isSharedSetting('sideHandoffMode')).toBe(true);
  });
});
