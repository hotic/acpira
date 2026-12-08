import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';

// Workspace row and view header `icon` names are checked against Rust `ROW_ICONS` (acpira-shared/src/plugins.rs)
// and drawn from the page's `ROW_ICONS` (packages/ui/plugins/WorkspaceRows.tsx): keep both lists identical.
const root = fileURLToPath(new URL('..', import.meta.url));
const names = (text: string) => [...text.matchAll(/'([\w-]+)'|"([\w-]+)"|\b([a-z]+):/g)].map(m => m[1] ?? m[2] ?? m[3]).sort();
const rust = /pub const ROW_ICONS: &\[&str\] = &\[([\s\S]*?)\];/.exec(readFileSync(join(root, 'rust/crates/acpira-shared/src/plugins.rs'), 'utf8'))?.[1] ?? '';
const page = /export const ROW_ICONS: Record<string, LucideIcon> = \{([\s\S]*?)\};/.exec(readFileSync(join(root, 'packages/ui/plugins/WorkspaceRows.tsx'), 'utf8'))?.[1] ?? '';

describe('plugin row icons', () => {
  it('are the same on both sides', () => {
    const fromRust = [...rust.matchAll(/"([\w-]+)"/g)].map(m => m[1]).sort();
    expect(fromRust.length).toBeGreaterThan(15);
    expect(names(page)).toEqual(fromRust);
  });
});
