// Sentences and small markup shared by the panels.
import { ctx, snap, type Fn, type Rule, type Reason, type EdgeV, type Diff, type Impact } from './store';

export const DLABEL: Record<'add' | 'mod' | 'del', string> = { add: '추가', mod: '수정', del: '삭제' };
export const dlabel = (d: string): string => DLABEL[d as keyof typeof DLABEL];
export const RULE_LABEL: Record<Rule['id'], string> = { deps: '의존성 또는 빌드 파일 변경', coupling: '데이터로 결합된 코드 변경', hub: '공통 유틸 변경', coverage: '테스트 의존성 분석 공백', dyn: 'dyn 구현체를 거치는 경로' };
export const VERDICT: Record<Diff['verdict'], [string, string]> = {
  select: ['선택 실행', '영향받는 테스트만 돌려도 됩니다'],
  widen: ['선택 범위 넓힘', '선택한 테스트에 규칙이 요구하는 범위를 더해 돌립니다'],
  full: ['전체 실행 필요', '그래프로 영향 범위를 확정할 수 없어서 PR 단계에서 전체 테스트를 돌립니다'],
};
export const KIND_LABEL: Record<Impact['kind'], string> = { dir: '직접', ind: '간접', data: '데이터 결합', new: '새 커맨드' };
export const EK: Partial<Record<EdgeV['k'], [string, string]>> = { mw: ['ek-mw', '미들웨어'], dyn: ['ek-dyn', 'dyn 구현체'], chan: ['ek-chan', '채널 ⇢'], spawn: ['ek-chan', '별도 태스크 ⇢'], net: ['ek-net', '네트워크 ⇢'] };

/** C and C++ data (repo.lang c or cpp): its crates are (CMake) targets and its code is C/C++.
 * Rust data (no lang) keeps every word and mark it had. */
export const cFamily = (): boolean => { const l = ctx().DATA.repo.lang; return l === 'c' || l === 'cpp'; };
/** What the data's crates are called. */
export const unit = (): string => cFamily() ? '타깃' : 'crate';
/** The language in a sentence ("바뀐 Rust 함수"). */
export const langWord = (): string => { const l = ctx().DATA.repo.lang; return l === 'c' ? 'C' : l === 'cpp' ? 'C++' : 'Rust'; };
export const ruleLabel = (id: Rule['id']): string => id === 'dyn' && cFamily() ? '가상 함수 구현체를 거치는 경로' : RULE_LABEL[id];
/** Show the reason for inferred calls and the usual labels for other edge kinds. */
export function ekOf(e: EdgeV): [string, string] | undefined {
  if (e.k === 'call' && e.conf === 'inferred' && e.via) return ['', e.via + ' (추론)'];
  const tag = e.k === 'dyn' && cFamily() ? ['ek-dyn', '가상 호출'] : EK[e.k];
  if (tag) return [tag[0], e.via || tag[1]];
}

const groupOf = (id: string) => {
  const g = ctx().COUPLINGS.find(x => x.id === id);
  if (!g) throw new Error('coupling ' + id + ' not in the data');
  return g;
};
type Ev = { gaps: string[]; packages: string[]; paths: string[]; groups: string[]; fns: string[]; crates: string[] };
export function ruleDetail(r: Rule): string {
  const ev = r.evidence as Partial<Ev>, { COUPLINGS, POLICY } = ctx(), F = snap().F;
  if (r.id === 'coverage') return [...(ev.gaps || []), ...(ev.paths || []), ...(ev.packages || [])].join(', ');
  if (r.id === 'deps') return r.hit ? (ev.paths || []).join(', ') + ' 변경. 함수 diff에 드러나지 않는 동작 변화가 있을 수 있다.' : (POLICY.fullRunLabel || '전체 실행 대상 파일') + ' 변경 없음';
  if (r.id === 'coupling') return r.hit ? (ev.groups || []).map(id => groupOf(id).label + ': ' + groupOf(id).note).join(' ') + ' 결합된 쪽에 닿는 테스트를 함께 고른다.'
    : (COUPLINGS.length ? '등록된 데이터 결합(' + COUPLINGS.map(g => g.label).join(', ') + ')에 닿는 변경 없음' : '등록된 데이터 결합 없음');
  if (r.id === 'hub') return r.hit ? (ev.fns || []).map(id => F[id].name).join(', ') + ' 변경. 호출 지점이 많아 ' + (ev.crates || []).join(', ') + '에 의존하는 ' + unit() + ' 전체 테스트로 넓힌다.' : '공통 유틸로 표시된 함수 변경 없음';
  return r.hit ? '구현체 전부를 영향 범위에 넣었다.' : cFamily() ? '영향 경로에 가상 함수 호출 없음' : '영향 경로에 dyn 호출 없음';
}
export function reasonText(r: Reason): string {
  const F = snap().F;
  if (r.kind === 'coverage') return '분석 공백으로 확대된 실행 범위';
  if (r.kind === 'new') return '이 비교에서 추가된 테스트';
  if (r.kind === 'dep') return ({ const: '상수 변경', type: '타입 스키마 변경', helper: '테스트 헬퍼 변경' })[r.depKind] + ' · ' + r.id;
  if (r.kind === 'inputFile') return '입력 파일 변경: ' + r.path;
  if (r.kind === 'call') return '→ ' + F[r.fn].name + (r.d === 1 ? ' (직접 호출)' : ' (' + r.d + '단계)');
  return '데이터 결합: ' + groupOf(r.group).label + ' (' + F[r.fn].name + ')';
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
  if (ext === 'h') return lang === 'c' ? 'C 헤더' : '헤더';
  if (['hpp', 'hh', 'hxx', 'h++', 'H', 'ipp', 'tpp'].includes(ext)) return 'C++ 헤더';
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
