// Branch detach glyph on Lucide's 24-unit grid: keeps GitBranch's left trunk (x=6, bottom node r=3) and 18-unit
// vertical span while separating the curved offshoot into an outward arrow so it reads as detaching from the branch.
export function BranchDetachIcon({ className, strokeWidth = 1.5 }: { className?: string; strokeWidth?: number }) {
  return (
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={strokeWidth}
      strokeLinecap="round" strokeLinejoin="round" aria-hidden="true" className={className}>
      <path d="M6 3v12" />
      <circle cx="6" cy="18" r="3" />
      <path d="M10.5 12A7.5 7.5 0 0 1 17 6h3.5" />
      <path d="M17.5 3 20.5 6l-3 3" />
    </svg>
  );
}
