import { Metrics, WebMetrics, WebType } from '../design/Tokens';
import { MarkdownStream, MdBlock, MdInline, parseMarkdownCached, parseMarkdownSlice, plainInline } from '../logic/Markdown';
import { STATIC_SLICE_THRESHOLD } from '../logic/OversizedMarkdown';
import { FenceSource } from '../logic/MarkdownLines';
import { AgentBlock, textLineage, TextLineage } from '../wire/Wire';
import { CODE_CACHE_CHARS, codeLanguage, CodeToken, highlightCached } from '../logic/Syntax';
import { tp } from '../logic/Folding';
import { t } from '../store/L10n';
import { ChatImage } from './ChatImage';
import { ImageRef, Block } from '../wire/Blocks';
import { markdownPhoto, Photo } from '../store/ChatImages';
import { FileLink, fileTarget } from '../logic/FileLinks';
import { copyText, ProseFiles, openLink, openOutside } from './Copy';
import { isWebPage } from './WebPage';
import { text } from '@kit.ArkGraphics2D';
import { Lucide } from './Glyphs';

// An agent's Markdown (chat/Prose.tsx + styles/prose.css, apps/ios Prose/Prose.swift, apps/android ui/Prose.kt): blocks
// stack with a --gap; headings, nested lists with GFM task boxes, quotes on a rail, tables in a ringed frame, fenced
// code on the code background with a header naming the language and a copy button, rules, images; inline code chips,
// strong / emphasis / strike and links that open in the browser. `thought` is the quieter reasoning tone. Display math
// shows its TeX source and a mermaid fence stays a code block (the iOS app typesets both natively); a streamed text has
// its unfinished tail repaired first and keeps the blocks before the tail as they were.

/** A flattened inline run: one Span */
export class SpanRun {
  text: string = '';
  code: boolean = false;
  strong: boolean = false;
  em: boolean = false;
  strike: boolean = false;
  url: string = '';

  /** Only remove the two spaces added by flatten. Explicit links keep their own tap target. */
  codeFile(): FileLink | undefined {
    return this.code && this.url.length === 0 ? fileTarget(this.text.slice(1, -1)) : undefined;
  }

  slice(start: number, end: number): SpanRun {
    const run = new SpanRun();
    run.text = this.text.slice(start, end);
    run.code = this.code;
    run.strong = this.strong;
    run.em = this.em;
    run.strike = this.strike;
    run.url = this.url;
    return run;
  }
}

export class ProseSelection {
  runs: SpanRun[] = [];
  fontSize: number = WebType.text1;
  lineHeight: number = WebType.text1Line;
  weight: FontWeight = FontWeight.Normal;
  ink: ResourceColor = $r('app.color.fg1');
  strongInk: ResourceColor = $r('app.color.fg_strong');
  mono: boolean = false;
}

function flatten(inlines: MdInline[], into: SpanRun[], strong: boolean, em: boolean, strike: boolean, url: string): void {
  for (const i of inlines) {
    if (i.kind === 'text' || i.kind === 'code' || i.kind === 'br' || i.kind === 'image') {
      const run = new SpanRun();
      // The chip's padding: a narrow space inside its fill on both sides (`.1em .4em`)
      run.text = i.kind === 'br' ? '\n' : i.kind === 'code' ? ` ${i.text} ` : i.kind === 'image' ? i.text : i.text;
      run.code = i.kind === 'code';
      run.strong = strong;
      run.em = em;
      run.strike = strike;
      run.url = url;
      into.push(run);
    } else {
      flatten(i.children, into, strong || i.kind === 'strong', em || i.kind === 'em', strike || i.kind === 'strike',
        i.kind === 'link' ? i.url : url);
    }
  }
}

export function spanRuns(inlines: MdInline[]): SpanRun[] {
  const out: SpanRun[] = [];
  flatten(inlines, out, false, false, false, '');
  return out;
}

/** A syntax role's colour (light-plus / dark-plus through the syn_* resources); '' is the card's ink */
export function synColor(role: string): ResourceColor {
  switch (role) {
    case 'keyword':
      return $r('app.color.syn_keyword');
    case 'control':
      return $r('app.color.syn_control');
    case 'string':
      return $r('app.color.syn_string');
    case 'number':
      return $r('app.color.syn_number');
    case 'comment':
      return $r('app.color.syn_comment');
    case 'function':
      return $r('app.color.syn_function');
    case 'type':
      return $r('app.color.syn_type');
    case 'variable':
      return $r('app.color.syn_variable');
    case 'tag':
      return $r('app.color.syn_tag');
    case 'punct':
      return $r('app.color.syn_punct');
    default:
      return $r('app.color.fg1');
  }
}

/** One coloured run of a code card, newlines included */
export class CodeRun {
  text: string = '';
  role: string = '';
}

const CODE_RUN_CACHE_SIZE: number = 128;
const codeRunCache: Map<string, CodeRun[]> = new Map<string, CodeRun[]>();

/** Keep the realized span runs as well as the tokens; a completed fence is visited throughout the following stream. */
export function codeRuns(text: string, language: string): CodeRun[] {
  if (text.length + language.length > CODE_CACHE_CHARS) return buildCodeRuns(text, language);
  const key: string = `${language}\u0000${text}`;
  const hit: CodeRun[] | undefined = codeRunCache.get(key);
  if (hit !== undefined) {
    codeRunCache.delete(key);
    codeRunCache.set(key, hit);
    return hit;
  }
  const runs: CodeRun[] = buildCodeRuns(text, language);
  if (codeRunCache.size >= CODE_RUN_CACHE_SIZE) codeRunCache.delete(codeRunCache.keys().next().value);
  codeRunCache.set(key, runs);
  return runs;
}

function buildCodeRuns(text: string, language: string): CodeRun[] {
  const lines: CodeToken[][] | undefined = highlightCached(text, language);
  const out: CodeRun[] = [];
  if (lines === undefined) {
    const run = new CodeRun();
    run.text = text;
    out.push(run);
    return out;
  }
  lines.forEach((line: CodeToken[], i: number) => {
    for (const token of line) {
      const run = new CodeRun();
      run.text = token.text;
      run.role = token.role;
      out.push(run);
    }
    if (i < lines.length - 1) {
      const nl = new CodeRun();
      nl.text = '\n';
      out.push(nl);
    }
  });
  return out;
}

/** A paragraph's inlines cut at its images: each image alone, the text between as runs, blank runs dropped */
function imageRuns(inlines: MdInline[]): MdInline[][] {
  const out: MdInline[][] = [];
  let run: MdInline[] = [];
  const flush = () => {
    if (plainInline(run).trim().length > 0) {
      out.push(run);
    }
    run = [];
  };
  for (const i of inlines) {
    if (i.kind === 'image') {
      flush();
      out.push([i]);
    } else {
      run.push(i);
    }
  }
  flush();
  return out;
}

const blockIds: WeakMap<MdBlock, number> = new WeakMap<MdBlock, number>();
let lastBlockId: number = 0;

/** The parser reuses sealed blocks. A same-length rewrite must not reuse the old block's component. */
function blockKey(b: MdBlock, i: number): string {
  let id: number | undefined = blockIds.get(b);
  if (id === undefined) {
    id = ++lastBlockId;
    blockIds.set(b, id);
  }
  return `${i}:${id}`;
}

/** Inline content in one Text: code chips, strong / emphasis / strike, links in the accent that open on a tap */
@ComponentV2
export struct InlineText {
  @Consumer('replyIndex') replyIndex: (() => number) | undefined = undefined;
  @Param inlines: MdInline[] = [];
  @Param fontSize: number = WebType.text1;
  @Param lineHeight: number = WebType.text1Line;
  @Param weight: FontWeight = FontWeight.Normal;
  @Param ink: ResourceColor = $r('app.color.fg1');
  @Param strongInk: ResourceColor = $r('app.color.fg_strong');
  @Param oneLine: boolean = false;
  @Param textAlign: TextAlign = TextAlign.Start;
  @Param excerpt: ProseSelection | undefined = undefined;
  @Event onScreenshot: ((selection: ProseSelection) => void) | undefined = undefined;
  private controller: TextController = new TextController();

  @Consumer('proseFiles') files: ProseFiles | undefined = undefined;
  private pressed: SpanRun | undefined = undefined;
  private menuHit: SpanRun | undefined = undefined;

  private follow(url: string): void {
    if (url.length === 0) return;
    if (this.files?.branches.openLink(url)) return;
    const file = fileTarget(url);
    if (file !== undefined) this.files?.open(file);
    else openLink(this.getUIContext(), url);
  }

  /** A wrapped chip still owns its full source. Only the touched glyph needs a path lookup. */
  linkAt(x: number, y: number): SpanRun | undefined {
    const runs = spanRuns(this.inlines);
    if (!runs.some((r: SpanRun) => r.code || isWebPage(r.url))) return undefined;
    // The layout speaks px
    const px = this.getUIContext().vp2px(x);
    const py = this.getUIContext().vp2px(y);
    const layout = this.controller.getLayoutManager();
    const caret = layout.getGlyphPositionAtCoordinate(px, py).position;
    let start = 0;
    for (const r of runs) {
      const end = start + r.text.length;
      if (r.code || isWebPage(r.url)) {
        // The caret sits between two characters: each side is asked for its own box
        for (const k of [caret, caret - 1]) {
          if (k < start || k >= end) {
            continue;
          }
          const boxes = layout.getRectsForRange({ start: k, end: k + 1 }, text.RectWidthStyle.TIGHT, text.RectHeightStyle.MAX);
          if (boxes.some((b: text.TextBox) => px >= b.rect.left && px <= b.rect.right && py >= b.rect.top && py <= b.rect.bottom)) {
            return r;
          }
        }
      }
      start = end;
    }
    return undefined;
  }

  private selectText(range: TextRange, item: TextMenuItem): void {
    const runs = spanRuns(this.inlines);
    const start = range.start ?? 0;
    const end = range.end ?? runs.reduce((length: number, run: SpanRun) => length + run.text.length, 0);
    const selected = new ProseSelection();
    selected.fontSize = this.fontSize;
    selected.lineHeight = this.lineHeight;
    selected.weight = this.weight;
    selected.ink = this.ink;
    selected.strongInk = this.strongInk;
    let text = '';
    // Text reports offsets into the concatenated spans, including the inline-code padding.
    let at = 0;
    for (const run of runs) {
      const left = Math.max(0, start - at);
      const right = Math.min(run.text.length, end - at);
      if (left < right) {
        selected.runs.push(run.slice(left, right));
        const pad = run.code ? 1 : 0;
        text += run.text.slice(Math.max(left, pad), Math.min(right, run.text.length - pad));
      }
      at += run.text.length;
    }
    if (selected.runs.some((run: SpanRun) => run.text.trim().length > 0)) {
      this.controller.closeSelectionMenu();
      if (!applySelection(item, this.files, this.replyIndex?.(), text)) this.onScreenshot?.(selected);
    }
  }

  build() {
    Text(undefined, { controller: this.controller }) {
      ForEach(this.excerpt?.runs ?? spanRuns(this.inlines), (s: SpanRun) => {
        if (s.code) {
          Span(s.text)
            .fontFamily('monospace')
            .fontSize(WebType.mono)
            .fontColor(s.url.length > 0 ? $r('app.color.command') : $r('app.color.fg1'))
            .textBackgroundStyle({ color: $r('app.color.hover'), radius: Metrics.rSm })
            .decoration({ type: s.url.length > 0 ? TextDecorationType.Underline : TextDecorationType.None })
            .onClick(() => this.follow(s.url))
        } else {
          Span(s.text)
            .fontWeight(s.strong ? FontWeight.Medium : this.weight)
            .fontStyle(s.em ? FontStyle.Italic : FontStyle.Normal)
            .decoration({ type: s.url.length > 0 ? TextDecorationType.Underline :
              (s.strike ? TextDecorationType.LineThrough : TextDecorationType.None) })
            .fontColor(s.url.length > 0 ? $r('app.color.command') : (s.strong ? this.strongInk : this.ink))
            .onClick(() => this.follow(s.url))
        }
      }, (s: SpanRun, i: number) => `${i}:${s.text.length}:${s.code}:${s.strong}:${s.em}:${s.url}`)
    }
    .fontSize(this.fontSize)
    .lineHeight(this.lineHeight)
    .fontWeight(this.weight)
    .fontColor(this.ink)
    .maxLines(this.oneLine ? 1 : WebMetrics.allLines)
    .textAlign(this.textAlign)
    .fontFamily(this.excerpt?.mono === true ? 'monospace' : undefined)
    .copyOption(this.excerpt === undefined ? CopyOptions.LocalDevice : CopyOptions.None)
    .width(this.oneLine ? undefined : '100%')
    .onTouch((e: TouchEvent) => {
      if (e.type === TouchType.Down && e.touches.length > 0) {
        this.pressed = this.linkAt(e.touches[0].x, e.touches[0].y);
      }
    })
    // A long press on a web link selects its word: the selection menu leads with the link's own actions, since a tap
    // already reads it in the app
    .editMenuOptions({
      onCreateMenu: (items: Array<TextMenuItem>): Array<TextMenuItem> => {
        const actions = this.onScreenshot === undefined ? items : selectionMenu(items, this.files, this.replyIndex?.());
        this.menuHit = this.pressed;
        const file = this.menuHit?.codeFile();
        if (file !== undefined && this.files !== undefined) {
          const pathActions: TextMenuItem[] = [];
          if (!file.isKnownDirectory(this.files.cwd())) {
            pathActions.push({ content: t('context.openFile'), id: TextMenuItemId.of(FILE_OPEN) });
          }
          pathActions.push({ content: t('panel.menu.copyPath'), id: TextMenuItemId.of(FILE_COPY) });
          if (this.onScreenshot === undefined) pathActions.push({ content: t('quote.add'), id: TextMenuItemId.of(FILE_QUOTE) });
          return pathActions.concat(actions);
        }
        if (!isWebPage(this.menuHit?.url ?? '')) return actions;
        const open: TextMenuItem = { content: t('browser.openSystem'), id: TextMenuItemId.of(LINK_OPEN) };
        const copy: TextMenuItem = { content: t('mobile.link.copy'), id: TextMenuItemId.of(LINK_COPY) };
        return [open, copy].concat(actions);
      },
      onMenuItemClick: (item: TextMenuItem, range: TextRange): boolean => {
        const url = this.menuHit?.url ?? '';
        const file = this.menuHit?.codeFile();
        if (isSelection(item)) {
          this.selectText(range, item);
          return true;
        }
        if (file !== undefined && item.id.equals(TextMenuItemId.of(FILE_OPEN))) {
          this.files?.open(file);
        } else if (file !== undefined && item.id.equals(TextMenuItemId.of(FILE_COPY))) {
          copyText(this.getUIContext(), file.path);
        } else if (file !== undefined && item.id.equals(TextMenuItemId.of(FILE_QUOTE))) {
          this.files?.quote(this.menuHit?.text.slice(1, -1) ?? '');
        } else if (item.id.equals(TextMenuItemId.of(LINK_OPEN))) {
          openOutside(this.getUIContext(), url);
        } else if (item.id.equals(TextMenuItemId.of(LINK_COPY))) {
          copyText(this.getUIContext(), url);
        } else {
          return false;
        }
        this.controller.closeSelectionMenu();
        return true;
      }
    })
  }
}

const FILE_OPEN = 'acpira.file.open';
const FILE_COPY = 'acpira.file.copy';
const FILE_QUOTE = 'acpira.file.quote';
const LINK_OPEN = 'acpira.link.open';
const LINK_COPY = 'acpira.link.copy';
const SELECTION_SCREENSHOT = 'acpira.selection.screenshot';

const ADD_QUOTE = 'acpira.selection.quote';
const SUB_SESSION = 'acpira.selection.branch';
const HANDOFF = 'acpira.selection.handoff';
const SEND = 'acpira.selection.send';

function selectionMenu(items: TextMenuItem[], files: ProseFiles | undefined, index: number | undefined): TextMenuItem[] {
  const actions: TextMenuItem[] = [];
  if (files !== undefined && index !== undefined) {
    actions.push({ content: t('quote.add'), id: TextMenuItemId.of(ADD_QUOTE) });
    if (files.branches.canFork(index)) actions.push({ content: t('quote.sideChat'), id: TextMenuItemId.of(SUB_SESSION) });
    if (files.branches.parent(index) !== undefined) {
      const direct = files.branches.direct(index);
      actions.push({ content: t(direct ? 'sideChat.excerpt' : 'sideChat.excerptToComposer'), id: TextMenuItemId.of(direct ? SEND : HANDOFF) });
    }
  }
  actions.push({ content: t('turn.share'), id: TextMenuItemId.of(SELECTION_SCREENSHOT) });
  return actions.concat(items);
}

function isSelection(item: TextMenuItem): boolean {
  return [SELECTION_SCREENSHOT, ADD_QUOTE, SUB_SESSION, HANDOFF, SEND].some((id: string) => item.id.equals(TextMenuItemId.of(id)));
}

function applySelection(item: TextMenuItem, files: ProseFiles | undefined, index: number | undefined, text: string): boolean {
  if (item.id.equals(TextMenuItemId.of(SELECTION_SCREENSHOT))) return false;
  if (files !== undefined && index !== undefined && text.trim().length > 0) {
    if (item.id.equals(TextMenuItemId.of(ADD_QUOTE))) files.quote(text);
    else if (item.id.equals(TextMenuItemId.of(SUB_SESSION))) files.fork(index, text);
    else files.branches.handoff(index, text, item.id.equals(TextMenuItemId.of(SEND)));
  }
  return true;
}

/**
 * CodeSurface: one fence on the code background inside the conversation ring, its header naming the language with a
 * copy button, the code scrolling sideways and coloured when the language is known
 */
@ComponentV2
export struct CodeSurface {
  @Consumer('replyIndex') replyIndex: (() => number) | undefined = undefined;
  @Consumer('proseFiles') files: ProseFiles | undefined = undefined;
  @Param text: string = '';
  @Param lang: string = '';
  @Param fenceSource: FenceSource | undefined = undefined;
  @Event onScreenshot: ((selection: ProseSelection) => void) | undefined = undefined;
  private controller = new TextController();

  @Computed
  get runs(): CodeRun[] {
    return codeRuns(this.text, codeLanguage(this.lang));
  }

  copyPayload(): string {
    return this.fenceSource?.fullText() ?? this.text;
  }

  build() {
    Column() {
      Row() {
        Text(this.lang.length > 0 ? this.lang : 'text')
          .fontSize(WebType.text3)
          .lineHeight(WebType.text3Line)
          .fontColor($r('app.color.fg3'))
          .maxLines(1)
          .layoutWeight(1)
        Stack() {
          Lucide({ name: 'copy', tint: $r('app.color.fg3'), extent: WebMetrics.icon, weight: WebMetrics.strokeIcon })
        }
        .width(WebMetrics.ctlSm)
        .height(WebMetrics.ctlSm)
        .borderRadius(Metrics.rSm)
        .stateStyles({
          pressed: {
            .backgroundColor($r('app.color.hover'))
          },
          normal: {
            .backgroundColor(Color.Transparent)
          }
        })
        .accessibilityText(t('common.copy'))
        .onClick(() => copyText(this.getUIContext(), this.copyPayload()))
      }
      .height(WebMetrics.codeHead)
      .padding({ left: Metrics.pad, right: Metrics.s1 })
      .width('100%')

      Scroll() {
        Text(undefined, { controller: this.controller }) {
          ForEach(this.runs, (r: CodeRun) => {
            Span(r.text).fontColor(synColor(r.role))
          }, (r: CodeRun, i: number) => `${i}:${r.role}:${r.text.length}`)
        }
        .fontFamily('monospace')
        .fontSize(WebType.mono)
        .lineHeight(WebType.monoLine)
        .fontColor($r('app.color.fg1'))
        .copyOption(CopyOptions.LocalDevice)
        .editMenuOptions({
          onCreateMenu: (items: TextMenuItem[]): TextMenuItem[] => {
            return this.onScreenshot === undefined ? items : selectionMenu(items, this.files, this.replyIndex?.());
          },
          onMenuItemClick: (item: TextMenuItem, range: TextRange): boolean => {
            if (!isSelection(item)) {
              return false;
            }
            const run = new SpanRun();
            run.text = this.text.slice(range.start ?? 0, range.end ?? this.text.length);
            if (run.text.trim().length > 0) {
              const selected = new ProseSelection();
              selected.runs = [run];
              selected.fontSize = WebType.mono;
              selected.lineHeight = WebType.monoLine;
              selected.mono = true;
              this.controller.closeSelectionMenu();
              if (!applySelection(item, this.files, this.replyIndex?.(), run.text)) this.onScreenshot?.(selected);
            }
            return true;
          }
        })
        .padding({ left: Metrics.pad, right: Metrics.pad, bottom: Metrics.pad - WebMetrics.s0_5 })
      }
      .scrollable(ScrollDirection.Horizontal)
      .scrollBar(BarState.Off)
      .edgeEffect(EdgeEffect.None)
      .align(Alignment.TopStart)
      .width('100%')
    }
    .backgroundColor($r('app.color.bg_code'))
    .borderRadius(Metrics.rLg)
    .border({ width: Metrics.hairline, color: $r('app.color.conversation_line') })
    .clip(true)
    .width('100%')
  }
}

/**
 * Rows take their tallest wrapped cell. Short columns use their natural width; the whole table scrolls
 * sideways once the prose columns reach the readable minimum (prose.css and the native phone clients).
 */
@ComponentV2
export struct ProseTable {
  @Param block: MdBlock = new MdBlock();
  @Param ink: ResourceColor = $r('app.color.fg1');
  @Param strongInk: ResourceColor = $r('app.color.fg_strong');
  @Event onScreenshot: ((selection: ProseSelection) => void) | undefined = undefined;

  @Local viewport: number = 0;

  columnAlign(c: number): TextAlign {
    const a = c < this.block.align.length ? this.block.align[c] : 'none';
    return a === 'center' ? TextAlign.Center : a === 'right' ? TextAlign.End : TextAlign.Start;
  }

  cell(r: number, c: number): MdInline[] {
    if (r === 0) {
      return c < this.block.header.length ? this.block.header[c] : [];
    }
    const row = this.block.rows[r - 1];
    return c < row.length ? row[c] : [];
  }

  private measuredBlock: MdBlock | undefined = undefined;
  private measuredWidths: number[] = [];

  @Computed
  get rowIndices(): number[] {
    const out: number[] = [0];
    for (let r = 0; r < this.block.rows.length; r++) {
      out.push(r + 1);
    }
    return out;
  }

  /**
   * A column's natural width: its widest cell on one line plus the cell padding. Cached per table block so re-renders
   * never re-measure every cell across the native text bridge.
   */
  columnWidth(c: number): number {
    if (this.measuredBlock !== this.block) {
      this.measuredBlock = this.block;
      const cols = this.block.header.length;
      const widths: number[] = new Array<number>(cols);
      const ui = this.getUIContext();
      const measure = ui.getMeasureUtils();
      for (let col = 0; col < cols; col++) {
        let widest = 0;
        for (let r = 0; r <= this.block.rows.length; r++) {
          let px = 0;
          for (const run of spanRuns(this.cell(r, col))) {
            px += measure.measureText({
              textContent: run.text, fontSize: run.code ? WebType.mono : WebType.text2,
              fontFamily: run.code ? 'monospace' : undefined,
              fontWeight: r === 0 || run.strong ? FontWeight.Medium : FontWeight.Normal
            });
          }
          widest = Math.max(widest, ui.px2vp(px));
        }
        widths[col] = Math.ceil(widest) + Metrics.pad * 2 + Metrics.hairline;
      }
      this.measuredWidths = widths;
    }
    return c < this.measuredWidths.length ? this.measuredWidths[c] : 0;
  }

  @Computed
  get readingWidths(): number[] {
    const floor = WebMetrics.tableReadingMin + Metrics.pad * 2;
    const ideal = this.block.header.map((_: MdInline[], c: number): number =>
      Math.min(this.columnWidth(c), Math.max(floor, this.viewport)));
    const base = ideal.map((w: number): number => Math.min(w, floor));
    const spare = Math.max(0, this.viewport - base.reduce((sum: number, w: number): number => sum + w, 0));
    const flex = ideal.some((w: number): boolean => w > floor);
    const weights = ideal.map((w: number, c: number): number => flex ? w - base[c] : Math.max(w, 1));
    const total = weights.reduce((sum: number, w: number): number => sum + w, 0);
    return base.map((w: number, c: number): number => w + spare * weights[c] / total);
  }

  build() {
    Scroll() {
      Column() {
        ForEach(this.rowIndices, (r: number) => {
          Row() {
            ForEach(this.block.header, (h: MdInline[], c: number) => {
              Column() {
                InlineText({
                  inlines: this.cell(r, c), fontSize: WebType.text2, lineHeight: WebType.text2Line,
                  weight: r === 0 ? FontWeight.Medium : FontWeight.Normal, ink: r === 0 ? $r('app.color.fg2') : this.ink,
                  strongInk: this.strongInk, textAlign: this.columnAlign(c), onScreenshot: this.onScreenshot
                })
              }
              .padding({ left: Metrics.pad, right: Metrics.pad, top: Metrics.gap, bottom: Metrics.gap })
              .width(this.readingWidths[c])
            }, (h: MdInline[], c: number) => `${c}:${plainInline(h)}`)
          }
          .alignItems(VerticalAlign.Top)
          .backgroundColor(r === 0 ? $r('app.color.hover') : Color.Transparent)
          .border({ width: { bottom: r < this.block.rows.length ? Metrics.hairline : 0 }, color: $r('app.color.line') })
        }, (r: number) => `${r}`)
      }
    }
    .scrollable(ScrollDirection.Horizontal)
    .scrollBar(BarState.Off)
    .edgeEffect(EdgeEffect.None)
    .align(Alignment.TopStart)
    .borderRadius(Metrics.rLg)
    .border({ width: Metrics.hairline, color: $r('app.color.conversation_line') })
    .clip(true)
    .width('100%')
    .onAreaChange((_: Area, area: Area) => { this.viewport = Math.max(0, Number(area.width) - Metrics.hairline * 2); })
  }
}

@ComponentV2
export struct ProseImage {
  @Param url: string = '';
  @Param alt: string = '';
  @Param refs: ImageRef[] = [];

  @Computed
  get photo(): Photo {
    return markdownPhoto(this.url, this.refs);
  }

  build() {
    ChatImage({ uri: this.url, blob: this.photo.blob, mime: this.photo.mime, label: this.alt, limit: WebMetrics.imageMax }) {
      Row({ space: Metrics.s2 }) {
        Lucide({ name: 'image', tint: $r('app.color.fg3'), extent: WebMetrics.icon, weight: WebMetrics.strokeIcon })
        Text(this.alt.length > 0 ? this.alt : this.url)
          .fontSize(WebType.text3)
          .lineHeight(WebType.text3Line)
          .fontColor($r('app.color.fg2'))
          .maxLines(1)
          .textOverflow({ overflow: TextOverflow.Ellipsis })
          .flexShrink(1)
      }
      .padding({ left: Metrics.gap, right: Metrics.gap })
      .height(WebMetrics.ctl)
      .backgroundColor($r('app.color.chip'))
      .borderRadius(Metrics.rLg)
    }
  }
}

/** The tone's inks: a reply in fg-1 with fg-strong emphasis; a thought (and a quote) in fg-2 with fg-1 emphasis */
function bodyInk(tone: string): ResourceColor {
  return tone === 'reply' ? $r('app.color.fg1') : $r('app.color.fg2');
}

function strongInk(tone: string): ResourceColor {
  return tone === 'reply' ? $r('app.color.fg_strong') : $r('app.color.fg1');
}

function headingSize(tone: string, level: number): number {
  if (tone !== 'reply') {
    return WebType.text1;
  }
  return level === 1 ? WebType.h1 : level === 2 ? WebType.h2 : level === 3 ? WebType.h3 : WebType.text1;
}

function alertAccent(kind: string): ResourceColor {
  if (kind === 'note') return $r('app.color.command');
  if (kind === 'tip') return $r('app.color.ok');
  if (kind === 'important') return $r('app.color.summon');
  if (kind === 'warning') return $r('app.color.warn');
  if (kind === 'caution') return $r('app.color.danger');
  return $r('app.color.line_strong');
}

function alertIcon(kind: string): string {
  if (kind === 'note') return 'info';
  if (kind === 'tip') return 'lightbulb';
  if (kind === 'important') return 'messageSquareWarning';
  if (kind === 'warning') return 'triangleAlert';
  return 'octagonAlert';
}

/** A stack of blocks; list items and quotes stack their own blocks in a nested one */
@ComponentV2
export struct ProseStack {
  @Param imageRefs: ImageRef[] = [];
  @Param blocks: MdBlock[] = [];
  /** reply, thought, or quote (a thought's inks at the reply's scale) */
  @Param tone: string = 'reply';
  /** The space between blocks: a gap at the top level, half a gap inside a list item (prose.css) */
  @Param space: number = Metrics.gap;
  /** True for blocks stacked inside a list item so nested lists take 8 vp above them instead of half a gap */
  @Param inList: boolean = false;
  /** False on continuation ReplyPieces so a leading heading keeps its `:not(:first-child)` top gap */
  @Param firstInReply: boolean = true;
  @Param streaming: boolean = false;
  @Event onScreenshot: ((selection: ProseSelection) => void) | undefined = undefined;
  @Local shown: number = WebMetrics.prosePage;

  @Builder
  paragraph(b: MdBlock) {
    if (!b.inlines.some((i: MdInline) => i.kind === 'image')) {
      InlineText({ inlines: b.inlines, ink: bodyInk(this.tone), strongInk: strongInk(this.tone), onScreenshot: this.onScreenshot })
    } else {
      Column({ space: Metrics.gap }) {
        ForEach(imageRuns(b.inlines), (run: MdInline[]) => {
          if (run.length === 1 && run[0].kind === 'image') {
            ProseImage({ url: run[0].url, alt: run[0].text, refs: this.imageRefs })
          } else {
            InlineText({ inlines: run, ink: bodyInk(this.tone), strongInk: strongInk(this.tone), onScreenshot: this.onScreenshot })
          }
        }, (run: MdInline[], i: number) => `${i}:${plainInline(run).length}`)
      }
      .alignItems(HorizontalAlign.Start)
      .width('100%')
    }
  }

  private listStart(b: MdBlock): number {
    return this.streaming ? Math.max(0, b.items.length - this.shown) : 0;
  }

  @Builder
  more(label: string | Resource, inset: number) {
    Text(label)
      .fontSize(WebType.text2)
      .fontColor($r('app.color.fg3'))
      .padding({ left: inset })
      .onClick(() => {
        this.shown += WebMetrics.prosePage;
      })
  }

  @Builder
  list(b: MdBlock, nested: boolean) {
    // prose.css: `li { padding-block: 0 }`, `li + li` and `li > :is(ul, ol)` take 8 vp, and other sibling blocks
    // inside one item (paragraph then fence / table / quote / math) take half the reply's gap (`calc(--gap / 2)`).
    Column({ space: Metrics.s2 }) {
      if (this.listStart(b) > 0) {
        this.more($r('app.string.prose_show_earlier'), WebMetrics.listIndent)
      }
      ForEach(b.items.slice(this.listStart(b), this.listStart(b) + this.shown), (item: MdBlock[], i: number) => {
        Row() {
          // The marker column: "1." or a disc right-aligned, a task box in place of the disc
          Row() {
            if (b.checks[i + this.listStart(b)] >= 0) {
              Lucide({
                name: b.checks[i + this.listStart(b)] === 1 ? 'squareCheck' : 'square', tint: $r('app.color.fg3'), extent: WebMetrics.icon,
                weight: WebMetrics.strokeIcon
              })
            } else if (b.ordered) {
              Text(`${b.start + i + this.listStart(b)}.`)
                .fontSize(WebType.text1)
                .lineHeight(WebType.text1Line)
                .fontColor($r('app.color.fg3'))
                .maxLines(1)
            } else {
              Circle()
                .width(WebMetrics.disc)
                .height(WebMetrics.disc)
                .fill($r('app.color.fg3'))
            }
          }
          .justifyContent(FlexAlign.End)
          .padding({ right: WebMetrics.markerSpace })
          .height(WebType.text1Line)
          .constraintSize({ minWidth: WebMetrics.listIndent })
          ProseStack({
            blocks: item, imageRefs: this.imageRefs, tone: this.tone, space: Metrics.gapHalf, inList: true,
            streaming: this.streaming, onScreenshot: this.onScreenshot
          })
            .layoutWeight(1)
        }
        .alignItems(VerticalAlign.Top)
        .width('100%')
      }, (item: MdBlock[], i: number) => `${i + this.listStart(b)}:${b.checks[i + this.listStart(b)] ?? -1}:${item.map((x: MdBlock, k: number) => blockKey(x, k)).join(',')}`)
      if (!this.streaming && b.items.length > this.shown) {
        this.more(tp('session.showMore', 'n', `${b.items.length - this.shown}`), WebMetrics.listIndent)
      }
    }
    .alignItems(HorizontalAlign.Start)
    .margin({ top: nested ? Metrics.s2 - Metrics.gapHalf : 0 })
    .width('100%')
  }

  private visibleCount(): number {
    // A deferred slice already holds a page of Markdown. Mount one more slice per expansion.
    return this.blocks[0]?.kind === 'slice' ? this.shown / WebMetrics.prosePage : this.shown;
  }

  private visibleStart(): number {
    return this.streaming || this.blocks[0]?.kind === 'slice' ? Math.max(0, this.blocks.length - this.visibleCount()) : 0;
  }

  private visibleBlocks(): MdBlock[] {
    const start: number = this.visibleStart();
    return this.blocks.slice(start, start + this.visibleCount());
  }

  build() {
    Column({ space: this.blocks[0]?.kind === 'plain' ? 0 : this.space }) {
      if (this.visibleStart() > 0) {
        this.more($r('app.string.prose_show_earlier'), 0)
      }
      ForEach(this.visibleBlocks(), (b: MdBlock, i: number) => {
        if (b.kind === 'p' || b.kind === 'plain') {
          this.paragraph(b)
        } else if (b.slice !== undefined) {
          ProseStack({
            blocks: parseMarkdownSlice(b.slice), imageRefs: this.imageRefs, tone: this.tone, space: this.space, inList: this.inList,
            firstInReply: this.firstInReply && i + this.visibleStart() === 0, onScreenshot: this.onScreenshot
          })
        } else if (b.kind === 'heading') {
          InlineText({
            inlines: b.inlines, fontSize: headingSize(this.tone, b.level), lineHeight: WebType.text1Line,
            weight: FontWeight.Medium, ink: this.tone === 'reply' ? $r('app.color.fg_strong') : strongInk(this.tone),
            strongInk: this.tone === 'reply' ? $r('app.color.fg_strong') : strongInk(this.tone), onScreenshot: this.onScreenshot
          })
            // :not(:first-child) gets margin-top: var(--gap) on top of the block gap
            .margin({ top: (this.firstInReply && i + this.visibleStart() === 0) ? 0 : Metrics.gap })
        } else if (b.kind === 'list') {
          this.list(b, this.inList && i + this.visibleStart() > 0)
        } else if (b.kind === 'quote') {
          // The rail is the quote's own left edge, so it runs exactly the quote's height
          Column({ space: Metrics.gap }) {
            if (b.alert.length > 0) {
              Row({ space: Math.round(WebType.text1 * 0.45) }) {
                Lucide({ name: alertIcon(b.alert), tint: alertAccent(b.alert), extent: WebMetrics.icon, weight: 1.75 })
                Text(t(`prose.alert.${b.alert}`))
                  .fontSize(WebType.text1)
                  .lineHeight(WebType.text1Line)
                  .fontWeight(FontWeight.Medium)
                  .fontColor(alertAccent(b.alert))
              }
              .alignItems(VerticalAlign.Center)
            }
            if (b.blocks.length > 0) {
              ProseStack({
                blocks: b.blocks, imageRefs: this.imageRefs, tone: b.alert.length > 0 ? this.tone : 'quote',
                streaming: this.streaming, onScreenshot: this.onScreenshot
              })
            }
          }
          .alignItems(HorizontalAlign.Start)
          .padding({ left: Metrics.pad, right: Metrics.pad, top: Metrics.gap, bottom: Metrics.gap })
          .border({ width: { left: WebMetrics.quoteRail }, color: { left: alertAccent(b.alert) } })
          .width('100%')
        } else if (b.kind === 'code') {
          CodeSurface({ text: b.text, lang: b.lang, fenceSource: b.fenceSource, onScreenshot: this.onScreenshot })
        } else if (b.kind === 'table') {
          ProseTable({ block: b, ink: bodyInk(this.tone), strongInk: strongInk(this.tone), onScreenshot: this.onScreenshot })
        } else if (b.kind === 'rule') {
          Divider()
            .strokeWidth(Metrics.hairline)
            .color($r('app.color.conversation_line'))
            .margin({ top: Metrics.gap, bottom: Metrics.gap })
        } else if (b.kind === 'math') {
          // `$$` display math as its TeX source, centred like the typeset block would be
          Text(b.text)
            .fontFamily('monospace')
            .fontSize(WebType.mono)
            .lineHeight(WebType.monoLine)
            .fontColor(bodyInk(this.tone))
            .textAlign(TextAlign.Center)
            .copyOption(CopyOptions.LocalDevice)
            .width('100%')
        }
      }, (b: MdBlock, i: number) => blockKey(b, i + this.visibleStart()))
      if (this.visibleStart() === 0 && this.blocks.length > this.visibleCount()) {
        this.more(tp('session.showMore', 'n', `${this.blocks.length - this.visibleCount()}`), 0)
      }
    }
    .alignItems(HorizontalAlign.Start)
    .width('100%')
  }
}

// A LazyForEach row can be rebuilt on a patch. Keep its parser with the wire's append lineage, not the row instance.
const lineageStreams: WeakMap<TextLineage, MarkdownStream> = new WeakMap<TextLineage, MarkdownStream>();
// Oversized sources bypass the string-keyed Markdown LRU. Kept wire blocks still share their slice descriptors.
const oversizedByBlock: WeakMap<AgentBlock, MdBlock[]> = new WeakMap<AgentBlock, MdBlock[]>();

interface OversizedView {
  source: string;
  blocks: MdBlock[];
}

/**
 * A Markdown document in the transcript's prose. `streaming`: the text is still arriving, so its unfinished tail is
 * repaired first (streamdown's streaming mode); blocks keep their keys while their text stands, so only the growing tail
 * lays out again
 */
@ComponentV2
export struct Prose {
  @Param imageRefs: ImageRef[] = [];
  @Param markdown: string = '';
  @Param tone: string = 'reply';
  @Param streaming: boolean = false;
  @Param streamBlock: AgentBlock | undefined = undefined;
  @Event onScreenshot: ((selection: ProseSelection) => void) | undefined = undefined;
  private stream: MarkdownStream = new MarkdownStream();
  private oversized: OversizedView | undefined = undefined;

  private staticBlocks(): MdBlock[] {
    const source: string = this.markdown;
    if (source.length < STATIC_SLICE_THRESHOLD) {
      this.oversized = undefined;
      return parseMarkdownCached(source);
    }
    const block: AgentBlock | undefined = this.streamBlock;
    if (block !== undefined && block.markdown === source) {
      this.oversized = undefined;
      let hit: MdBlock[] | undefined = oversizedByBlock.get(block);
      if (hit === undefined) {
        hit = parseMarkdownCached(source);
        oversizedByBlock.set(block, hit);
      }
      return hit;
    }
    if (this.oversized?.source !== source) this.oversized = { source: source, blocks: parseMarkdownCached(source) };
    return this.oversized.blocks;
  }

  @Computed
  get blocks(): MdBlock[] {
    if (!this.streaming) return this.staticBlocks();
    this.oversized = undefined;
    if (this.streamBlock === undefined) return this.stream.parse(this.markdown);
    const lineage: TextLineage = textLineage(this.streamBlock);
    let stream: MarkdownStream | undefined = lineageStreams.get(lineage);
    if (stream === undefined) {
      stream = new MarkdownStream();
      lineageStreams.set(lineage, stream);
    }
    return stream.parse(this.markdown, true);
  }

  build() {
    ProseStack({ blocks: this.blocks, imageRefs: (this.streamBlock as Block | undefined)?.images ?? this.imageRefs,
      tone: this.tone, streaming: this.streaming, onScreenshot: this.onScreenshot })
  }
}

/** Renders a pre-parsed slice of a settled reply (logic/ReplyPieces.ets) without re-parsing Markdown */
@ComponentV2
export struct ProsePiece {
  @Param imageRefs: ImageRef[] = [];
  @Param blocks: MdBlock[] = [];
  @Param firstInReply: boolean = true;
  @Param tone: string = 'reply';
  @Event onScreenshot: ((selection: ProseSelection) => void) | undefined = undefined;

  build() {
    ProseStack({ blocks: this.blocks, imageRefs: this.imageRefs, tone: this.tone, firstInReply: this.firstInReply, onScreenshot: this.onScreenshot })
  }
}
