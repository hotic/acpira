import { useLayoutEffect, useRef, type ButtonHTMLAttributes, type ReactNode, type Ref } from 'react';
import { ChevronDown } from 'lucide-react';
import { cn } from './cn';
import { cssTimeVar } from './cssTime';
import { cva } from 'class-variance-authority';
import { ShortcutHint } from './ShortcutHint';

type Variant = 'primary' | 'secondary';

export interface ButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  ref?: Ref<HTMLButtonElement>;
  variant?: Variant;
  size?: 'sm';
  // A destructive action (Remove): red text that stays red on hover, over a faint red fill
  tone?: 'danger';
  kbd?: string;
  // A menu trigger: a caret after the label that turns while the menu is open
  caret?: boolean;
}

// Two neutral tiers of one shape: both are outlines in the same weight, and the primary only firms its outline and
// lifts its text one step (a secondary as bright as the primary outshone a disabled primary beside it).
// A filled primary beside an outlined secondary read as two unrelated controls; position (the primary closes its group)
// carries the rest of the emphasis.
// No inverted solid (that look belongs to the send button alone) and no colored buttons (accent is reserved for status dots); the danger tone only tints a secondary's text.
// Hover is the same clear step on both tiers: the outline firms and the button fills with --active
// (--hover alone, a list row's step, was too faint to read on a button)
const buttonVariants = cva('inline-flex h-ctl items-center gap-1.5 whitespace-nowrap rounded-md px-3 text-2 transition-colors disabled:cursor-default disabled:opacity-40', {
  variants: {
    variant: {
      primary: 'border border-line-strong text-fg-strong font-medium enabled:hover:bg-active focus-visible:bg-active',
      secondary: 'border border-line text-fg-2 font-medium enabled:hover:border-line-strong enabled:hover:bg-active enabled:hover:text-fg-1 focus-visible:border-line-strong focus-visible:bg-active focus-visible:text-fg-1',
    },
    size: { sm: 'h-ctl-sm [--button-height:var(--ctl-sm)]' },
    tone: {
      danger: 'text-danger enabled:hover:border-danger/40 enabled:hover:bg-danger/10 enabled:hover:text-danger focus-visible:border-danger/40 focus-visible:bg-danger/10 focus-visible:text-danger',
    },
  }, defaultVariants: { variant: 'secondary' },
});
// Icon buttons hover to --active, like the session list's row actions; an open menu keeps the same pressed fill.
// The default size clips that fill to its content box, inset by --icon-fill-inset, so the fill is smaller than the hit area.
// A disabled one dims and takes no pointer here, so call sites do not each pick their own opacity
const iconVariants = cva('inline-flex shrink-0 items-center justify-center rounded-md text-fg-2 transition-colors disabled:pointer-events-none disabled:opacity-40 hover:bg-active hover:text-fg-1 focus-visible:bg-active focus-visible:text-fg-1 data-[popup-open]:bg-active data-[popup-open]:text-fg-1', {
  variants: { size: { sm: 'size-ctl-sm [&_svg]:size-icon', default: 'size-ctl bg-clip-content p-(--icon-fill-inset) [&_svg]:size-icon-ctl' } }, defaultVariants: { size: 'default' },
});

// Buttons share the control height tokens, --r-md radius, and 12px label padding.
export function Button({ variant = 'secondary', size, tone, kbd, caret, className, children, ...rest }: ButtonProps) {
  return (
    <button
      type="button"
      className={cn(
        buttonVariants({ variant, size, tone }),
        // Square-cap the bare shortcut: its last glyph has equal top, bottom and end insets, including the border.
        kbd && !caret && 'pe-[calc((var(--button-height,var(--ctl))-var(--icon))/2-1px)]',
        className,
        // The end padding drops to the label gap, so the caret sits midway between the label and the button's edge
        caret && 'group/chip pr-1.5',
      )}
      {...rest}
    >
      {children}
      {kbd && <ShortcutHint value={kbd} className="shrink-0 opacity-60" />}
      {caret && <ChevronDown className={cn('size-3 shrink-0 text-fg-3', CARET_TURN)} strokeWidth={1.75} />}
    </button>
  );
}

// Square icon button: --ctl × --ctl, icon --icon-ctl; as a menu trigger pass data-open to keep the pressed look
export function IconButton({ className, children, size = 'default', ...rest }: ButtonHTMLAttributes<HTMLButtonElement> & { ref?: Ref<HTMLButtonElement>; children: ReactNode; size?: 'default' | 'sm' }) {
  return (
    <button
      type="button"
      className={cn(
        iconVariants({ size }),
        className,
      )}
      {...rest}
    >
      {children}
    </button>
  );
}

// Selector that opens a menu (session title / mode / model / agent): --ctl-sm tall and --r-sm radius, snug around its text like Cursor's
// toolbar pills rather than filling the row; truncatable text, trailing arrow. Sets data-open while open to keep the pressed look.
// The arrow turns over while the menu is open (data-open / Base UI's data-popup-open on the trigger), so a click visibly lands
// even when the panel opens upward, away from a downward arrow
// Two looks (modeled on Cursor's toolbar): solid is the filled pill the eye lands on first — one per toolbar, the mode; quiet is text until hovered, for everything else.
// Splitting the hierarchy this way keeps a long mode name from reading as "buttons crowding buttons" when it pushes its neighbours
type ChipVariant = 'quiet' | 'solid';

const chipVariants = cva('inline-flex h-ctl-sm min-w-0 items-center gap-1 rounded-sm px-1.5 text-3 transition-colors', {
  variants: { variant: {
    quiet: 'text-fg-2 hover:bg-active hover:text-fg-1 focus-visible:bg-active focus-visible:text-fg-1 data-[open]:bg-active data-[open]:text-fg-1 data-[popup-open]:bg-active data-[popup-open]:text-fg-1',
    solid: 'bg-chip text-fg-1 hover:bg-chip-hover focus-visible:bg-chip-hover data-[open]:bg-chip-hover data-[popup-open]:bg-chip-hover',
  } }, defaultVariants: { variant: 'quiet' },
});

export interface ChipProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  ref?: Ref<HTMLButtonElement>;
  variant?: ChipVariant;
  caret?: boolean;
  // Small mark before the text (agent vendor mark / mode glyph), --icon sized
  icon?: ReactNode;
  // Faint trailing text after the label (a model's params), truncates together with it
  meta?: string;
  // Small badges after the label (ChipTag: a model's effort / Ultra / Fast). The label keeps its full width; badges that do not fit
  // wrap onto a clipped second line, so the trailing ones give way first
  tags?: ReactNode;
  // Names what `tags` shows ('' for none) and turns on their motion (TagTrail): they unfold and fold as they come and go, and a
  // change glides the chip's width and fades the new badges in. Left out on copies laid out only for measuring
  tagsKey?: string;
  // Content after the badges that never wraps away with them (the built-in agent's sidekick: + mark, name, level)
  trail?: ReactNode;
  // What survives below the sm container tier (the toolbar of a 380 sidebar has ~324px): 'icon' keeps just the icon, 'text' keeps just the label;
  // the caret goes first either way (as in Devin's own composer, which has none). The title keeps the full name. Needs an @container ancestor.
  // 'icon' also folds at any width inside a `group/bar` carrying `data-squeezed` (the composer toolbar making room for the model chip).
  // 'icon-xl' keeps just the icon below the xl tier already: several live-context chips sharing the composer toolbar
  narrow?: 'icon' | 'icon-xl' | 'text';
  children: ReactNode;
}

// A badge inside a Chip's `tags`: --text-4 on the active fill; `ultra` tints it, an icon (Fast's bolt) leads the text.
// `short` replaces the text below the sm container tier, together with the caret going ('' keeps only the icon), so a
// narrow toolbar shows [M] [⚡] instead of clipping the badges away; a Chip carrying `data-compact` forces the short form at
// any width (the model chip stepping down to fit, useFitStage). `small` is the quieter badge next to faint row text
// (a summoned subagent's effort): a shorter box in the row's own faint tone
export function ChipTag({ tone, icon, short, small, children }: { tone?: 'ultra'; icon?: ReactNode; short?: string; small?: boolean; children: ReactNode }) {
  const compact = short !== undefined;
  // CJK text skips the cap trim and takes the badge's height as its line, which centres its em box
  const trim = (text: ReactNode) => (typeof text === 'string' && CJK.test(text) ? (small ? 'leading-3.5' : 'leading-4') : TRIM_CAPS);
  return (
    <span className={cn('inline-flex shrink-0 items-center gap-0.5 rounded-xs px-1 text-4 leading-none', small ? 'h-3.5' : 'h-4',
      tone === 'ultra' ? 'bg-ultra/15 text-ultra' : cn('bg-active', small ? 'text-fg-3' : 'text-fg-2'))}>
      {icon}
      <span className={cn(trim(children), compact && '@max-sm:hidden group-data-[compact]/chip:hidden')}>{children}</span>
      {short && <span className={cn(trim(short), 'hidden @max-sm:inline group-data-[compact]/chip:inline')}>{short}</span>}
    </span>
  );
}

const TAGS = 'flex h-4 min-w-0 flex-wrap items-center gap-0.5 overflow-hidden';

// A chip's badges with the sidekick tail's motion (chat/ModelPicker.tsx SidekickTail, `.chip-trail` in chat.css): the slot
// unfolds through its grid track when badges appear and folds back when they go, keeping the last badges while it closes;
// a new set while open glides the width from the old one and fades the badges in, so an effort, Fast or access level picked
// with the panel open reads as a change on the chip instead of a jump. `shrink` lets the slot give way like plain tags
function TagTrail({ tagsKey, children }: { tagsKey: string; children?: ReactNode }) {
  const open = tagsKey !== '';
  const last = useRef(children);
  if (open) last.current = children;
  const body = useRef<HTMLSpanElement>(null);
  const inner = useRef<HTMLSpanElement>(null);
  const width = useRef(0);
  const run = useRef<Animation | null>(null);
  const runFrom = useRef(0);
  const prev = useRef({ open, tagsKey });
  // The settled width, kept current while nothing runs: a glide starts from it, since by the layout effect the new badges are in
  useLayoutEffect(() => {
    const el = body.current;
    if (!el) return;
    const observer = new ResizeObserver(() => {
      if (!run.current) width.current = el.getBoundingClientRect().width;
    });
    observer.observe(el);
    return () => { observer.disconnect(); run.current?.cancel(); run.current = null; };
  }, []);
  useLayoutEffect(() => {
    const was = prev.current;
    prev.current = { open, tagsKey };
    const el = body.current;
    if (!el) return;
    if (!open) {
      run.current?.cancel();
      run.current = null;
      width.current = 0;
      return;
    }
    // A glide that has not started yet (begun earlier in this commit, then retargeted by a stage step) stands at its own start
    const from = run.current ? (run.current.pending ? runFrom.current : el.getBoundingClientRect().width) : width.current;
    run.current?.cancel();
    run.current = null;
    const to = el.scrollWidth;
    width.current = to;
    // Unfolding is the grid's transition; only a change between two open sets glides here
    if (!was.open || was.tagsKey === tagsKey) return;
    if (el.closest('[data-motion="none"]') || window.matchMedia?.('(prefers-reduced-motion: reduce)').matches) return;
    if (from > 0 && to > 0 && Math.abs(to - from) > 0.5) {
      const anim = el.animate([{ width: `${from}px` }, { width: `${to}px` }], { duration: cssTimeVar(el, '--dur-open', 220), easing: 'ease-out' });
      run.current = anim;
      runFrom.current = from;
      anim.onfinish = () => { if (run.current === anim) run.current = null; };
    }
    inner.current?.animate([{ opacity: 0, transform: 'translateY(2px)' }, { opacity: 1, transform: 'none' }], { duration: cssTimeVar(el, '--dur', 150), easing: 'ease-out' });
  }, [open, tagsKey]);
  return (
    <span className="chip-trail shrink" data-open={open ? '' : undefined} aria-hidden={!open || undefined}>
      <span ref={body}><span ref={inner} className={TAGS}>{last.current}</span></span>
    </span>
  );
}

// The badge text's box is trimmed to cap height and baseline, so centring it centres the capitals; untrimmed, Inter's
// ascender space sits them about 1px low in the 16px box. Hosts without text-box support keep the untrimmed look
const TRIM_CAPS = '[text-box:trim-both_cap_alphabetic]';
// CJK glyphs stand taller than Latin caps, so the cap trim (and the badge's 1em line) left them a pixel or two below the
// chip's label (标准, 自动编辑)
const CJK = /[\u3040-\u30ff\u3400-\u9fff\uac00-\ud7af\uff00-\uffef]/;

// Turns a trigger's down arrow over while its menu is open; the trigger carries `group/chip`. Shared by the hand-built
// triggers (SelectRow, the session list filter) so every dropdown arrow behaves alike
export const CARET_TURN = 'transition-transform duration-(--dur-open) ease-out group-data-[open]/chip:rotate-180 group-data-[popup-open]/chip:rotate-180';

// An icon-only chip at the end of a popup's head or search line: square (py-1.5 matching px-1.5) rather than --ctl-sm
// high, so with its -mr-1.5 bleed and a head's pt-0.5 its box stands as far from the popup's top edge as from its side
// (h-search-line, a little shorter, leaves it 2px nearer the top)
export const CORNER_CHIP = 'h-auto py-1.5';

export function Chip({ className, children, variant = 'quiet', caret = true, icon, meta, tags, tagsKey, trail, narrow, ...rest }: ChipProps) {
  return (
    <button
      type="button"
      className={cn('group/chip', chipVariants({ variant }), className)}
      {...rest}
    >
      {icon && <span className="flex shrink-0 items-center [&_svg]:size-icon">{icon}</span>}
      {/* A null label leaves just the icon (the model chip stepping down to its marks) */}
      {children != null && <span className={cn('truncate text-left', tags ? 'shrink-0' : 'grow', narrow === 'icon' && '@max-sm:hidden group-data-[squeezed]/bar:hidden', narrow === 'icon-xl' && '@max-xl:hidden')}>
        {children}
        {meta && <span className="text-fg-3"> {meta}</span>}
      </span>}
      {tagsKey !== undefined ? <TagTrail tagsKey={tagsKey}>{tags}</TagTrail> : tags && <span className={TAGS}>{tags}</span>}
      {trail}
      {/* -mr-0.5: the chip's end padding is one step wider than its gap, which left the caret nearer the label than the edge */}
      {caret && <ChevronDown className={cn('-mr-0.5 size-3 shrink-0 text-fg-3', CARET_TURN, narrow && '@max-sm:hidden', narrow === 'icon' && 'group-data-[squeezed]/bar:hidden')} strokeWidth={1.75} />}
    </button>
  );
}
