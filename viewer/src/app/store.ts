// Viewer state. Panels drawn with Solid read these signals; the tree and the graph map are drawn
// by hand (they are long or SVG) and are redrawn by the actions in actions.ts.
import { createSignal } from 'solid-js';
import type * as Engine from '../engine';
import type { Atlas as Data, Policy } from '../schema';

declare global {
  const AtlasEngine: typeof Engine;
}

export type { Snap, Diff, Fn, EdgeV, Cmd, Kin, Reach, Impact, Rule, Reason, Test, Group, Commit, Helper } from '../engine';
export const ENG = AtlasEngine;

export interface Ctx {
  DATA: Data;
  atlas: Engine.Atlas;
  /** crate id → name, and → palette slot 1..7 */
  CR: Record<string, string>;
  CRI: Record<string, number>;
  COMMITS: Engine.Commit[];
  TESTS: Engine.Test[];
  COUPLINGS: Engine.Group[];
  POLICY: Policy;
  /** each commit's verdict against its parent; null for the base */
  PER_COMMIT: (Engine.Diff['verdict'] | null)[];
  SAMPLES: string[];
}
let C: Ctx | null = null;
export const ctx = (): Ctx => {
  if (!C) throw new Error('viewer state read before start');
  return C;
};
export const setCtx = (c: Ctx): void => { C = c; };

export type View = 'tree' | 'graph' | 'impact' | 'chart';
export interface SearchRow { f: Engine.Fn; s: number; n: Engine.Kin | null }

export const [snap, setSnap] = createSignal<Engine.Snap>(null as never);
export const [diff, setDiff] = createSignal<Engine.Diff | null>(null);
/** the command shown, and the function selected */
export const [cur, setCur] = createSignal('');
export const [inspected, setInspected] = createSignal<string | null>(null);
export const [view, setViewSignal] = createSignal<View>('tree');
export const [gScope, setGScope] = createSignal<'cmd' | 'all'>('cmd');
export const [gEmph, setGEmph] = createSignal(true);
/** comparison on, and its base and head commits (head alone when off) */
export const [diffOn, setDiffOn] = createSignal(false);
export const [hb, setHb] = createSignal(0);
export const [hh, setHh] = createSignal(0);
export const [filter, setFilter] = createSignal('');
export const [results, setResults] = createSignal<{ q: string; rows: SearchRow[] } | null>(null);
export const [resultsOpen, setResultsOpen] = createSignal(false);

// the engine, bound to the snapshot on screen
export const shortest = (cmdId: string): Engine.Reach => ENG.shortest(snap(), cmdId);
export const reachAll = (root: string): Set<string> => ENG.reachAll(snap(), root);
export const pathTo = (cmdId: string, id: string) => ENG.pathTo(snap(), cmdId, id);
export const kinship = (id: string): Engine.Kin[] => ENG.kinship(snap(), id);
export const callersOf = (id: string) => ENG.callersOf(snap(), id);
export const nearestCmd = (id: string): Engine.Kin | null => ENG.nearestCmd(snap(), id);
export const impactOf = (cid: string): Engine.Impact | null => diff()?.impact.find(x => x.c.id === cid) ?? null;
