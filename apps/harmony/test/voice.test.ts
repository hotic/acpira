import { beforeAll, describe, expect, it, vi } from 'vitest';
// @ts-expect-error The ArkTS probe has no TypeScript declarations.
import { buildHarmonyBundle } from '../../../scripts/probe/mobile-perf/harmony.mjs';

type HarmonyBundle = Awaited<ReturnType<typeof buildHarmonyBundle>>;
let voiceMod: Awaited<ReturnType<HarmonyBundle['fresh']>>;

beforeAll(async () => {
  const bundle = await buildHarmonyBundle();
  voiceMod = await bundle.fresh();
  return () => bundle.cleanup();
});

function makePcm16(samples: number[]): Uint8Array {
  const buf = new ArrayBuffer(samples.length * 2);
  const view = new DataView(buf);
  for (let i = 0; i < samples.length; i++) {
    view.setInt16(i * 2, samples[i], true);
  }
  return new Uint8Array(buf);
}

describe('VoiceLogic', () => {
  it('merges partial updates, utterance pauses, CJK/Latin spacing and deduplicates repeats', () => {
    const said = (steps: Array<[string, boolean, boolean]>): string => {
      const text = new voiceMod.VoiceLogic.DictationText();
      for (const [s, end, last] of steps) text.update(s, end, last);
      return text.text;
    };
    expect(said([['fix', false, false], ['fix the', false, false], ['Fix the bug', false, true]])).toBe('Fix the bug');
    expect(said([['Fix the bug.', true, false], ['Then run tests', false, true]])).toBe('Fix the bug. Then run tests');
    expect(said([['修复这个问题。', true, false], ['然后运行测试', false, true]])).toBe('修复这个问题。然后运行测试');
    expect(said([['Fix it', true, false], ['Fix it then test', false, true]])).toBe('Fix it then test');
    expect(said([['One.', true, false], ['Two.', true, false], ['Two.', false, true]])).toBe('One. Two.');
    expect(said([['Go.', true, false], ['Yes.', true, false], ['Yes.', true, false]])).toBe('Go. Yes. Yes.');
    expect(voiceMod.VoiceLogic.insertDictated('帮我看看这个问题', 4, 4, '登录页的')).toEqual({ text: '帮我看看登录页的这个问题', caret: 8 });
    expect(voiceMod.VoiceLogic.insertDictated('fix bug', 4, 4, 'the')).toEqual({ text: 'fix the bug', caret: 7 });
    expect(voiceMod.VoiceLogic.insertDictated('hello, world', 5, 5, 'there')).toEqual({ text: 'hello there, world', caret: 11 });
    expect(voiceMod.VoiceLogic.insertDictated('把旧的改掉', 1, 3, '新的')).toEqual({ text: '把新的改掉', caret: 3 });
  });

  it('matches preferred system languages to recognizer tags', () => {
    const supported = ['de-DE', 'en-CA', 'en-GB', 'en-US', 'fr-CA', 'fr-FR', 'zh-CN', 'zh-HK', 'zh-TW', 'ja-JP'];
    expect(voiceMod.VoiceLogic.matchLanguages(['en-US', 'zh-Hans-US'], supported)).toEqual(['en-US', 'zh-CN']);
    expect(voiceMod.VoiceLogic.matchLanguages(['zh-Hant-HK', 'zh-Hant-TW', 'fr-CA', 'en-SG'], supported))
      .toEqual(['zh-HK', 'zh-TW', 'fr-CA', 'en-US']);
  });

  it('keeps suffix word identities stable on mid-sentence insertions and in-place corrections', () => {
    let seq = 0;
    const nextId = () => ++seq;
    const { followVoiceWords, layoutVoiceWords, splitVoiceWords } = voiceMod.VoiceLogic;

    const text = '帮我看一下登录页，然后把那个加载动画改成骨架屏。';
    const parts = splitVoiceWords(text);
    expect(parts.join('')).toBe(text);
    expect(parts.every((w: string) => !'，。'.includes(w[0]))).toBe(true);

    // Mid-sentence Chinese insertion must not replay suffix words ("很好")
    const base = followVoiceWords([], '这个设置页面很好', nextId);
    const baseIds = base.map((w: any) => w.id);
    const withInsert = followVoiceWords(base, '这个设置页面不是很好', nextId);
    const inserted = withInsert.filter((w: any) => !baseIds.includes(w.id));
    expect(inserted.map((w: any) => w.text).join('')).toBe('不是');
    expect(inserted.every((w: any) => !w.rises)).toBe(true);
    expect(withInsert.filter((w: any) => baseIds.includes(w.id)).map((w: any) => w.id)).toEqual(baseIds);
    const reverted = followVoiceWords(withInsert, '这个设置页面很好', nextId);
    expect(reverted.map((w: any) => w.id)).toEqual(baseIds);

    // English in-place correction + middle insertion + tail addition: only tail addition rises
    const enBase = followVoiceWords([], 'check the bag and run tests', nextId);
    const enBaseIds = enBase.map((w: any) => w.id);
    const enNext = followVoiceWords(enBase, 'check the bug, and run all tests again', nextId);
    expect(enNext.filter((w: any) => enBaseIds.includes(w.id)).map((w: any) => w.id)).toEqual(enBaseIds);
    expect(enNext.filter((w: any) => !enBaseIds.includes(w.id) && w.rises).map((w: any) => w.text)).toEqual(['again']);
    expect(enNext.map((w: any) => w.text).join('')).toBe('check the bug, and run all tests again');

    // Sliding window layout clips older lines above padY without changing word identities
    const longWords = followVoiceWords([], text, nextId);
    const measure = (s: string) => s.length * 16;
    const all = layoutVoiceWords(longWords, 120, 26, 14, 10, 99, measure);
    const capped = layoutVoiceWords(longWords, 120, 26, 14, 10, 2, measure);
    expect(capped.height).toBeLessThan(all.height);
    expect(capped.width).toBe(all.width);
    expect(capped.words[0].y).toBeLessThan(10);
    expect(capped.words[0].visible).toBe(false);
    expect(capped.words[capped.words.length - 1].visible).toBe(true);
  });

  it('computes PCM16 loudness and frames arbitrary buffers into exact 1280-byte chunks', () => {
    const { pcm16Loudness, PcmChunker } = voiceMod.VoiceLogic;
    expect(pcm16Loudness(makePcm16([0, 0, 0, 0]))).toBe(0);
    expect(pcm16Loudness(makePcm16([16000, -16000, 16000, -16000]))).toBe(1);
    const mid = pcm16Loudness(makePcm16([900, -900, 900, -900]));
    expect(mid).toBeGreaterThan(0.2);
    expect(mid).toBeLessThan(0.9);

    const chunker = new PcmChunker(1280);
    expect(chunker.push(new Uint8Array(500))).toEqual([]);
    const chunks = chunker.push(new Uint8Array(2100));
    expect(chunks.map((c: Uint8Array) => c.byteLength)).toEqual([1280, 1280]);
    const tail = chunker.flushPadded();
    expect(tail?.byteLength).toBe(1280);
    expect(chunker.flushPadded()).toBeUndefined();
  });

  it('normalizes session hotwords for CoreSpeechKit sessionGeneralLexicon (dedup, 2..20 chars, max 200)', () => {
    const { normalizeVoiceLexicon } = voiceMod.VoiceLogic;
    const twenty = 'a'.repeat(20);
    const twentyOne = 'a'.repeat(21);
    expect(normalizeVoiceLexicon(['', ' ', 'a', '  Acpira  ', 'Acpira', '鸿蒙', twenty, twentyOne, 'CoreSpeechKit']))
      .toEqual(['Acpira', '鸿蒙', twenty, 'CoreSpeechKit']);
    const many = Array.from({ length: 250 }, (_, i) => `term-${i}`);
    const capped = normalizeVoiceLexicon(many);
    expect(capped).toHaveLength(200);
    expect(capped[0]).toBe('term-0');
    expect(capped[199]).toBe('term-199');
  });
});

describe('Dictation and VoiceDraft end-to-end pipeline', () => {
  function mockBackend(opts?: {
    hasApi?: boolean;
    micGranted?: boolean;
    captureFail?: boolean;
    failLongMode?: boolean;
    rejectLexicon?: boolean;
  }) {
    let speechListener: any = null;
    let activeSession = '';
    let onData: ((bytes: Uint8Array) => void) | null = null;
    let onInterrupted: (() => void) | null = null;
    const written: Uint8Array[] = [];
    const actions: string[] = [];
    const startExtraHistory: Array<Record<string, any>> = [];
    let captureStopped = false;

    const engine = {
      setListener(l: any) { speechListener = l; },
      startListening(params: any) {
        activeSession = params.sessionId;
        startExtraHistory.push({ ...(params.extraParams ?? {}) });
        if (opts?.rejectLexicon && params.extraParams?.sessionGeneralLexicon !== undefined) {
          throw { code: 401, message: 'lexicon unsupported' };
        }
        actions.push(`start:${params.extraParams?.recognitionMode}`);
      },
      writeAudio(sid: string, buf: Uint8Array) {
        if (sid === activeSession) written.push(buf);
      },
      finish(sid: string) { actions.push(`finish:${sid === activeSession}`); },
      cancel(sid: string) { actions.push(`cancel:${sid === activeSession}`); },
      shutdown() { actions.push('shutdown'); },
      async listLanguages() { return ['zh-CN', 'en-US']; },
    };

    const backend = {
      loadRecognizer() {
        if (opts?.hasApi === false) return undefined;
        return {
          async createEngine(params: any) {
            actions.push(`create:${params.online}:${params.extraParams?.recognizerMode}`);
            if (opts?.failLongMode && params.extraParams?.recognizerMode === 'long') {
              throw { code: 1002200001, message: 'long mode unavailable' };
            }
            return engine;
          },
        };
      },
      async requestMicrophone() {
        return opts?.micGranted !== false;
      },
      async startCapture(dataCb: (b: Uint8Array) => void, interruptCb: () => void) {
        if (opts?.captureFail) throw new Error('no audio input');
        onData = dataCb;
        onInterrupted = interruptCb;
        captureStopped = false;
        return {
          async stop() { captureStopped = true; },
        };
      },
    };

    return {
      backend,
      written,
      actions,
      startExtraHistory,
      get sessionId() { return activeSession; },
      get captureStopped() { return captureStopped; },
      emitAudio(bytes: Uint8Array) { onData?.(bytes); },
      emitInterrupt() { onInterrupted?.(); },
      emitResult(result: string, isFinal = false, isLast = false, sid = activeSession) {
        speechListener?.onResult(sid, { sessionId: sid, result, isFinal, isLast });
      },
      emitComplete(sid = activeSession) { speechListener?.onComplete(sid, 'ok'); },
      emitError(code: number, msg = 'err', sid = activeSession) { speechListener?.onError(sid, code, msg); },
    };
  }

  it('runs start -> audio chunks -> partials -> send with trailing final words', async () => {
    const { VoiceDraft, VoiceEnd, VoicePhase } = voiceMod.VoiceDraftMod;
    const mock = mockBackend({ failLongMode: true });
    const draft = new VoiceDraft(mock.backend);
    draft.motion = false;

    draft.start('session-A', ['x', ' Acpira ', 'Acpira', 'CoreSpeechKit', 'b'.repeat(21)]);
    await vi.waitFor(() => expect(draft.phase).toBe(VoicePhase.Listening));
    expect(mock.actions.slice(0, 2)).toEqual(['create:1:long', 'create:1:short']);
    expect(mock.startExtraHistory[0]?.sessionGeneralLexicon).toEqual(['Acpira', 'CoreSpeechKit']);

    mock.emitAudio(makePcm16(new Array(640).fill(8000)));
    expect(mock.written.length).toBe(1);
    expect(mock.written[0].byteLength).toBe(1280);
    expect(draft.samples.length).toBe(1);
    expect(draft.samples[0].level).toBeGreaterThan(0.5);

    mock.emitResult('帮我跑', false, false);
    expect(draft.said).toBe('帮我跑');
    draft.finish(VoiceEnd.Send);
    expect(draft.phase).toBe(VoicePhase.Ending);
    expect(draft.taken).toBeUndefined();
    expect(mock.captureStopped).toBe(true);

    // Late final word arrives before onComplete
    mock.emitResult('帮我跑一遍测试', true, true);
    expect(draft.taken).toMatchObject({ scope: 'session-A', text: '帮我跑一遍测试', end: VoiceEnd.Send });
    expect(draft.phase).toBe(VoicePhase.Off);
    expect(draft.words).toEqual([]);
  });

  it('preserves recognized words as draft on audio interruption, max duration or error (never auto-sends)', async () => {
    const { VoiceDraft, VoiceEnd, VoicePhase } = voiceMod.VoiceDraftMod;
    const { DictationFailure } = voiceMod.DictationMod;

    // Interruption while recording -> stops mic, finishes as Edit
    const mockInt = mockBackend();
    const d1 = new VoiceDraft(mockInt.backend);
    d1.motion = false;
    d1.start('s1', []);
    await vi.waitFor(() => expect(d1.phase).toBe(VoicePhase.Listening));
    mockInt.emitResult('切到草稿不要直接发', false, false);
    mockInt.emitInterrupt();
    expect(mockInt.captureStopped).toBe(true);
    mockInt.emitComplete();
    expect(d1.taken).toMatchObject({ scope: 's1', text: '切到草稿不要直接发', end: VoiceEnd.Edit });

    // Max duration error 1002200003 -> ends cleanly as Edit without failure toast
    const mockMax = mockBackend();
    const d2 = new VoiceDraft(mockMax.backend);
    d2.motion = false;
    d2.start('s2', []);
    await vi.waitFor(() => expect(d2.phase).toBe(VoicePhase.Listening));
    mockMax.emitResult('长语音到达上限', false, false);
    mockMax.emitError(1002200003, 'max audio');
    expect(d2.failure).toBeUndefined();
    expect(d2.taken).toMatchObject({ scope: 's2', text: '长语音到达上限', end: VoiceEnd.Edit });

    // Unexpected failure mid-speech -> preserves text in draft AND sets failure
    const mockErr = mockBackend();
    const d3 = new VoiceDraft(mockErr.backend);
    d3.motion = false;
    d3.start('s3', []);
    await vi.waitFor(() => expect(d3.phase).toBe(VoicePhase.Listening));
    mockErr.emitResult('中断前的话', false, false);
    mockErr.emitError(1002200009, 'internal');
    expect(d3.failure).toBe(DictationFailure.Unavailable);
    expect(d3.taken).toMatchObject({ scope: 's3', text: '中断前的话', end: VoiceEnd.Edit });
  });

  it('reports permission denial and missing recognizer cleanly, including consecutive attempts', async () => {
    const { VoiceDraft, VoicePhase } = voiceMod.VoiceDraftMod;
    const { DictationFailure } = voiceMod.DictationMod;

    const denied = mockBackend({ micGranted: false });
    const d1 = new VoiceDraft(denied.backend);
    d1.motion = false;
    d1.start('s1', []);
    await vi.waitFor(() => expect(d1.failureSeq).toBe(1));
    expect(d1.failure).toBe(DictationFailure.Microphone);
    expect(d1.phase).toBe(VoicePhase.Off);
    // Repeated tap bumps failureSeq so the UI toast fires again
    d1.start('s1', []);
    await vi.waitFor(() => expect(d1.failureSeq).toBe(2));
    expect(d1.failure).toBe(DictationFailure.Microphone);

    const noApi = mockBackend({ hasApi: false });
    const d2 = new VoiceDraft(noApi.backend);
    d2.motion = false;
    d2.start('s1', []);
    await vi.waitFor(() => expect(d2.failureSeq).toBe(1));
    expect(d2.failure).toBe(DictationFailure.Unavailable);
    expect(d2.taken).toBeUndefined();
    expect(voiceMod.DictationMod.voiceAvailable()).toBe(false);

    // Retry once without sessionGeneralLexicon if an older CoreSpeechKit build rejects it
    const oldApi = mockBackend({ rejectLexicon: true });
    const d3 = new VoiceDraft(oldApi.backend);
    d3.motion = false;
    d3.start('s1', ['Acpira', 'HarmonyOS']);
    await vi.waitFor(() => expect(d3.phase).toBe(VoicePhase.Listening));
    expect(oldApi.startExtraHistory).toHaveLength(2);
    expect(oldApi.startExtraHistory[0]?.sessionGeneralLexicon).toEqual(['Acpira', 'HarmonyOS']);
    expect(oldApi.startExtraHistory[1]?.sessionGeneralLexicon).toBeUndefined();
  });

  it('leaves the mic off when neither offline recognition mode is available', async () => {
    const mock = mockBackend();
    const createEngine = vi.fn().mockRejectedValue({ code: 1002200001 });
    const backend = { ...mock.backend, loadRecognizer: () => ({ createEngine }), startCapture: vi.fn() };
    const draft = new voiceMod.VoiceDraftMod.VoiceDraft(backend);
    draft.start('s', []);
    await vi.waitFor(() => expect(draft.failure).toBe(voiceMod.DictationMod.DictationFailure.Unavailable));
    expect(createEngine.mock.calls.map(([params]) => params.online)).toEqual([1, 1]);
    expect(backend.startCapture).not.toHaveBeenCalled();
  });

  it('ignores a delayed audio startup failure after a new session starts listening', async () => {
    const { VoiceDraft, VoicePhase } = voiceMod.VoiceDraftMod;
    const mock = mockBackend();
    let failFirst!: (err: Error) => void;
    const first = new Promise<never>((_, reject) => { failFirst = reject; });
    const startCapture = vi.fn(mock.backend.startCapture).mockReturnValueOnce(first);
    const draft = new VoiceDraft({ ...mock.backend, startCapture });
    draft.start('old', []);
    await vi.waitFor(() => expect(startCapture).toHaveBeenCalledOnce());
    draft.drop(true);
    draft.start('new', []);
    await vi.waitFor(() => expect(draft.phase).toBe(VoicePhase.Listening));
    mock.emitResult('新会话');
    failFirst(new Error('old audio session closed'));
    await first.catch(() => {});
    expect(draft.phase).toBe(VoicePhase.Listening);
    expect(draft.said).toBe('新会话');
    expect(draft.taken).toBeUndefined();
  });

  it('drops cleanly on cancel/session switch and ignores stale callbacks from earlier runs', async () => {
    const { VoiceDraft, VoicePhase } = voiceMod.VoiceDraftMod;
    const mock = mockBackend();
    const draft = new VoiceDraft(mock.backend);
    draft.motion = false;
    draft.start('session-1', []);
    await vi.waitFor(() => expect(draft.phase).toBe(VoicePhase.Listening));
    const oldSessionId = mock.sessionId;
    mock.emitResult('旧会话的话', false, false);

    // User cancels or switches session
    draft.drop(true);
    expect(draft.phase).toBe(VoicePhase.Off);
    expect(draft.said).toBe('');
    expect(draft.taken).toBeUndefined();

    // Late results from old session must never leak into a newly started session
    draft.start('session-2', []);
    await vi.waitFor(() => expect(draft.phase).toBe(VoicePhase.Listening));
    mock.emitResult('串台文本', true, true, oldSessionId);
    expect(draft.said).toBe('');
    expect(draft.taken).toBeUndefined();

    mock.emitResult('新会话文本', true, false);
    expect(draft.said).toBe('新会话文本');
  });

  it('persists local voice preferences and preserves voiceWords in AppModel settings', async () => {
    const { AppModelMod } = voiceMod;
    const model = new AppModelMod.AppModel();
    model.attach(undefined, 'zh-Hans-CN');
    const { voicePrefs } = voiceMod.PrefsMod;
    voicePrefs.load();
    expect(voicePrefs.enabled).toBe(true);
    voicePrefs.setEnabled(false);
    expect(voicePrefs.enabled).toBe(false);
    voicePrefs.setEnabled(true);
    voicePrefs.setLanguage('zh-CN');
    expect(voicePrefs.language).toBe('zh-CN');

    model.settings = { ...model.settings, voiceWords: ['Acpira', 'ArkTS'] };
    model.setSteerQueued(true);
    expect(model.settings.voiceWords).toEqual(['Acpira', 'ArkTS']);
    expect(voicePrefs.effectiveMotion(model.motion)).toBe(true);
    voicePrefs.reduceMotion = true;
    expect(voicePrefs.effectiveMotion(model.motion)).toBe(false);
    voicePrefs.reduceMotion = false;
    model.pickMotion(false);
    expect(voicePrefs.effectiveMotion(model.motion)).toBe(false);
  });
});

describe('OfflineModels', () => {
  /** A shelf of packs: `fr-de` cannot be fetched, `en-ru-uk` never arrives */
  function shelf(here: string[], ...takes: unknown[]) {
    const have = new Set(here);
    return {
      heard: [] as unknown[],
      packs: () => [['zh', ['zh'], ['en']], ['en-ru-uk', ['en', 'ru', 'uk'], []], ['fr-de', ['fr', 'de'], []]]
        .map(([id, langs, also]) => ({ id, langs, also, bytes: 39_000_000, installed: have.has(id as string) })),
      async download(pack: string, under: { abort: () => void }, progress: (part: number) => void) {
        progress(0.5);
        if (pack === 'fr-de') throw new Error('offline');
        if (pack === 'en-ru-uk') await new Promise((_, reject) => { under.abort = () => reject(new Error('cancelled')); });
        have.add(pack);
      },
      remove: (pack: string) => { have.delete(pack); },
      listen(options: unknown) { this.heard.push(options); return takes.shift(); },
    };
  }

  function models(service: unknown, system = true) {
    const { OfflineModels, VoiceEngine } = voiceMod.OfflineModelsMod;
    const m = new OfflineModels(() => system);
    m.load(service);
    m.pickEngine(VoiceEngine.Local);
    m.pickLanguage('zh');
    return m;
  }

  /** The library's take: what `say` is given comes out of `next` in order */
  function take() {
    const queue: Array<{ kind: string; text: string } | null> = [];
    let wake = () => {};
    return {
      pushed: [] as Uint8Array[], calls: [] as string[],
      say(kind: string, text = '') { queue.push({ kind, text }); wake(); },
      push(pcm: Uint8Array) { this.pushed.push(pcm); },
      stop() { this.calls.push('stop'); },
      cancel() { this.calls.push('cancel'); queue.push(null); wake(); },
      async next() {
        while (queue.length === 0) await new Promise<void>(r => { wake = r; });
        return queue.shift();
      },
    };
  }

  it('hears through the system until a pack is there, and again once it is gone', async () => {
    const m = models(shelf([]));
    expect([m.usable, m.engine, m.needed.id]).toEqual([true, 'system', 'zh']);
    const done = m.download('zh');
    expect(m.progress.get('zh')).toBe(0.5);
    await done;
    expect([m.engine, m.spoken.lang, m.progress.size]).toEqual(['local', 'zh', 0]);
    m.remove('zh');
    expect([m.engine, m.spoken]).toEqual(['system', undefined]);
    expect(models(shelf([]), false).usable).toBe(false);
    expect(models(undefined).engine).toBe('system');
  });

  it('serves with another pack when the wanted one is missing', () => {
    const m = models(shelf(['fr-de']));
    m.pickLanguage('de');
    expect(m.spoken.lang).toBe('de');
    m.pickLanguage('zh');
    expect(m.spoken.lang).toBe('fr');
  });

  it('tells a failed download from a cancelled one, which another may follow at once', async () => {
    const m = models(shelf([]));
    await m.download('fr-de');
    expect(m.failed).toEqual(['fr-de']);
    const first = m.download('en-ru-uk');
    m.cancelDownload('en-ru-uk');
    const second = m.download('en-ru-uk');
    await first;
    expect(m.progress.get('en-ru-uk')).toBe(0.5);
    m.cancelDownload('en-ru-uk');
    await second;
    expect([m.progress.size, m.failed]).toEqual([0, ['fr-de']]);
  });

  it('downloads a missing language when chosen and reverts to the installed pack on cancel', async () => {
    const m = models(shelf(['zh']));
    expect(m.selected.lang).toBe('zh');
    m.chooseLanguage('ru');
    expect([m.selected.pack.id, m.selected.lang, m.spoken.pack.id]).toEqual(['en-ru-uk', 'ru', 'zh']);
    m.cancelDownload('en-ru-uk');
    expect(m.selected.lang).toBe('zh');
    m.chooseLanguage('fr');
    await vi.waitFor(() => expect(m.failed).toEqual(['fr-de']));
    expect([m.selected.lang, m.spoken.lang]).toEqual(['fr', 'zh']);
    m.chooseLanguage('zh');
    expect(m.selected.lang).toBe('zh');
  });

  it('writes Chinese as the app is', () => {
    const { writesSimplified } = voiceMod.OfflineModelsMod;
    expect(writesSimplified('zh-CN', ['zh-Hant-TW'])).toBe(true);
    expect(writesSimplified('zh-TW', [])).toBe(false);
    expect(writesSimplified('en', ['en-US', 'zh-Hant-HK'])).toBe(false);
    expect(writesSimplified('en', ['en-US'])).toBe(true);
  });

  it('runs a take through the offline model: audio in, whole texts out, the last words after stop', async () => {
    const { Dictation } = voiceMod.DictationMod;
    const t = take();
    const late = take();
    const service = shelf(['zh'], t, late);
    let onData = (_: Uint8Array) => {};
    let stopped = false;
    const backend = {
      loadRecognizer: () => { throw new Error('the system recognizer is not asked'); },
      requestMicrophone: async () => true,
      startCapture: async (data: (b: Uint8Array) => void) => { onData = data; return { async stop() { stopped = true; } }; },
    };
    const said: string[] = [];
    const dictation = new Dictation(backend, models(service));
    dictation.setListener({
      onListening: () => said.push('listening'), onLevel: () => {}, onText: (x: string) => said.push(x),
      onEnded: () => said.push('ended'), onFailed: (why: string) => said.push(`failed:${why}`),
    });
    dictation.start([' Acpira ', 'Acpira', '']);
    await vi.waitFor(() => expect(said).toEqual(['listening']));
    expect(service.heard).toEqual([{ pack: 'zh', lang: 'zh', simplified: true, rate: 16000, words: ['Acpira'] }]);
    onData(makePcm16([1, 2, 3]));
    expect(t.pushed).toHaveLength(1);
    t.say('text', '帮我');
    await vi.waitFor(() => expect(said).toEqual(['listening', '帮我']));
    dictation.stop();
    expect([stopped, t.calls]).toEqual([true, ['stop']]);
    t.say('text', '帮我看一下');
    t.say('done');
    await vi.waitFor(() => expect(said).toEqual(['listening', '帮我', '帮我看一下', 'ended']));

    // Dropped: nothing more is said, whatever the library still has
    dictation.start([]);
    await vi.waitFor(() => expect(said.at(-1)).toBe('listening'));
    dictation.cancel();
    late.say('text', '迟到');
    await new Promise(r => setTimeout(r));
    expect(said.at(-1)).toBe('listening');

    // The recognizer breaking down is told, and the microphone let go
    const broken = take();
    const failing = new Dictation(backend, models(shelf(['zh'], broken)));
    failing.setListener({ onListening() {}, onLevel() {}, onText() {}, onEnded() {}, onFailed: (why: string) => said.push(why) });
    failing.start([]);
    broken.say('failed', 'no model');
    await vi.waitFor(() => expect(said.at(-1)).toBe('unavailable'));
  });
});
