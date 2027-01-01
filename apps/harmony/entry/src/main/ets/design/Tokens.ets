// Sizes, spacing, radii and the type scale (apps/ios AcpiraDesign Metrics / Type, apps/android design/Tokens.kt):
// components take every number from here. Lengths are vp, type sizes fp. Colours are resources
// (resources/base|dark/element/color.json), so they follow the system's dark mode.

export class Metrics {
  static readonly row: number = 40;
  static readonly chatRow: number = 36;
  static readonly hairline: number = 1;
  static readonly ctl: number = 40;
  static readonly barCtl: number = 48;
  static readonly lead: number = 24;
  static readonly icon: number = 18;
  static readonly iconCtl: number = 20;
  static readonly rowMark: number = 18;
  static readonly pad: number = 16;
  static readonly page: number = 24;
  static readonly gap: number = 12;
  static readonly gapHalf: number = 6;
  static readonly msgGap: number = 32;
  static readonly s1: number = 4;
  static readonly s2: number = 8;
  static readonly s3: number = 12;
  static readonly s6: number = 24;
  static readonly rSm: number = 6;
  static readonly rMd: number = 8;
  static readonly rLg: number = 12;
  /** A right-aligned prompt bubble's corners, and the room it always leaves on its left */
  static readonly rBubble: number = 20;
  static readonly bubbleInset: number = 72;
  /** The composer card's corners and its send button */
  static readonly rComposer: number = 26;
  static readonly send: number = 36;
  static readonly composerMaxLines: number = 6;
  /** The reading column on wide windows (LayoutRoom.swift readableWidth) */
  static readonly contentW: number = 720;
  /** The sidebar beside the detail column, and the window that earns the split */
  static readonly sidebarW: number = 320;
  static readonly splitMinW: number = 600;
  /** Lucide's stroke on its 24 unit box */
  static readonly stroke: number = 2;
  static readonly iconBox: number = 24;
  /**
   * A chat whose view starts at the session's tail asks for the part ahead once the reader scrolls this near the
   * thread's top (about two phone screens). A window too short to scroll is filled without being asked, by this many
   * parts at most, each looked for this long after the last landed, once its rows are laid out
   */
  static readonly earlierAhead: number = 1600;
  static readonly earlierFill: number = 4;
  static readonly earlierSettleMs: number = 200;
}

/** The app's own text size step (apps/ios AcpiraDesign TextSize, apps/android design/Tokens.kt TextSize) */
export const TEXT_SIZES: string[] = ['xsmall', 'small', 'default', 'large', 'xlarge'];

let activeTextScale: number = 1;

export function resolveTextSize(id: string): string {
  return TEXT_SIZES.includes(id) ? id : 'default';
}

export function textSizeScale(id: string): number {
  switch (id) {
    case 'xsmall':
      return 0.82;
    case 'small':
      return 0.90;
    case 'large':
      return 1.12;
    case 'xlarge':
      return 1.25;
    default:
      return 1;
  }
}

export function setTextSize(id: string): void {
  activeTextScale = textSizeScale(resolveTextSize(id));
}

export function scaledFont(base: number): number {
  return activeTextScale === 1 ? base : Math.round(base * activeTextScale * 2) / 2;
}

export class Type {
  static get text1(): number { return scaledFont(17); }
  static get text2(): number { return scaledFont(16); }
  static get text3(): number { return scaledFont(15); }
  static get text4(): number { return scaledFont(13); }
  static get body(): number { return scaledFont(17); }
  static get bodyLine(): number { return scaledFont(26); }
  static get barTitle(): number { return scaledFont(22); }
  static get usageFigure(): number { return scaledFont(24); }
  static get mono(): number { return scaledFont(14); }
  static get monoLine(): number { return scaledFont(21); }
}

// Session list, settings, prefs (list agent): the list's rows and marks, menus, forms, the agent ring and the first run
// (apps/android design/Tokens.kt, apps/ios AcpiraDesign Metrics)

export class ListMetrics {
  static readonly s0_5: number = 2;
  static readonly s1_5: number = 6;
  /** A session row with its place under the title, and a one-line row (a project's header, a nested row) */
  static readonly sessionRow: number = 68;
  static readonly sheetRow: number = 52;
  static readonly groupCaption: number = 36;
  /** The bottom bar and the sidebar's foot over the list's end: a bar control and its air above and below */
  static readonly footH: number = Metrics.barCtl + Metrics.s2 * 2;
  /** How far the page colour fades into a scrolled page under its bar (apps/ios Metrics.topFadeTail), and its ease */
  static readonly topFadeTail: number = 28;
  static readonly topFadeMs: number = 160;
  /** A project's rows sit this far in from its folder */
  static readonly nest: number = 16;
  static readonly chevron: number = 14;
  static readonly moreMark: number = 14;
  /** The state marks' slot, the working ring, the dots */
  static readonly stateSlot: number = 18;
  static readonly stateRing: number = 15;
  static readonly stateDot: number = 9;
  static readonly stateUnread: number = 10;
  static readonly stateOrbit: number = 4.5;
  static readonly stateInner: number = 6;
  static readonly hostAlias: number = 120;
  /** The swiped row's action capsule */
  static readonly swipeAction: number = 96;
  /** The bars' floating controls and their shadow */
  static readonly barShadow: number = 6;
  /** The sidebar's foot: the settings circle and the engine capsule */
  static readonly footCtl: number = 44;
  static readonly footDot: number = 8;
  /** The toast capsule's height and shadow */
  static readonly toast: number = 44;
  static readonly toastShadow: number = 12;
  /** How long a toast stays, and one with an undo (Motion.toast / toastUndo) */
  static readonly toastMs: number = 2500;
  static readonly toastUndoMs: number = 6000;
  /** The conversation search waits this long after the last key (SessionList.tsx SEARCH_DEBOUNCE) */
  static readonly searchDebounceMs: number = 180;
  /** Sessions an open project shows before "N more", one tap's page, the marks the row shows */
  static readonly perProject: number = 5;
  static readonly morePage: number = 10;
  static readonly moreMarks: number = 3;
  /** State marks' motion (styles/motion.css): spin, beat, flash, halo, orbit */
  static readonly spinMs: number = 1000;
  static readonly beatMs: number = 1400;
  static readonly flashMs: number = 3000;
  static readonly haloMs: number = 2000;
  static readonly orbitMs: number = 3600;
  static readonly motionMs: number = 250;
}

export class MenuMetrics {
  static readonly row: number = 44;
  /** A definite width (UIMenu's): rows fill it at '100%', which an unsized card on device does not resolve */
  static readonly w: number = 250;
  static readonly radius: number = 26;
  static readonly gap: number = 8;
  static readonly shadow: number = 24;
  /** A tall menu scrolls past this many rows */
  static readonly maxRows: number = 10.5;
}

export class FormMetrics {
  static readonly row: number = 52;
  static readonly radius: number = 20;
  static readonly sectionGap: number = 24;
  static readonly dot: number = 7;
  /** A voice pack's download in its row */
  static readonly packBar: number = 96;
}

/** The quota bars (apps/ios Tokens.swift quotaTrack / quotaWide) */
export class QuotaMetrics {
  static readonly track: number = 3;
  /** From this width two windows share a line */
  static readonly wide: number = 480;
  /** The metadata line over a tube: text4's line */
  static readonly line: number = 18;
}

export class RingMetrics {
  static readonly heroTile: number = 64;
  static readonly heroBare: number = 38;
  static readonly bubble: number = 48;
  static readonly mark: number = 22;
  static readonly radiusMin: number = 96;
  static readonly pitch: number = 104;
  /** A bubble leaves the drop at this share of its size */
  static readonly seed: number = 0.35;
  static readonly staggerMs: number = 180;
  static readonly staggerMaxMs: number = 450;
  static readonly flightMs: number = 500;
  static readonly landMs: number = 280;
  static readonly heroAwayMs: number = 200;
}

export class WelcomeMetrics {
  static readonly column: number = 480;
  static readonly markMax: number = 220;
  /** Below this the mark is left out rather than drawn small */
  static readonly markMin: number = 72;
  /** displayPriority: what a short window keeps to the last, and what it gives up before that (unset goes first) */
  static readonly keepFirst: number = 3;
  static readonly keepSecond: number = 2;
  static readonly brandMark: number = 17;
  static readonly headline: number = 34;
  static readonly headlineLine: number = 42;
  static readonly headlineGap: number = 18;
  static readonly agentsGap: number = 30;
  static readonly agentsRow: number = 12;
  static readonly agentMark: number = 22;
  static readonly agentStep: number = 20;
  static readonly actionsGap: number = 40;
  static readonly copyInset: number = 10;
  static readonly rise: number = 6;
  static readonly bellRing: number = 112;
  static readonly bell: number = 34;
  static readonly notifyTitle: number = 28;
  static readonly notifyTitleGap: number = 36;
  static readonly notifyDescGap: number = 10;
  static readonly laterHeight: number = 36;
  static readonly easeMs: number = 600;
  static readonly swapMs: number = 550;
  /** The entrances' delays: brand, the two headline lines, the agents, the button */
  static readonly brandAt: number = 100;
  static readonly hero1At: number = 300;
  static readonly hero2At: number = 540;
  static readonly factAt: number = 950;
  static readonly actionsAt: number = 1350;
}

/**
 * composer: the composer's and the dock's sizes (apps/ios AcpiraDesign Tokens.swift barCtl, goo*, dock*, question*,
 * plan*; apps/android design/Tokens.kt stagedTile, usageCardW)
 */
export class Cmp {
  /** The bar's height, its chips' and send's slot; the glyphs on it */
  static readonly bar: number = 48;
  static readonly barIcon: number = 22;
  /** The model chip's × and ‹ in place of the mark */
  static readonly gooBack: number = 26;
  /** The field: TypeScale.field (17 on 24), its card cap and the lines from which the whole-screen editor is offered */
  static get field(): number { return scaledFont(17); }
  static get fieldLine(): number { return scaledFont(24); }
  static readonly maxLines: number = 5;
  static readonly stagedLines: number = 3;
  static readonly composerShare: number = 0.45;
  static readonly expandLines: number = 3;
  static readonly ctlSm: number = 36;
  static readonly chevron: number = 14;
  static readonly s0_5: number = 2;
  static readonly s1_5: number = 6;
  static readonly s2_5: number = 10;
  static readonly s3: number = 12;
  /** A bar's shadow under the composer and the dock cards */
  static readonly shadow: number = 6;
  /** The gap between the surfaces under the thread (question, alert, editing bar, composer) and above it (plan card) */
  static readonly dockGap: number = 8;
  static readonly rCard: number = 20;
  /** The beans: their column gap, a panel's row, width, rows shown and corners, a caption's room */
  static readonly gooGap: number = 12;
  static readonly gooRow: number = 40;
  /** A group label among a panel's rows: the channel a run of sidekick models comes through */
  static readonly gooSection: number = 28;
  static readonly gooPanelW: number = 232;
  static readonly gooPanelRows: number = 6.5;
  static readonly rGooPanel: number = 22;
  static readonly gooAside: number = 240;
  static readonly gooPadX: number = 14;
  /** The card's text under an open picker, and the page's blur there */
  static readonly gooRecede: number = 0.35;
  static readonly gooBlur: number = 16;
  /** A bean leaves the chip at this share of its size */
  static readonly gooSeed: number = 0.35;
  /** The staged strip: a tile, a file pill's widest, the ✕ on a tile */
  static readonly stagedTile: number = 56;
  static readonly stagedFileW: number = 200;
  static readonly stagedRemove: number = 20;
  /** The sidekick's badge on its mark, and the ring cut round it */
  static readonly sidekickBadge: number = 10;
  static readonly sidekickNotch: number = 2;
  /** The context ring's card and the quotes' card */
  static readonly usageCardW: number = 260;
  /** The chat wait page's failure note: a short column, so the engine's sentence wraps well inside the screen */
  static readonly waitNoteW: number = 260;
  static readonly popLg: number = 300;
  /** How faint a queued prompt's bubble stands until it goes, and the lines it shows */
  static readonly queuedBubble: number = 0.55;
  static readonly queuedLines: number = 3;
  /** The question card: section gap, top inset, an option's bleed and a label's description gap, its body cap */
  static readonly questionSectionGap: number = 6;
  static readonly questionTopPad: number = 12;
  static readonly questionOptionPad: number = 4;
  static readonly questionDescriptionGap: number = 2;
  static readonly questionBody: number = 320;
  static readonly optionKey: number = 11;
  /** The docked to-do card: vertical inset, head gap, an entry's padding, a dense row and the height cap (7 rows) */
  static readonly planPadY: number = 6;
  static readonly planSectionGap: number = 4;
  static readonly planEntryPadY: number = 2;
  static readonly rowDense: number = 32;
  static readonly planMax: number = 224;
  static readonly planDot: number = 8;
  /** A disabled row in a panel (a Fusion sidekick the lead does not pair with) */
  static readonly dimmed: number = 0.4;
  /** `+` turns into × by this many degrees */
  static readonly plusTurn: number = 45;
  /** The dock cards' line heights (WebType text2 / text3) */
  static readonly text2Line: number = 22;
  static readonly text3Line: number = 20;
  /** A bean panel grows from this share of its size */
  static readonly panelSeed: number = 0.2;
  /** The ring: its stroke and inset are this part of the glyph box, its track this share of the ink, a stale fill this */
  static readonly ringParts: number = 8;
  static readonly ringTrack: number = 0.25;
  static readonly ringStale: number = 0.5;
  /** The threshold's figure on an unsupported card */
  static readonly ringNoteFaint: number = 0.6;
  /** The quote card shows this many lines of each quote; its comment field grows to this many */
  static readonly quoteLines: number = 5;
  static readonly quoteCommentLines: number = 4;
  /** The thread's own controls: a queued bubble's text inset */
  static readonly queuedPadX: number = 14;
  /** Photo picker count, compressed edge in px (short edge for long screenshots), JPEG quality */
  static readonly maxPhotos: number = 4;
  static readonly imageSide: number = 1024;
  static readonly jpegQuality: number = 80;
  /** Motion: the beans' spring (response s, damping), each bean's lag (ms), a panel's and the card's spring */
  static readonly gooResponse: number = 0.42;
  static readonly gooDamping: number = 0.78;
  static readonly gooLagMs: number = 24;
  static readonly morphResponse: number = 0.36;
  static readonly morphDamping: number = 0.86;
  static readonly quickMs: number = 160;
  /** Mention.tsx's wait before a query goes out (ms) */
  static readonly mentionDebounceMs: number = 60;
  /** How much of the screen a docked question may take */
  static readonly questionShare: number = 0.35;
  /** Half a turn, for a caret that folds */
  static readonly halfTurn: number = 180;
  /** The web scale's pill sizes (WebMetrics icon / ctlSm / chevron), for the attachment pills */
  static readonly webIcon: number = 14;
  static readonly webCtlSm: number = 26;
  static readonly webChevron: number = 12;
  static readonly webLead: number = 20;
  /** A plan dot's ring */
  static readonly planRing: number = 1.5;
}

/** Paired remote access's screens (apps/ios Pairing/PairingTokens.swift, apps/android design/Tokens.kt pair*) */
export class PairMetrics {
  /** The connect frame's glyph and the slot it keeps */
  static readonly glyph: number = 52;
  static readonly glyphBox: number = 64;
  /** The glyph centre's place down the page (a share of its height): a phase that adds a line keeps it there */
  static readonly heroRise: number = 0.42;
  /** The frame's sentence keeps two lines, so a phase with a longer one moves nothing under it */
  static readonly lineSlot: number = 52;
  /** The path's tag in the sentence's place (ui/Button ChipTag) */
  static readonly pathX: number = 6;
  static readonly pathH: number = 22;
  static readonly rXs: number = 3;
  /** The paired check on the glyph: its disc, the tick, the page ring around it, and how far it hangs past the corner */
  static readonly check: number = 22;
  static readonly checkIcon: number = 13;
  static readonly checkRing: number = 3;
  static readonly checkX: number = 9;
  static readonly checkY: number = 5;
  /** A digit's box on the code page, the gap between the groups of three, its border, the caret */
  static readonly codeBox: number = 48;
  static readonly codeBoxH: number = 60;
  static readonly codeSplit: number = 20;
  static readonly codeLine: number = 1.5;
  static readonly caret: number = 2;
  static readonly caretH: number = 30;
  /** The code page's status line keeps two lines */
  static readonly statusSlot: number = 40;
  /** The camera card, its viewfinder and the finder's corners */
  static readonly scanCard: number = 340;
  /** What a short form keeps showing under the card: the next section's head */
  static readonly scanPeek: number = 72;
  static readonly finder: number = 176;
  static readonly finderCorner: number = 30;
  static readonly finderStroke: number = 4;
  /** A form row's height, a section's header room and the inset grouped rows keep from the page's edges */
  static readonly formRow: number = 52;
  static readonly sectionGap: number = 28;
  /** The online dot on a computer's glyph, and the row fill cut around it */
  static readonly dot: number = 8;
  static readonly dotCut: number = 2;
  /** The paired moment holds this long before the sheet goes (DevicesCard.tsx HOLD_MS); a later wire's path this long */
  static readonly holdMs: number = 2400;
  static readonly doneMs: number = 600;
  /** How long a pasted text that is no pairing link says so */
  static readonly noticeMs: number = 2400;
  /** A line swapping in place (devices.css `.dv-swap`), the check landing from this scale, a disabled action's ink */
  static readonly swapMs: number = 260;
  static readonly checkFrom: number = 0.35;
  static readonly disabled: number = 0.4;
  /** The code box caret's half period */
  static readonly blinkMs: number = 500;
}

export class PairType {
  /** The computer's name under the glyph */
  static readonly nameSize: number = 22;
  static readonly nameLine: number = 28;
  /** The frame's sentence, on a looser line than body */
  static readonly line: number = 17;
  static readonly lineLine: number = 26;
  /** A digit in a code box */
  static readonly digit: number = 28;
}

// The transcript's measures (apps/ios AcpiraDesign WebScale.swift WebType / WebMetrics and the transcript part of
// Tokens.swift Metrics, apps/android design/WebScale.kt): process rows, folds, code cards and prose read these, the chrome
// keeps Metrics / Type above.

/** The webview's type steps at the phone's ui 17 / code 15, with their CSS line boxes */
export class WebType {
  /** --text-1: prose, the prompt bubble */
  static get text1(): number { return scaledFont(17); }
  static get text1Line(): number { return scaledFont(26); }
  /** --text-2: rows */
  static get text2(): number { return scaledFont(17); }
  static get text2Line(): number { return scaledFont(22); }
  /** --text-3: captions, trailing meta */
  static get text3(): number { return scaledFont(16); }
  static get text3Line(): number { return scaledFont(20); }
  /** --text-4 */
  static get text4(): number { return scaledFont(15); }
  static get text4Line(): number { return scaledFont(19); }
  /** --text-mono, and code output lines at --code-output-line-height */
  static get mono(): number { return scaledFont(15); }
  static get monoLine(): number { return scaledFont(21); }
  static get codeOutputLine(): number { return scaledFont(22); }
  /** prose.css heading scale over --text-1 (h1, h2, h3); deeper headings stay at body size */
  static get h1(): number { return scaledFont(23); }
  static get h2(): number { return scaledFont(21); }
  static get h3(): number { return scaledFont(20); }
  /** A plan entry's / question option's key letter */
  static get optionKey(): number { return scaledFont(11); }
}

/** The webview's measures under density airy, plus the phone's fold, card and prose spacing */
export class WebMetrics {
  static readonly row: number = 32;
  static readonly rowDense: number = 28;
  static readonly chatRow: number = 30;
  static get tableReadingMin(): number { return WebType.text2 * 8; }
  static readonly processRow: number = 24;
  static readonly processRowGap: number = 2;
  static readonly processProseGap: number = 12;
  static readonly lead: number = 20;
  static readonly icon: number = 14;
  /** Tailwind size-3: the fold chevron, the run's ✓ / ✗, the plan's status dot */
  static readonly chevron: number = 12;
  static readonly ctl: number = 40;
  static readonly ctlSm: number = 26;
  /**
   * The transcript's row gap (chat.css `--row-gap`): a row's lead takes only the icon's width, so its label follows the
   * gap plus 4, the slot's air no longer stacked on the gap
   */
  static readonly rowGap: number = Metrics.gap + 4;
  /** The label column (chat.css `--indent`): the icon and the row gap after it. Bodies under a row start here */
  static readonly indent: number = WebMetrics.icon + WebMetrics.rowGap;
  /** A summoned child's mark slot, the CLI badge on its corner and how far the badge sits outside the slot (subagents.css) */
  static readonly subagentMark: number = 20;
  static readonly subagentIdleDot: number = 2;
  static readonly subagentIdleGap: number = 4;
  static readonly subagentBadge: number = 11;
  static readonly subagentBadgeInset: number = -3;
  /** Rows a sidekick relay's step window holds (the engine sends as many steps) and the fade over its top on overflow */
  static readonly sidekickSlots: number = 4;
  static readonly sidekickFadeRows: number = 1.1;
  /** A tappable row's press fill reaches this far past the text column */
  static readonly hit: number = 6;
  static readonly railWidth: number = 1;
  static readonly railDot: number = 4;
  static readonly scrollFade: number = 28;
  /** --code-output-max / mobile MCP input header cap (~4 lines) */
  static readonly codeOutputMax: number = 350;
  static readonly mcpInputMax: number = 96;
  /** The command card's insets (pad − gap / 2, gap × 0.75) */
  static readonly commandX: number = 10;
  static readonly commandY: number = 9;
  /** An open code card sits this far below its row */
  static readonly codeCardGap: number = 6;
  static readonly commandPromptLines: number = 3;
  static readonly diffHunk: number = 15;
  /** The diff gutter: line numbers and the sign column */
  static readonly diffNumber: number = 34;
  static readonly diffSign: number = 20;
  /** A done plan entry's check, the in-progress dot and the ring around it */
  static readonly planCheck: number = 8;
  static readonly planDot: number = 6;
  static readonly planRing: number = 1.5;
  /** --thought-body-max: this many process rows */
  static readonly thoughtRows: number = 8;
  /** Lucide strokes in 24-unit space: row icons, fold marks, the run's ✓ / ✗, a done plan entry's check */
  static readonly strokeIcon: number = 1.5;
  static readonly strokeChevron: number = 1.75;
  static readonly strokeOutcome: number = 2;
  static readonly strokePlanCheck: number = 3;
  /** The Orb's frame period (ms) and ring speed */
  static readonly orbFrame: number = 50;
  static readonly orbSpeed: number = 3.78;
  /** The live label's shimmer period (ms) */
  static readonly shimmerCycle: number = 2000;
  /** A fold's open / close (SwiftUI's `.smooth(duration: 0.38)`), the ✓ / ✗ pop, the rail's fade-in length */
  static readonly foldMs: number = 380;
  static readonly outcomeMs: number = 420;
  static readonly railFade: number = 14;
  /** The live clock's tick (ms) */
  static readonly clockTick: number = 1000;
  /** The thread's inset beside the pad (Metrics.threadInset) */
  static readonly threadInset: number = 4;
  /** The quote's rail and the list marker column (1.2 em of the body) */
  static readonly quoteRail: number = 2;
  static readonly listIndent: number = 20;
  static readonly markerSpace: number = 5;
  static readonly disc: number = 5;
  /** A code block's header row */
  static readonly codeHead: number = 34;
  /** A plan document's opening before its fade (Metrics.planBody), the dock cards' corners */
  static readonly planBody: number = 280;
  static readonly rCard: number = 20;
  /** The share of the window a docked card's body may take, and the question body's rows */
  static readonly questionRows: number = 8;
  static readonly questionOptionPad: number = 4;
  static readonly questionSectionGap: number = 6;
  /** Blocks or list items a prose stack draws before it asks for more */
  static readonly prosePage: number = 200;
  /** An image in the prose: its largest height */
  static readonly imageMax: number = 320;
  static readonly s0_5: number = 2;
  static readonly s1_5: number = 6;
  static readonly s2_5: number = 10;
  static readonly s3_5: number = 14;
  /** A prompt's image thumbnail, an agent image's placeholder height */
  static readonly thumb: number = 56;
  static readonly agentImage: number = 240;
  /** The statistics popover's width and its shadow */
  static readonly popWide: number = 336;
  static readonly popShadow: number = 6;
  /** Room an open code card leaves under it (codeCardGap − processRowGap) */
  static readonly codeCardAfter: number = 4;
  /** A text's line cap when it may wrap freely (ArkUI's maxLines(0) shows no line at all) */
  static readonly allLines: number = Number.MAX_SAFE_INTEGER;
  /** How long a copy button shows its tick (ms) */
  static readonly copiedMs: number = 1500;
  /** An older reply's action row fading in or out on a tap (apps/ios Motion.dur) */
  static readonly revealMs: number = 150;
}

/** Settings → Usage (packages/ui/usage/UsagePage.tsx, styles/usage.css) */
export class UsageMetrics {
  static readonly wide: number = 520;
  static readonly dotPitchMin: number = 10;
  static readonly dotGapMin: number = 2;
  static readonly dotCornerMax: number = 3;
  static readonly lensPitch: number = 30;
  static readonly monthGap: number = 32;
  static readonly monthEdge: number = 16;
  static readonly focusOutset: number = 1.5;
  static readonly trendH: number = 88;
  static readonly barMax: number = 20;
  static readonly barMin: number = 3;
  static readonly barMinH: number = 2;
  static readonly barRadiusMax: number = 4;
  static readonly labelRoom: number = 56;
  static readonly trackH: number = 4;
  static readonly crown: number = 12;
  static readonly dimRow: number = 0.45;
  static readonly numW: number = 64;
  static readonly pctW: number = 46;
  static readonly nameWide: number = 180;
  static readonly sectionGap: number = 24;
  static readonly groupHeadGap: number = 8;
  static readonly axisH: number = 18;
  static readonly segPad: number = 2;
  static readonly segPadX: number = 10;
  static readonly segH: number = 26;
}

/** Voice input in the composer's bar (apps/ios AcpiraDesign VoiceTokens.swift) */
export class VoiceMetrics {
  /** Idle waveform glyph: five vertical bars inside the barIcon box */
  static readonly glyphBar: number = 2;
  static readonly glyphGap: number = 2.5;
  static readonly glyphH: number = 17;
  /** Live waveform inside the recorder bar: bar width, spacing pitch, height, horizontal scroll speed (vp/s) */
  static readonly bar: number = 2.5;
  static readonly pitch: number = 5;
  static readonly waveH: number = 24;
  static readonly speed: number = 46;
  static readonly growStretch: number = 18;
  static readonly fadeStretch: number = 36;
  /** Quiet vs loud bar opacity in the live waveform */
  static readonly quietAlpha: number = 0.26;
  static readonly loudAlpha: number = 0.92;
  static readonly silenceFloor: number = 0.02;
  /** How long one loudness sample represents (s) and Canvas refresh interval (ms) */
  static readonly sampleWindowS: number = 0.08;
  static readonly waveFrameMs: number = 33;
  static readonly timerTickMs: number = 250;
  /** Floating voice bubble: max visible lines and padding matching Bubble.ets */
  static readonly maxLines: number = 7;
  static readonly padX: number = Metrics.s3 + WebMetrics.s0_5;
  static readonly padY: number = WebMetrics.s2_5;
  /** Monotonic, zero-overshoot motion timings (ms) and initial rise travel (vp) */
  static readonly openMs: number = 260;
  static readonly growMs: number = 260;
  static readonly homeMs: number = 240;
  static readonly wordMs: number = 240;
  static readonly turnMs: number = 180;
  static readonly insertDelayMs: number = 110;
  static readonly slotMs: number = 200;
  static readonly turnInMs: number = 160;
  static readonly turnOutMs: number = 90;
  static readonly wordRiseY: number = 10;
  static readonly wordRiseScale: number = 0.92;
  static readonly dropOffsetY: number = 6;
  static readonly dropScale: number = 0.96;
}
