// Builds one offline HTML file: viewer template + atlas data + layout library + fonts.
// usage: node scripts/pack.mjs <atlas-data.json> [--out repo-atlas.html] [--encoding gzip|json] [--template viewer/template.html]
import { readFileSync, writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, join, resolve } from 'node:path';
import { gzipSync } from 'node:zlib';
import { validateAtlas } from './validate.mjs';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const args = process.argv.slice(2), opt = (k, d) => { const i = args.indexOf(k); return i >= 0 ? args.splice(i, 2)[1] : d; };
const out = resolve(opt('--out', join(root, 'repo-atlas.html')));
const encoding = opt('--encoding', 'gzip');
const templatePath = resolve(opt('--template', join(root, 'viewer/template.html')));
const dataPath = args[0];
if (!dataPath || !['gzip', 'json'].includes(encoding)) { console.error('usage: node scripts/pack.mjs <atlas-data.json> [--out file] [--encoding gzip|json] [--template file]'); process.exit(2); }

const data = JSON.parse(readFileSync(dataPath, 'utf8'));
const { errors, warnings } = validateAtlas(data);
for (const w of warnings) console.log('WARN  ' + w.code + '  ' + w.message);
if (errors.length) { for (const e of errors) console.error('ERROR ' + e.code + '  ' + e.message); console.error('데이터 오류 ' + errors.length + '건. node scripts/validate.mjs로 확인하세요.'); process.exit(1); }

const read = p => readFileSync(join(root, p));
const LATIN = 'U+0000-00FF, U+0131, U+0152-0153, U+02BB-02BC, U+02C6, U+02DA, U+02DC, U+0304, U+0308, U+0329, U+2000-206F, U+20AC, U+2122, U+2191, U+2193, U+2212, U+2215, U+FEFF, U+FFFD';
const fonts = [
  ['JetBrains Mono', '400 500', 'vendor/fonts/JetBrainsMono-latin.woff2'],   // OFL-1.1
  ['Space Grotesk', '500 600', 'vendor/fonts/SpaceGrotesk-latin.woff2'],     // OFL-1.1
].map(([family, weight, file]) =>
  "@font-face{font-family:'" + family + "';font-style:normal;font-weight:" + weight + ";font-display:swap;" +
  "src:url(data:font/woff2;base64," + read(file).toString('base64') + ") format('woff2');unicode-range:" + LATIN + "}").join('\n');

let src = readFileSync(templatePath, 'utf8').replace(/^<meta charset="utf-8">\n/, ''); // the wrapper below declares it
const swap = (from, to, what) => { if (!src.includes(from)) throw new Error('template: ' + what + ' 자리를 찾지 못함'); src = src.replace(from, () => to); };
src = src.replace(/<link rel="preconnect"[^>]*>\n/g, '').replace(/<link rel="stylesheet" href="https:\/\/fonts\.googleapis\.com[^>]*>\n/, '');
swap('<style>\n', '<style>\n' + fonts + '\n', 'style');
swap('<script src="https://cdnjs.cloudflare.com/ajax/libs/dagre/0.8.5/dagre.min.js"></script>',
  '<script>/* dagre 0.8.5 · MIT License · github.com/dagrejs/dagre */\n' + read('vendor/dagre-0.8.5.min.js').toString('utf8') + '\n</script>', 'dagre');

swap('<script src="engine.js"></script>', '<script>/* viewer/engine.js */\n' + readFileSync(join(dirname(templatePath), 'engine.js'), 'utf8') + '\n</script>', 'engine.js');

const minified = JSON.stringify(data);
const gz = gzipSync(Buffer.from(minified), { level: 9 });
const dataTag = encoding === 'gzip'
  ? '<script id="atlas-data" type="application/octet-stream" data-encoding="gzip+base64">' + gz.toString('base64') + '</script>'
  : '<script id="atlas-data" type="application/json">' + minified.replace(/</g, '\\' + 'u003c') + '</script>';
swap('<script id="atlas-data" type="application/json">__ATLAS_DATA__</script>', dataTag, 'atlas-data');

const external = src.match(/<(?:script|link|img)[^>]+(?:src|href)="https?:[^"]+"/g);
if (external) throw new Error('external resource left in the page: ' + external.join(', '));
const leftover = src.match(/<script[^>]+src="[^"]+"/g);
if (leftover) throw new Error('script file not inlined: ' + leftover.join(', '));

const html = '<!doctype html>\n<html lang="ko">\n<head>\n<meta charset="utf-8">\n' +
  '<meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover">\n' +
  '<style>body{margin:0}[hidden]{display:none!important}</style>\n' +
  src.replace('<header class="top">', '</head>\n<body>\n<header class="top">') + '\n</body>\n</html>\n';
writeFileSync(out, html);
const kb = n => (n / 1024).toFixed(0) + ' KB';
console.log(out + '  ' + kb(Buffer.byteLength(html)) + '  (데이터 원본 ' + kb(Buffer.byteLength(minified)) + ', gzip ' + kb(gz.length) + ', 넣은 방식 ' + encoding + ')');
