// Small pieces the Solid panels share.
import type { JSX } from 'solid-js';
import { ctx, type EdgeV, type Fn } from './store';
import { EK, codeLines } from './text';

export function CrateChip(p: { cr: string; n?: number }): JSX.Element {
  return <span class="crate"><i style={'background:var(--cr' + ctx().CRI[p.cr] + ')'}></i>{ctx().CR[p.cr]}{p.n ? ' · ' + p.n : ''}</span>;
}
export function EkTag(p: { e: EdgeV | null }): JSX.Element {
  const k = p.e && EK[p.e.k];
  return p.e && k ? <span class={'ek ' + k[0]}>{p.e.via || k[1]}</span> : null;
}
export function CodeBlock(p: { f: Fn }): JSX.Element {
  return <><div class="codecap"><span>{p.f.file}:{p.f.line}</span><span>{ctx().CR[p.f.cr]}</span></div><pre class="code" innerHTML={codeLines(p.f)} /></>;
}
