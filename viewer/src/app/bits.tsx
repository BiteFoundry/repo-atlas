// Small pieces the Solid panels share.
import type { JSX } from 'solid-js';
import { ctx, type EdgeV, type Fn } from './store';
import { cFamily, codeLines, ekOf, fileBadge, nameHTML } from './text';

export function CrateChip(p: { cr: string; n?: number }): JSX.Element {
  return <span class="crate"><i style={'background:var(--cr' + ctx().CRI[p.cr] + ')'}></i>{ctx().CR[p.cr]}{p.n ? ' · ' + p.n : ''}</span>;
}
export function EkTag(p: { e: EdgeV | null }): JSX.Element {
  const k = p.e && ekOf(p.e.k);
  return p.e && k ? <span class={'ek ' + k[0]}>{p.e.via || k[1]}</span> : null;
}
/** A function name: as text in Rust data, with break points after :: and commas in C and C++. */
export function FnName(p: { n: string }): JSX.Element {
  return cFamily() ? <span class="cname" innerHTML={nameHTML(p.n)} /> : p.n;
}
/** The kind of C or C++ file beside a path (none for Rust data). */
export function FileBadge(p: { path: string }): JSX.Element {
  const b = fileBadge(p.path);
  return b ? <span class="fbadge">{b}</span> : null;
}
export function CodeBlock(p: { f: Fn }): JSX.Element {
  return <><div class="codecap"><span>{p.f.file}:{p.f.line}<FileBadge path={p.f.file} /></span><span>{ctx().CR[p.f.cr]}</span></div><pre class="code" innerHTML={codeLines(p.f)} /></>;
}
