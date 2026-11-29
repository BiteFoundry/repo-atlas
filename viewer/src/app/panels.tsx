// The panels drawn with Solid. Each panel is one reactive view: it is drawn again whenever a signal
// it reads changes, so it always shows the state the actions left (as the hand-built HTML did).
import { For, createMemo, type JSX } from 'solid-js';
import {
  ENG, ctx, snap, diff, cur, inspected, filter, results, setResultsOpen, diffOn, hb, hh,
  kinship, callersOf, pathTo, impactOf, type Cmd, type EdgeV, type Fn, type Snap,
} from './store';
import { DLABEL, KIND_LABEL, VERDICT, cFamily, dlabel, hl, langWord, reasonText, ruleDetail, ruleLabel, unit } from './text';
import { CodeBlock, CrateChip, EkTag, FileBadge, FnName } from './bits';
import { progressive } from './later';
import { selectCmd, reveal, inspectLink, revealFromSearch, chooseCommit, revealImpact, copyCommand, focusIfGraph } from './actions';
import { ChartSection } from './chart';

function ImpactBadge(p: { c: Cmd }): JSX.Element {
  const x = impactOf(p.c.id);
  return x ? <span class={'ib k-' + x.kind}>{x.kind === 'new' ? '새 커맨드' : '영향 ' + x.d + '촌 · ' + KIND_LABEL[x.kind]}</span> : null;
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

export function Catalog(): JSX.Element {
  return <>{(() => {
    const S = snap(), list = catalogGroups(S, filter());
    if (!list.length) return <p class="empty">맞는 커맨드가 없습니다.</p>;
    // in the order drawn; a long list draws its top first
    const order = list.flatMap(([, cs]) => cs), place = new Map(order.map((c, i) => [c, i]));
    const shown = progressive(order.length, CATALOG_FIRST, CATALOG_STEP, true), drawn = (c: Cmd) => (place.get(c) as number) < shown();
    const stats = createMemo(() => ENG.cmdStats(S, order.slice(0, shown()).map(c => c.id)));
    return <For each={list.filter(([, cs]) => drawn(cs[0]))}>{([g, cs]) => <div class="grp"><div class="label"><span>{g}</span><span>{cs.length}</span></div>
      <For each={cs.filter(drawn)}>{c => {
        const s = stats().get(c.id) as { n: number; far: number };
        return <button class="cmd" data-cmd={c.id} aria-current={c.id === cur() ? 'true' : 'false'} onClick={() => selectCmd(c.id)}><span class={'verb ' + c.verb}>{c.verb}</span><span class="p">{c.label}{(t => t ? <span class="tg"> · {t}</span> : null)(cmdTarget(S, c))}</span><span class="m">{c.desc} · 함수 {s.n}개 · 최대 {s.far}촌</span><ImpactBadge c={c} /></button>;
      }}</For></div>}</For>;
  })()}</>;
}

export function Head(): JSX.Element {
  return <>{(() => {
    const S = snap(), c = S.CMD[cur()], sm = ENG.summary(S, c.id), byCrate: Record<string, number> = Object.fromEntries(sm.crates), bounds = sm.bounds;
    const reached = ENG.cmdStats(S, [c.id]).get(c.id) as { n: number };
    const x = impactOf(c.id);
    return <>
      <div class="ctitle"><span class={'verb ' + c.verb}>{c.verb}</span><h1>{c.label}</h1>{(t => t ? <span class="ctg">{t}</span> : null)(cmdTarget(S, c))}</div>
      <div class="cdesc">{c.desc}</div>
      {x ? <div class="cimpact">이번 비교의 영향: <b>{x.kind === 'new' ? '새로 추가된 커맨드' : x.d + '촌 ' + KIND_LABEL[x.kind]}</b>{x.kind === 'new' ? '' : ', ' + S.F[x.via].name + ' 경유'}</div> : null}
      <div class="cmeta"><span>등록 위치 <span class="mono">{c.reg}</span></span><span>핸들러 <span class="mono">{S.F[c.root].name}</span></span></div>
      <div class="cmeta"><span>도달하는 함수 <b>{reached.n}</b>개</span><span>거치는 {unit()} <b>{Object.keys(byCrate).length}</b>개</span><span>비동기·네트워크 경계 <b>{bounds}</b>곳</span></div>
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
  return <section><span class="label">이번 비교에서 바뀐 코드 <span class={'dchip d-' + f.d}>{dlabel(f.d)}</span></span>
    {by ? <p class="explain">{by}</p> : null}
    <div class="codecap"><span>{f.file}:{f.line}</span><span>{f.d === 'mod' ? '+' + ops.filter(o => o[0] === '+').length + ' −' + ops.filter(o => o[0] === '-').length : dlabel(f.d)}</span></div><pre class="code codediff" innerHTML={lines} />
    {tests.length ? <><span class="label">이 함수에 닿는 테스트 {tests.length}</span><div class="tlist">{tests.map(t => <span>{t.name}</span>)}</div></> : null}
  </section>;
}

/** Command rows the detail panel draws at once (more than its height shows), then after each frame. */
const KIN_FIRST = 40, KIN_STEP = 100;

export function Inspector(): JSX.Element {
  return <>{(() => {
    const id = inspected();
    if (!id) return null;
    const S = snap(), F = S.F, f = F[id], kin = kinship(id), reach = new Set(kin.map(k => k.c.id));
    const un = S.CMDS.filter(c => !reach.has(c.id)), c0 = S.CMD[cur()], p = pathTo(c0.id, id);
    const callers = callersOf(id), callees = S.E[id] || [], isHandler = S.CMDS.some(c => c.root === id);
    // a function many commands reach lists them all; the rows past the panel's height come later,
    // once clicks have stopped for a moment (drawing them took the processor from the next click)
    const kinShown = progressive(kin.length, KIN_FIRST, KIN_STEP, true);
    const link = (x: string, e: EdgeV | null) => <button data-inspect={x} onClick={() => inspectLink(x)}><EkTag e={e} /><span><FnName n={F[x].name} /></span></button>;
    return <>
      <section><span class="label">선택한 함수</span><h2><FnName n={f.name} /></h2><span class="loc">{f.file}:{f.line}<FileBadge path={f.file} /></span><div><CrateChip cr={f.cr} /></div>{f.lt ? <p class="libt">라이브러리가 부르는 구현: <span class="mono">{f.lt}</span></p> : null}<p>{f.sum}</p>{docRest(f) ? <p class="explain">{docRest(f)}</p> : null}{f.note ? <p class="note">{f.note}</p> : null}</section>
      <DiffSection f={f} />
      <ChartSection id={id} />
      <section><span class="label">커맨드와의 촌수</span>
        {kin.length ? <div class="kin"><For each={kin.slice(0, kinShown())}>{k => <button data-reveal={k.c.id} onClick={() => { reveal(k.c.id, id, true); focusIfGraph(); }}><span class="c"><span class={'verb ' + k.c.verb}>{k.c.verb}</span><span>{k.c.label}{(t => t ? <small class="tg"> · {t}</small> : null)(cmdTarget(S, k.c))}</span></span>
          <span class="chon">{k.d}<small>촌</small></span>
          {k.ind ? <span class="dir i">간접 · {k.via.join(', ')}</span> : <span class="dir d">직접</span>}</button>}</For></div> : <NoKin id={id} />}
        <p class="explain">촌수는 커맨드 핸들러를 1촌으로 두고 가장 짧은 호출 경로의 단계 수입니다. 간접은 채널, 별도 태스크, 네트워크를 한 번 이상 건넌다는 뜻입니다.</p>
        {un.length ? <details class="unreach"><summary>호출 경로가 없는 커맨드 {un.length}개</summary><p>{un.map(c => c.verb + ' ' + c.label).join(', ')}</p></details> : null}
      </section>
      <section><span class="label">{c0.verb + ' ' + c0.label} 에서 오는 경로</span>
        {p ? <div class="trail">{p.map((s, i) => {
          const ind = !!(s.e && ENG.INDIRECT.has(s.e.k));
          return <>{i ? <span class={'arr' + (ind ? ' ind' : '')}>{ind && s.e ? s.e.via || '⇢' : '→'}</span> : null}<button data-go={s.id} onClick={() => { reveal(cur(), s.id, true); focusIfGraph(); }}><FnName n={F[s.id].name} /></button></>;
        })}</div> : <p class="empty">현재 커맨드에서는 이 함수에 닿지 않습니다.</p>}
      </section>
      <section><span class="label">호출하는 곳 {callers.length}</span><div class="links">{callers.length ? callers.map(c => link(c.id, c.e)) : <span class="empty">{f.lt ? '없음. 라이브러리 코드가 부릅니다.' : isHandler ? '없음. 외부 커맨드의 핸들러입니다.' : '없음. 공개 그래프 안에 호출자가 없습니다.'}</span>}</div>
        <span class="label">호출하는 대상 {callees.length}</span><div class="links">{callees.length ? callees.map(e => link(e.to, e)) : <span class="empty">없음</span>}</div></section>
      <section><span class="label">코드</span><CodeBlock f={f} /></section>
    </>;
  })()}</>;
}

/** Library implementations the detail panel names for a function under them. */
const LIB_SHOWN = 3;
/** What the detail panel says when no command reaches the function: whether library code calls
 * it (a method of a trait from outside the workspace, libTrait) or reaches it through one. */
function NoKin(p: { id: string }): JSX.Element {
  const S = snap(), r = ENG.reached(S, p.id), none = '어느 외부 커맨드에서도 호출 경로가 없습니다.';
  if (r === 'library') return <p class="empty libn">{none} 저장소 밖 trait의 구현이라 라이브러리 코드가 부릅니다.</p>;
  if (r !== 'underLibrary') return <p class="empty">{none} 테스트나 예제에서만 쓸 수 있습니다.</p>;
  const lc = ENG.libraryCallers(S, p.id, LIB_SHOWN);
  return <p class="empty libn">{none} 라이브러리가 부르는 구현에서 닿습니다: {lc.ids.map((x, i) => <>{i ? ', ' : ''}<button class="linkish" data-inspect={x} onClick={() => inspectLink(x)}>{S.F[x].name}</button></>)}{lc.total > lc.ids.length ? ' 외 ' + (lc.total - lc.ids.length) + '개' : ''}</p>;
}

/** Where a search hit stands when no command reaches it. */
function unreachedNote(id: string): string {
  const S = snap(), r = ENG.reached(S, id);
  if (r === 'library') { const t = S.F[id].lt; return '라이브러리가 부르는 구현 · ' + t.slice(t.lastIndexOf('::') + 2); }
  return r === 'underLibrary' ? '라이브러리가 부르는 구현에서 닿음' : '외부 커맨드와 연결 없음';
}

/** The doc comment's first paragraph after the sentence the summary already shows. */
const docRest = (f: Fn): string => f.doc.startsWith(f.sum) ? f.doc.slice(f.sum.length).trim() : f.doc;

export function Results(): JSX.Element {
  return <>{(() => {
    const r = results();
    if (!r) return null;
    const top = r.rows.length ? r.rows[0].s : 1;
    return <>
      <header><span>"{r.q}" 결과 {r.rows.length}개</span><button id="rclose" onClick={() => setResultsOpen(false)}>닫기</button></header>
      {r.rows.length ? r.rows.map(({ f, s, n }) => <button class="res" data-hit={f.id} onClick={() => revealFromSearch(f.id)}><span class="n"><FnName n={f.name} /></span><span class="bar" title="관련도"><i style={'width:' + Math.round(s / top * 100) + '%'}></i></span><span class="s">{f.sum || f.doc}</span>
        <span class="w">{n ? '가장 가까운 커맨드 ' + n.c.verb + ' ' + n.c.label + ' · ' + n.d + '촌' + (n.ind ? ' · 간접' : '') : unreachedNote(f.id)}</span></button>)
        : <p class="empty">맞는 코드를 찾지 못했습니다. 다른 말로 물어보세요.</p>}
      <p class="explain" style="padding:8px 6px 2px">함수 이름, 모듈과 파일 경로(snake_case와 CamelCase 경계로 나눔), 요약, 문서 주석, 키워드를 BM25로 점수 매깁니다. 한국어는 조사를 하나 떼고 두 글자씩 끊어 맞춥니다. 어느 커맨드에서도 닿지 않는 함수는 낮추고, 상위 후보끼리 호출로 가까우면 올립니다.</p>
    </>;
  })()}</>;
}

export function Timeline(): JSX.Element {
  return <>{(() => {
    const { COMMITS, PER_COMMIT } = ctx(), on = diffOn(), B = hb(), Hd = hh();
    return COMMITS.map((c, i) => {
      const inR = on && i > B && i <= Hd, role = on ? (i === B ? '기준' : i === Hd ? '비교' : '') : (i === Hd ? '보는 중' : '');
      const cls = 'tc' + (on && i === B ? ' base' : '') + (i === Hd ? ' head' : '') + (inR ? ' in' : '');
      const v = PER_COMMIT[i];
      const seg = on && i >= B && i < Hd;
      return <li class={seg ? 'inr' : ''}><button class={cls} data-commit={i} aria-pressed={i === Hd ? 'true' : 'false'} title={c.sha + (c.pr ? ' · PR #' + c.pr : '') + ' · ' + c.when + ' · ' + c.title} onClick={() => chooseCommit(i)}><span class="dot"></span>
        <span class="tb"><span class="l1"><span class="sha">{c.sha.slice(0, 12)}</span>{c.base || !v ? <span class="vchip v-base">릴리스</span> : <span class={'vchip v-' + v}>{VERDICT[v][0]}</span>}{role ? <span class="role">{role}</span> : null}</span><span class="t">{c.title}</span></span></button></li>;
    });
  })()}</>;
}

/** The command that runs the selected tests (atlas-tui impact.rs test_command): cargo nextest
 * for Rust, ctest for C and C++ (gtest and Catch2 tests registered by name). ctest cannot pick
 * the tests of the targets that depend on another, so a widened selection runs them all. */
function testCmd(): string {
  const D = diff();
  if (!D) return '';
  if (cFamily()) {
    const all = 'ctest --output-on-failure';
    if (D.verdict === 'full') return all;
    if (D.verdict === 'widen' && D.hubCrates.length) return '# 타깃 ' + D.hubCrates.join(', ') + '에 의존하는 테스트 전체\n' + all;
    if (!D.tests.length) return '# 선택된 테스트 없음';
    return all + " \\\n  -R '^(" + D.tests.map(t => t.name.replace(/[\\.^$|()[\]{}*+?]/g, '\\$&')).join('|') + ")$'";
  }
  if (D.verdict === 'full') return 'cargo nextest run --workspace';
  const parts = D.tests.map(t => 'test(=' + t.name + ')');
  if (D.verdict === 'widen' && D.hubCrates.length) parts.unshift(...D.hubCrates.map(c => 'rdeps(' + c + ')'));
  if (!parts.length) return '# 선택된 테스트 없음';
  return "cargo nextest run -E '" + parts.join(' |\n  ') + "'";
}

/** Impact rows and test rows the comparison view draws at once, and then after each frame. */
const IMPACT_STEP = { rows: [12, 100], tests: [100, 400] };

export function ImpactView(): JSX.Element {
  return <>{(() => {
    const D = diff();
    if (!D) return <p class="iempty">비교가 꺼져 있습니다. 위쪽 히스토리에서 커밋을 누르거나 비교를 켜면 바뀐 함수, 영향받는 커맨드, 다시 돌릴 테스트가 여기에 나옵니다.</p>;
    const { COMMITS, TESTS } = ctx(), S = snap(), F = S.F;
    const one = D.hi === D.bi + 1, hc = COMMITS[D.hi], bc = COMMITS[D.bi];
    const total = TESTS.filter(t => (t.since || 0) <= D.hi).length;
    const fnN = D.n.add + D.n.mod + D.n.del;
    const vd = VERDICT[D.verdict], hit = D.rules.filter(r => r.hit && r.level !== 'info');
    const ch = Object.keys(D.st) as string[];
    const shownI = progressive(D.impact.length, IMPACT_STEP.rows[0], IMPACT_STEP.rows[1], true);
    return <>
      <div class="ihead"><span class="label">{one ? '커밋 1개' : '커밋 ' + (D.hi - D.bi) + '개'}</span><h2>{one ? hc.title : bc.sha + ' 이후 ' + (D.hi - D.bi) + '개 커밋'}</h2>
        <span class="range">{bc.sha + '..' + hc.sha + (one && hc.pr ? ' · PR #' + hc.pr : '') + ' · ' + hc.when + ' 머지 · 파일 ' + D.files.length + '개'}</span></div>
      <div class={'verdict v-' + D.verdict}><span class="label">PR 단계 테스트 판정</span><h3>{vd[0]}</h3><p>{vd[1] + '. ' + (hit.length ? '걸린 규칙: ' + hit.map(r => ruleLabel(r.id)).join(', ') + '.' : '걸린 규칙이 없습니다.')}</p>
        <div class="vstats"><span>바뀐 함수 <b>{fnN}</b>개 (추가 {D.n.add}, 수정 {D.n.mod}, 삭제 {D.n.del})</span><span>호출 관계 <b>+{D.eAdd} −{D.eDel}</b></span><span>영향받는 커맨드 <b>{D.impact.length}</b> / {S.CMDS.length}</span><span>실행할 테스트 <b>{D.verdict === 'full' ? total : D.tests.length}</b> / {total}{D.verdict === 'widen' && D.hubCrates.length ? ' + ' + unit() + ' 범위' : ''}</span></div></div>
      <section class="isec"><span class="label">영향받는 외부 커맨드 {D.impact.length}</span>
        {D.impact.length ? null : <p class="iempty">바뀐 {langWord()} 함수가 없어서 호출 그래프로는 영향받는 커맨드를 찾지 못했습니다.{D.verdict === 'full' ? ' 그래서 아래 규칙에 따라 전체 테스트를 돌립니다.' : ''}</p>}
        <For each={D.impact.slice(0, shownI())}>{x => {
          const why = x.kind === 'new' ? '이 비교에서 새로 등록된 커맨드입니다. 등록 위치 ' + x.c.reg :
            x.kind === 'data' ? F[x.via].name + '까지는 호출로 닿고, 거기서부터는 ' + (x.group ? x.group.label : '') + '으로 바뀐 코드와 이어집니다. 호출 경로에는 나타나지 않는 결합입니다.' :
            '바뀐 함수 ' + F[x.via].name + (x.kind === 'ind' ? '까지 채널이나 네트워크를 건너 닿습니다.' : '까지 호출로 바로 닿습니다.');
          return <div class="irow"><span class="c"><span class={'verb ' + x.c.verb}>{x.c.verb}</span><span>{x.c.label}</span></span>
            <span class="chon">{x.d}<small>촌</small></span><div class="why"><span class={'kchip k-' + x.kind}>{KIND_LABEL[x.kind]}</span>
              <div class="ipath">{x.ids.map((id, i) => {
                const e = x.edges[i - 1], ind = !!(e && ENG.INDIRECT.has(e.k));
                return <>{i ? <span class={'arr' + (ind ? ' ind' : '')}>{ind ? e.via || '⇢' : '→'}</span> : null}<button data-ireveal={x.c.id + '|' + id} class={i === x.ids.length - 1 ? 'hitfn' : undefined} onClick={() => revealImpact(x.c.id, id)}><FnName n={F[id].name} /></button></>;
              })}</div><span class="ifoot">{why}</span></div></div>;
        }}</For>
      </section>
      {shownI() < D.impact.length ? null : (() => {
        // below the impact list: drawn when the list is whole
        const shownT = progressive(D.tests.length, IMPACT_STEP.tests[0], IMPACT_STEP.tests[1], true);
        return <>
        <section class="isec"><span class="label">다시 돌릴 테스트 {D.verdict === 'full' ? '(전체 실행. 아래는 그래프로 고른 결과로, 참고용)' : D.tests.length + '개'}</span>
          {D.tests.length ? <div class="twrap"><table class="ttable"><thead><tr><th>테스트</th><th>종류</th><th>고른 이유</th></tr></thead><tbody>
            <For each={D.tests.slice(0, shownT())}>{t => <tr><td class="n">{t.name}</td><td class="k">{t.kind}</td><td class={'r' + (t.reason.kind === 'data' ? ' data' : '')}>{reasonText(t.reason)}</td></tr>}</For></tbody></table></div>
            : <p class="iempty">바뀐 함수에 닿는 테스트가 없습니다.</p>}
          {D.verdict === 'full' ? <p class="ifoot">PR 단계에서는 테스트 {total}개를 모두 돌립니다.</p>
            : D.skipped.length ? <details class="unreach"><summary>이번에 건너뛰는 테스트 {D.skipped.length}개</summary><p class="mono">{D.skipped.map(t => t.name).join(', ')}</p></details> : null}
          <div class="cmdline"><pre id="ncmd">{testCmd()}</pre><button id="ncopy" onClick={ev => copyCommand(ev.currentTarget)}>복사</button></div>
        </section>
        <section class="isec"><span class="label">판정 규칙</span><ul class="rules">{D.rules.map(r => <li class={r.hit ? 'hit ' + r.level : ''}><span class="st">{r.hit ? (r.level === 'full' ? '전체 실행' : r.level === 'widen' ? '범위 넓힘' : '참고') : '해당 없음'}</span><b>{ruleLabel(r.id)}</b><span class="dt">{ruleDetail(r)}</span></li>)}</ul></section>
        <section class="isec"><span class="label">바뀐 파일과 함수</span><div class="flist">{D.files.map(f => <span class="f"><span class="p">{f.path}</span><span class="pa">+{f.add}</span><span class="pd">−{f.del}</span>{one ? null : <span class="mono hnote">{f.sha}</span>}</span>)}</div>
          {ch.length ? <div class="fnchips">{ch.map(id => <button data-inspect={id} onClick={() => inspectLink(id)}><span class={'dchip d-' + D.st[id]}>{DLABEL[D.st[id]]}</span><FnName n={F[id].name} /></button>)}</div> : <p class="iempty">{cFamily() ? '바뀐 ' + langWord() + ' 함수가 없습니다. 바뀐 것은 빌드 설정 같은 함수 밖의 파일뿐입니다.' : '바뀐 Rust 함수가 없습니다. 바뀐 것은 의존성 잠금 파일뿐입니다.'}</p>}</section>
        <p class="ifoot">머지 후에는 전체 CI를 한 번 더 돌립니다. 거기서 실패한 테스트가 이 선택에서 빠져 있었다면 놓침으로 기록하고, 원인을 판정 규칙에 더합니다.</p>
        </>;
      })()}
    </>;
  })()}</>;
}
