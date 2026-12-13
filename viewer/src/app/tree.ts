// The call tree, drawn by hand: it can hold thousands of rows, opened lazily.
import { snap, cur } from './store';
import { codeBlockHTML, crateChipHTML, ekTagHTML, esc, dlabel, nameHTML } from './text';
import { tr } from './i18n';
import type { EdgeV, Fn } from './store';

interface TreeNode extends HTMLDivElement { _depth: number; _anc: string[]; _ctx: string | null; _auto: boolean; _rendered?: boolean }

let expandDepth = 3;
/** the first row drawn for each function; later rows of the same function link to it */
const firstSeen = new Map<string, TreeNode>();
const firstInContext = new Map<string, TreeNode>();
const stateKey = (id: string, ctx: string | null): string => JSON.stringify([id, ctx]);
const tree = (): HTMLElement => document.getElementById('tree') as HTMLElement;
const isNode = (x: Element | null): x is TreeNode => !!x && x.classList.contains('node');

function stepEdge(e: EdgeV, cur: string | null): (string | null)[] {
  if (e.ctx === undefined) return [null];
  const out: (string | null)[] = [];
  if (cur === null) {
    let anyWild = false;
    for (const [from, to] of e.ctx) {
      if (from === null) {
        anyWild = true;
        if (!out.includes(to)) out.push(to);
      }
    }
    if (!anyWild) out.push(null);
  } else {
    const hasSpecific = e.ctx.some(([from]) => from !== null);
    for (const [from, to] of e.ctx) {
      if (hasSpecific ? from === cur : true) {
        if (!out.includes(to)) out.push(to);
      }
    }
  }
  return out;
}

function kidsOf(id: string, ctx: string | null): { e: EdgeV; ctx: string | null }[] {
  const raw = snap().E[id] || [];
  const out: { e: EdgeV; ctx: string | null }[] = [];
  for (const e of raw) {
    for (const next of stepEdge(e, ctx)) out.push({ e, ctx: next });
  }
  return out;
}

function rowBadges(f: Fn, e: EdgeV | null, cyc: boolean, dup: boolean): string {
  return (e && e.cond ? '<span class="cond">' + esc(e.cond) + '</span>' : '') +
    (e && e.d ? '<span class="dchip d-' + e.d + '">' + (e.d === 'add' ? tr('호출 추가', 'Call added') : tr('호출 삭제', 'Call removed')) + '</span>' : '') +
    (f.hub ? '<span class="tag">' + tr('공통 유틸 · ', 'Shared util · ') + esc(f.hub) + '</span>' : '') +
    (cyc ? '<span class="tag">' + tr('순환', 'Cycle') + '</span>' : '') +
    (dup && !cyc ? '<button class="jump">' + tr('위에도 나옴 · 이동', 'Shown above · Jump') + '</button>' : '');
}

function makeNode(id: string, depth: number, e: EdgeV | null, anc: string[], ctx: string | null): TreeNode {
  const S = snap(), f = S.F[id], kids = kidsOf(id, ctx), state = stateKey(id, ctx);
  const cyc = anc.includes(state), dup = firstInContext.has(state);
  const node = document.createElement('div') as TreeNode;
  node.className = 'node' + (f.hub ? ' hub' : ''); node.dataset.id = id; node._depth = depth; node._anc = anc.concat(state); node._ctx = ctx;
  const canOpen = kids.length > 0 && !cyc;
  node.innerHTML = '<div class="row' + (e && e.d === 'del' ? ' edel' : '') + '">' +
    '<button type="button" class="caret' + (canOpen ? '' : ' none') + '" aria-expanded="false" aria-label="' + tr('하위 호출 펼치기', 'Toggle callees') + '"' + (canOpen ? '' : ' tabindex="-1"') + '><svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true"><path d="M3 1.5L7 5L3 8.5" fill="none" stroke="currentColor" stroke-width="1.4"/></svg></button>' +
    '<span class="step" title="' + tr('커맨드에서 이 갈래로 몇 번째 호출인지', 'Call depth along this branch from command handler') + '">' + depth + '</span>' + ekTagHTML(e) +
    '<button class="fname">' + nameHTML(f.name) + '</button>' + (f.d ? '<span class="dchip d-' + f.d + '">' + dlabel(f.d) + '</span>' : '') + crateChipHTML(f.cr) +
    rowBadges(f, e, cyc, dup) +
    '<span class="rowsp"></span><button class="codebtn" aria-pressed="false">' + tr('코드', 'Code') + '</button></div>' +
    '<div class="sum">' + esc(f.sum) + '</div><div class="codewrap" hidden></div><div class="kids" hidden></div>';
  if (!dup) firstInContext.set(state, node);
  if (!firstSeen.has(id)) firstSeen.set(id, node);
  node._auto = canOpen && !dup && depth < expandDepth;
  return node;
}

export function expand(node: TreeNode, open: boolean): void {
  const kidsEl = node.querySelector(':scope > .kids') as HTMLElement, caret = node.querySelector(':scope > .row .caret') as HTMLElement;
  if (caret.classList.contains('none')) return;
  if (open && !node._rendered) {
    node._rendered = true;
    for (const { e, ctx } of kidsOf(node.dataset.id as string, node._ctx)) {
      const child = makeNode(e.to, node._depth + 1, e, node._anc, ctx);
      kidsEl.appendChild(child);
      if (child._auto) expand(child, true);
    }
  }
  kidsEl.hidden = !open; caret.setAttribute('aria-expanded', String(open));
}

export function renderTree(): void {
  firstSeen.clear();
  firstInContext.clear();
  const t = tree(); t.innerHTML = '';
  const cmd = snap().CMD[cur()];
  if (!cmd) {
    t.textContent = tr('외부 커맨드가 없습니다. 검색이나 그래프 지도로 함수를 찾아보세요.', 'No external commands. Find functions using search or the repository graph.');
    return;
  }
  const root = makeNode(cmd.root, 1, null, [], null);
  t.appendChild(root); if (expandDepth > 1) expand(root, true);
}

export function setDepth(d: number, inspected: string | null): void {
  expandDepth = d;
  for (const [id, b] of [['d3', 3], ['dall', 99], ['d1', 1]] as const) (document.getElementById(id) as HTMLElement).setAttribute('aria-pressed', String(b === d));
  renderTree();
  const n = inspected && firstSeen.get(inspected);
  if (n && n.offsetParent) n.classList.add('sel');
}

const clearSel = (): void => document.querySelectorAll('.node.sel').forEach(n => n.classList.remove('sel'));
export function markSelected(id: string | null): void {
  clearSel();
  const n = id && firstSeen.get(id); if (n) n.classList.add('sel');
}
function flash(node: HTMLElement): void {
  node.classList.remove('flash'); void node.offsetWidth; node.classList.add('flash'); node.scrollIntoView({ block: 'center', behavior: 'smooth' });
}

/** Opens the tree along `path` (function ids from the command's handler) and selects its end. */
export function openPath(path: string[], doFlash: boolean): void {
  const root = tree().querySelector(':scope > .node');
  if (!isNode(root) || root.dataset.id !== path[0]) return;
  let candidates = [root];
  for (let i = 1; i < path.length; i++) {
    // Identical function IDs may represent different receivers. Keep every viable
    // context until the rest of the requested path distinguishes them.
    const next = new Map<string | null, TreeNode>();
    for (const parent of candidates) {
      expand(parent, true);
      for (const child of (parent.querySelector(':scope > .kids') as HTMLElement).children) {
        if (isNode(child) && child.dataset.id === path[i]) next.set(child._ctx, child);
      }
    }
    if (!next.size) return;
    candidates = [...next.values()];
  }
  const node = candidates[0];
  clearSel();
  node.classList.add('sel');
  if (doFlash) flash(node);
}

/** Row buttons: open, select, jump to the first row of the same function, show code. */
export function bindTree(inspect: (id: string) => void): void {
  tree().addEventListener('click', ev => {
    const t = (ev.target as Element).closest('button'); if (!t) return;
    const node = t.closest('.node'); if (!isNode(node)) return;
    const id = node.dataset.id as string;
    if (t.classList.contains('caret')) return expand(node, t.getAttribute('aria-expanded') !== 'true');
    if (t.classList.contains('fname')) { clearSel(); node.classList.add('sel'); return inspect(id); }
    if (t.classList.contains('jump')) {
      const first = firstInContext.get(stateKey(id, node._ctx)); if (!first) return;
      let a = first.parentElement && first.parentElement.closest('.node');
      while (isNode(a)) { expand(a, true); a = a.parentElement && a.parentElement.closest('.node'); }
      return flash(first);
    }
    if (t.classList.contains('codebtn')) {
      const w = node.querySelector(':scope > .codewrap') as HTMLElement, on = w.hidden;
      if (on && !w.innerHTML) w.innerHTML = codeBlockHTML(snap().F[id]);
      w.hidden = !on; t.setAttribute('aria-pressed', String(on));
    }
  });
}
