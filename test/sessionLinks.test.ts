import { describe, expect, it } from 'vitest';
import {
  excerptLocator, isRoundLoaded, parseSessionLink, roundNumbers, roundOfTurn,
  sessionIdOfLink, sessionLink, sessionRefId, turnIndicesOfRound, type SessionLocator,
} from '@acpira/shared/sessionLinks';
import fixture from './fixtures/session-links.json';

type Case = { input: string; link: string | null; ref: string | null; locator?: SessionLocator };

// The same fixture runs through acpira_shared::session_links (tests::parses_exactly_like_the_typescript_mirror)
describe('session links', () => {
  it.each(fixture as Case[])('parse $input like the Rust side', ({ input, link, ref, locator }) => {
    expect(sessionIdOfLink(input) ?? null).toBe(link);
    expect(sessionRefId(input) ?? null).toBe(ref);
    const parsed = parseSessionLink(input);
    if (link === null) {
      expect(parsed).toBeUndefined();
    } else {
      expect(parsed).toEqual({ id: link, ...(locator ?? {}) });
    }
  });

  it('round-trip through both the canonical prefix and an injected base, surviving VS Code URI query pre-decoding', () => {
    expect(sessionIdOfLink(sessionLink('abc'))).toBe('abc');
    expect(sessionIdOfLink(sessionLink('abc', 'cursor://hotic.acpira/session/'))).toBe('abc');
    const url = sessionLink('abc', 'vscode://hotic.acpira/session/', { turn: 5, to: 7, text: 'C++ A&B #include 100% fn(a)', end: '你好 (x)' });
    expect(url).toMatch(/^vscode:\/\/hotic\.acpira\/session\/abc\?turn=5-7&t64=[A-Za-z0-9_-]+&e64=[A-Za-z0-9_-]+$/);
    expect(parseSessionLink(url)).toEqual({ id: 'abc', turn: 5, to: 7, text: 'C++ A&B #include 100% fn(a)', end: '你好 (x)' });
    // Simulate VS Code's vscode.Uri.parse pre-decoding `uri.query` via decodeURIComponent
    const q = url.slice(url.indexOf('?') + 1);
    const afterVscodeUri = `vscode://hotic.acpira/session/abc?${decodeURIComponent(q)}`;
    expect(parseSessionLink(afterVscodeUri)).toEqual({ id: 'abc', turn: 5, to: 7, text: 'C++ A&B #include 100% fn(a)', end: '你好 (x)' });
    expect(sessionLink('abc', undefined, { turn: 4, to: 4 })).toBe('acpira://session/abc?turn=4');
  });

  it('builds compact excerpt locators for short and long selections', () => {
    expect(excerptLocator(3, '  hello\n  world  ')).toEqual({ turn: 3, text: 'hello world' });
    const long = 'The quick brown fox jumps over the lazy dog and keeps running down the hillside into the valley';
    const loc = excerptLocator(5, long);
    expect(loc.turn).toBe(5);
    expect(loc.text).toBe('The quick brown fox jumps over');
    expect(loc.end).toBe('the hillside into the valley');
  });

  it('computes 1-based round numbers across windowed views matching TurnCounter', () => {
    const turns = [
      { role: 'agent' },
      { role: 'user' },
      { role: 'agent' },
      { role: 'user', auto: true },
      { role: 'agent' },
      { role: 'user' },
      { role: 'agent' },
    ];
    expect(roundNumbers(turns)).toEqual([1, 2, 2, 2, 2, 3, 3]);
    // Window starting at raw index 4 (agent continuation of round 2): before it was (rounds: 2, afterUser: true)
    const slice = turns.slice(4);
    const earlier = { turns: 4, blocks: 0, rounds: 2, afterUser: true, prompt: { index: 1, round: 2 } };
    expect(roundNumbers(slice, earlier)).toEqual([2, 3, 3]);
    expect(roundOfTurn(slice, 1, earlier)).toBe(2);
    expect(roundOfTurn(slice, 4, earlier)).toBe(2);
    expect(roundOfTurn(slice, 6, earlier)).toBe(3);
    // Lead prompt keeps its own round (1) even when trailing userless agent turns advance `earlier.rounds` (2)
    expect(roundOfTurn([{ role: 'agent' }], 0, { turns: 3, blocks: 0, rounds: 2, prompt: { index: 0, round: 1 } })).toBe(1);
    expect(roundOfTurn([{ role: 'agent' }], 0, { turns: 3, blocks: 0, rounds: 2, prompt: { index: 0 } })).toBeUndefined();
    expect(isRoundLoaded(2, slice, earlier)).toBe(false);
    expect(isRoundLoaded(3, slice, earlier)).toBe(true);
    // Cut inside the first turn of round 3 (agent turn with blocks > 0)
    expect(isRoundLoaded(3, [{ role: 'agent' }], { turns: 2, blocks: 5, rounds: 2, afterUser: false })).toBe(false);
    expect(isRoundLoaded(3, [{ role: 'agent' }], { turns: 2, blocks: 0, rounds: 2, afterUser: false })).toBe(true);
    // Older engine omitting `rounds` when head is trimmed: never claim loaded, never fabricate rounds or indices
    expect(isRoundLoaded(3, slice, { turns: 4, blocks: 0 })).toBe(false);
    expect(roundOfTurn(slice, 4, { turns: 4, blocks: 0 })).toBeUndefined();
    expect(turnIndicesOfRound(3, slice, { turns: 4, blocks: 0 })).toEqual([]);
    expect(turnIndicesOfRound(3, slice, earlier)).toEqual([5, 6]);
  });
});
