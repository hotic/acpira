import { ArrowBigUp, ArrowDown, ArrowLeft, ArrowRight, ArrowRightToLine, ArrowUp, ChevronUp, Command, CornerDownLeft, Option, Space, type LucideIcon } from 'lucide-react';
import { cn } from './cn';

const GLYPHS: Record<string, LucideIcon> = {
  '⌃': ChevronUp,
  '⌥': Option,
  '⇧': ArrowBigUp,
  '⌘': Command,
  '↵': CornerDownLeft,
  '⇥': ArrowRightToLine,
  '␣': Space,
  '↑': ArrowUp,
  '↓': ArrowDown,
  '←': ArrowLeft,
  '→': ArrowRight,
};
const KEY_GLYPH = /([⌃⌥⇧⌘↵⇥␣↑↓←→])/;

// Unicode key glyphs have different font metrics; one icon family keeps their size and stroke consistent.
export function ShortcutHint({ value, className }: { value: string; className?: string }) {
  return (
    <span className={cn('inline-flex items-center font-sans text-2 leading-none', className)}>
      <span className="sr-only">{value}</span>
      <span aria-hidden="true" className="inline-flex items-center gap-0.5">
        {value.split(KEY_GLYPH).filter(Boolean).map((part, i) => {
          const Glyph = GLYPHS[part];
          return Glyph
            ? <Glyph key={i} className="size-icon shrink-0" strokeWidth={2} />
            : <span key={i} className="inline-flex h-icon items-center">{part}</span>;
        })}
      </span>
    </span>
  );
}

// Keep the original glyph in the line once, so selection, quoting and assistive tech get the literal shortcut.
export function InlineShortcutHint({ value }: { value: string }) {
  return value.split(KEY_GLYPH).map((part, i) => {
    const Glyph = GLYPHS[part];
    return Glyph ? (
      <span key={i} className="inline-shortcut-glyph relative inline-block text-center">
        <span className="opacity-0">{part}</span>
        <Glyph aria-hidden="true" className="pointer-events-none absolute inset-0 m-auto" strokeWidth={2} />
      </span>
    ) : part;
  });
}
