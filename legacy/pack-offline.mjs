// Builds repo-atlas.html: one offline file with the layout library and fonts inlined.
// usage: node pack-offline.mjs
import { readFileSync, writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';

const here = dirname(fileURLToPath(import.meta.url));
const read = p => readFileSync(join(here, p));
const LATIN = 'U+0000-00FF, U+0131, U+0152-0153, U+02BB-02BC, U+02C6, U+02DA, U+02DC, U+0304, U+0308, U+0329, U+2000-206F, U+20AC, U+2122, U+2191, U+2193, U+2212, U+2215, U+FEFF, U+FFFD';
const fonts = [
  ['JetBrains Mono', '400 500', 'vendor/fonts/JetBrainsMono-latin.woff2'],   // OFL-1.1
  ['Space Grotesk', '500 600', 'vendor/fonts/SpaceGrotesk-latin.woff2'],     // OFL-1.1
].map(([family, weight, file]) =>
  "@font-face{font-family:'" + family + "';font-style:normal;font-weight:" + weight + ";font-display:swap;" +
  "src:url(data:font/woff2;base64," + read(file).toString('base64') + ") format('woff2');unicode-range:" + LATIN + "}").join('\n');

let src = read('index.html').toString('utf8');
src = src.replace(/<link rel="preconnect"[^>]*>\n/g, '')
         .replace(/<link rel="stylesheet" href="https:\/\/fonts\.googleapis\.com[^>]*>\n/, '')
         .replace('<style>\n', () => '<style>\n' + fonts + '\n');
const dagre = read('vendor/dagre-0.8.5.min.js').toString('utf8');
src = src.replace('<script src="https://cdnjs.cloudflare.com/ajax/libs/dagre/0.8.5/dagre.min.js"></script>',
  () => '<script>/* dagre 0.8.5 · MIT License · github.com/dagrejs/dagre */\n' + dagre + '\n</script>');

const external = src.match(/<(?:script|link|img)[^>]+(?:src|href)="https?:[^"]+"/g);
if (external) throw new Error('external resource left in the page: ' + external.join(', '));

const html = '<!doctype html>\n<html lang="ko">\n<head>\n<meta charset="utf-8">\n' +
  '<meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover">\n' +
  '<style>body{margin:0}[hidden]{display:none!important}</style>\n' +
  src.replace('<header class="top">', '</head>\n<body>\n<header class="top">') + '\n</body>\n</html>\n';
writeFileSync(join(here, 'repo-atlas.html'), html);
console.log('repo-atlas.html', (Buffer.byteLength(html) / 1024).toFixed(0) + ' KB');
