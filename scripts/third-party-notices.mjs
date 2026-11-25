#!/usr/bin/env node
// Writes THIRD-PARTY-NOTICES.md: the fonts, npm packages and Rust crates that ship in repo-atlas,
// repo-atlas-desktop and the page `repo-atlas pack` writes. Crates come from `cargo metadata`
// (normal dependencies only, every platform; build scripts and proc macros are not linked), npm
// packages from viewer/package-lock.json (those that are not dev-only), fonts from their name table.
// usage: node scripts/third-party-notices.mjs [--check]   (--check: fail when the file is not current)
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import zlib from 'node:zlib';
import { fileURLToPath } from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const out = path.join(root, 'THIRD-PARTY-NOTICES.md');

function metadata(manifest, platform) {
  const args = ['metadata', '--format-version', '1', '--locked', '--manifest-path', manifest];
  if (platform) args.push('--filter-platform', platform);
  return JSON.parse(execFileSync('cargo', args, { cwd: root, maxBuffer: 1 << 28, encoding: 'utf8' }));
}

// the registry crates linked into package `name`: normal dependencies, not through proc macros
function linked(meta, name) {
  const pkgs = new Map(meta.packages.map((p) => [p.id, p]));
  const nodes = new Map(meta.resolve.nodes.map((n) => [n.id, n]));
  const start = meta.packages.find((p) => p.name === name && p.source === null);
  if (!start) throw new Error(`no package ${name}`);
  const macro = (p) => p.targets.every((t) => t.kind.includes('proc-macro'));
  const seen = new Set([start.id]);
  const todo = [start.id];
  while (todo.length) {
    for (const d of nodes.get(todo.pop()).deps) {
      if (seen.has(d.pkg) || !d.dep_kinds.some((k) => k.kind === null)) continue;
      if (macro(pkgs.get(d.pkg))) continue;
      seen.add(d.pkg);
      todo.push(d.pkg);
    }
  }
  return [...seen].map((id) => pkgs.get(id)).filter((p) => p.source !== null);
}

// a WOFF2 font's name table entries (Windows, English): 0 copyright, 1 family, 5 version, 14 license URL
function fontNames(file) {
  const b = fs.readFileSync(file);
  if (b.toString('latin1', 0, 4) !== 'wOF2') throw new Error(`${file}: not WOFF2`);
  const numTables = b.readUInt16BE(12);
  const compressed = b.readUInt32BE(20);
  let p = 48;
  const base128 = () => {
    let v = 0;
    for (let i = 0; i < 5; i++) {
      const c = b[p++];
      v = v * 128 + (c & 127);
      if (!(c & 128)) return v;
    }
    throw new Error('bad UIntBase128');
  };
  const KNOWN = ['cmap', 'head', 'hhea', 'hmtx', 'maxp', 'name', 'OS/2', 'post', 'cvt ', 'fpgm', 'glyf', 'loca', 'prep'];
  const tables = [];
  for (let i = 0; i < numTables; i++) {
    const flags = b[p++];
    const tag = (flags & 63) === 63 ? b.toString('latin1', p, (p += 4)) : KNOWN[flags & 63] ?? `#${flags & 63}`;
    const xf = (flags >> 6) & 3;
    let len = base128();
    if (tag === 'glyf' || tag === 'loca' ? xf === 0 : xf !== 0) len = base128();
    tables.push({ tag, len });
  }
  const data = zlib.brotliDecompressSync(b.subarray(p, p + compressed));
  let off = 0;
  let name;
  for (const t of tables) {
    if (t.tag === 'name') name = data.subarray(off, off + t.len);
    off += t.len;
  }
  const names = {};
  const count = name.readUInt16BE(2);
  const strings = name.readUInt16BE(4);
  for (let i = 0; i < count; i++) {
    const r = 6 + i * 12;
    if (name.readUInt16BE(r) !== 3 || name.readUInt16BE(r + 4) !== 0x409) continue;
    const s = name.subarray(strings + name.readUInt16BE(r + 10), strings + name.readUInt16BE(r + 10) + name.readUInt16BE(r + 8));
    let t = '';
    for (let k = 0; k < s.length; k += 2) t += String.fromCharCode(s.readUInt16BE(k));
    names[name.readUInt16BE(r + 6)] = t;
  }
  return names;
}

const cell = (s) => String(s ?? '').replace(/\|/g, '\\|');
const lines = [];
lines.push('# 제3자 고지 (third-party notices)');
lines.push('');
lines.push('repo-atlas 실행 파일, 데스크톱 앱(repo-atlas-desktop), `repo-atlas pack`이 만드는 HTML에 들어가는 남의 글꼴, npm 패키지, Rust crate와 그 라이선스.');
lines.push('');
lines.push('- 이 파일은 `node scripts/third-party-notices.mjs`가 만든다. 손으로 고치지 않는다');
lines.push('- 의존성을 바꾸면 다시 만든다. `--check`는 이 파일이 지금 의존성과 다르면 실패한다');
lines.push('- crate는 `cargo metadata`에서 일반 의존성만 따라간다. 빌드할 때만 쓰는 것(build-dependencies, proc-macro)은 실행 파일에 들어가지 않아 뺀다. 실행 파일 쪽은 모든 플랫폼의 의존성을 합친 것이라 한 플랫폼의 빌드에는 이 가운데 일부만 들어간다');
lines.push('');

lines.push('## 글꼴');
lines.push('');
lines.push('pack HTML과 데스크톱 화면에 들어간다(라틴 글자만 남긴 WOFF2). 저작권 줄은 글꼴 파일의 name 표에서 읽었다. 라이선스 본문은 [vendor/fonts/OFL.txt](vendor/fonts/OFL.txt).');
lines.push('');
lines.push('| 글꼴 | 판 | 파일 | 저작권 | 라이선스 |');
lines.push('|---|---|---|---|---|');
for (const f of fs.readdirSync(path.join(root, 'vendor/fonts')).filter((f) => f.endsWith('.woff2')).sort()) {
  const n = fontNames(path.join(root, 'vendor/fonts', f));
  const family = (n[16] ?? n[1]).replace(/ (Light|Regular)$/, '');
  lines.push(`| ${cell(family)} | ${cell(n[5])} | vendor/fonts/${f} | ${cell(n[0])} | OFL-1.1 (${cell(n[14])}) |`);
}
lines.push('');

lines.push('## npm 패키지');
lines.push('');
lines.push('화면 스크립트(`viewer/dist/app.js`)에 묶여 pack HTML에 들어간다. `viewer/package-lock.json`에서 개발용이 아닌 것.');
lines.push('');
lines.push('| 패키지 | 판 | 라이선스 |');
lines.push('|---|---|---|');
const lock = JSON.parse(fs.readFileSync(path.join(root, 'viewer/package-lock.json'), 'utf8'));
for (const [k, v] of Object.entries(lock.packages).sort()) {
  if (!k.startsWith('node_modules/') || v.dev || v.devOptional) continue;
  lines.push(`| ${cell(k.slice('node_modules/'.length))} | ${cell(v.version)} | ${cell(v.license)} |`);
}
lines.push('');

const products = [
  ['R', 'repo-atlas', linked(metadata('Cargo.toml'), 'atlas-cli')],
  ['D', 'repo-atlas-desktop', linked(metadata('desktop/Cargo.toml'), 'repo-atlas-desktop')],
  ['W', 'pack HTML의 WebAssembly 엔진 (viewer/dist/atlas.wasm, engine.js)', linked(metadata('Cargo.toml', 'wasm32-unknown-unknown'), 'atlas-wasm')],
];
const crates = new Map();
for (const [mark, , pkgs] of products) {
  for (const p of pkgs) {
    const key = `${p.name} ${p.version}`;
    const c = crates.get(key) ?? { name: p.name, version: p.version, license: p.license ?? (p.license_file ? `파일 ${p.license_file}` : '적혀 있지 않음'), repo: p.repository ?? '', in: new Set() };
    c.in.add(mark);
    crates.set(key, c);
  }
}
lines.push('## Rust crate');
lines.push('');
lines.push('"들어가는 곳"의 글자:');
lines.push('');
for (const [mark, what, pkgs] of products) lines.push(`- ${mark}: ${what}, ${pkgs.length}개`);
lines.push('');
const byLicense = new Map();
for (const c of crates.values()) byLicense.set(c.license, (byLicense.get(c.license) ?? 0) + 1);
lines.push('라이선스별 crate 수:');
lines.push('');
lines.push('| 라이선스 | crate 수 |');
lines.push('|---|---|');
for (const [l, n] of [...byLicense].sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]))) lines.push(`| ${cell(l)} | ${n} |`);
lines.push('');
lines.push('| crate | 판 | 라이선스 | 들어가는 곳 | 저장소 |');
lines.push('|---|---|---|---|---|');
const order = (s) => ['R', 'D', 'W'].filter((m) => s.has(m)).join(' ');
for (const c of [...crates.values()].sort((a, b) => a.name.localeCompare(b.name) || a.version.localeCompare(b.version, undefined, { numeric: true }))) {
  lines.push(`| ${cell(c.name)} | ${cell(c.version)} | ${cell(c.license)} | ${order(c.in)} | ${cell(c.repo)} |`);
}
lines.push('');
const text = lines.join('\n');

if (process.argv.includes('--check')) {
  const now = fs.existsSync(out) ? fs.readFileSync(out, 'utf8') : '';
  if (now !== text) {
    console.error('THIRD-PARTY-NOTICES.md is not current: run node scripts/third-party-notices.mjs');
    process.exit(1);
  }
  console.log('third-party notices: current');
} else {
  fs.writeFileSync(out, text);
  console.log(`wrote ${path.relative(root, out)}: ${crates.size} crates`);
}
