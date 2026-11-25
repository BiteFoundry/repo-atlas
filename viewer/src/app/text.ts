// Sentences and small markup shared by the panels.
import { ctx, snap, type Fn, type Rule, type Reason, type EdgeV, type Diff, type Impact } from './store';

export const DLABEL: Record<'add' | 'mod' | 'del', string> = { add: '추가', mod: '수정', del: '삭제' };
export const dlabel = (d: string): string => DLABEL[d as keyof typeof DLABEL];
export const RULE_LABEL: Record<Rule['id'], string> = { deps: '의존성 또는 빌드 파일 변경', coupling: '데이터로 결합된 코드 변경', hub: '공통 유틸 변경', dyn: 'dyn 구현체를 거치는 경로' };
export const VERDICT: Record<Diff['verdict'], [string, string]> = {
  select: ['선택 실행', '영향받는 테스트만 돌려도 됩니다'],
  widen: ['선택 범위 넓힘', '선택한 테스트에 규칙이 요구하는 범위를 더해 돌립니다'],
  full: ['전체 실행 필요', '그래프로 영향 범위를 확정할 수 없어서 PR 단계에서 전체 테스트를 돌립니다'],
};
export const KIND_LABEL: Record<Impact['kind'], string> = { dir: '직접', ind: '간접', data: '데이터 결합', new: '새 커맨드' };
export const EK: Partial<Record<EdgeV['k'], [string, string]>> = { mw: ['ek-mw', '미들웨어'], dyn: ['ek-dyn', 'dyn 구현체'], chan: ['ek-chan', '채널 ⇢'], net: ['ek-net', '네트워크 ⇢'] };

const groupOf = (id: string) => {
  const g = ctx().COUPLINGS.find(x => x.id === id);
  if (!g) throw new Error('coupling ' + id + ' not in the data');
  return g;
};
type Ev = { paths: string[]; groups: string[]; fns: string[]; crates: string[] };
export function ruleDetail(r: Rule): string {
  const ev = r.evidence as Partial<Ev>, { COUPLINGS, POLICY } = ctx(), F = snap().F;
  if (r.id === 'deps') return r.hit ? (ev.paths || []).join(', ') + ' 변경. 함수 diff에 드러나지 않는 동작 변화가 있을 수 있다.' : (POLICY.fullRunLabel || '전체 실행 대상 파일') + ' 변경 없음';
  if (r.id === 'coupling') return r.hit ? (ev.groups || []).map(id => groupOf(id).label + ': ' + groupOf(id).note).join(' ') + ' 결합된 쪽에 닿는 테스트를 함께 고른다.'
    : (COUPLINGS.length ? '등록된 데이터 결합(' + COUPLINGS.map(g => g.label).join(', ') + ')에 닿는 변경 없음' : '등록된 데이터 결합 없음');
  if (r.id === 'hub') return r.hit ? (ev.fns || []).map(id => F[id].name).join(', ') + ' 변경. 호출 지점이 많아 ' + (ev.crates || []).join(', ') + '에 의존하는 crate 전체 테스트로 넓힌다.' : '공통 유틸로 표시된 함수 변경 없음';
  return r.hit ? '구현체 전부를 영향 범위에 넣었다.' : '영향 경로에 dyn 호출 없음';
}
export function reasonText(r: Reason): string {
  const F = snap().F;
  if (r.kind === 'new') return '이 비교에서 추가된 테스트';
  if (r.kind === 'call') return '→ ' + F[r.fn].name + (r.d === 1 ? ' (직접 호출)' : ' (' + r.d + '단계)');
  return '데이터 결합: ' + groupOf(r.group).label + ' (' + F[r.fn].name + ')';
}

export const esc = (s: unknown): string => String(s).replace(/[&<>"]/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c] as string);
const RX = /(\/\/[^\n]*)|("(?:\\.|[^"\\])*")|(b?'(?:\\.|[^'\\])')|(#\[[^\]]*\])|\b(fn|pub|async|await|let|mut|if|else|match|for|while|loop|in|return|impl|trait|struct|enum|use|mod|self|Self|Some|None|Ok|Err|move|ref|where|as|const|static|crate|super|continue|break|dyn|true|false)\b|\b([A-Z][A-Za-z0-9_]*)\b|\b([a-z_][a-z0-9_]*)!|\b(\d[\d_]*)\b|('[a-z_]+)/g;
const CLS = [null, 't-com', 't-str', 't-str', 't-attr', 't-kw', 't-type', 't-mac', 't-num', 't-lt'];
/** One line of Rust as highlighted HTML. */
export function hl(line: string): string {
  let out = '', last = 0, m: RegExpExecArray | null; RX.lastIndex = 0;
  while ((m = RX.exec(line))) {
    out += esc(line.slice(last, m.index));
    const gi = m.findIndex((g, i) => i > 0 && g !== undefined);
    out += '<span class="' + CLS[gi] + '">' + esc(m[0]) + '</span>';
    last = m.index + m[0].length;
  }
  return out + esc(line.slice(last));
}
/** The numbered lines of a function body, as the inside of a pre.code. */
export const codeLines = (f: Fn): string => f.code.split('\n').map((l, i) => '<span class="ln" data-n="' + (f.line + i) + '">' + (hl(l) || ' ') + '</span>').join('');
/** Code caption and body as HTML, for the tree (drawn by hand). */
export const codeBlockHTML = (f: Fn): string =>
  '<div class="codecap"><span>' + esc(f.file) + ':' + f.line + '</span><span>' + esc(ctx().CR[f.cr]) + '</span></div><pre class="code">' + codeLines(f) + '</pre>';
export const crateChipHTML = (cr: string, n?: number): string =>
  '<span class="crate"><i style="background:var(--cr' + ctx().CRI[cr] + ')"></i>' + esc(ctx().CR[cr]) + (n ? ' · ' + n : '') + '</span>';
export const ekTagHTML = (e: EdgeV | null): string => {
  const k = e && EK[e.k];
  return e && k ? '<span class="ek ' + k[0] + '">' + esc(e.via || k[1]) + '</span>' : '';
};
