#!/usr/bin/env node
// Compare the Atlas C/C++ graph with workspace-only Clang LLVM IR.
import { createHash } from 'node:crypto';
import { readFileSync, writeFileSync } from 'node:fs';
import { parseArgs } from 'node:util';
import { pathToFileURL } from 'node:url';

const kinds = ['dyn', 'spawn', 'chan', 'call'];
const key = ({ from, to }) => JSON.stringify([from, to]);
const ordered = (a, b) => a < b ? -1 : Number(a > b);
const usage = 'Usage: node scripts/cpp-oracle.mjs <atlas.json> <scan.json> [--sample <N>] [--out <json>]';

function bucket(size) {
  if (size <= 2) return String(size);
  if (size <= 5) return '3..5';
  return size <= 10 ? '6..10' : '11+';
}

function sampleIndirect(edges, functions, size) {
  const indirect = edges.filter(e => kinds.includes(e.kind) && (e.kind !== 'call' || e.conf === 'inferred'));
  indirect.sort((a, b) => kinds.indexOf(a.kind) - kinds.indexOf(b.kind) || ordered(a.via ?? '', b.via ?? ''));
  const pairs = new Map();
  for (const edge of indirect) {
    const id = key(edge);
    if (!pairs.has(id)) pairs.set(id, edge);
  }
  const fanout = new Map();
  for (const { from } of pairs.values()) fanout.set(from, (fanout.get(from) ?? 0) + 1);
  const strata = new Map();
  for (const [id, edge] of pairs) {
    const band = bucket(fanout.get(edge.from));
    const label = `${edge.kind}/${band}`;
    const hash = createHash('sha256').update(id).digest('hex');
    if (!strata.has(label)) strata.set(label, { label, members: [], taken: 0 });
    strata.get(label).members.push({ edge, band, id, hash });
  }
  const groups = [...strata.values()];
  for (const { members } of groups) {
    members.sort((a, b) => ordered(a.hash, b.hash) || ordered(a.id, b.id));
  }
  const location = id => {
    const fn = functions.get(id);
    return fn ? `${fn.file}:${fn.line}` : null;
  };
  const sample = [];
  while (sample.length < Math.min(size, pairs.size)) {
    // Cover occupied strata first, then allocate slots in proportion to population.
    groups.sort((a, b) => Number(a.taken > 0) - Number(b.taken > 0)
      || (a.taken + 1) / a.members.length - (b.taken + 1) / b.members.length
      || ordered(a.label, b.label));
    const group = groups.find(g => g.taken < g.members.length);
    const { edge: { from, to, kind, via }, band } = group.members[group.taken++];
    sample.push({ from, to, kind, bucket: band, via: via ?? null,
      from_file: location(from), to_file: location(to) });
  }
  groups.sort((a, b) => ordered(a.label, b.label));
  return {
    indirectPopulation: pairs.size,
    precisionStrata: Object.fromEntries(groups.map(g => [g.label, { total: g.members.length, sampled: g.taken }])),
    precisionSample: sample,
  };
}

function recall(pairs, existing, functions) {
  const unique = new Map();
  for (const pair of pairs) if (!unique.has(key(pair))) unique.set(key(pair), pair);
  const missing = [...unique].filter(([id]) => !existing.has(id)).sort(([a], [b]) => ordered(a, b));
  const total = unique.size;
  const matched = total - missing.length;
  const topMissing = missing.slice(0, 20).map(([, pair]) => ({ ...pair,
    fromFile: functions.get(pair.from)?.file, fromLine: functions.get(pair.from)?.line,
    toFile: functions.get(pair.to)?.file, toLine: functions.get(pair.to)?.line,
  }));
  return { matched, total, percent: total ? 100 * matched / total : null, missing: missing.length, topMissing };
}

export function measure(base, scan, size = 80) {
  const functions = new Map(base.functions.map(f => [f.id, f]));
  const existing = new Set(base.edges.map(key));
  const observedTargets = new Set([...scan.vtableTargets, ...scan.monoTargets]);
  const dyn = base.edges.filter(e => e.kind === 'dyn');
  const directRecall = recall(scan.pairs.filter(p => p.direct === true), existing, functions);
  // Every direct IR pair is a call or invoke, and maps to a source call edge.
  directRecall.topMissingByKind = { call: directRecall.topMissing };
  const monoRecall = recall(scan.pairs.filter(p => p.direct === false), existing, functions);
  return {
    directRecall, monoRecall,
    dynAudit: { total: dyn.length, neitherDead: dyn.filter(e => !observedTargets.has(e.to)).length },
    indirectSsaCalls: scan.indirectSsaCalls, ambiguousDebugMap: scan.ambiguousDebugMap,
    workspaceDefinitions: scan.workspaceDefinitions,
    unmappedWorkspaceDefinitions: scan.unmappedWorkspaceDefinitions,
    parseMs: scan.parseMs, contractMs: scan.contractMs, irBytes: scan.irBytes,
    ...sampleIndirect(base.edges, functions, size),
  };
}

function main(args) {
  const { values, positionals } = parseArgs({ args, allowPositionals: true, options: {
    sample: { type: 'string', default: '80' }, out: { type: 'string' }, help: { type: 'boolean', short: 'h' },
  } });
  if (values.help) {
    console.log(usage);
    return;
  }
  const size = Number(values.sample);
  if (positionals.length !== 2 || !/^\d+$/.test(values.sample) || !Number.isSafeInteger(size)) throw new Error(usage);
  const [atlas, scan] = positionals.map(file => JSON.parse(readFileSync(file, 'utf8').replace(/^\uFEFF/, '')));
  const json = JSON.stringify(measure(atlas.base, scan, size), null, 2) + '\n';
  if (values.out) writeFileSync(values.out, json);
  else process.stdout.write(json);
}

if (process.argv[1] && pathToFileURL(process.argv[1]).href === import.meta.url) {
  try {
    main(process.argv.slice(2));
  } catch (error) {
    console.error(error.message);
    process.exitCode = 2;
  }
}
