// Body hash used to decide whether a function changed between two snapshots.
// Comments and whitespace are dropped first, so a reformat or a comment edit does not count as a change.
import { createHash } from 'node:crypto';

export function normalizeRust(code) {
  let out = '', i = 0, inStr = false;
  while (i < code.length) {
    const c = code[i], n = code[i + 1];
    if (inStr) {
      out += c;
      if (c === '\\') { out += n ?? ''; i += 2; continue; }
      if (c === '"') inStr = false;
      i++; continue;
    }
    if (c === '"') { inStr = true; out += c; i++; continue; }
    if (c === '/' && n === '/') { while (i < code.length && code[i] !== '\n') i++; continue; }
    if (c === '/' && n === '*') { const end = code.indexOf('*/', i + 2); i = end < 0 ? code.length : end + 2; continue; }
    out += c; i++;
  }
  return out.replace(/\s+/g, ' ').trim();
}

export const bodyHash = code => createHash('sha256').update(normalizeRust(code)).digest('hex').slice(0, 16);
