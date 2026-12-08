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

// Unicode key glyphs have different font metrics; one icon family keeps their size and stroke consistent.
export function ShortcutHint({ value, className }: { value: string; className?: string }) {
  return (
    <span className={cn('inline-flex items-center font-sans text-2 leading-none', className)}>
      <span className="sr-only">{value}</span>
      <span aria-hidden="true" className="inline-flex items-center gap-0.5">
        {value.split(/([⌃⌥⇧⌘↵⇥␣↑↓←→])/).filter(Boolean).map((part, i) => {
          const Glyph = GLYPHS[part];
          return Glyph
            ? <Glyph key={i} className="size-3.5 shrink-0" strokeWidth={2} />
            : <span key={i} className="inline-flex h-3.5 items-center">{part}</span>;
        })}
      </span>
    </span>
  );
}
