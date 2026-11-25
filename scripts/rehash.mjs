// Recomputes every function hash in an atlas-data file with scripts/lib/hash.mjs and writes the file back.
// usage: node scripts/rehash.mjs <atlas-data.json>
import { readFileSync, writeFileSync } from 'node:fs';
import { bodyHash } from './lib/hash.mjs';

const p = process.argv[2];
if (!p) { console.error('usage: node scripts/rehash.mjs <atlas-data.json>'); process.exit(2); }
const d = JSON.parse(readFileSync(p, 'utf8'));
let n = 0, changed = 0;
const fix = f => { const h = bodyHash(f.code); n++; if (f.hash !== h) { f.hash = h; changed++; } };
d.base.functions.forEach(fix);
for (const c of d.commits || []) { const fx = (c.delta || {}).functions || {}; (fx.added || []).forEach(fix); (fx.modified || []).forEach(fix); }
writeFileSync(p, JSON.stringify(d, null, 1) + '\n');
console.log('functions ' + n + ', hashes changed ' + changed);
