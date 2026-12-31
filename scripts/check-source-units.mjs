import { execFileSync } from 'node:child_process';
import { lstatSync, readFileSync, readdirSync, realpathSync } from 'node:fs';
import { extname, join, relative, resolve, sep } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const ROOT = fileURLToPath(new URL('..', import.meta.url));
export const LIMIT = 1000;

const JS = 'class_declaration class function_declaration generator_function_declaration function_expression generator_function arrow_function method_definition';
const TS = `${JS} abstract_class_declaration interface_declaration enum_declaration type_alias_declaration function_signature method_signature abstract_method_signature`;
const C = 'struct_specifier union_specifier enum_specifier function_definition';
const grammars = [
  ['rust', 'rs', 'struct_item union_item enum_item trait_item type_item impl_item function_item macro_definition'],
  ['kotlin', 'kt kts', ''],
  ['swift', 'swift', 'class_declaration protocol_declaration typealias_declaration function_declaration protocol_function_declaration init_declaration deinit_declaration subscript_declaration'],
  ['typescript', 'ts mts cts', TS],
  ['tsx', 'tsx jsx', TS],
  ['javascript', 'js mjs cjs', JS],
  ['arkts', 'ets', `${TS} struct_declaration`],
  ['python', 'py', 'class_definition function_definition'],
  ['bash', 'sh bash', 'function_definition'],
  ['powershell', 'ps1 psm1', 'class_statement enum_statement function_statement class_method_definition'],
  ['java', 'java', 'class_declaration enum_declaration interface_declaration record_declaration annotation_type_declaration method_declaration constructor_declaration'],
  ['c', 'c', C],
  ['cpp', 'cc cpp cxx h hh hpp hxx', `${C} class_specifier`],
  ['objc', 'm mm', `${C} class_interface class_implementation protocol_declaration method_definition`],
  ['c_sharp', 'cs', 'class_declaration struct_declaration interface_declaration enum_declaration record_declaration method_declaration constructor_declaration'],
  ['go', 'go', 'type_spec function_declaration method_declaration'],
];
const byExtension = new Map(grammars.flatMap(([language, extensions, kinds]) => {
  const spec = { language, kinds: new Set(kinds.split(' ')) };
  return extensions.split(' ').map(ext => [`.${ext}`, spec]);
}));

const buildDirs = new Set(['node_modules', 'target', 'dist', 'build', 'oh_modules']);
const grammarAssets = {
  arkts: 'tree-sitter-arkts/tree-sitter-arkts.wasm',
  // The Swift grammar in the general pack predates noncopyable types and typed throws.
  swift: '@lumis-sh/wasm-swift/tree-sitter-swift.wasm',
  powershell: '@lumis-sh/wasm-powershell/tree-sitter-powershell.wasm',
};
const repoPath = path => relative(ROOT, path).split(sep).join('/');
const sourceExtension = file => extname(file).toLowerCase();
// Only build products, generated FFI, crates kept as upstream wrote them and bundled third-party runtimes are outside the
// source gate.
const generated = /^(?:rust\/patches\/|apps\/android\/net\/|apps\/ios\/Packages\/AcpiraKit\/Artifacts\/|apps\/harmony\/entry\/src\/main\/ets\/generated\/)|\/Resources\/web\//;

function worktreeFiles() {
  let listed;
  try {
    listed = execFileSync('git', ['ls-files', '-z', '--cached', '--others', '--exclude-standard'], {
      cwd: ROOT, encoding: 'utf8', maxBuffer: 64 * 1024 * 1024, stdio: ['ignore', 'pipe', 'ignore'],
    });
  } catch {
    // A tree copied without .git (git archive, a synced mirror) has no index to ask: walk it, minus build output
    return [...walk(ROOT)];
  }
  return [...new Set(listed.split('\0').filter(Boolean))].map(file => join(ROOT, file));
}

function* walk(path) {
  const stat = lstatSync(path);
  if (stat.isFile()) yield path;
  else if (stat.isDirectory() && !generated.test(`${repoPath(path)}/`)) {
    for (const entry of readdirSync(path, { withFileTypes: true })) {
      // A dotfile can still be a build script. Skip hidden directories, not source files.
      const child = join(path, entry.name);
      if (entry.isDirectory() && !entry.name.startsWith('.') && !buildDirs.has(entry.name)) yield* walk(child);
      else if (entry.isFile()) yield child;
    }
  }
}

let runtime;
const languages = new Map();

async function parserFor(language) {
  // Native builds with no candidate file never need to load a grammar. Use the same WASM on all host platforms.
  runtime ??= import('web-tree-sitter').then(async binding => {
    await binding.Parser.init();
    return binding;
  });
  const { Parser, Language } = await runtime;
  if (!languages.has(language)) {
    const wasm = grammarAssets[language] ?? `tree-sitter-wasms/out/tree-sitter-${language}.wasm`;
    languages.set(language, Language.load(fileURLToPath(import.meta.resolve(wasm))));
  }
  const grammar = await languages.get(language);
  const parser = new Parser();
  parser.setLanguage(grammar);
  return parser;
}

const definitionWrappers = new Set(['export_statement', 'decorated_definition', 'ambient_declaration', 'template_declaration']);
const swiftTypeKinds = new Set(['class', 'struct', 'enum', 'actor', 'extension']);

function definitionStart(node) {
  let outer = node;
  while (outer.parent && definitionWrappers.has(outer.parent.type)) outer = outer.parent;
  let start = outer.startPosition.row;
  // Rust attaches attributes as siblings, unlike Kotlin and Swift modifiers. Comments can sit between them.
  if (outer.type.endsWith('_item') || outer.type === 'macro_definition') {
    for (let prev = outer.previousNamedSibling; prev; prev = prev.previousNamedSibling) {
      if (prev.type === 'attribute_item') start = prev.startPosition.row;
      else if (prev.type !== 'line_comment' && prev.type !== 'block_comment') break;
    }
  }
  return start;
}

function label(node, language) {
  if (node.type === 'impl_item') {
    const subject = node.childForFieldName('type')?.text;
    const trait = node.childForFieldName('trait')?.text;
    return `impl${trait ? ` ${trait} for` : ''}${subject ? ` ${subject}` : ''}`;
  }
  const name = node.childForFieldName('name') ?? node.namedChildren.find(child => /^(?:type_identifier|simple_identifier|simple_name|function_name)$/.test(child.type));
  const kind = (language === 'swift' && node.type === 'class_declaration' ? node.children.find(child => swiftTypeKinds.has(child.type))?.type : undefined)
    ?? node.type.replace(/_(?:item|declaration|definition|expression|specifier|statement|signature)$/, '').replaceAll('_', ' ');
  return name ? `${kind} ${name.text}` : kind;
}

const kotlinKinds = new Map(Object.entries({
  CLASS: 'class', OBJECT_DECLARATION: 'object', TYPEALIAS: 'typealias', FUN: 'function',
  SECONDARY_CONSTRUCTOR: 'constructor', ERROR_ELEMENT: 'unparsed region',
}));
const kotlinTrivia = new Set(['WHITE_SPACE', 'EOL_COMMENT', 'BLOCK_COMMENT', 'DOC_COMMENT']);
let kotlinParser;

async function kotlinUnits(text, script) {
  // Tree-sitter's Kotlin grammar can end a class before a constructor on the next line. Use a Kotlin syntax parser.
  kotlinParser ??= import('kotlin-parser/wasm');
  const { parseFile, parseScript } = await kotlinParser;
  const nodes = [JSON.parse(script ? parseScript(text) : parseFile(text))];
  const lineStarts = [0];
  for (let i = text.indexOf('\n'); i !== -1; i = text.indexOf('\n', i + 1)) lineStarts.push(i + 1);
  const rowAt = offset => {
    let lo = 0;
    let hi = lineStarts.length;
    while (lo + 1 < hi) {
      const mid = Math.floor((lo + hi) / 2);
      if (lineStarts[mid] <= offset) lo = mid;
      else hi = mid;
    }
    return lo;
  };
  const violations = [];
  while (nodes.length) {
    const { kind, children, start, end } = nodes.pop();
    const label = kotlinKinds.get(kind);
    if (label && rowAt(end - 1) - rowAt(start) >= LIMIT) {
      // The Kotlin parser attaches outer comments to their declaration; they are not part of its size.
      const first = children.find(child => !kotlinTrivia.has(child.kind));
      const last = children.findLast(child => !kotlinTrivia.has(child.kind));
      const row = rowAt(first?.start ?? start);
      const lines = rowAt((last?.end ?? end) - 1) - row + 1;
      const identifier = children.find(child => child.kind === 'IDENTIFIER');
      if (lines > LIMIT) {
        const name = identifier && kind !== 'ERROR_ELEMENT' ? `${label} ${text.slice(identifier.start, identifier.end)}` : label;
        violations.push({ line: row + 1, name, lines });
      }
    }
    for (let i = children.length - 1; i >= 0; i--) nodes.push(children[i]);
  }
  return violations;
}

export async function oversizedUnits(file, source) {
  const extension = sourceExtension(file);
  const spec = byExtension.get(extension);
  if (!spec) return [];
  const text = source.replace(/\r\n?/g, '\n');
  if (text.split('\n', LIMIT + 2).length <= LIMIT + Number(text.endsWith('\n'))) return [];
  if (spec.language === 'kotlin') return kotlinUnits(text, extension === '.kts');
  const parser = await parserFor(spec.language);
  try {
    const tree = parser.parse(text);
    if (!tree) throw new Error(`could not parse ${file}`);
    try {
      const violations = [];
      const nodes = [tree.rootNode];
      while (nodes.length) {
        const node = nodes.pop();
        const end = node.endPosition;
        const endLine = end.row + Number(end.column > 0);
        if (spec.kinds.has(node.type) || node.isError) {
          const start = definitionStart(node);
          const lines = endLine - start;
          if (lines > LIMIT) {
            const name = node.isError ? 'unparsed region' : label(node, spec.language).replace(/\s+/g, ' ').slice(0, 100);
            violations.push({ line: start + 1, name, lines });
          }
        }
        if (endLine - node.startPosition.row <= LIMIT) continue;
        for (let i = node.namedChildCount - 1; i >= 0; i--) nodes.push(node.namedChild(i));
      }
      return violations;
    } finally {
      tree.delete();
    }
  } finally {
    parser.delete();
  }
}

export async function checkSourceUnits(paths = []) {
  const files = paths.length ? paths.flatMap(path => [...walk(realpathSync(resolve(path)))]) : worktreeFiles();
  const errors = [];
  for (const path of [...new Set(files)].sort()) {
    const file = repoPath(path);
    if (!byExtension.has(sourceExtension(file)) || generated.test(file) || !lstatSync(path, { throwIfNoEntry: false })?.isFile()) continue;
    for (const { line, name, lines } of await oversizedUnits(file, readFileSync(path, 'utf8'))) {
      errors.push(`${file}:${line}: error: ${name} spans ${lines} lines (max ${LIMIT}); split it by responsibility`);
    }
  }
  return errors;
}

export async function sourceUnitBuildStart() {
  const errors = await checkSourceUnits();
  if (errors.length) throw new Error(errors.join('\n'));
}

// argv keeps the launch spelling, whereas Node resolves links for an ES module's URL.
if (process.argv[1] && lstatSync(process.argv[1], { throwIfNoEntry: false })
  && import.meta.url === pathToFileURL(realpathSync(process.argv[1])).href) {
  try {
    const errors = await checkSourceUnits(process.argv.slice(2));
    if (errors.length) {
      console.error(errors.join('\n'));
      process.exitCode = 1;
    }
  } catch (error) {
    console.error(`Source-unit check failed: ${error.message}`);
    if (error.code === 'ERR_MODULE_NOT_FOUND') console.error('Run pnpm install in the repository root to install the source parsers.');
    process.exitCode = 1;
  }
}
