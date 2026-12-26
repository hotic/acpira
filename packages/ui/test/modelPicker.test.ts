// @vitest-environment happy-dom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { ConfigControl } from '@acpira/shared/transcript';
import { ModelOptions } from '../chat/ModelPicker';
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
