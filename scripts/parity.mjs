// Node and Rust give the same output: validate (text and JSON, every fixture) and pack (HTML outside
// the data tag byte for byte, embedded data as equal JSON).
// usage: node scripts/parity.mjs [path/to/repo-atlas]   (default target/release/repo-atlas)
import { readFileSync, writeFileSync, mkdirSync, rmSync } from 'node:fs';
import { spawnSync } from 'node:child_process';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';
import { tmpdir } from 'node:os';
import { gunzipSync } from 'node:zlib';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const bin = process.argv[2] || join(root, 'target/release/repo-atlas');
const tmp = join(tmpdir(), 'repo-atlas-parity-' + process.pid);
mkdirSync(tmp, { recursive: true });
const sh = (cmd, args) => { const r = spawnSync(cmd, args, { cwd: root, encoding: 'utf8' }); return { code: r.status, out: r.stdout, err: r.stderr }; };
const problems = [];

const inputs = [['strata', join(root, 'fixtures/strata/atlas-data.json')]];
for (const c of JSON.parse(readFileSync(join(root, 'fixtures/validate/cases.json'), 'utf8')).cases) {
  const p = join(tmp, c.name.replace(/[^a-z0-9_]+/gi, '-') + '.json');
  writeFileSync(p, JSON.stringify(c.data, null, 1));
  inputs.push([c.name, p]);
}
for (const [name, p] of inputs) for (const fmt of ['text', 'json']) {
  const a = sh('node', ['scripts/validate.mjs', p, '--format', fmt]), b = sh(bin, ['validate', p, '--format', fmt]);
  if (a.code !== b.code || a.out !== b.out) problems.push('validate ' + fmt + ' ' + name + (a.code !== b.code ? ' (exit ' + a.code + ' vs ' + b.code + ')' : ''));
}

const dataTag = /<script id="atlas-data"[^>]*>([^<]*)<\/script>/;
const decode = html => { const m = html.match(dataTag), enc = /data-encoding="gzip\+base64"/.test(m[0]);
  return JSON.parse(enc ? gunzipSync(Buffer.from(m[1], 'base64')).toString('utf8') : m[1]); };
for (const enc of ['gzip', 'json']) {
  const na = join(tmp, 'node-' + enc + '.html'), ra = join(tmp, 'rust-' + enc + '.html');
  const a = sh('node', ['scripts/pack.mjs', inputs[0][1], '--out', na, '--encoding', enc]), b = sh(bin, ['pack', inputs[0][1], '--out', ra, '--encoding', enc]);
  if (a.code !== 0 || b.code !== 0) { problems.push('pack ' + enc + ' exit ' + a.code + '/' + b.code + ' ' + a.err + b.err); continue; }
  const h1 = readFileSync(na, 'utf8'), h2 = readFileSync(ra, 'utf8');
  if (h1.replace(dataTag, 'DATA') !== h2.replace(dataTag, 'DATA')) problems.push('pack ' + enc + ': HTML outside the data tag differs');
  if (JSON.stringify(decode(h1)) !== JSON.stringify(decode(h2))) problems.push('pack ' + enc + ': embedded data differs');
  if (enc === 'json' && h1 !== h2) problems.push('pack json: bytes differ');
}
rmSync(tmp, { recursive: true, force: true });
for (const p of problems) console.error('FAIL ' + p);
console.log('validate ' + inputs.length + ' files x 2 formats, pack 2 encodings: ' + (problems.length ? 'FAIL (' + problems.length + ')' : 'PASS'));
process.exit(problems.length ? 1 : 0);
