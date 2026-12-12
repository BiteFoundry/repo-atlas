// Sentences and small markup shared by the panels.
import { ctx, snap, type Fn, type Rule, type Reason, type EdgeV, type Diff, type Impact } from './store';
import { isEn, tr } from './i18n';

export const DLABEL_KO: Record<'add' | 'mod' | 'del', string> = { add: '추가', mod: '수정', del: '삭제' };
export const DLABEL_EN: Record<'add' | 'mod' | 'del', string> = { add: 'Add', mod: 'Mod', del: 'Del' };
export const dlabel = (d: string): string => (isEn() ? DLABEL_EN : DLABEL_KO)[d as 'add' | 'mod' | 'del'];
export const verdictInfo = (v: Diff['verdict']): [string, string] => {
  if (v === 'select') return [tr('선택 실행', 'Targeted'), tr('영향받는 테스트만 돌려도 됩니다', 'Run only affected tests')];
  if (v === 'widen') return [tr('선택 범위 넓힘', 'Widened'), tr('선택한 테스트에 규칙이 요구하는 범위를 더해 돌립니다', 'Run targeted tests plus rule-widened scope')];
  return [tr('전체 실행 필요', 'Full Run'), tr('그래프로 영향 범위를 확정할 수 없어서 PR 단계에서 전체 테스트를 돌립니다', 'Graph cannot bound impact; run full PR test suite')];
};
export const kindLabel = (k: Impact['kind']): string => {
  if (k === 'dir') return tr('직접', 'Direct');
  if (k === 'ind') return tr('간접', 'Indirect');
  if (k === 'data') return tr('데이터 결합', 'Data-coupled');
  return tr('새 커맨드', 'New cmd');
};
export const hopLabel = (d: number): [string, string] => isEn() ? [String(d), d === 1 ? ' hop' : ' hops'] : [String(d), '촌'];

/** C and C++ data (repo.lang c or cpp): its crates are (CMake) targets and its code is C/C++.
 * Rust data (no lang) keeps every word and mark it had. */
export const cFamily = (): boolean => { const l = ctx().DATA.repo.lang; return l === 'c' || l === 'cpp'; };
/** What the data's crates are called. */
export const unit = (): string => cFamily() ? tr('타깃', 'target') : 'crate';
/** The language in a sentence ("바뀐 Rust 함수"). */
export const langWord = (): string => { const l = ctx().DATA.repo.lang; return l === 'c' ? 'C' : l === 'cpp' ? 'C++' : 'Rust'; };
export const ruleLabel = (id: Rule['id']): string => {
  if (id === 'deps') return tr('의존성 또는 빌드 파일 변경', 'Dependency or build file changed');
  if (id === 'coupling') return tr('데이터로 결합된 코드 변경', 'Data-coupled code changed');
  if (id === 'hub') return tr('공통 유틸 변경', 'Shared utility changed');
  if (id === 'coverage') return tr('테스트 의존성 분석 공백', 'Test coverage analysis gap');
  return cFamily() ? tr('가상 함수 구현체를 거치는 경로', 'Path traverses virtual dispatch') : tr('dyn 구현체를 거치는 경로', 'Path traverses dyn dispatch');
};
function edgeKindLabel(e: EdgeV): [string, string] | undefined {
  if (e.k === 'mw') return ['ek-mw', e.via || tr('미들웨어', 'Middleware')];
  if (e.k === 'dyn') return ['ek-dyn', e.via || (cFamily() ? tr('가상 호출', 'Virtual') : tr('dyn 구현체', 'dyn impl'))];
  if (e.k === 'chan') return ['ek-chan', e.via || tr('채널 ⇢', 'Channel ⇢')];
  if (e.k === 'spawn') return ['ek-chan', e.via || tr('별도 태스크 ⇢', 'Task ⇢')];
  if (e.k === 'net') return ['ek-net', e.via || tr('네트워크 ⇢', 'Network ⇢')];
}

/** Show the reason for inferred calls and the usual labels for other edge kinds. */
export function ekOf(e: EdgeV): [string, string] | undefined {
  if (e.k === 'call' && e.conf === 'inferred' && e.via) return ['', e.via + tr(' (추론)', ' (inferred)')];
  return edgeKindLabel(e);
}

const groupOf = (id: string) => {
  const g = ctx().COUPLINGS.find(x => x.id === id);
  if (!g) throw new Error('coupling ' + id + ' not in the data');
  return g;
};
type Ev = { gaps: string[]; packages: string[]; paths: string[]; groups: string[]; fns: string[]; crates: string[] };
function fileEvidence(r: Rule, ev: Partial<Ev>): string {
  const { POLICY } = ctx();
  if (r.id === 'coverage') return [...(ev.gaps || []), ...(ev.paths || []), ...(ev.packages || [])].join(', ');
  return r.hit
    ? (ev.paths || []).join(', ') + tr(' 변경. 함수 diff에 드러나지 않는 동작 변화가 있을 수 있다.', ' changed. Behavior outside function diffs may be affected.')
    : (POLICY.fullRunLabel || tr('전체 실행 대상 파일', 'Full-run trigger files')) + tr(' 변경 없음', ' unchanged');
}

export function ruleDetail(r: Rule): string {
  const ev = r.evidence as Partial<Ev>, { COUPLINGS } = ctx(), F = snap().F;
  if (r.id === 'coverage' || r.id === 'deps') return fileEvidence(r, ev);
  if (r.id === 'coupling') return r.hit
    ? (ev.groups || []).map(id => groupOf(id).label + ': ' + groupOf(id).note).join(' ') + tr(' 결합된 쪽에 닿는 테스트를 함께 고른다.', ' Selecting tests reaching coupled code.')
    : (COUPLINGS.length ? tr('등록된 데이터 결합(', 'No changes hitting registered data couplings (') + COUPLINGS.map(g => g.label).join(', ') + tr(')에 닿는 변경 없음', ')') : tr('등록된 데이터 결합 없음', 'No registered data couplings'));
  if (r.id === 'hub') return r.hit
    ? (ev.fns || []).map(id => F[id].name).join(', ') + tr(' 변경. 호출 지점이 많아 ', ' changed. High fan-in; widening tests to dependent ') + (ev.crates || []).join(', ') + tr('에 의존하는 ' + unit() + ' 전체 테스트로 넓힌다.', ' ' + unit() + 's.')
    : tr('공통 유틸로 표시된 함수 변경 없음', 'No shared utility functions changed');
  return r.hit ? tr('구현체 전부를 영향 범위에 넣었다.', 'Included all dispatch implementations in impact.') : cFamily() ? tr('영향 경로에 가상 함수 호출 없음', 'No virtual calls on affected paths') : tr('영향 경로에 dyn 호출 없음', 'No dyn calls on affected paths');
}
export function reasonText(r: Reason): string {
  const F = snap().F;
  if (r.kind === 'coverage') return tr('분석 공백으로 확대된 실행 범위', 'Widened due to analysis gap');
  if (r.kind === 'new') return tr('이 비교에서 추가된 테스트', 'Test added in this diff');
  if (r.kind === 'dep') return ({ const: tr('상수 변경', 'Const changed'), type: tr('타입 스키마 변경', 'Type schema changed'), helper: tr('테스트 헬퍼 변경', 'Test helper changed') })[r.depKind] + ' · ' + r.id;
  if (r.kind === 'inputFile') return tr('입력 파일 변경: ', 'Input file changed: ') + r.path;
  if (r.kind === 'call') return '→ ' + F[r.fn].name + (r.d === 1 ? tr(' (직접 호출)', ' (direct)') : tr(' (' + r.d + '단계)', ' (' + r.d + ' hops)'));
  return tr('데이터 결합: ', 'Data coupling: ') + groupOf(r.group).label + ' (' + F[r.fn].name + ')';
}

export const esc = (s: unknown): string => String(s).replace(/[&<>"]/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c] as string);
const RX = /(\/\/[^\n]*)|("(?:\\.|[^"\\])*")|(b?'(?:\\.|[^'\\])')|(#\[[^\]]*\])|\b(fn|pub|async|await|let|mut|if|else|match|for|while|loop|in|return|impl|trait|struct|enum|use|mod|self|Self|Some|None|Ok|Err|move|ref|where|as|const|static|crate|super|continue|break|dyn|true|false)\b|\b([A-Z][A-Za-z0-9_]*)\b|\b([a-z_][a-z0-9_]*)!|\b(\d[\d_]*)\b|('[a-z_]+)/g;
const CLS = [null, 't-com', 't-str', 't-str', 't-attr', 't-kw', 't-type', 't-mac', 't-num', 't-lt'];
/** C and C++ (atlas-tui code.rs RX_C): comments (a block comment's own line, or a line inside one
 * that starts with *), strings and characters with their prefixes, preprocessor lines, keywords,
 * ALL_CAPS macros and constants, capitalized types, numbers with digit separators. */
const RX_C = /(\/\/.*|\/\*.*?(?:\*\/|$)|^\s*\*(?:[\s/].*)?$)|((?:u8|[uUL])?"(?:\\.|[^"\\])*")|((?:u8|[uUL])?'(?:\\.|[^'\\])+')|(^\s*#.*)|\b(alignas|alignof|asm|auto|bool|break|case|catch|char|char8_t|char16_t|char32_t|class|co_await|co_return|co_yield|concept|const|consteval|constexpr|constinit|const_cast|continue|decltype|default|delete|do|double|dynamic_cast|else|enum|explicit|export|extern|false|final|float|for|friend|goto|if|inline|int|long|mutable|namespace|new|noexcept|nullptr|operator|override|private|protected|public|register|reinterpret_cast|requires|restrict|return|short|signed|sizeof|static|static_assert|static_cast|struct|switch|template|this|thread_local|throw|true|try|typedef|typeid|typename|union|unsigned|using|virtual|void|volatile|wchar_t|while)\b|\b([A-Z][A-Z0-9_]+)\b|\b([A-Z][A-Za-z0-9_]*)\b|\b(0[xX][0-9a-fA-F']+|\d[\d']*(?:\.\d+)?(?:[eE][+-]?\d+)?)[uUlLfF]*\b/g;
const CLS_C = [null, 't-com', 't-str', 't-str', 't-attr', 't-kw', 't-mac', 't-type', 't-num'];
/** One line of code as highlighted HTML: Rust, or C and C++ for their data. */
export function hl(line: string): string {
  const c = cFamily(), rx = c ? RX_C : RX, cls = c ? CLS_C : CLS;
  let out = '', last = 0, m: RegExpExecArray | null; rx.lastIndex = 0;
  while ((m = rx.exec(line))) {
    out += esc(line.slice(last, m.index));
    const gi = m.findIndex((g, i) => i > 0 && g !== undefined);
    out += '<span class="' + cls[gi] + '">' + esc(m[0]) + '</span>';
    last = m.index + m[0].length;
  }
  return out + esc(line.slice(last));
}

/** Where a C or C++ name has its top-level ( and <, outside any other bracket. */
function topLevel(s: string): [number, string][] {
  let angle = 0, paren = 0; const out: [number, string][] = [];
  for (let i = 0; i < s.length; i++) {
    const c = s[i];
    if ((c === '<' || c === '(') && angle === 0 && paren === 0) out.push([i, c]);
    if (c === '<') angle++; else if (c === '>') angle = Math.max(0, angle - 1);
    else if (c === '(') paren++; else if (c === ')') paren = Math.max(0, paren - 1);
  }
  return out;
}
/** s with the insides of its top-level brackets of kind open replaced by …, only the first
 * (the parameter list) when first is set. */
function collapse(s: string, open: string, close: string, first: boolean): string {
  let out = '', last = 0;
  for (const [at, c] of topLevel(s)) {
    if (c !== open || at < last) continue;
    let depth = 0, end = s.length;
    for (let i = at; i < s.length; i++) { if (s[i] === open) depth++; else if (s[i] === close && --depth === 0) { end = i + 1; break; } }
    out += s.slice(last, at + 1) + (end > at + 2 ? '…' : '') + s.slice(end - 1, end);
    last = end;
    if (first) break;
  }
  return out + s.slice(last);
}
/** A C or C++ function name made to fit where the cut is least missed (atlas-tui text.rs
 * short_name): the parameter list first, then template arguments, then leading qualifiers, and
 * only then anywhere, with …. */
export function shortName(name: string, fits: (s: string) => boolean): string {
  if (fits(name)) return name;
  let s = collapse(name, '(', ')', true); if (fits(s)) return s;
  s = collapse(s, '<', '>', false); if (fits(s)) return s;
  let rest = s;
  for (let i = rest.indexOf('::'); i >= 0 && i + 2 < rest.length; i = rest.indexOf('::')) {
    rest = rest.slice(i + 2);
    if (fits('…::' + rest)) return '…::' + rest;
  }
  const chars = [...s];
  for (let n = chars.length - 1; n > 0; n--) { const t = chars.slice(0, n).join('') + '…'; if (fits(t)) return t; }
  return '…';
}
/** A function name as HTML for a list or the tree: C and C++ names may break after ::, a comma or
 * an opening bracket rather than inside a word. */
export const nameHTML = (name: string): string => cFamily() ? esc(name).replace(/(::|,|\(|&lt;)/g, '$1<wbr>') : esc(name);
/** The kind of C or C++ file a path is, for a badge beside it; '' for Rust data and other files. */
export function fileBadge(path: string): string {
  if (!cFamily()) return '';
  const ext = path.slice(path.lastIndexOf('.') + 1), lang = ctx().DATA.repo.lang;
  if (ext === 'c') return 'C';
  if (['cc', 'cpp', 'cxx', 'c++', 'C'].includes(ext)) return 'C++';
  if (ext === 'h') return lang === 'c' ? tr('C 헤더', 'C Header') : tr('헤더', 'Header');
  if (['hpp', 'hh', 'hxx', 'h++', 'H', 'ipp', 'tpp'].includes(ext)) return tr('C++ 헤더', 'C++ Header');
  return '';
}
const badgeHTML = (path: string): string => { const b = fileBadge(path); return b ? '<span class="fbadge">' + b + '</span>' : ''; };
/** The numbered lines of a function body, as the inside of a pre.code. */
export const codeLines = (f: Fn): string => f.code.split('\n').map((l, i) => '<span class="ln" data-n="' + (f.line + i) + '">' + (hl(l) || ' ') + '</span>').join('');
/** Code caption and body as HTML, for the tree (drawn by hand). */
export const codeBlockHTML = (f: Fn): string =>
  '<div class="codecap"><span>' + esc(f.file) + ':' + f.line + badgeHTML(f.file) + '</span><span>' + esc(ctx().CR[f.cr]) + '</span></div><pre class="code">' + codeLines(f) + '</pre>';
export const crateChipHTML = (cr: string, n?: number): string =>
  '<span class="crate"><i style="background:var(--cr' + ctx().CRI[cr] + ')"></i>' + esc(ctx().CR[cr]) + (n ? ' · ' + n : '') + '</span>';
export const ekTagHTML = (e: EdgeV | null): string => {
  const k = e && ekOf(e);
  return k ? '<span class="ek ' + k[0] + '">' + esc(k[1]) + '</span>' : '';
};
