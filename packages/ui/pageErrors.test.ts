import { describe, expect, it, vi } from 'vitest';
import { createReporter, describeError, errorDetails } from './pageErrors';

describe('describeError', () => {
  it('names the error and drops the headline V8 repeats in the stack', () => {
    const thrown = new TypeError('x is undefined');
    thrown.stack = 'TypeError: x is undefined\n    at Row (main.js:1:2)';
    expect(describeError('render', thrown, '\n    at Row\n    at App')).toEqual({
      type: 'pageError', kind: 'render', message: 'TypeError: x is undefined', stack: '    at Row (main.js:1:2)', componentStack: '    at Row\n    at App',
    });
  });

  it('keeps a WebKit stack as it is', () => {
    const thrown = new Error('boom');
    thrown.stack = 'Row@main.js:1:2\nApp@main.js:3:4';
    expect(describeError('error', thrown).stack).toBe('Row@main.js:1:2\nApp@main.js:3:4');
  });

  it('describes what is not an Error', () => {
    expect(describeError('rejection', 'plain')).toEqual({ type: 'pageError', kind: 'rejection', message: 'plain' });
    expect(describeError('rejection', { code: 7 }).message).toBe('{"code":7}');
    expect(describeError('rejection', undefined).message).toBe('undefined');
    const loop: { self?: unknown } = {};
    loop.self = loop;
    expect(describeError('rejection', loop).message).toBe('[object Object]');
  });

  it('cuts long text', () => {
    const e = describeError('error', 'a'.repeat(5000));
    expect(e.message).toHaveLength(4001);
    expect(e.message.endsWith('…')).toBe(true);
  });
});

describe('errorDetails', () => {
  it('joins the parts that exist', () => {
    expect(errorDetails({ type: 'pageError', kind: 'render', message: 'm', stack: 's', componentStack: 'c' })).toBe('m\n\ns\n\nComponent stack:\nc');
    expect(errorDetails({ type: 'pageError', kind: 'error', message: 'm' })).toBe('m');
  });
});

describe('createReporter', () => {
  it('posts each distinct error once and stops at the cap', () => {
    const post = vi.fn();
    const report = createReporter(post);
    report(describeError('error', 'same'));
    report(describeError('error', 'same'));
    report(describeError('rejection', 'same'));
    expect(post).toHaveBeenCalledTimes(2);
    for (let i = 0; i < 40; i++) report(describeError('error', `e${i}`));
    expect(post).toHaveBeenCalledTimes(20);
  });

  it('swallows a post that throws', () => {
    const report = createReporter(() => { throw new Error('no host'); });
    expect(() => report(describeError('error', 'x'))).not.toThrow();
  });
});
