import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import type { ProvidersView, ProviderView } from '@acpira/shared/providers';
import { DEFAULT_SETTINGS } from '@acpira/shared/settings';
import { DUTY_BRIEFS, type SubagentGroup, type SubagentPersona } from '@acpira/shared/subagents';
import type { AgentInfo } from '@acpira/shared/transcript';
import { t } from '../i18n';
import type { ProvidersState } from './ProvidersSection';
import { PersonaForm, pickStyle, SubagentsPage } from './SubagentsPage';
import type { SettingsPage } from './Nav';
import type { SettingsHandlers } from './SettingsShell';
import { moveById, orderById } from './SortableRows';

const agents: AgentInfo[] = [
  { id: 'claude', name: 'Claude Code', available: true },
  { id: 'codex', name: 'Codex', available: true },
];

const persona = (id: string, name: string): SubagentPersona => ({
  id, name, agent: 'claude', mode: 'bypass', when: '', enabled: true,
});

const group = (id: string, name: string, members: string[]): SubagentGroup => ({
  id, name, members, when: '', enabled: true,
});

const handlers: SettingsHandlers = {
  setSetting: vi.fn(),
  saveSubagents: vi.fn(),
  saveSubagentGroups: vi.fn(),
  setAppearance: vi.fn(),
  openPath: vi.fn(),
  refreshInventory: vi.fn(),
  refreshAgent: vi.fn(),
  selectAccount: vi.fn(),
  addAccount: vi.fn(),
  removeAccount: vi.fn(),
  installAgent: vi.fn(),
  openExternal: vi.fn(),
};

function renderPage(subagents: SubagentPersona[], subagentGroups: SubagentGroup[] = [], page: Extract<SettingsPage, { kind: 'subagents' }> = { kind: 'subagents' }, providers?: ProvidersState) {
  return renderToStaticMarkup(createElement(SubagentsPage, {
    page,
    onPage: vi.fn(),
    onReplace: vi.fn(),
    settings: { ...DEFAULT_SETTINGS, subagents, subagentGroups },
    agents,
    controls: {},
    providers,
    on: handlers,
  }));
}

describe('SubagentsPage reorder', () => {
  it('exposes keyboard reorder shortcuts only when there is more than one persona', () => {
    const single = renderPage([persona('opus', 'Opus')]);
    expect(single).toContain('data-persona-row="opus"');
    expect(single).not.toContain('Alt+ArrowUp Alt+ArrowDown');

    const multi = renderPage([persona('opus', 'Opus'), persona('astra', 'Astra')]);
    expect(multi).toContain('data-persona-row="opus"');
    expect(multi).toContain('data-persona-row="astra"');
    expect(multi).toContain('aria-keyshortcuts="Alt+ArrowUp Alt+ArrowDown"');
  });

  it('disables row dragging while a persona dialog is open', () => {
    const open = renderPage([persona('opus', 'Opus'), persona('astra', 'Astra')], [], { kind: 'subagents', persona: 'opus' });
    expect(open).not.toContain('Alt+ArrowUp Alt+ArrowDown');
  });

  it('exposes group reorder rows and shortcuts only when there is more than one group', () => {
    const personas = [persona('opus', 'Opus'), persona('astra', 'Astra')];
    const single = renderPage([persona('opus', 'Opus')], [group('review', 'Review', ['opus'])]);
    expect(single).toContain('data-group-row="review"');
    expect(single).not.toContain('Alt+ArrowUp Alt+ArrowDown');

    const multi = renderPage(personas, [group('review', 'Review', ['opus']), group('build', 'Build', ['astra'])]);
    expect(multi).toContain('data-group-row="review"');
    expect(multi).toContain('data-group-row="build"');
    expect(multi).toContain('aria-keyshortcuts="Alt+ArrowUp Alt+ArrowDown"');
  });

  it('moves and orders items by id cleanly', () => {
    const list = [persona('a', 'A'), persona('b', 'B'), persona('c', 'C')];
    expect(moveById(list, 'a', 2).map(p => p.id)).toEqual(['b', 'c', 'a']);
    expect(moveById(list, 'c', 0).map(p => p.id)).toEqual(['c', 'a', 'b']);
    expect(moveById(list, 'a', 0)).toBe(list);
    expect(orderById(list, ['c', 'missing', 'a']).map(p => p.id)).toEqual(['c', 'a', 'b']);
  });
});

describe('SubagentsPage decision model section', () => {
  const sources: ProviderView[] = [
    { id: 'gateway', name: 'Gateway', preset: 'custom', format: 'openai-chat', baseUrl: 'https://example.com/v1', fullUrl: false, enabled: true, hasKey: true, models: [] },
  ];
  const baseView: ProvidersView = { providers: sources, families: [] };
  const field = (label: string) => `aria-label="${label}"`;

  it('shows the decision section only when the engine advertises decision keys', () => {
    expect(renderPage([], [], { kind: 'subagents' }, { view: baseView })).not.toContain(t('decision.title'));
    const off = renderPage([], [], { kind: 'subagents' }, { view: { ...baseView, decisionKeys: [] } });
    expect(off).toContain(t('decision.title'));
    expect(off).toContain(field(t('decision.source')));
    expect(off).not.toContain(field(t('settings.providers.format')));
    expect(off).not.toContain(field(t('decision.model')));
  });

  it('uses auto-discovered channel models or falls back to manual fields without hardcoded defaults', () => {
    const active = (primary: NonNullable<NonNullable<ProvidersView['decisionModel']>['primary']>, probes?: ProvidersState['probes']) =>
      renderPage([], [], { kind: 'subagents' }, { view: { ...baseView, decisionKeys: ['primary'], decisionModel: { enabled: true, primary } }, probes });
    const viaAuto = active({ protocol: 'systemone', model: 'clef-2', via: 'gateway' }, {
      d: { kind: 'decisionModels', models: [{ provider: 'gateway', protocol: 'systemone', id: 'clef-2', name: 'Clef 2' }] },
    });
    expect(viaAuto).toContain('Gateway');
    expect(viaAuto).toContain('Clef 2');
    expect(viaAuto).toContain(field(t('decision.model')));
    expect(viaAuto).not.toContain(field(t('settings.providers.format')));
    expect(viaAuto).not.toContain(field(t('settings.providers.baseUrl')));
    expect(viaAuto).not.toContain(field(t('settings.providers.key')));

    const viaManual = active({ protocol: 'systemone', model: 'fixture', via: 'gateway' });
    expect(viaManual).toContain(field(t('settings.providers.format')));
    expect(viaManual).toContain(field(t('decision.model')));
    expect(viaManual).not.toContain(field(t('settings.providers.baseUrl')));
    expect(viaManual).not.toContain(field(t('settings.providers.key')));

    const custom = active({ protocol: 'gemini-decisions', model: 'fixture', baseUrl: 'https://example.com' });
    expect(custom).toContain(t('decision.custom'));
    expect(custom).toContain(field(t('settings.providers.format')));
    expect(custom).toContain(field(t('settings.providers.baseUrl')));
    expect(custom).toContain(field(t('decision.model')));
    expect(custom).toContain(field(t('settings.providers.key')));
    expect(custom).not.toContain('clef-2');
  });
});

describe('SubagentsPage persona dialog', () => {
  const field = (label: string) => `aria-label="${label}"`;
  const renderForm = (p: SubagentPersona) => renderToStaticMarkup(createElement(PersonaForm, {
    persona: p, agents, controls: [], onChange: vi.fn(),
  }));

  it('hides when-to-use and standing instructions for built-in collaboration presets and exposes the user-request switch', () => {
    const peer: SubagentPersona = { ...persona('astra', 'Astra'), duty: 'peer', userRequest: true };
    const html = renderForm(peer);
    expect(html).toContain(field(t('subagents.page.duty')));
    expect(html).toContain(t('subagents.page.dutyPeer'));
    expect(html).toContain(field(t('subagents.page.userRequest')));
    expect(html).not.toContain(field(t('subagents.page.when')));
    expect(html).not.toContain(field(t('subagents.page.brief')));
    expect(renderPage([peer])).toContain(t('subagents.page.dutyPeer'));
  });

  it('shows when-to-use and standing instructions when collaboration is custom or custom text is already stored', () => {
    const custom = renderForm(persona('plain', 'Plain'));
    expect(custom).toContain(field(t('subagents.page.when')));
    expect(custom).toContain(field(t('subagents.page.brief')));

    const peerWithStored: SubagentPersona = {
      ...persona('astra', 'Astra'),
      duty: 'peer',
      when: 'Use for 3D geometry.',
      brief: 'Always check benchmarks.',
    };
    const withStored = renderForm(peerWithStored);
    expect(withStored).toContain(field(t('subagents.page.when')));
    expect(withStored).toContain('Use for 3D geometry.');
    expect(withStored).toContain(field(t('subagents.page.brief')));
    expect(withStored).toContain('Always check benchmarks.');
  });

  it('clears legacy preset briefs when switching style while keeping custom briefs and modes intact', () => {
    const legacy = { ...persona('old', 'Old'), duty: 'executor' as const, brief: DUTY_BRIEFS.executor };
    expect(pickStyle(legacy, 'peer')).toEqual({ duty: 'peer', brief: undefined });
    expect(pickStyle(legacy, 'reviewer')).toEqual({ duty: 'reviewer', mode: 'consult', brief: undefined });

    const own = { ...persona('custom', 'Custom'), duty: 'general' as const, brief: 'Keep diffs minimal.' };
    expect(pickStyle(own, 'guided')).toEqual({ duty: 'guided' });
  });
});
