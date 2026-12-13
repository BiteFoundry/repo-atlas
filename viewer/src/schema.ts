// The atlas data format (docs/DATA-SCHEMA.md, repo-atlas/1) as read by the viewer.
export type EdgeKind = 'call' | 'mw' | 'dyn' | 'chan' | 'spawn' | 'net';
export interface Function {
  id: string; symbol?: string; crate: string; name: string; file: string; line: number; summary?: string; keywords?: string[]; doc?: string;
  code: string; hash: string; hub?: { callers: number }; note?: string;
}
export interface EdgeContext { from?: string; to?: string }
export interface Edge { from: string; to: string; kind: EdgeKind; cond?: string; via?: string; conf?: 'inferred'; ctx?: EdgeContext[] }
export interface Command { id: string; group: string; verb: string; label: string; root: string; desc?: string; reg?: string }
type TestPackage = { name: string; dir: string; deps?: string[] };
export interface Delta {
  testCoverage?: TestPackage[];
  functions?: { added?: Function[]; modified?: Function[]; removed?: string[] };
  edges?: { added?: Edge[]; removed?: { from: string; to: string }[] };
  commands?: { added?: Command[]; removed?: string[] };
}
export interface Commit { sha: string; title?: string; pr?: number; mergedAt?: string; files?: { path: string; add: number; del: number }[]; delta?: Delta }
export interface Policy { fullRunPaths: string[]; fullRunLabel?: string }
export interface Atlas {
  schema: 'repo-atlas/1';
  /** lang: absent for Rust data (DATA-SCHEMA 2장) */
  repo: { name: string; badge?: string; example?: boolean; version?: string; library?: boolean; lang?: 'rust' | 'c' | 'cpp' | 'python' | 'tcl' | 'typescript' | 'javascript' | 'go' };
  crates: { id: string; name: string }[];
  base: { testCoverage?: TestPackage[]; commit: Commit; functions: Function[]; edges: Edge[]; commands: Command[] };
  commits?: Commit[];
  tests?: { name: string; crate?: string; kind?: string; entry?: string[]; inputFiles?: string[]; unresolved?: string[]; since?: string }[];
  couplings?: { id: string; label: string; functions: string[]; note?: string }[];
  policy?: Policy;
  ui?: { start?: { command?: string; function?: string }; samples?: string[]; searchPlaceholder?: string; catalogNote?: string };
  statechart?: Statechart;
}
/** The state chart (DATA-SCHEMA 11장). */
export interface Statechart {
  name: string;
  variables?: { name: string; maps?: string[] }[];
  states: { id: string; label: string; init?: boolean }[];
  transitions: { from: string; to: string; action: string }[];
  actions: { name: string; functions: string[]; note?: string }[];
  invariants?: { name: string; functions?: string[]; tests?: string[] }[];
  bug?: { invariant?: string; states: string[]; actions: string[] };
}
