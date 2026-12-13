// The panels drawn with Solid. Each panel is one reactive view: it is drawn again whenever a signal
// it reads changes, so it always shows the state the actions left (as the hand-built HTML did).
import { For, createMemo, type JSX } from 'solid-js';
import {
  ENG, ctx, snap, diff, cur, inspected, filter, results, setResultsOpen, diffOn, hb, hh,
  kinship, callersOf, pathTo, impactOf, type Cmd, type EdgeV, type Fn, type Snap, type Diff,
} from './store';
import { cFamily, dlabel, hl, hopLabel, kindLabel, langWord, reasonText, ruleDetail, ruleLabel, unit, verdictInfo } from './text';
import { isEn, tr } from './i18n';
import { CodeBlock, CrateChip, EkTag, FileBadge, FnName } from './bits';
import { progressive } from './later';
import { selectCmd, reveal, inspectLink, revealFromSearch, chooseCommit, revealImpact, copyCommand, focusIfGraph } from './actions';
import { ChartSection } from './chart';

function ImpactBadge(p: { c: Cmd }): JSX.Element {
  return <>{(() => {
    const x = impactOf(p.c.id);
    if (!x) return null;
    const [n, u] = hopLabel(x.d);
    return <span class={'ib k-' + x.kind}>{x.kind === 'new' ? tr('새 커맨드', 'New cmd') : tr('영향 ', 'Impact ') + n + u + ' · ' + kindLabel(x.kind)}</span>;
  })()}</>;
}

/** (verb, label) pairs more than one command of a snapshot has. */
const SHARED = new WeakMap<Snap, Set<string>>();
/** In C and C++ data, the target of a command's handler when another command has the same verb
 * and label (programs of one repository that each serve `GET /orders`), else ''. Rust data is
 * drawn as before: its crates are named in the command ids already, and a commit there can add a
 * second command of the same verb and path. */
function cmdTarget(S: Snap, c: Cmd): string {
  if (!cFamily()) return '';
  let shared = SHARED.get(S);
  if (!shared) {
    const seen = new Set<string>(); shared = new Set();
    for (const o of S.CMDS) { const k = o.verb + ' ' + o.label; if (seen.has(k)) shared.add(k); else seen.add(k); }
    SHARED.set(S, shared);
  }
  if (!shared.has(c.verb + ' ' + c.label)) return '';
  const f = S.F[c.root];
  return f ? ctx().CR[f.cr] || f.cr : '';
}

/** Commands the list draws at once (more than a tall window shows), and then after each frame
 * (the engine counts them 64 at a time). */
const CATALOG_FIRST = 32, CATALOG_STEP = 64;

/** The command list's groups, in order, with the commands `filter` keeps. */
function catalogGroups(S: Snap, filter: string): [string, Cmd[]][] {
  const f = filter.trim().toLowerCase(), groups = new Map<string, Cmd[]>();
  for (const c of S.CMDS) {
    if (f && !(c.verb + ' ' + c.label + ' ' + c.desc).toLowerCase().includes(f)) continue;
    let g = groups.get(c.g); if (!g) groups.set(c.g, g = []); g.push(c);
  }
  return [...groups];
}
/** The commands the unfiltered list draws at once. */
export const catalogTop = (S: Snap): string[] => catalogGroups(S, '').flatMap(([, cs]) => cs).slice(0, CATALOG_FIRST).map(c => c.id);

/** Crisp vector barcode gauge: `n` vertical hairline bars, `filled` active from left. */
function Barcode(p: { cls: string; ratio: number; bars: number; w: number; title?: string }): JSX.Element {
  const filled = Math.max(1, Math.min(p.bars, Math.round(p.ratio * p.bars)));
  const step = p.w / p.bars, bw = Math.max(1, +(step * 0.52).toFixed(2));
  return <svg class={p.cls} width={p.w} height="10" viewBox={'0 0 ' + p.w + ' 10'} aria-hidden={p.title ? undefined : 'true'}>
    {p.title ? <title>{p.title}</title> : null}
    {Array.from({ length: p.bars }, (_, i) => <rect x={+(i * step).toFixed(2)} y="0" width={bw} height="10" class={i < filled ? 'fg' : 'bg'} />)}
  </svg>;
}

export function Catalog(): JSX.Element {
  return <>{(() => {
    const S = snap(), list = catalogGroups(S, filter());
    if (!S.CMDS.length) return <p class="empty">{tr('외부 커맨드가 없습니다.', 'No external commands.')}</p>;
    if (!list.length) return <p class="empty">{tr('맞는 커맨드가 없습니다.', 'No matching commands.')}</p>;
    // in the order drawn; a long list draws its top first
    const order = list.flatMap(([, cs]) => cs), place = new Map(order.map((c, i) => [c, i]));
    const shown = progressive(order.length, CATALOG_FIRST, CATALOG_STEP, true), drawn = (c: Cmd) => (place.get(c) as number) < shown();
    const stats = createMemo(() => ENG.cmdStats(S, order.slice(0, shown()).map(c => c.id)));
    const maxN = createMemo(() => { let m = 1; for (const v of stats().values()) if (v.n > m) m = v.n; return m; });
    return <For each={list.filter(([, cs]) => drawn(cs[0]))}>{([g, cs]) => <div class="grp"><div class="ghead"><span>{g}</span><span>{cs.length}</span></div>
      <For each={cs.filter(drawn)}>{c => {
        const s = stats().get(c.id) as { n: number; far: number };
        return <button type="button" class="cmd" data-cmd={c.id} aria-current={c.id === cur() ? 'true' : 'false'} onClick={() => selectCmd(c.id)}><span class={'verb ' + c.verb}>{c.verb}</span><span class="p">{c.label}{(t => t ? <span class="tg"> · {t}</span> : null)(cmdTarget(S, c))}</span><Barcode cls="cmeter" ratio={s.n / maxN()} bars={8} w={28} /><span class="m">{c.desc} · {(() => { const [fn, fu] = hopLabel(s.far); return isEn() ? s.n + ' fns · max ' + fn + fu : '함수 ' + s.n + ' · 최대 ' + fn + fu; })()}</span><ImpactBadge c={c} /></button>;
      }}</For></div>}</For>;
  })()}</>;
}

export function Head(): JSX.Element {
  return <>{(() => {
    const S = snap(), c = S.CMD[cur()];
    if (!c) return <div class="ctitle"><h1>{ctx().DATA.repo.name} · {tr('전체 저장소', 'Repository')}</h1></div>;
    const sm = ENG.summary(S, c.id), byCrate: Record<string, number> = Object.fromEntries(sm.crates), bounds = sm.bounds;
    const reached = ENG.cmdStats(S, [c.id]).get(c.id) as { n: number };
    const x = impactOf(c.id);
    return <>
      <div class="ctitle"><span class={'verb ' + c.verb}>{c.verb}</span><h1>{c.label}</h1>{(t => t ? <span class="ctg">{t}</span> : null)(cmdTarget(S, c))}</div>
      <div class="cdesc">{c.desc}</div>
      {x ? (() => { const [n, u] = hopLabel(x.d); return <div class="cimpact">{tr('영향: ', 'Impact: ')}<b>{x.kind === 'new' ? tr('새 커맨드', 'New cmd') : n + u + ' ' + kindLabel(x.kind)}</b>{x.kind === 'new' ? '' : ', ' + S.F[x.via].name}</div>; })() : null}
      <div class="cmeta"><span>{tr('등록 위치', 'Registered')} <span class="mono">{c.reg}</span></span><span>{tr('핸들러', 'Handler')} <span class="mono">{S.F[c.root].name}</span></span></div>
      <div class="cmeta"><span>{tr('도달하는 함수', 'Reachable fns')} <b>{reached.n}</b>{tr('개', '')}</span><span>{tr('거치는 ' + unit(), 'Traversed ' + unit() + 's')} <b>{Object.keys(byCrate).length}</b>{tr('개', '')}</span><span>{tr('비동기·네트워크 경계', 'Async / net bounds')} <b>{bounds}</b>{tr('곳', '')}</span></div>
      <div class="crates">{Object.entries(byCrate).sort((a, b) => b[1] - a[1]).map(([cr, n]) => <CrateChip cr={cr} n={n} />)}</div>
    </>;
  })()}</>;
}

/** The commits between the comparison's base and head that added or changed `id`. */
function touchedBy(id: string) {
  const D = diff();
  if (!D) return [];
  return ctx().atlas.touched(D.bi, D.hi, id).map(k => ctx().COMMITS[k]);
}

function DiffSection(p: { f: Fn }): JSX.Element {
  const D = diff(), f = p.f;
  if (!D || !f.d) return null;
  const S = snap(), ops = ENG.fnOps(f);
  const lines = ops.map(([op, l, i, j]) => '<span class="ln' + (op === '+' ? ' a' : op === '-' ? ' r' : '') + '" data-n="' + (f.line + (j !== null ? j : (i as number))) + '">' + (hl(l) || ' ') + '</span>').join('');
  const by = touchedBy(f.id).map(c => c.sha + ' ' + c.title).join(', ');
  const entries = [...new Set(D.tests.flatMap(t => t.entry.filter(en => S.F[en])))];
  const hit = ENG.reaching(S, f.id, entries), reaches = new Map(entries.map((en, i) => [en, hit[i]]));
  const tests = D.tests.filter(t => t.entry.some(en => reaches.get(en)));
  return <section><h3 class="sh"><span>{tr('이번 비교에서 바뀐 코드', 'Changed in this diff')}</span><span class={'dchip d-' + f.d}>{dlabel(f.d)}</span></h3>
    {by ? <p class="explain">{by}</p> : null}
    <div class="codecap"><span>{f.file}:{f.line}</span><span>{f.d === 'mod' ? '+' + ops.filter(o => o[0] === '+').length + ' −' + ops.filter(o => o[0] === '-').length : dlabel(f.d)}</span></div><pre class="code codediff" innerHTML={lines} />
    {tests.length ? <><h3 class="sh"><span>{tr('이 함수에 닿는 테스트', 'Tests reaching this function')}</span><span>{tests.length}</span></h3><div class="tlist">{tests.map(t => <span>{t.name}</span>)}</div></> : null}
  </section>;
}

/** Command rows the detail panel draws at once (more than its height shows), then after each frame. */
const KIN_FIRST = 40, KIN_STEP = 100;

export function Inspector(): JSX.Element {
  return <>{(() => {
    const id = inspected();
    if (!id) return null;
    const S = snap(), F = S.F, f = F[id], kin = kinship(id), reach = new Set(kin.map(k => k.c.id));
    const un = S.CMDS.filter(c => !reach.has(c.id)), c0 = S.CMD[cur()], p = c0 && pathTo(c0.id, id);
    const callers = callersOf(id), callees = S.E[id] || [], isHandler = S.CMDS.some(c => c.root === id);
    // a function many commands reach lists them all; the rows past the panel's height come later,
    // once clicks have stopped for a moment (drawing them took the processor from the next click)
    const kinShown = progressive(kin.length, KIN_FIRST, KIN_STEP, true);
    const link = (x: string, e: EdgeV | null) => <button data-inspect={x} onClick={() => inspectLink(x)}><EkTag e={e} /><span><FnName n={F[x].name} /></span></button>;
    return <>
      <section><h2><FnName n={f.name} /></h2><span class="loc">{f.file}:{f.line}<FileBadge path={f.file} /></span><div><CrateChip cr={f.cr} /></div>{f.lt ? <p class="libt">{tr('라이브러리가 부르는 구현: ', 'Library-called impl: ')}<span class="mono">{f.lt}</span></p> : null}<p>{f.sum}</p>{docRest(f) ? <p class="explain">{docRest(f)}</p> : null}{f.note ? <p class="note">{f.note}</p> : null}</section>
      <DiffSection f={f} />
      <ChartSection id={id} />
      {c0 && <><section><h3 class="sh"><span>{tr('커맨드와의 촌수', 'Command Distance')}</span><span>{kin.length}</span></h3>
        {kin.length ? <div class="kin"><For each={kin.slice(0, kinShown())}>{k => <button type="button" data-reveal={k.c.id} onClick={() => { reveal(k.c.id, id, true); focusIfGraph(); }}><span class="c"><span class={'verb ' + k.c.verb}>{k.c.verb}</span><span>{k.c.label}{(t => t ? <small class="tg"> · {t}</small> : null)(cmdTarget(S, k.c))}</span></span>
          <span class="chon">{hopLabel(k.d)[0]}<small>{hopLabel(k.d)[1]}</small></span>
          {k.ind ? <span class="dir i">{tr('간접 · ', 'Indirect · ')}{k.via.join(', ')}</span> : <span class="dir d">{tr('직접', 'Direct')}</span>}</button>}</For></div> : <NoKin id={id} />}
        <p class="explain">{tr('촌수는 커맨드 핸들러를 1촌으로 두고 가장 짧은 호출 경로의 단계 수입니다. 간접은 채널, 별도 태스크, 네트워크를 한 번 이상 건넌다는 뜻입니다.', 'Hops measure the shortest call chain from a command handler (1 hop). Indirect crosses a channel, spawned task, or network boundary.')}</p>
        {un.length ? <details class="unreach"><summary>{isEn() ? un.length + ' unreachable commands' : '호출 경로가 없는 커맨드 ' + un.length + '개'}</summary><p>{un.map(c => c.verb + ' ' + c.label).join(', ')}</p></details> : null}
      </section>
      <section><h3 class="sh"><span>{c0.verb + ' ' + c0.label + tr(' 경로', ' path')}</span></h3>
        {p ? <div class="trail">{p.map((s, i) => {
          const ind = !!(s.e && ENG.INDIRECT.has(s.e.k));
          return <>{i ? <span class={'arr' + (ind ? ' ind' : '')}>{ind && s.e ? s.e.via || '⇢' : '→'}</span> : null}<button type="button" data-go={s.id} onClick={() => { reveal(cur(), s.id, true); focusIfGraph(); }}><FnName n={F[s.id].name} /></button></>;
        })}</div> : <p class="empty">{tr('현재 커맨드에서는 이 함수에 닿지 않습니다.', 'Unreachable from the current command.')}</p>}
      </section></>}
      <section>
        <details class="fold" open={callers.length <= 12}><summary><span>{tr('호출하는 곳', 'Callers')}</span><span>{callers.length}</span></summary>
          <div class="links">{callers.length ? callers.map(c => link(c.id, c.e)) : <span class="empty">{f.lt ? tr('없음. 라이브러리 코드가 부릅니다.', 'None. Called by external library code.') : isHandler ? tr('없음. 외부 커맨드의 핸들러입니다.', 'None. Entry handler for an external command.') : tr('없음. 공개 그래프 안에 호출자가 없습니다.', 'None in the public call graph.')}</span>}</div>
        </details>
        <details class="fold" open={callees.length <= 12}><summary><span>{tr('호출하는 대상', 'Callees')}</span><span>{callees.length}</span></summary>
          <div class="links">{callees.length ? callees.map(e => link(e.to, e)) : <span class="empty">{tr('없음', 'None')}</span>}</div>
        </details>
      </section>
      <section><h3 class="sh"><span>{tr('소스 코드', 'Source')}</span></h3><CodeBlock f={f} /></section>
    </>;
  })()}</>;
}

/** Library implementations the detail panel names for a function under them. */
const LIB_SHOWN = 3;
/** What the detail panel says when no command reaches the function: whether library code calls
 * it (a method of a trait from outside the workspace, libTrait) or reaches it through one. */
function NoKin(p: { id: string }): JSX.Element {
  const S = snap(), r = ENG.reached(S, p.id), none = tr('어느 외부 커맨드에서도 호출 경로가 없습니다.', 'Unreachable from any external command.');
  if (r === 'library') return <p class="empty libn">{none} {tr('저장소 밖 trait의 구현이라 라이브러리 코드가 부릅니다.', 'Implements an external trait called by library code.')}</p>;
  if (r !== 'underLibrary') return <p class="empty">{none} {tr('테스트나 예제에서만 쓸 수 있습니다.', 'May be used only in tests or examples.')}</p>;
  const lc = ENG.libraryCallers(S, p.id, LIB_SHOWN);
  return <p class="empty libn">{none} {tr('라이브러리가 부르는 구현에서 닿습니다: ', 'Reached via library-called impl: ')}{lc.ids.map((x, i) => <>{i ? ', ' : ''}<button class="linkish" data-inspect={x} onClick={() => inspectLink(x)}>{S.F[x].name}</button></>)}{lc.total > lc.ids.length ? (isEn() ? ' +' + (lc.total - lc.ids.length) + ' more' : ' 외 ' + (lc.total - lc.ids.length) + '개') : ''}</p>;
}

/** Where a search hit stands when no command reaches it. */
function unreachedNote(id: string): string {
  const S = snap(), r = ENG.reached(S, id);
  if (r === 'library') { const t = S.F[id].lt; return tr('라이브러리가 부르는 구현 · ', 'Library-called impl · ') + t.slice(t.lastIndexOf('::') + 2); }
  return r === 'underLibrary' ? tr('라이브러리가 부르는 구현에서 닿음', 'Reached via library-called impl') : tr('외부 커맨드와 연결 없음', 'No path from external commands');
}

/** The doc comment's first paragraph after the sentence the summary already shows. */
const docRest = (f: Fn): string => f.doc.startsWith(f.sum) ? f.doc.slice(f.sum.length).trim() : f.doc;

export function Results(): JSX.Element {
  return <>{(() => {
    const r = results();
    if (!r) return null;
    const top = r.rows.length ? r.rows[0].s : 1;
    return <>
      <header><span>{isEn() ? r.rows.length + ' results for "' + r.q + '"' : '"' + r.q + '" 결과 ' + r.rows.length + '개'}</span><button type="button" id="rclose" onClick={() => setResultsOpen(false)}>{tr('닫기', 'Close')}</button></header>
      {r.rows.length ? r.rows.map(({ f, s, n }) => {
        const [dn, du] = n ? hopLabel(n.d) : ['', ''];
        return <button type="button" class="res" data-hit={f.id} onClick={() => revealFromSearch(f.id)}><span class="n"><FnName n={f.name} /></span><Barcode cls="bar" ratio={s / top} bars={16} w={64} title={tr('관련도', 'Relevance')} /><span class="s">{f.sum || f.doc}</span>
          <span class="w">{n ? tr('가장 가까운 커맨드 ', 'Nearest command ') + n.c.verb + ' ' + n.c.label + ' · ' + dn + du + (n.ind ? tr(' · 간접', ' · indirect') : '') : unreachedNote(f.id)}</span></button>;
      })
        : <p class="empty">{tr('맞는 코드를 찾지 못했습니다. 다른 말로 물어보세요.', 'No matching code found. Try different keywords.')}</p>}
      <p class="explain" style="padding:8px 6px 2px">{tr('함수 이름, 모듈과 파일 경로(snake_case와 CamelCase 경계로 나눔), 요약, 문서 주석, 키워드를 BM25로 점수 매깁니다. 한국어는 조사를 하나 떼고 두 글자씩 끊어 맞춥니다. 어느 커맨드에서도 닿지 않는 함수는 낮추고, 상위 후보끼리 호출로 가까우면 올립니다.', 'BM25 scoring over symbol names, module/file paths (split on snake_case/CamelCase), summaries, doc comments, and keywords. Unreachable functions rank lower; call-adjacent top candidates boost each other.')}</p>
    </>;
  })()}</>;
}

function commitRole(i: number, on: boolean, base: number, head: number): string {
  if (!on) return i === head ? tr('보는 중', 'Viewing') : '';
  if (i === base) return tr('기준', 'Base');
  return i === head ? tr('비교', 'Head') : '';
}

function commitClass(i: number, on: boolean, base: number, head: number): string {
  const inRange = on && i > base && i <= head;
  return 'tc' + (on && i === base ? ' base' : '') + (i === head ? ' head' : '') + (inRange ? ' in' : '');
}

export function Timeline(): JSX.Element {
  return <>{(() => {
    const { COMMITS, PER_COMMIT } = ctx(), on = diffOn(), B = hb(), Hd = hh();
    return COMMITS.map((c, i) => {
      const role = commitRole(i, on, B, Hd);
      const cls = commitClass(i, on, B, Hd);
      const v = PER_COMMIT[i];
      const seg = on && i >= B && i < Hd;
      return <li class={seg ? 'inr' : ''}><button type="button" class={cls} data-commit={i} aria-pressed={i === Hd ? 'true' : 'false'} title={c.sha + (c.pr ? ' · PR #' + c.pr : '') + ' · ' + c.when + ' · ' + c.title} onClick={() => chooseCommit(i)}><span class="dot"></span>
        <span class="tb"><span class="l1"><span class="sha">{c.sha.slice(0, 12)}</span>{c.base || !v ? <span class="vchip v-base">{tr('릴리스', 'Base')}</span> : <span class={'vchip v-' + v}>{verdictInfo(v)[0]}</span>}{role ? <span class="role">{role}</span> : null}</span><span class="t">{c.title}</span></span></button></li>;
    });
  })()}</>;
}

/** Impact rows and test rows the comparison view draws at once, and then after each frame. */
const IMPACT_STEP = { rows: [12, 100], tests: [100, 400] };

function impactSummary(D: Diff, S: Snap, total: number): JSX.Element {
  const { COMMITS } = ctx();
  const one = D.hi === D.bi + 1, hc = COMMITS[D.hi], bc = COMMITS[D.bi];
  const fnN = D.n.add + D.n.mod + D.n.del;
  const vd = verdictInfo(D.verdict), hit = D.rules.filter(r => r.hit && r.level !== 'info');
  const nCommits = D.hi - D.bi;
  return <>
    <div class="ihead"><h2>{one ? hc.title : (isEn() ? nCommits + ' commits since ' + bc.sha.slice(0, 12) : bc.sha.slice(0, 12) + ' 이후 ' + nCommits + '개 커밋')}</h2>
      <span class="range">{(one ? tr('커밋 1개', '1 commit') : (isEn() ? nCommits + ' commits' : '커밋 ' + nCommits + '개')) + ' · ' + bc.sha + '..' + hc.sha + (one && hc.pr ? ' · PR #' + hc.pr : '') + ' · ' + hc.when + tr(' 머지 · 파일 ', ' · ') + D.files.length + tr('개', ' files')}</span></div>
    <div class={'verdict v-' + D.verdict}>
      <div class="vtop"><h3><span class="vpill">{tr('PR 테스트 판정', 'PR Test Verdict')}</span>{vd[0]}</h3><p>{vd[1] + '. ' + (hit.length ? tr('걸린 규칙: ', 'Triggered rules: ') + hit.map(r => ruleLabel(r.id)).join(', ') + '.' : tr('걸린 규칙이 없습니다.', 'No rules triggered.'))}</p></div>
      <div class="vstats">
        <div class="vcell"><span>{tr('바뀐 함수', 'Changed fns')}</span><b>{fnN}</b><small>+{D.n.add} ~{D.n.mod} −{D.n.del}</small></div>
        <div class="vcell"><span>{tr('호출 관계', 'Call edges')}</span><b>+{D.eAdd} −{D.eDel}</b><small>{tr('추가 · 삭제 엣지', 'Added · Removed')}</small></div>
        <div class="vcell"><span>{tr('영향 커맨드', 'Impacted cmds')}</span><b>{D.impact.length} / {S.CMDS.length}</b><small>{tr('외부 진입점', 'External entrypoints')}</small></div>
        <div class="vcell"><span>{tr('실행 테스트', 'Tests to run')}</span><b>{D.verdict === 'full' ? total : D.tests.length} / {total}</b><small>{D.verdict === 'widen' && D.packageScope.length ? '+ ' + unit() + tr(' 범위', ' scope') : D.verdict === 'full' ? tr('전체 실행', 'Full suite') : tr('선택 실행', 'Targeted')}</small></div>
      </div>
    </div>
  </>;
}

export function ImpactView(): JSX.Element {
  return <>{(() => {
    const D = diff();
    if (!D) return <p class="iempty">{tr('비교가 꺼져 있습니다. 위쪽 히스토리에서 커밋을 누르거나 비교를 켜면 바뀐 함수, 영향받는 커맨드, 다시 돌릴 테스트가 여기에 나옵니다.', 'Diff comparison is off. Open Commit History above and pick a commit or enable Diff to inspect impacted commands and tests.')}</p>;
    const S = snap(), F = S.F, one = D.hi === D.bi + 1;
    const total = D.tests.length + D.skipped.length;
    const summary = impactSummary(D, S, total);
    const ch = Object.keys(D.st) as string[];
    const shownI = progressive(D.impact.length, IMPACT_STEP.rows[0], IMPACT_STEP.rows[1], true);
    return <>
      {summary}
      <section class="isec"><h3>{tr('영향받는 외부 커맨드 ', 'Impacted External Commands ')}{D.impact.length}</h3>
        {D.impact.length ? null : <p class="iempty">{isEn() ? 'No changed ' + langWord() + ' functions found in the call graph.' + (D.verdict === 'full' ? ' Falling back to full test suite per policy rules below.' : '') : '바뀐 ' + langWord() + ' 함수가 없어서 호출 그래프로는 영향받는 커맨드를 찾지 못했습니다.' + (D.verdict === 'full' ? ' 그래서 아래 규칙에 따라 전체 테스트를 돌립니다.' : '')}</p>}
        <For each={D.impact.slice(0, shownI())}>{x => <div class="irow"><span class="c"><span class={'verb ' + x.c.verb}>{x.c.verb}</span><span>{x.c.label}</span></span>
          <span class="chon">{hopLabel(x.d)[0]}<small>{hopLabel(x.d)[1]}</small></span><div class="why"><span class={'kchip k-' + x.kind}>{kindLabel(x.kind)}</span>
            <div class="ipath">{x.ids.map((id, i) => {
              const e = x.edges[i - 1], ind = !!(e && ENG.INDIRECT.has(e.k));
              return <>{i ? <span class={'arr' + (ind ? ' ind' : '')}>{ind ? e.via || '⇢' : '→'}</span> : null}<button type="button" data-ireveal={x.c.id + '|' + id} class={i === x.ids.length - 1 ? 'hitfn' : undefined} onClick={() => revealImpact(x.c.id, id)}><FnName n={F[id].name} /></button></>;
            })}</div><span class="ifoot">{x.kind === 'new' ? tr('이 비교에서 새로 등록된 커맨드입니다. 등록 위치 ', 'Command registered in this diff at ') + x.c.reg :
              x.kind === 'data' ? (isEn() ? 'Calls ' + F[x.via].name + ', then connects to changed code via ' + (x.group ? x.group.label : '') + ' data coupling.' : F[x.via].name + '까지는 호출로 닿고, 거기서부터는 ' + (x.group ? x.group.label : '') + '으로 바뀐 코드와 이어집니다. 호출 경로에는 나타나지 않는 결합입니다.') :
              (isEn() ? 'Reaches changed function ' + F[x.via].name + (x.kind === 'ind' ? ' across a channel or network boundary.' : ' via direct call chain.') : '바뀐 함수 ' + F[x.via].name + (x.kind === 'ind' ? '까지 채널이나 네트워크를 건너 닿습니다.' : '까지 호출로 바로 닿습니다.'))}</span></div></div>}</For>
      </section>
      {shownI() < D.impact.length ? null : (() => {
        // below the impact list: drawn when the list is whole
        const shownT = progressive(D.tests.length, IMPACT_STEP.tests[0], IMPACT_STEP.tests[1], true);
        return <>
        <section class="isec"><h3>{tr('다시 돌릴 테스트 ', 'Tests to Run ')}{D.verdict === 'full' ? tr('(전체 실행 · 아래는 그래프 선택 결과)', '(Full suite · graph selection shown below)') : D.tests.length + tr('개', '')}</h3>
          {D.tests.length ? <div class="twrap"><table class="ttable"><thead><tr><th>{tr('테스트', 'Test')}</th><th>{tr('종류', 'Kind')}</th><th>{tr('고른 이유', 'Reason')}</th></tr></thead><tbody>
            <For each={D.tests.slice(0, shownT())}>{t => <tr><td class="n">{t.name}</td><td class="k">{t.kind}</td><td class={'r' + (t.reason.kind === 'data' ? ' data' : '')}>{reasonText(t.reason)}</td></tr>}</For></tbody></table></div>
            : <p class="iempty">{tr('바뀐 함수에 닿는 테스트가 없습니다.', 'No tests reach the changed functions.')}</p>}
          {D.verdict === 'full' ? <p class="ifoot">{isEn() ? 'All ' + total + ' tests run at PR stage.' : 'PR 단계에서는 테스트 ' + total + '개를 모두 돌립니다.'}</p>
            : D.skipped.length ? <details class="unreach"><summary>{isEn() ? 'Skipped ' + D.skipped.length + ' unaffected tests' : '이번에 건너뛰는 테스트 ' + D.skipped.length + '개'}</summary><p class="mono">{D.skipped.map(t => t.name).join(', ')}</p></details> : null}
          <div class="cmdline"><pre id="ncmd">{D.testCommand}</pre><button type="button" id="ncopy" onClick={ev => copyCommand(ev.currentTarget)}>{tr('복사', 'Copy')}</button></div>
        </section>
        <section class="isec"><h3>{tr('판정 규칙', 'Policy Rules')}</h3><ul class="rules">{D.rules.map(r => <li class={r.hit ? 'hit ' + r.level : ''}><span class="st">{r.hit ? (r.level === 'full' ? tr('전체 실행', 'Full run') : r.level === 'widen' ? tr('범위 넓힘', 'Widen') : tr('참고', 'Info')) : tr('해당 없음', 'Clear')}</span><b>{ruleLabel(r.id)}</b><span class="dt">{ruleDetail(r)}</span></li>)}</ul></section>
        <section class="isec"><h3>{tr('바뀐 파일과 함수', 'Changed Files & Functions')}</h3><div class="flist">{D.files.map(f => <span class="f"><span class="p">{f.path}</span><span class="pa">+{f.add}</span><span class="pd">−{f.del}</span>{one ? null : <span class="mono hnote">{f.sha}</span>}</span>)}</div>
          {ch.length ? <div class="fnchips">{ch.map(id => <button type="button" data-inspect={id} onClick={() => inspectLink(id)}><span class={'dchip d-' + D.st[id]}>{dlabel(D.st[id])}</span><FnName n={F[id].name} /></button>)}</div> : <p class="iempty">{isEn() ? 'No ' + langWord() + ' functions changed (only non-function or build/lock files).' : (cFamily() ? '바뀐 ' + langWord() + ' 함수가 없습니다. 바뀐 것은 빌드 설정 같은 함수 밖의 파일뿐입니다.' : '바뀐 Rust 함수가 없습니다. 바뀐 것은 의존성 잠금 파일뿐입니다.')}</p>}</section>
        <p class="ifoot">{tr('머지 후에는 전체 CI를 한 번 더 돌립니다. 거기서 실패한 테스트가 이 선택에서 빠져 있었다면 놓침으로 기록하고, 원인을 판정 규칙에 더합니다.', 'Full CI runs again post-merge; any failure missed by selection is logged and added to policy rules.')}</p>
        </>;
      })()}
    </>;
  })()}</>;
}
