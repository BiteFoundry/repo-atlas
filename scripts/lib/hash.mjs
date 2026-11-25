// Body hash (hash v1) used to decide whether a function changed between two snapshots.
// The Rust implementation must give the same result for every case in fixtures/hash/cases.json.
//
// Normalization:
// - comments are dropped: //, ///, //!, and /* */ blocks, which nest in Rust
// - string, byte string, raw string (r"..", r#".."#, br"..") and char literals are kept exactly as written
// - a quote that does not close one code point later is a lifetime or a label ('a, 'static), not a char literal
// - whitespace and comments between tokens disappear, except that one space stays between two word
//   characters (letters, digits, _), so "pub fn" stays apart while "foo ( a )" becomes "foo(a)"
// The result does not change when code is reformatted or comments are edited.
import { createHash } from 'node:crypto';

const isWord = c => c !== undefined && /[\p{L}\p{N}_]/u.test(c);

export function normalizeRust(code) {
  const s = Array.from(code), n = s.length, out = [];
  let i = 0, gap = false;
  const emit = chars => {
    if (gap && out.length && isWord(out[out.length - 1]) && isWord(chars[0])) out.push(' ');
    gap = false;
    for (const ch of chars) out.push(ch);
  };
  while (i < n) {
    const c = s[i], d = s[i + 1];
    if (/\s/u.test(c)) { gap = true; i++; continue; }
    if (c === '/' && d === '/') { while (i < n && s[i] !== '\n') i++; gap = true; continue; }
    if (c === '/' && d === '*') {
      let depth = 1; i += 2;
      while (i < n && depth) {
        if (s[i] === '/' && s[i + 1] === '*') { depth++; i += 2; }
        else if (s[i] === '*' && s[i + 1] === '/') { depth--; i += 2; }
        else i++;
      }
      gap = true; continue;
    }
    if ((c === 'r' || ((c === 'b' || c === 'c') && d === 'r')) && !isWord(s[i - 1])) {
      let j = i + (c === 'r' ? 1 : 2), hashes = 0;
      while (s[j] === '#') { hashes++; j++; }
      if (s[j] === '"') {
        let k = j + 1;
        for (; k < n; k++) {
          if (s[k] !== '"') continue;
          let h = 0; while (h < hashes && s[k + 1 + h] === '#') h++;
          if (h === hashes) { k += 1 + hashes; break; }
        }
        emit(s.slice(i, Math.min(k, n))); i = Math.min(k, n); continue;
      }
    }
    if (c === '"') {
      let k = i + 1;
      while (k < n && s[k] !== '"') { if (s[k] === '\\') k++; k++; }
      k = Math.min(k + 1, n);
      emit(s.slice(i, k)); i = k; continue;
    }
    if (c === "'") {
      if (d === '\\') { let k = i + 3; while (k < n && s[k] !== "'") k++; k = Math.min(k + 1, n); emit(s.slice(i, k)); i = k; continue; }
      if (s[i + 2] === "'" && d !== undefined) { emit(s.slice(i, i + 3)); i += 3; continue; }
      emit([c]); i++; continue;
    }
    emit([c]); i++;
  }
  return out.join('');
}

export const bodyHash = code => createHash('sha256').update(normalizeRust(code)).digest('hex').slice(0, 16);
