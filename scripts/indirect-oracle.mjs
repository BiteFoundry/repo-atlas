#!/usr/bin/env node
// Compare the Atlas graph with workspace-only rustc LLVM IR.
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const USAGE = 'Usage: node scripts/indirect-oracle.mjs <workspace> <atlas.json> [--ir-dir <directory>]';
const ROOT = fileURLToPath(new URL('..', import.meta.url));
const STRATA = { '1': 10, '2': 15, '3-5': 20, '6-10': 15, '11+': 10, callback: 5, spawn: 5 };
const DYNS = Object.keys(STRATA).slice(0, 5);
const STATUSES = ['inVtable', 'monoOnly', 'neitherDead', 'unresolvedTarget'];
const key = ({ from, to }) => JSON.stringify([from, to]);
const pct = (matched, total) => total ? 100 * matched / total : null;
const compareText = (a, b) => a < b ? -1 : Number(a > b);
const digest = s => createHash('sha256').update(s).digest('hex');
const emptyAudit = () => Object.fromEntries(STATUSES.map(status => [status, 0]));

function bucket(fanout) {
  if (fanout <= 2) return String(fanout);
  if (fanout <= 5) return '3-5';
  return fanout <= 10 ? '6-10' : '11+';
}

function selectSample(rows, functions) {
  const byBucket = Object.fromEntries(Object.keys(STRATA).map(group => [group, new Map()]));
  for (const { edge, group, status } of rows) {
    const pair = key(edge);
    const members = byBucket[group];
    const previous = members.get(pair);
    if (previous && compareText(previous.edge.via ?? '', edge.via ?? '') <= 0) continue;
    members.set(pair, { edge, status, hash: previous?.hash ?? digest(pair) });
  }
  const location = id => {
    const f = functions.get(id);
    return f ? f.file + ':' + f.line : null;
  };
  return Object.entries(STRATA).flatMap(([group, size]) =>
    [...byBucket[group].values()].sort((a, b) => compareText(a.hash, b.hash) || compareText(key(a.edge), key(b.edge)))
      .slice(0, size).map(({ edge: { from, to, kind, via }, status }) => ({
        bucket: group, from_file: location(from), to_file: location(to), from, to, kind,
        via: via ?? null, ir_status: status,
      })));
}

export function measure(base, ir) {
  const functions = new Map(base.functions.map(f => [f.id, f]));
  const existing = new Set(base.edges.map(key));
  const monoPairs = new Set(ir.pairs.map(key));
  const vtable = new Set(ir.vtableTargets);
  const mono = new Set(ir.monoTargets);
  const unresolved = new Set(ir.unresolvedTargets);
  const targetStatus = to => {
    if (vtable.has(to)) return 'inVtable';
    if (mono.has(to)) return 'monoOnly';
    if (!functions.has(to) || unresolved.has(to)) return 'unresolvedTarget';
    return 'neitherDead';
  };
  const missing = ir.pairs.filter(pair => !existing.has(key(pair)));
  const matched = monoPairs.size - missing.length;
  const dynAudit = {
    total: 0, ...emptyAudit(),
    fanout: Object.fromEntries(DYNS.map(group => [group, { callers: 0, total: 0, ...emptyAudit() }])),
  };
  const fanout = new Map();
  for (const { from, to, kind } of base.edges) {
    if (kind !== 'dyn') continue;
    if (!fanout.has(from)) fanout.set(from, new Set());
    fanout.get(from).add(to);
  }
  for (const targets of fanout.values()) dynAudit.fanout[bucket(targets.size)].callers++;
  const audits = { callback: { total: 0, matched: 0 }, spawn: { total: 0, matched: 0 } };
  const rows = [];
  for (const edge of base.edges) {
    if (edge.kind === 'dyn') {
      const group = bucket(fanout.get(edge.from).size);
      const status = targetStatus(edge.to);
      dynAudit.total++;
      dynAudit[status]++;
      dynAudit.fanout[group].total++;
      dynAudit.fanout[group][status]++;
      rows.push({ edge, group, status });
    } else {
      const group = edge.kind === 'spawn' ? 'spawn'
        : edge.kind === 'callback' || edge.via?.startsWith('callback ') ? 'callback' : null;
      if (!group) continue;
      const overlap = monoPairs.has(key(edge));
      audits[group].total++;
      audits[group].matched += Number(overlap);
      rows.push({ edge, group, status: overlap ? 'monoPair' : targetStatus(edge.to) });
    }
  }
  for (const audit of Object.values(audits)) audit.percent = pct(audit.matched, audit.total);
  return {
    monoRecall: { matched, total: monoPairs.size, percent: pct(matched, monoPairs.size),
      missing: missing.length, topMissing: missing.slice(0, 20) },
    dynAudit, callbackAudit: audits.callback, spawnAudit: audits.spawn,
    indirectSsaCalls: ir.indirectSsaCalls, ambiguousDebugMap: ir.ambiguousDebugMap,
    parseMs: ir.parseMs, contractMs: ir.contractMs, irBytes: ir.irBytes,
    precisionSample: selectSample(rows, functions),
  };
}

function run(command, args, cwd, env, capture = true) {
  const result = spawnSync(command, args, {
    cwd, env, encoding: 'utf8', windowsHide: true, maxBuffer: 64 * 1024 * 1024,
    stdio: ['ignore', capture ? 'pipe' : 'inherit', 'inherit'],
  });
  if (result.error) throw result.error;
  if (result.status !== 0) throw new Error(command + ' exited with ' + (result.signal ?? result.status));
  return result.stdout;
}

function scanner(targetDir) {
  const args = ['+1.99.1', 'build', '--release', '--locked', '-p', 'atlas-cli',
    '--bin', 'mono-ir-scan', '--message-format=json'];
  const env = { ...process.env, CARGO_TARGET_DIR: path.join(targetDir, 'scanner') };
  const records = run('cargo', args, ROOT, env).trimEnd().split('\n').map(line => JSON.parse(line));
  const exe = records.find(row => row.reason === 'compiler-artifact' && row.target.name === 'mono-ir-scan')?.executable;
  if (!exe) throw new Error('Cargo did not produce mono-ir-scan');
  return exe;
}

function collect(workspace, atlas, exe, targetDir) {
  const args = ['+1.99.1', 'build', '--workspace', '--lib', '--bins'];
  if (fs.existsSync(path.join(workspace, 'Cargo.lock'))) args.push('--locked');
  const options = atlas.index ?? {};
  if (options.allFeatures) args.push('--all-features');
  else {
    if (options.noDefaultFeatures) args.push('--no-default-features');
    if (options.features?.length) args.push('--features', options.features.join(','));
  }
  const env = { ...process.env, CARGO_TARGET_DIR: targetDir, CARGO_INCREMENTAL: '0',
    RUSTC_WRAPPER: '', RUSTC_WORKSPACE_WRAPPER: exe };
  run('cargo', args, workspace, env);
}

function main(args) {
  if (args.length === 1 && ['--help', '-h'].includes(args[0])) {
    console.log(USAGE);
    return;
  }
  if (args.length !== 2 && !(args.length === 4 && args[2] === '--ir-dir')) throw new Error(USAGE);
  const workspace = path.resolve(args[0]);
  const atlasFile = path.resolve(args[1]);
  const atlas = JSON.parse(fs.readFileSync(atlasFile, 'utf8').replace(/^\uFEFF/, ''));
  const temp = process.env.CARGO_TARGET_DIR ? null : fs.mkdtempSync(path.join(os.tmpdir(), 'indirect-oracle-'));
  const targetDir = temp ?? path.resolve(process.env.CARGO_TARGET_DIR);
  const irDir = args[3] ? path.resolve(args[3])
    : path.join(targetDir, 'workspace-' + digest(workspace).slice(0, 12));
  try {
    const exe = scanner(targetDir);
    if (!args[3]) collect(workspace, atlas, exe, irDir);
    const ir = JSON.parse(run(exe, ['--workspace', workspace, '--atlas', atlasFile, '--ir-dir', irDir], ROOT));
    const report = measure(atlas.base, ir);
    console.log(JSON.stringify(report, null, 2));
    const { monoRecall, dynAudit, callbackAudit, spawnAudit } = report;
    console.error([
      'Mono recall ' + monoRecall.matched + '/' + monoRecall.total,
      'dyn ' + STATUSES.map(status => status + '=' + dynAudit[status]).join(' '),
      'callback ' + callbackAudit.matched + '/' + callbackAudit.total,
      'spawn ' + spawnAudit.matched + '/' + spawnAudit.total,
      'parse ' + report.parseMs.toFixed(1) + ' ms, contract ' + report.contractMs.toFixed(1) + ' ms',
    ].join('\n'));
  } finally {
    if (temp) fs.rmSync(temp, { recursive: true, force: true });
  }
}

if (process.argv[1] && pathToFileURL(process.argv[1]).href === import.meta.url) {
  try {
    main(process.argv.slice(2));
  } catch (error) {
    console.error(error.message);
    process.exitCode = 2;
  }
}
