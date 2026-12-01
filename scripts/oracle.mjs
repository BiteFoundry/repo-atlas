#!/usr/bin/env node
// Compare workspace direct calls in rustc MIR with the edges in atlas.json.
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';

const USAGE = [
  '사용법: node scripts/oracle.mjs <Cargo 워크스페이스> <atlas.json> [--known-missing <파일>]',
  '  atlas.json의 index에 있는 Cargo feature 설정을 사용한다.',
  '  --known-missing <파일>  알려진 누락 목록 (호출자와 피호출자의 지도 ID, 줄마다 이유)',
  '종료 코드: 0 새 누락 없음, 1 새 누락 있음, 2 오류',
].join('\n');

const readJson = file => JSON.parse(fs.readFileSync(file, 'utf8').replace(/^\uFEFF/, ''));
const normalize = name => name.replace(/\br#/gu, '');
const tail = name => name.split('::').at(-1);
const pairKey = (from, to) => JSON.stringify([from, to]);
const IDENT = '[_\\p{ID_Start}][\\p{ID_Continue}]*';
const RUST_PATH = new RegExp('^' + IDENT + '(?:::' + IDENT + ')*$', 'u');
const DEF_NAME = new RegExp('(?:^|::)(' + IDENT + ')$', 'u');
const LIB_KINDS = new Set(['lib', 'rlib', 'dylib', 'cdylib', 'staticlib', 'proc-macro']);

function parseArgs(args) {
  const options = { paths: [] };
  for (let i = 0; i < args.length; i++) {
    const arg = args[i];
    if (arg === '-h' || arg === '--help') {
      console.log(USAGE);
      return null;
    }
    if (arg === '--known-missing' && args[i + 1] && !args[i + 1].startsWith('-')) {
      options.knownMissing = args[++i];
    } else if (arg.startsWith('-')) {
      throw new Error('모르는 인자 또는 값이 없음: ' + arg + '\n' + USAGE);
    } else {
      options.paths.push(arg);
    }
  }
  if (options.paths.length !== 2) throw new Error(USAGE);
  return options;
}

function cargo(args, cwd, env) {
  const run = spawnSync('cargo', args, {
    cwd, env, encoding: 'utf8', maxBuffer: 64 * 1024 * 1024, windowsHide: true,
  });
  if (run.error) throw run.error;
  if (run.status !== 0) {
    throw new Error('cargo ' + args.join(' ') + '\n' + (run.stderr + run.stdout).trimEnd());
  }
  return run.stdout;
}

function* compile(workspace, settings, index) {
  const env = { ...process.env, RUSTC_BOOTSTRAP: '1', CARGO_RESOLVER_FEATURE_UNIFICATION: 'workspace' };
  const lock = fs.existsSync(path.join(workspace, 'Cargo.lock')) ? ['--locked'] : [];
  const featureFlags = settings.allFeatures ? ['--all-features'] : [
    ...(settings.noDefaultFeatures ? ['--no-default-features'] : []),
    ...(settings.features?.length ? ['--features', settings.features.join(',')] : []),
  ];
  const metadata = JSON.parse(cargo(['metadata', '--format-version', '1', '--no-deps'], workspace, env));
  const graph = JSON.parse(cargo([
    'check', '--workspace', '--lib', '--bins', '-Zunstable-options', '--unit-graph', ...lock, ...featureFlags,
  ], workspace, env));
  const targets = [];
  for (const i of graph.roots) {
    const unit = graph.units[i];
    const target = unit.target;
    const pkg = metadata.packages.find(p => p.id === unit.pkg_id);
    const isLib = target.kind.some(kind => LIB_KINDS.has(kind));
    if (!isLib && !target.kind.includes('bin')) continue;
    const name = target.name.replaceAll('-', '_');
    const selected = isLib ? ['--lib'] : ['--bin', target.name];
    const features = unit.features.filter(f => f !== 'default' || settings.noDefaultFeatures);
    for (const arg of settings.features ?? []) {
      const [dep, feature] = arg.split('/');
      if (feature && pkg.dependencies.some(d => (d.rename ?? d.name) === dep)) features.push(arg);
    }
    const args = [
      '-Zfeature-unification', ...lock, '-p', pkg.name, ...selected,
      ...(unit.platform ? ['--target', unit.platform] : []),
      ...(settings.noDefaultFeatures ? ['--no-default-features'] : []),
      ...(features.length ? ['--features', [...new Set(features)].join(',')] : []),
    ];
    const platform = unit.platform ? [path.basename(unit.platform, '.json')] : [];
    const doc = path.join(metadata.target_directory, ...platform, 'doc', name + '.json');
    cargo(['rustdoc', ...args, '--', '-Z', 'unstable-options', '--output-format', 'json',
      '--document-private-items', '--document-hidden-items'], workspace, env);
    const context = index.addDoc(readJson(doc));
    targets.push({ pkg, name, kind: isLib ? 'lib' : 'bin', args, context });
  }
  index.finish();
  // Name the MIR file here: rustc's default name carries a hash that differs by platform and target kind.
  const out = path.join(metadata.target_directory, 'oracle-mir');
  fs.mkdirSync(out, { recursive: true });
  for (const { pkg, name, kind, args, context } of targets) {
    const file = path.join(out, [pkg.name, kind, name].join('-') + '.mir');
    cargo(['rustc', ...args, '--', '--emit=mir=' + file, '-Zmir-include-spans=yes', '-Ztrim-diagnostic-paths=no'],
      workspace, env);
    yield { file, context };
  }
}

function add(map, key, value) {
  if (!map.has(key)) map.set(key, new Set());
  map.get(key).add(value);
}

function one(set) {
  return set?.size === 1 ? set.values().next().value : undefined;
}

function docArgType(type) {
  if (type.primitive || type.generic) return type.primitive ?? type.generic;
  const ref = type.borrowed_ref;
  if (ref) {
    const inner = docArgType(ref.type);
    return inner === undefined ? undefined : '&' + (ref.is_mutable ? 'mut ' : '') + inner;
  }
  const resolved = type.resolved_path;
  if (!resolved) return undefined;
  const args = docTraitArgs(resolved.args);
  return args === undefined ? undefined : resolved.path + (args ? '<' + args + '>' : '');
}

function docTraitArgs(args) {
  if (!args) return '';
  if (!args.angle_bracketed) return undefined;
  const written = args.angle_bracketed.args.map(arg => arg.lifetime ?? (arg.type && docArgType(arg.type)));
  return written.includes(undefined) ? undefined : written.join(',');
}

// Match the shapes in MIR, where regions are erased and paths may be shortened.
function traitArgKey(args) {
  const tokens = /("(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])')|'[\p{ID_Continue}]+\s*,?|(?:(?:r#)?[\p{ID_Continue}]+\s*::\s*)*(?:r#)?([\p{ID_Continue}]+)|([^\s])/gu;
  return [...args.matchAll(tokens)].map(([, literal, name, punct]) => literal ?? name ?? punct)
    .filter(token => token !== undefined).join(' ');
}

function sourcePath(workspace, filename) {
  const relative = path.relative(workspace, path.resolve(workspace, filename.replaceAll('\\', '/')));
  if (relative === '..' || relative.startsWith('..' + path.sep) || path.isAbsolute(relative)) return undefined;
  return relative.split(path.sep).join('/');
}

function fnPattern(name) {
  return new RegExp('(?:^|[^\\p{ID_Continue}])fn\\s+(?:r#)?' + name + '(?![\\p{ID_Continue}])', 'u');
}

function makeIndex(workspace, functions) {
  const lines = new Map();
  const source = file => {
    if (!lines.has(file)) {
      const full = path.join(workspace, file);
      lines.set(file, fs.existsSync(full) ? fs.readFileSync(full, 'utf8').split(/\r?\n/) : []);
    }
    return lines.get(file);
  };
  const functionsAt = new Map();
  const ranges = new Map();
  const mapped = [];
  const rustdocFunctions = new Set();
  const symbols = new Map(), types = new Map(), traits = new Set();
  const impls = new Map(), looseImpls = new Map(), implArgs = new Map(), defaults = new Map();
  const aliases = new Map(), roots = new Set();
  const at = (file, line, name) => file + ':' + line + ':' + name;

  for (const fn of functions) {
    const file = sourcePath(workspace, fn.file);
    const name = normalize(tail(fn.name.split(' (')[0]));
    if (!file || !RUST_PATH.test(name)) continue;
    const code = (fn.code ?? '').trimEnd().split(/\r?\n/);
    const pattern = fnPattern(name);
    const offset = code.findIndex(line => pattern.test(line));
    const line = offset >= 0 && pattern.test(source(file)[fn.line + offset - 1] ?? '') ?
      fn.line + offset : fn.line;
    const fnKey = at(file, line, name);
    add(functionsAt, fnKey, fn.id);
    mapped.push({ fnKey, file, line, name, end: fn.line + code.length - 1 });
  }

  function addDoc(doc) {
    const crate = normalize(doc.index[doc.root].name);
    roots.add(crate);
    const context = { crate, symbols: new Map(), types: new Map(), modules: new Set() };
    const items = Object.entries(doc.index);
    const keys = new Map();
    const itemPath = id => doc.paths[id]?.path.map(normalize).join('::');
    function addSymbol(symbol, fnKey) {
      add(context.symbols, symbol, fnKey);
      add(symbols, symbol, fnKey);
    }
    for (const [id, item] of items) {
      const span = item.span;
      if (item.crate_id !== 0 || !item.inner.function?.has_body || !span || !item.name) continue;
      const file = sourcePath(workspace, span.filename);
      if (!file) continue;
      const name = normalize(item.name);
      const pattern = fnPattern(name);
      const [begin, startColumn] = span.begin, [end, endColumn] = span.end;
      const text = source(file);
      for (let line = begin; line <= end && line <= text.length; line++) {
        const part = Array.from(text[line - 1]).slice(
          line === begin ? startColumn - 1 : 0, line === end ? endColumn - 1 : undefined).join('');
        if (!pattern.test(part)) continue;
        const fnKey = at(file, line, name);
        keys.set(id, fnKey);
        rustdocFunctions.add(fnKey);
        add(ranges, file, { begin, end, fnKey, name, context });
        if (doc.paths[id]?.kind === 'function') addSymbol(itemPath(id), fnKey);
        break;
      }
    }
    for (const [id, info] of Object.entries(doc.paths)) {
      if (info.crate_id !== 0) continue;
      const symbol = itemPath(id);
      const [root, top] = symbol.split('::');
      if (root === crate && top) context.modules.add(top);
      if (['struct', 'enum', 'union'].includes(info.kind)) {
        add(types, symbol, symbol);
        add(context.types, symbol, symbol);
      }
      if (info.kind === 'trait') traits.add(symbol);
    }
    for (const [id, item] of items) {
      if (item.crate_id !== 0) continue;
      const impl = item.inner.impl;
      const type = itemPath(impl?.for.resolved_path?.id);
      const trait = itemPath(impl?.trait?.id);
      if (impl && type && !impl.is_negative) {
        for (const methodId of impl.items) {
          const fnKey = keys.get(String(methodId));
          if (!fnKey) continue;
          const method = normalize(doc.index[methodId].name);
          if (!impl.trait) addSymbol(type + '::' + method, fnKey);
          if (trait) {
            add(impls, [type, trait, method].join(' '), fnKey);
            add(looseImpls, [type, tail(trait), method].join(' '), fnKey);
            const args = docTraitArgs(impl.trait.args);
            implArgs.set(fnKey, { trait, self: JSON.stringify(impl.for.resolved_path.args), args });
          }
        }
      }
      if (item.inner.trait && itemPath(id)) {
        for (const methodId of item.inner.trait.items) {
          const fnKey = keys.get(String(methodId));
          if (fnKey) add(defaults, itemPath(id) + '::' + normalize(doc.index[methodId].name), fnKey);
        }
      }
      if (!item.inner.module) continue;
      const parent = itemPath(id) ?? (id === String(doc.root) ? crate : undefined);
      if (!parent) continue;
      for (const childId of item.inner.module.items) {
        const child = doc.index[childId]?.inner;
        const imported = child?.use;
        const extern = child?.extern_crate;
        if (imported && itemPath(imported.id)) {
          const destination = itemPath(imported.id);
          if (imported.is_glob) add(aliases, parent, destination);
          else add(aliases, parent + '::' + normalize(imported.name), destination);
        }
        if (extern) {
          const destination = normalize(extern.rename ?? extern.name);
          add(aliases, parent + '::' + normalize(extern.name), destination);
          add(aliases, parent + '::' + destination, destination);
        }
      }
    }
    return context;
  }

  function innermost(file, line, name, context) {
    const candidates = [...(ranges.get(file) ?? [])].filter(r =>
      r.begin <= line && line <= r.end && r.context === context);
    if (name) {
      const named = candidates.filter(r => r.name === name);
      if (named.length) return named.reduce((a, b) => a.end - a.begin <= b.end - b.begin ? a : b);
    }
    return candidates.reduce((a, b) => !a || b.end - b.begin < a.end - a.begin ? b : a, undefined);
  }

  function finish() {
    const names = new Map();
    for (const [symbol, definitions] of symbols) {
      const fnKey = one(definitions);
      if (fnKey && !names.has(fnKey)) names.set(fnKey, symbol);
    }
    for (const def of mapped) {
      if (rustdocFunctions.has(def.fnKey)) continue;
      const enclosing = [...(ranges.get(def.file) ?? [])].filter(r =>
        r.begin <= def.line && r.end >= def.end && r.fnKey !== def.fnKey);
      for (const context of new Set(enclosing.map(r => r.context))) {
        const outer = innermost(def.file, def.line, undefined, context);
        if (!outer || outer.fnKey === def.fnKey) continue;
        add(ranges, def.file, { begin: def.line, ...def, context });
        const parent = names.get(outer.fnKey);
        if (parent) {
          const symbol = parent + '::' + def.name;
          add(symbols, symbol, def.fnKey);
          add(context.symbols, symbol, def.fnKey);
          names.set(def.fnKey, symbol);
        }
      }
    }
  }
  return { addDoc, finish, innermost, functionsAt, symbols, types, traits, impls, looseImpls, implArgs, defaults, aliases, roots };
}

function stripAngles(text) {
  let result = '', depth = 0;
  for (let i = 0; i < text.length; i++) {
    const ch = text[i];
    if (ch === '<') depth++;
    else if (ch === '>' && text[i - 1] !== '-') depth--;
    else if (depth === 0) result += ch;
  }
  return result.replace(/:{3,}/g, '::').replace(/^:+|:+$/g, '').trim();
}

// Locate tokens outside MIR's generic arguments and nested types.
function topLevel(text, token) {
  let angle = 0, paren = 0, brace = 0;
  for (let i = 0; i < text.length; i++) {
    if (angle === 0 && paren === 0 && brace === 0 && text.startsWith(token, i)) return i;
    const ch = text[i];
    if (ch === '<') angle++;
    else if (ch === '>' && text[i - 1] !== '-') angle--;
    else if (ch === '(') paren++;
    else if (ch === ')') paren--;
    else if (ch === '{') brace++;
    else if (ch === '}') brace--;
  }
  return -1;
}

function lookup(table, local, query, context, index) {
  if (!RUST_PATH.test(query)) return undefined;
  const parts = query.split('::');
  const [head] = parts;
  const localPath = context.crate + '::' + query;
  if (!index.roots.has(head) || context.modules.has(head)) {
    const matches = local.get(localPath) ?? table.get(localPath);
    if (matches) return matches;
    if (!index.roots.has(head)) return undefined;
  }
  const exact = table.get(query);
  if (exact) return exact;

  // Follow rustdoc's use/extern-crate items, including module re-exports.
  const seen = new Set();
  const aliases = new Set();
  function follow(symbol) {
    if (seen.has(symbol)) return;
    seen.add(symbol);
    for (const value of table.get(symbol) ?? []) aliases.add(value);
    const segments = symbol.split('::');
    for (let i = segments.length; i > 0; i--) {
      const prefix = segments.slice(0, i).join('::');
      const remainder = segments.slice(i);
      for (const destination of index.aliases.get(prefix) ?? []) {
        // A glob can expand its own parent indefinitely. Follow each prefix only once per lookup.
        const rule = prefix + ' ' + destination;
        if (!seen.has(rule)) {
          seen.add(rule);
          follow([destination, ...remainder].join('::'));
        }
      }
    }
  }
  follow(query);
  if (aliases.size) return aliases;

  // MIR can print a shorter path than rustdoc's definition path.
  const candidates = new Set();
  for (const [symbol, values] of table) {
    if (!symbol.startsWith(head + '::') || tail(symbol) !== parts.at(-1)) continue;
    const segments = symbol.split('::');
    let i = 0;
    for (const segment of segments.slice(0, -1)) {
      if (segment === parts[i]) i++;
    }
    if (i === parts.length - 1) for (const value of values) candidates.add(value);
  }
  return candidates;
}

function resolveCallee(raw, context, index) {
  const text = normalize(raw.trim());
  const symbol = value => one(lookup(index.symbols, context.symbols, stripAngles(value), context, index));
  const type = value => one(lookup(index.types, context.types, stripAngles(value), context, index));
  const inherent = /^(?:.*::)?<impl (.+)>::([^:]+)(?:::<.*>)?$/.exec(text);
  if (inherent && !inherent[1].includes(' for ')) {
    const receiver = type(inherent[1]);
    if (receiver) return one(index.symbols.get(receiver + '::' + stripAngles(inherent[2])));
  }
  if (!text.startsWith('<')) return symbol(text);
  const close = topLevel(text.slice(1), '>::');
  if (close < 0) return undefined;
  const inside = text.slice(1, close + 1);
  const method = stripAngles(text.slice(close + 4));
  const as = topLevel(inside, ' as ');
  if (as < 0) return symbol(stripAngles(inside) + '::' + method);
  const receiver = inside.slice(0, as).trim();
  const rawTrait = inside.slice(as + 4);
  const trait = stripAngles(rawTrait);
  if (!RUST_PATH.test(trait) || receiver.startsWith('dyn ')) return undefined;
  const fnItem = /^(?:for<[^>]*> )?(?:unsafe )?(?:extern "[^"]*" )?fn\(.*\{(.+)\}$/.exec(receiver);
  if (fnItem && ['Fn', 'FnMut', 'FnOnce'].includes(tail(trait))) return symbol(fnItem[1]);
  const concrete = type(receiver.replace(/^(?:&(?:'\w+ )?(?:mut )?)+/, ''));
  if (!concrete) return undefined;
  const qualifiedTrait = index.traits.has(context.crate + '::' + trait) ? context.crate + '::' + trait : trait;
  const exact = index.impls.get([concrete, qualifiedTrait, method].join(' '));
  if (!exact && index.traits.has(qualifiedTrait)) return one(index.defaults.get(qualifiedTrait + '::' + method));
  const candidates = exact ?? index.looseImpls.get([concrete, tail(trait), method].join(' '));
  if (!candidates || candidates.size < 2) return one(candidates);
  const first = index.implArgs.get(candidates.values().next().value);
  const open = rawTrait.indexOf('<');
  const key = traitArgKey(open < 0 ? '' : rawTrait.slice(open + 1, -1));
  const matched = new Set();
  for (const candidate of candidates) {
    const impl = index.implArgs.get(candidate);
    if (impl.trait !== first.trait || impl.self !== first.self || impl.args === undefined) return undefined;
    if (traitArgKey(impl.args) === key) matched.add(candidate);
  }
  return one(matched);
}

function location(line, pattern, workspace) {
  const match = pattern.exec(line);
  if (!match) return undefined;
  const file = sourcePath(workspace, match[1]);
  return file && { file, line: Number(match[2]), column: Number(match[3]) };
}

function scanMir(mir, context, index, workspace, pairs) {
  let caller, header;
  for (const line of mir.split(/\r?\n/)) {
    if (line.startsWith('fn ')) {
      caller = undefined;
      header = normalize(line.slice(3, line.indexOf('(')));
      continue;
    }
    if (!line.startsWith(' ')) {
      if (line && !line.startsWith('//')) caller = header = undefined;
      continue;
    }
    if (header && line.includes('return place in scope 0 at ')) {
      const loc = location(line, /return place in scope 0 at (.+):(\d+):(\d+): /, workspace);
      if (loc) {
        const range = index.innermost(loc.file, loc.line, DEF_NAME.exec(header)?.[1], context);
        const id = range && one(index.functionsAt.get(range.fnKey));
        if (id) caller = { id, loc };
      }
      header = undefined;
      continue;
    }
    if (!caller || !line.includes(' -> [')) continue;
    const rhs = /^\s*[^/]\S* = (.*) -> \[/.exec(line)?.[1];
    if (!rhs || rhs.startsWith('move ') || rhs.startsWith('copy ')) continue;
    const args = topLevel(rhs, '(');
    if (args < 0) continue;
    const target = resolveCallee(rhs.slice(0, args), context, index);
    const callee = target && one(index.functionsAt.get(target));
    if (!callee) continue;
    const key = pairKey(caller.id, callee);
    if (!pairs.has(key)) {
      const site = location(line, /\/\/ scope \d+ at (.+):(\d+):(\d+): /, workspace) ?? caller.loc;
      pairs.set(key, { caller: caller.id, callee, site });
    }
  }
}

function main() {
  const options = parseArgs(process.argv.slice(2));
  if (!options) return 0;
  const [workspace, input] = options.paths.map(p => path.resolve(p));
  const data = readJson(input);
  if (data.schema !== 'repo-atlas/1' || !data.base) throw new Error('데이터 파일이 repo-atlas/1이 아님');
  const { functions, edges } = data.base;
  const existing = new Set(edges.map(edge => pairKey(edge.from, edge.to)));
  const known = new Map();
  if (options.knownMissing) {
    for (const entry of readJson(options.knownMissing)) {
      if (!entry.caller || !entry.callee || !entry.reason) throw new Error('알려진 누락 항목에 caller, callee, reason이 필요함');
      known.set(pairKey(entry.caller, entry.callee), entry.reason);
    }
  }
  const index = makeIndex(workspace, functions);
  const pairs = new Map();
  for (const { file, context } of compile(workspace, data.index ?? {}, index)) {
    scanMir(fs.readFileSync(file, 'utf8'), context, index, workspace, pairs);
  }
  const missing = [...pairs].filter(([key]) => !existing.has(key)).sort(([a], [b]) => a < b ? -1 : a > b ? 1 : 0);
  console.log('직접 호출 쌍 ' + pairs.size + ', 지도에 있음 ' + (pairs.size - missing.length) + ', 누락 ' + missing.length);
  let newMissing = 0;
  for (const [key, { caller, callee, site }] of missing) {
    const reason = known.get(key);
    if (!reason) newMissing++;
    console.log(caller + ' → ' + callee + ' (' + site.file + ':' + site.line + ':' + site.column + ')' +
      (reason ? ' — 알려진 누락: ' + reason : ''));
  }
  return newMissing ? 1 : 0;
}

try {
  process.exitCode = main();
} catch (error) {
  console.error('oracle: ' + error.message);
  process.exitCode = 2;
}
