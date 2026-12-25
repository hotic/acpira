import { expect, it } from 'vitest';
import { AutoFoldStore } from '../chat/autoFold';

it('updates only the toggled row, including when the next stream patch replaces a neighboring group', () => {
  const store = new AutoFoldStore((id, open) => store.set(id, open));
  store.write(new Map([['command', false], ['group', true]]));
  const events: string[] = [];
  const listen = (id: string) => store.subscribe(id, () => events.push(`${id}:${store.get(id)}`));
  const unmount = listen('command');
  listen('group');
  listen('replacement');

  store.toggle('command', true);
  expect(events).toEqual(['command:true']);
  store.write(new Map([['command', true], ['replacement', false]]));
  expect(events).toEqual(['command:true']);
  store.notify();
  expect(events).toEqual(['command:true', 'group:undefined', 'replacement:false']);

  unmount();
  store.toggle('command', false);
  expect(events).toHaveLength(3);
  expect(store.get('command')).toBe(false);
});
