// @vitest-environment happy-dom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { ConfigControl } from '@acpira/shared/transcript';
import { ModelControl, ModelOptions } from '../chat/ModelPicker';
import { ShellLayerContext } from '../ui/Popover';

const opt = (id: string, name: string) => ({ id, name });

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

describe('ModelPicker embedded speed tiers', () => {
  let root: ReturnType<typeof createRoot> | undefined;
  let host: HTMLDivElement | undefined;

  afterEach(() => {
    if (root) act(() => root!.unmount());
    host?.remove();
    root = undefined;
    host = undefined;
  });

  function mount(control: ConfigControl, reasoning: ConfigControl[], onSelect: (id: string, also?: Record<string, string>) => void) {
    host = document.createElement('div');
    document.body.appendChild(host);
    root = createRoot(host);
    const container = host;
    act(() => {
      root!.render(createElement(ShellLayerContext.Provider, { value: { current: container } }, createElement(ModelOptions, {
        control,
        agent: 'droid',
        onSelect,
        close: () => {},
        params: { reasoning, modelConfig: [] },
      })));
    });
    return container;
  }

  it('merges Fast Mode [Deprecated] and Ultra Fast into their base families and exposes multi-tier Fast select while keeping native reasoning', async () => {
    const model: ConfigControl = {
      id: 'model',
      name: 'Model',
      category: 'model',
      value: 'gpt-6.2-sol',
      options: [
        opt('gpt-6.2-sol', 'GPT-6.2 Sol'),
        opt('gpt-6.2-sol-fast', 'GPT-6.2 Sol Fast Mode'),
        opt('gpt-6.2-sol-ultrafast', 'GPT-6.2 Sol Ultra Fast'),
        opt('claude-opus-4-8', 'Opus 4.8'),
        opt('claude-opus-4-8-fast', 'Opus 4.8 Fast Mode [Deprecated]'),
      ],
    };
    const reasoning: ConfigControl[] = [{
      id: 'reasoning_effort',
      name: 'Reasoning',
      category: 'thought_level',
      value: 'high',
      options: [opt('low', 'Low'), opt('medium', 'Medium'), opt('high', 'High')],
    }];
    const onSelect = vi.fn();
    const container = mount(model, reasoning, onSelect);

    const rows = [...container.querySelectorAll<HTMLElement>('[data-family]')];
    expect(rows.map(r => r.dataset.family)).toEqual(['GPT-6.2 Sol', 'Opus 4.8']);

    // Open GPT-6.2 Sol's params popover via its chevron button
    const solToggle = rows[0]!.querySelector<HTMLElement>('[role="button"]');
    expect(solToggle).not.toBeNull();
    await act(async () => {
      solToggle!.click();
      await Promise.resolve();
    });

    // Multi-tier speed renders a SelectRow (`Off` / `Fast` / `Ultra Fast`), not a binary switch
    const speedTrigger = document.body.querySelector<HTMLElement>('button[aria-label="Fast"]');
    expect(speedTrigger).not.toBeNull();
    expect(speedTrigger!.textContent).toContain('Off');
    expect(document.body.querySelector('[role="switch"]')).toBeNull();

    // Open the Fast select menu and pick Ultra Fast
    await act(async () => {
      speedTrigger!.click();
      await Promise.resolve();
    });
    const options = [...document.body.querySelectorAll<HTMLElement>('[role="menuitemradio"]')];
    expect(options.map(o => o.textContent?.trim())).toEqual(['Off', 'Fast', 'Ultra Fast']);
    const ultraOpt = options.find(o => o.textContent?.trim() === 'Ultra Fast')!;
    await act(async () => {
      ultraOpt.click();
      await Promise.resolve();
    });
    expect(onSelect).toHaveBeenCalledWith('gpt-6.2-sol-ultrafast', { reasoning_effort: 'high' });
  });

  it('keeps binary Fast switch for families with standard + deprecated Fast Mode', async () => {
    const model: ConfigControl = {
      id: 'model',
      name: 'Model',
      category: 'model',
      value: 'claude-opus-4-8',
      options: [
        opt('claude-opus-4-8', 'Opus 4.8'),
        opt('claude-opus-4-8-fast', 'Opus 4.8 Fast Mode [Deprecated]'),
        opt('claude-opus-5-6', 'Opus 5.6'),
      ],
    };
    const reasoning: ConfigControl[] = [{
      id: 'reasoning_effort',
      name: 'Reasoning',
      category: 'thought_level',
      value: 'medium',
      options: [opt('low', 'Low'), opt('medium', 'Medium'), opt('high', 'High')],
    }];
    const onSelect = vi.fn();
    const container = mount(model, reasoning, onSelect);

    const opusRow = container.querySelector<HTMLElement>('[data-family="Opus 4.8"]');
    expect(opusRow).not.toBeNull();
    await act(async () => {
      opusRow!.querySelector<HTMLElement>('[role="button"]')!.click();
      await Promise.resolve();
    });

    const sw = document.body.querySelector<HTMLElement>('[role="switch"]');
    expect(sw).not.toBeNull();
    expect(sw!.getAttribute('aria-checked')).toBe('false');
    await act(async () => {
      sw!.click();
      await Promise.resolve();
    });
    expect(onSelect).toHaveBeenCalledWith('claude-opus-4-8-fast', { reasoning_effort: 'medium' });
  });
});

describe('ModelPicker sidekick rows', () => {
  let root: ReturnType<typeof createRoot> | undefined;
  let host: HTMLDivElement | undefined;

  afterEach(() => {
    if (root) act(() => root!.unmount());
    host?.remove();
    root = undefined;
    host = undefined;
  });

  const model: ConfigControl = {
    id: 'model',
    name: 'Model',
    category: 'model',
    value: 'claude-opus-5-6',
    options: [opt('claude-opus-5-6', 'Claude Opus 5.6'), opt('claude-opus-5-5', 'Claude Opus 5.5')],
  };

  const levels = (id: string, value: string): ConfigControl => ({
    id,
    name: 'Sidekick effort',
    category: '_sidekick_effort',
    value,
    options: [opt('low', 'Low'), opt('high', 'High'), opt('max', 'Max')],
  });

  const speed = (value: string): ConfigControl => ({
    id: 'sidekick_fast',
    name: 'Sidekick fast',
    category: '_sidekick_fast',
    type: 'boolean',
    value,
    options: [opt('false', 'Off'), opt('true', 'On')],
  });

  type ControlProps = {
    control: ConfigControl;
    sidekick: ConfigControl;
    sidekickEffort?: ConfigControl;
    sidekickFast?: ConfigControl;
    sidekickShapes?: Parameters<typeof ModelControl>[0]['sidekickShapes'];
    onSetConfig?: (id: string, value: string, also?: Record<string, string>) => void;
  };

  function renderControl(container: HTMLDivElement, props: ControlProps) {
    act(() => {
      root!.render(createElement(ShellLayerContext.Provider, { value: { current: container } }, createElement(ModelControl, {
        agent: 'claude', onSetConfig: () => {}, onOpenChange: () => {}, ...props,
      })));
    });
  }

  function mount(props: ControlProps) {
    host = document.createElement('div');
    document.body.appendChild(host);
    root = createRoot(host);
    renderControl(host, props);
    return host;
  }

  // The panel opens on the lead; the sidekick side is the switch's second button
  async function openSidekick(container: HTMLDivElement) {
    await act(async () => {
      container.querySelector<HTMLElement>('[data-land="models"]')!.click();
      await Promise.resolve();
    });
    await act(async () => {
      [...container.querySelectorAll<HTMLElement>('.pair-side')][1]!.click();
      await Promise.resolve();
    });
  }

  const sidekickRow = (container: HTMLDivElement, name: string) =>
    [...container.querySelectorAll<HTMLElement>('.pair-view[data-side="sidekick"] [data-family]')].find(r => r.textContent?.startsWith(name));

  it('keeps carried-over effort out of unpicked host sidekick rows while its menu still picks a level', async () => {
    const sidekick = (value: string): ConfigControl => ({
      id: 'sidekick',
      name: 'Sidekick',
      category: '_sidekick',
      value,
      options: [
        opt('none', 'No sidekick'),
        { id: 'claude/deepseek-v4.1-flash', name: 'DeepSeek V4.1 Flash', group: { id: 'claude', name: 'Claude Code' } },
        { id: 'claude/kimi-k3.2-flash', name: 'Kimi K3.2 Flash', group: { id: 'claude', name: 'Claude Code' } },
        { id: 'claude/claude-sonnet-5-6', name: 'Claude Sonnet 5.6', group: { id: 'claude', name: 'Claude Code' } },
      ],
    });
    const shapes = (value: string) => ({
      'claude/kimi-k3.2-flash': [levels('host_sidekick_effort', value)],
      'claude/claude-sonnet-5-6': [levels('host_sidekick_effort', value)],
    });
    const onSetConfig = vi.fn();
    const props = (value: string): ControlProps => ({
      control: model,
      sidekick: sidekick('claude/deepseek-v4.1-flash'),
      sidekickEffort: levels('host_sidekick_effort', value),
      sidekickShapes: shapes(value),
      onSetConfig,
    });
    const container = mount(props('high'));
    await openSidekick(container);

    expect(sidekickRow(container, 'DeepSeek V4.1 Flash')!.textContent).toContain('High');
    for (const name of ['Kimi K3.2 Flash', 'Claude Sonnet 5.6']) {
      expect(sidekickRow(container, name)!.textContent?.trim()).toBe(name);
    }

    const kimi = sidekickRow(container, 'Kimi K3.2 Flash')!;
    expect(kimi.hasAttribute('data-has-params')).toBe(true);
    const chevron = kimi.querySelector<HTMLElement>('[role="button"]');
    expect(chevron).not.toBeNull();
    await act(async () => {
      chevron!.click();
      await Promise.resolve();
    });
    const radios = [...container.querySelectorAll<HTMLElement>('[role="radio"]')];
    expect(radios.map(r => r.textContent?.trim())).toEqual(['Low', 'High', 'Max']);
    const high = radios.find(r => r.textContent?.trim() === 'High')!;
    expect(high.getAttribute('aria-checked')).toBe('true');
    await act(async () => {
      high.click();
      await Promise.resolve();
    });
    expect(onSetConfig).toHaveBeenLastCalledWith('sidekick', 'claude/kimi-k3.2-flash', { host_sidekick_effort: 'high' });
    const max = radios.find(r => r.textContent?.trim() === 'Max')!;
    await act(async () => {
      max.click();
      await Promise.resolve();
    });
    expect(onSetConfig).toHaveBeenLastCalledWith('sidekick', 'claude/kimi-k3.2-flash', { host_sidekick_effort: 'max' });

    // Closing the menu and flipping the live effort moves only the picked row's tag
    await act(async () => {
      chevron!.click();
      await Promise.resolve();
    });
    renderControl(container, props('max'));
    expect(sidekickRow(container, 'DeepSeek V4.1 Flash')!.textContent).toContain('Max');
    for (const name of ['Kimi K3.2 Flash', 'Claude Sonnet 5.6']) {
      expect(sidekickRow(container, name)!.textContent?.trim()).toBe(name);
    }
  });

  it('keeps carried-over Fast and effort out of unpicked built-in sidekick rows', async () => {
    const sidekick = (value: string): ConfigControl => ({
      id: 'sidekick',
      name: 'Sidekick',
      category: '_sidekick',
      value,
      options: [opt('none', 'No sidekick'), opt('deepseek-v4.1-flash', 'DeepSeek V4.1 Flash'), opt('kimi-k3.2-flash', 'Kimi K3.2 Flash')],
    });
    const shapes = (value: string) => ({
      'kimi-k3.2-flash': [levels('sidekick_effort', value), speed('true')],
    });
    const onSetConfig = vi.fn();
    const container = mount({
      control: model,
      sidekick: sidekick('deepseek-v4.1-flash'),
      sidekickEffort: levels('sidekick_effort', 'max'),
      sidekickFast: speed('true'),
      sidekickShapes: shapes('max'),
      onSetConfig,
    });
    await openSidekick(container);

    const picked = sidekickRow(container, 'DeepSeek V4.1 Flash')!;
    expect(picked.textContent).toContain('Max');
    expect(picked.querySelector('svg[aria-label="Fast"]')).not.toBeNull();
    const kimi = sidekickRow(container, 'Kimi K3.2 Flash')!;
    expect(kimi.textContent?.trim()).toBe('Kimi K3.2 Flash');
    expect(kimi.querySelector('svg[aria-label="Fast"]')).toBeNull();

    expect(kimi.hasAttribute('data-has-params')).toBe(true);
    const chevron = kimi.querySelector<HTMLElement>('[role="button"]');
    expect(chevron).not.toBeNull();
    await act(async () => {
      chevron!.click();
      await Promise.resolve();
    });
    const sw = container.querySelector<HTMLElement>('[role="switch"]');
    expect(sw).not.toBeNull();
    expect(sw!.getAttribute('aria-checked')).toBe('true');
    expect(sw!.textContent).toContain('Fast');
    const radios = [...container.querySelectorAll<HTMLElement>('[role="radio"]')];
    expect(radios.map(r => r.textContent?.trim())).toEqual(['Low', 'High', 'Max']);
    expect(radios.find(r => r.textContent?.trim() === 'Max')!.getAttribute('aria-checked')).toBe('true');
  });
});
