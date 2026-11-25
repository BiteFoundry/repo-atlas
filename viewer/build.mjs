// Bundles the viewer scripts into viewer/dist/ (run by scripts/build-viewer.sh, after wasm-bindgen
// has written viewer/pkg/). engine.js: the WebAssembly engine as the AtlasEngine global. app.js: the
// screen (Solid), which uses that global.
import { build } from 'esbuild';
import { solidPlugin } from 'esbuild-plugin-solid';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';

const here = dirname(fileURLToPath(import.meta.url));
const common = { bundle: true, format: 'iife', target: 'es2022', charset: 'utf8', legalComments: 'none', logLevel: 'warning', absWorkingDir: here };
await build({ ...common, entryPoints: ['src/global.ts'], outfile: join(here, 'dist/engine.js'), logOverride: { 'empty-import-meta': 'silent' } });
await build({ ...common, entryPoints: ['src/app/main.tsx'], outfile: join(here, 'dist/app.js'), plugins: [solidPlugin()] });
