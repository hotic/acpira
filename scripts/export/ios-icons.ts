// Writes the lucide icons the webview imports as Swift data for the iOS app: `pnpm exec tsx scripts/export/ios-icons.ts`.
// The app draws them with the same geometry and stroke rules lucide-react uses (24-unit box, round caps and joins),
// so icons match the webview exactly. test/ios-icons.test.ts fails when the committed file drifts from the imports.
import { readdirSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { dirname, join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { OWN_BRANDS } from '../../packages/shared/models';

// A connected CLI can report only a display label; native relays use the same primary vendor as agentBrand().
export const agentBrands = Object.fromEntries(Object.entries(OWN_BRANDS).map(([cli, [brand]]) => [cli, brand]));

const root = fileURLToPath(new URL('../..', import.meta.url));
export const IOS_ICONS_FILE = join(root, 'apps/ios/Packages/AcpiraKit/Sources/AcpiraDesign/LucideIcons.generated.swift');
export const IOS_MARKS_FILE = join(root, 'apps/ios/Packages/AcpiraKit/Sources/AcpiraDesign/Marks.generated.swift');

// Icons the iOS / Android layouts need beyond what the webview imports. The second line: mode and access glyphs the
// webview now draws itself (ui/chat/modeGlyphs), still lucide on the phones
const EXTRA = ['ArrowDown', 'Asterisk', 'CirclePause', 'Menu', 'Mic', 'Camera', 'Maximize2', 'Minimize2',
  'CircleDashed', 'Code', 'FolderPen', 'Infinity', 'MessageCircleQuestionMark', 'ShieldCheck', 'ShieldEllipsis', 'ShieldHalf', 'ShieldOff'];

export type Attrs = Record<string, string | number>;
export type IconNode = [string, Attrs][];

/** PascalCase names imported from lucide-react anywhere under packages/ui */
export function importedIcons(): string[] {
  const names = new Set<string>(EXTRA);
  const walk = (dir: string) => {
    for (const entry of readdirSync(dir)) {
      const path = join(dir, entry);
      if (statSync(path).isDirectory()) walk(path);
      else if (/\.tsx?$/.test(entry)) {
        for (const m of readFileSync(path, 'utf8').matchAll(/import\s*\{([^}]+)\}\s*from\s*'lucide-react'/g)) {
          for (const part of m[1]!.split(',')) {
            const name = part.trim().replace(/^type\s+/, '').split(/\s+as\s+/)[0]!.trim();
            if (name && !/^Lucide|Props$/.test(name)) names.add(name);
          }
        }
      }
    }
  };
  walk(join(root, 'packages/ui'));
  return [...names].sort();
}

/** lucide-react's export map: PascalCase name → icon module file */
function exportMap(): Map<string, string> {
  const require = createRequire(import.meta.url);
  const entry = require.resolve('lucide-react').replace(/cjs\/lucide-react\.js$/, 'esm/lucide-react.mjs');
  const dir = dirname(entry);
  const out = new Map<string, string>();
  for (const m of readFileSync(entry, 'utf8').matchAll(/export \{([^}]+)\} from '(\.\/icons\/[^']+)'/g)) {
    for (const part of m[1]!.split(',')) {
      const alias = part.trim().split(/\s+as\s+/)[1]?.trim();
      if (alias) out.set(alias, join(dir, m[2]!));
    }
  }
  return out;
}

// Swift keywords among lucide names (Import, Repeat …) take backticks
const KEYWORDS = new Set(['import', 'repeat', 'return', 'switch', 'case', 'default', 'in', 'is', 'as', 'func', 'let', 'var', 'class', 'struct', 'enum', 'protocol', 'extension', 'if', 'else', 'for', 'while', 'do', 'try', 'throw', 'catch', 'defer', 'guard', 'where', 'break', 'continue', 'self', 'super', 'init', 'operator', 'public', 'private', 'internal', 'static']);
const camel = (pascal: string) => pascal[0]!.toLowerCase() + pascal.slice(1);
const swiftId = (pascal: string) => KEYWORDS.has(camel(pascal)) ? `\`${camel(pascal)}\`` : camel(pascal);
const num = (v: string | number | undefined) => `${Number(v ?? 0)}`;
const points = (v: string | number | undefined) => `[${String(v ?? '').trim().split(/[\s,]+/).map(num).join(', ')}]`;

/** One lucide node as a Swift `IconElement` literal */
function element([tag, a]: [string, Attrs]): string {
  switch (tag) {
    case 'path': return `.path(${JSON.stringify(a.d)})`;
    case 'circle': return `.circle(cx: ${num(a.cx)}, cy: ${num(a.cy)}, r: ${num(a.r)})`;
    case 'ellipse': return `.ellipse(cx: ${num(a.cx)}, cy: ${num(a.cy)}, rx: ${num(a.rx)}, ry: ${num(a.ry)})`;
    case 'rect': return `.rect(x: ${num(a.x)}, y: ${num(a.y)}, width: ${num(a.width)}, height: ${num(a.height)}, rx: ${num(a.rx ?? a.ry)})`;
    case 'line': return `.line(x1: ${num(a.x1)}, y1: ${num(a.y1)}, x2: ${num(a.x2)}, y2: ${num(a.y2)})`;
    case 'polyline': return `.polyline(${points(a.points)})`;
    case 'polygon': return `.polygon(${points(a.points)})`;
    default: throw new Error(`unsupported lucide element <${tag}>`);
  }
}

/** Parse the static `__iconNode` array directly from a lucide-react icon module to avoid hundreds of dynamic imports. */
function parseIconNode(file: string): IconNode | undefined {
  const src = readFileSync(file, 'utf8');
  const match = src.match(/const __iconNode = (\[[\s\S]*?\n\]);/);
  if (!match) return undefined;
  // Convert JS object-literal keys (`d:`, `cx:`, `key:`) to strict JSON keys so JSON.parse handles it safely.
  const json = match[1]!.replace(/([{,]\s*)([A-Za-z_]\w*)\s*:/g, '$1"$2":');
  try {
    return JSON.parse(json) as IconNode;
  } catch {
    return undefined;
  }
}

/** Every imported icon's lucide node list, by PascalCase name (also read by scripts/export/android-icons.ts) */
export async function lucideNodes(): Promise<[string, IconNode][]> {
  const map = exportMap();
  const out: [string, IconNode][] = [];
  for (const name of importedIcons()) {
    const file = map.get(name);
    if (!file) throw new Error(`lucide-react has no icon ${name}`);
    const parsed = parseIconNode(file);
    if (parsed) {
      out.push([name, parsed]);
    } else {
      const mod = await import(pathToFileURL(file).href) as { __iconNode: IconNode };
      out.push([name, mod.__iconNode]);
    }
  }
  return out;
}

export async function iosIconsSwift(): Promise<string> {
  const cases: string[] = [];
  const bodies: string[] = [];
  for (const [name, node] of await lucideNodes()) {
    const id = swiftId(name);
    cases.push(`  case ${id}`);
    bodies.push(`    case .${id}: [${node.map(element).join(', ')}]`);
  }
  return [
    '// Generated by scripts/export/ios-icons.ts from lucide-react; do not edit.',
    '// The lucide icons the webview imports, as geometry in lucide\'s 24-unit box.',
    '',
    'public enum LucideIcon: String, CaseIterable, Sendable {',
    ...cases,
    '}',
    '',
    'extension LucideIcon {',
    '  /// The icon\'s elements, drawn in order',
    '  public var elements: [IconElement] {',
    '    switch self {',
    ...bodies,
    '    }',
    '  }',
    '}',
    '',
  ].join('\n');
}

/** A `{ key: [...] }` / `{ key: 'value' }` object literal of a source file, read as text (the modules import webview code) */
function literalAfter(source: string, marker: string): string {
  const at = source.indexOf(marker);
  if (at < 0) throw new Error(`missing ${marker}`);
  const start = source.indexOf('{', at);
  return source.slice(start, source.indexOf('\n};', start) + 2);
}

/**
 * The vendor marks (chrome/marks.tsx, filled 24-unit paths), their aliases, the model-name → brand rules
 * (shared/models.ts `BRAND`) and the vendors' colours (`BRAND_COLOR`, `BRAND_LAYERS`) as Swift data
 */
/** The vendor marks (filled 24-unit paths) and their aliases from chrome/marks.tsx (also read by android-icons.ts) */
export function vendorMarks(): { paths: Record<string, string[]>; alias: Record<string, string> } {
  const marks = readFileSync(join(root, 'packages/ui/chrome/marks.tsx'), 'utf8');
  const paths: Record<string, string[]> = {};
  for (const m of literalAfter(marks, 'const MARKS').matchAll(/^\s{2}(\w+): \[([\s\S]*?)^\s{2}\],/gm)) {
    paths[m[1]!] = [...m[2]!.matchAll(/'([^']+)'/g)].map(p => p[1]!);
  }
  const alias: Record<string, string> = {};
  for (const m of literalAfter(marks, 'const MARK_ALIAS').matchAll(/^\s{2}(\w+): '(\w+)',/gm)) alias[m[1]!] = m[2]!;
  return { paths, alias };
}

/** shared/models.ts `BRAND`: model family pattern (a regex source, run on the lowercased name) → brand key, in order */
export function brandRules(): [string, string][] {
  const models = readFileSync(join(root, 'packages/shared/models.ts'), 'utf8');
  const brandAt = models.indexOf('const BRAND');
  const brandBlock = models.slice(brandAt, models.indexOf('\n];', brandAt));
  return [...brandBlock.matchAll(/^\s{2}\[\/(.+)\/, '(\w+)'\],/gm)].map(m => [m[1]!, m[2]!]);
}

/** shared/models.ts `BRAND_COLOR`: a vendor's own colour by brand key, as six hex digits (also read by android-icons.ts) */
export function brandColors(): Record<string, string> {
  const models = readFileSync(join(root, 'packages/shared/models.ts'), 'utf8');
  const colorAt = models.indexOf('const BRAND_COLOR');
  const out: Record<string, string> = {};
  for (const m of models.slice(colorAt, models.indexOf('\n};', colorAt)).matchAll(/(\w+): '#([0-9A-Fa-f]{6})'/g)) out[m[1]!] = m[2]!.toLowerCase();
  return out;
}

export function iosMarksSwift(): string {
  const { paths, alias: aliases } = vendorMarks();
  const entries = Object.entries(paths).map(([key, list]) => `    ${JSON.stringify(key)}: [${list.map(p => JSON.stringify(p)).join(', ')}],`);
  const alias = Object.entries(aliases).map(([key, to]) => `    ${JSON.stringify(key)}: ${JSON.stringify(to)},`);
  const models = readFileSync(join(root, 'packages/shared/models.ts'), 'utf8');
  const brands = brandRules().map(([pattern, brand]) => `    (#"${pattern}"#, ${JSON.stringify(brand)}),`);
  const colors = Object.entries(brandColors()).map(([brand, hex]) => `    ${JSON.stringify(brand)}: 0x${hex},`);
  const layerAt = models.indexOf('const BRAND_LAYERS');
  const layerBlock = models.slice(layerAt, models.indexOf('\n};', layerAt));
  const layers = [...layerBlock.matchAll(/^\s{2}(\w+): \[([\s\S]*?)^\s{2}\],/gm)].map(m => {
    const washes = [...m[2]!.matchAll(/from: \[([\d.]+), ([\d.]+)\], to: \[([\d.]+), ([\d.]+)\], color: '#([0-9A-Fa-f]{6})', fade: ([\d.]+)/g)]
      .map(w => `(from: (${w[1]}, ${w[2]}), to: (${w[3]}, ${w[4]}), color: 0x${w[5]!.toLowerCase()}, fade: ${w[6]})`);
    return `    ${JSON.stringify(m[1])}: [${washes.join(', ')}],`;
  });
  if (!entries.length || !alias.length || !brands.length || !colors.length || !layers.length) throw new Error('marks / brands / colours not found');
  return [
    '// Generated by scripts/export/ios-icons.ts from chrome/marks.tsx and shared/models.ts; do not edit.',
    '',
    'public enum VendorMarks {',
    '  /// Filled paths in a 24-unit box, even-odd',
    '  public static let paths: [String: [String]] = [',
    ...entries,
    '  ]',
    '',
    '  /// Keys that borrow another vendor\'s logo',
    '  public static let alias: [String: String] = [',
    ...alias,
    '  ]',
    '',
    '  /// Model family → brand key, first match wins (patterns run on the lowercased name)',
    '  public static let brands: [(pattern: String, brand: String)] = [',
    ...brands,
    '  ]',
    '',
    '  /// Primary model vendor by CLI, for labels without a vendor',
    '  public static let agentBrands: [String: String] = [',
    ...Object.entries(agentBrands).map(([id, brand]) => `    ${JSON.stringify(id)}: ${JSON.stringify(brand)},`),
    '  ]',
    '',
    '  /// A vendor\'s own colour (shared/models.ts `BRAND_COLOR`); absent: the mark keeps the neutral ink',
    '  public static let colors: [String: UInt32] = [',
    ...colors,
    '  ]',
    '',
    '  /// A colour logo\'s washes over its base colour, on the 24 grid (shared/models.ts `BRAND_LAYERS`)',
    '  public static let layers: [String: [(from: (Double, Double), to: (Double, Double), color: UInt32, fade: Double)]] = [',
    ...layers,
    '  ]',
    '}',
    '',
  ].join('\n');
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) {
  writeFileSync(IOS_ICONS_FILE, await iosIconsSwift());
  writeFileSync(IOS_MARKS_FILE, iosMarksSwift());
}
