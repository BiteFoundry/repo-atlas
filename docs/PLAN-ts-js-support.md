# Work Plan: TypeScript & JavaScript Support (`atlas-ts` + HTTP/Tauri Bridges)

- **Target Repository**: `C:\Users\user\source\repo-atlas\repo-atlas-latest`
- **Base Commit**: `a9d00d5` (`main`, synced with `origin/main`)
- **Reference Spec**: [SPEC-ts-js-support.md](./SPEC-ts-js-support.md)
- **Fixed Rules**: `#![forbid(unsafe_code)]`, `repo-atlas/1` schema unchanged, zero CLI flags, pure-Rust `oxc_*` parser default (`scip-typescript` gated on Phase 2 results).

---

## 1. Sizing (Before Writing)

- **Phase 0 (Model, TUI, Viewer Schema, Oxc Smoke, Trace Oracle)**:
  `Core: extend LANGS/Lang for typescript/javascript, add TUI/viewer labels/badges/JS highlight, wire oxc_parser 0.160 skeleton in crates/atlas-ts, and add scripts/ts-trace.mjs — about 120 lines.`
  Stop line (`3 × N`): **360 lines**.
- **Phase 1A (`crates/atlas-ts`, branch `feat/ts-extractor`)**:
  `Core: discover TS/JS/JSX/TSX files with tsconfig paths and ESM/CJS/barrel resolution, index functions/classes/nested closures/object methods, run 2-pass type/interface/generic/callback/JSX resolution with exact new Cls() guard, and emit HTTP/UI/test entries + TsExport — about 380 lines.`
  Stop line (`3 × N`): **1,140 lines**.
- **Phase 1B (`crates/atlas-cli`, branch `feat/ts-bridges`)**:
  `Core: add --lang ts/js and detect_lang in atlas-cli plus ensure_ts_commands and guarded HTTP/Tauri merge_ts in merge.rs — about 130 lines.`
  Stop line (`3 × N`): **390 lines** (zero changes to `atlas-cpp`).
- **Phase 2 (Merge, Self-Dogfood `viewer/` & Real-Corpus Gate)**:
  Merge 1A + 1B into `main`, run workspace tests + `golden.mjs`, self-dogfood `viewer/`, and measure runtime `ts-trace.mjs` Recall + 80-pair Precision on 2 pinned real OSS TS/JS repos. `0–80` lines (only for defects found during measurement).
- **Phase 3 (`scip-typescript` `.scip` reader)**: Not built in this wave; only opened if Phase 2 pure-Rust Recall stays under 95%.

---

## 2. Phase Details

### Phase 0 — Model, Badges, Oxc Smoke & Runtime Oracle (Coordinator)

1. **`crates/atlas-model/src/{lib.rs, schema.rs}`**:
   - Extend `LANGS` to `["rust", "c", "cpp", "python", "tcl", "typescript", "javascript"]`.
   - Extend `enum Lang` with `TypeScript`, `JavaScript` and update `Repo::lang()`.
2. **`crates/atlas-tui/src/{app.rs, code.rs}` & `viewer/src/schema.ts`**:
   - Add `"TypeScript"` / `"JavaScript"` labels, `.ts`/`.tsx`/`.mts`/`.cts` (`TS`/`TSX`) and `.js`/`.jsx`/`.mjs`/`.cjs` (`JS`/`JSX`) badges, and `RX_JS` highlighting in `code.rs`.
   - Extend `Lang` union in `viewer/src/schema.ts`.
3. **Oxc Smoke & `crates/atlas-ts` Skeleton**:
   - Add `crates/atlas-ts` to workspace `Cargo.toml` with `#![forbid(unsafe_code)]`, `oxc_allocator` + `oxc_ast` + `oxc_parser` + `oxc_span` (`0.160`), and the public `Options`/`Built`/`TsExport`/`HttpClientCall`/`TauriInvoke`/`build()` contract so Track 1A and Track 1B compile in parallel without merge conflicts.
   - Verify `cargo +1.99.1 check -p atlas-ts` on Windows Rust 1.99.1 / Edition 2024 (fallback: `swc_ecma_parser` only if compilation fails).
4. **Runtime Trace Oracle (`scripts/ts-trace.mjs`)**:
   - Pure Node 24 (`node v24.19.0`, native TypeScript support, zero npm deps) script capturing executed in-repo `(caller, callee)` pairs (`<rel/path>::<QualName>`) and printing a sorted unique JSON array to stdout.
5. Commit Phase 0 on `main`.

---

### Phase 1A — Track 1A: `crates/atlas-ts` (`feat/ts-extractor`)

**Owned files**: `crates/atlas-ts/src/{lib.rs, parse.rs, resolve.rs, entries.rs}`, `crates/atlas-ts/tests/ts_core.rs`, `fixtures/ts-core/`.

1. **`parse.rs` — Discovery, Config & Parsing**:
   - Discover `.ts`, `.tsx`, `.mts`, `.cts`, `.js`, `.jsx`, `.mjs`, `.cjs` (skipping `.git`, `node_modules`, `dist`, `build`, `out`, `.next`, `coverage`, `target`, `*.d.ts`, `*.min.js`, and `config.exclude`).
   - Read nearest enclosing `package.json` (`name`, `main`, `bin`) and root `tsconfig.json` (JSONC `compilerOptions.baseUrl` + `paths`).
   - Parse with `oxc_parser::Parser::new(&allocator, &source, SourceType::from_path(path))`, record line offsets, JSDoc first-line summaries, and module IDs (`rel/path/without_ext`).
   - Resolve relative specifiers (`.js`→`.ts`/`.tsx` NodeNext mapping, extension probing, `index.{ts,tsx,js}`) and `tsconfig` `paths`.
2. **`resolve.rs` — Indexing, Lineage & 2-Pass Resolution**:
   - Index `function`, `export default function`, `const f = () => ...` / `function(...)`, `class` (`constructor`, methods, `get`/`set`, arrow class fields, static methods), top-level object-literal methods (`obj.run`), nested functions (`<outer>.<locals>.<name>`), and executed `<module>` nodes.
   - Resolve ESM (`import`, `export`, `export default`, `export { a as b } from`, `export * from`, `export * as ns from`) and basic CJS (`require("./...")`, `module.exports`, `exports.x`), cycle-guarded (`seen` set).
   - Index class `extends` (unwrapping `Base<T>` → `Base`) and `implements Iface` / `interface Sub extends Base` implementor map.
   - Implement compact `Value` lattice (`Unknown`, `Known`, `Module`, `External`, `Instance { class, exact }`, `Union`, `Seq`, `Mapping`, `Obj`, `Var`):
     - `TSType`: `A | B` (drop `null`/`undefined`/`void`), `T[]`/`Array<T>`/`ReadonlyArray<T>`/`Set<T>` → `Seq(T)`, `Map<K, V>`/`Record<K, V>` → `Mapping(V)`, `Promise<T>`/`Partial<T>`/`Required<T>`/`Readonly<T>`/`Pick<T>`/`Omit<T>` → unwrap directly to `T`, generic `Cls<T>` → `Cls`.
     - `if (x instanceof Cls)` narrowing, `for (const x of seq)` unwrapping `Seq(T)`, destructuring `{ a, b }` / `[x, y]`, `this`/`super`.
     - **Precision guard**: `new Cls(...)` sets `exact: true` and suppresses `ts dyn` fan-out; interfaces and `!exact` base instances fan out via `EdgeKind::Dyn` (`via: "ts dyn"`).
     - Fixed 2-pass walk: Pass 1 collects `this.field` types, inferred return types (unannotated/`Unknown`/returning `<locals>` fn), and positional call-site argument types; Pass 2 emits final edges.
     - Indirect calls & JSX: callable vars (`"ts var"`), dispatch objects/maps (`"ts dict"`), `.map`/`.filter`/`.forEach`/`.reduce`/`.sort`/`.then`/`.catch`/`.finally` (`"ts callback"`), `setTimeout`/`setInterval` (`EdgeKind::Spawn`, `"ts spawn"`), JSX `<Comp prop={fn} />`.
3. **`entries.rs` — Entries & `TsExport`**:
   - HTTP routes (`app.get/post/put/delete/patch("/path", handler)`), Web UI (`render`/`createRoot`, `addEventListener`), tests (`test`/`it`).
   - Populate `TsExport`: `functions`, `http_calls` (`fetch`/`axios` literal or normalized template paths), `tauri_invokes` (`invoke("cmd")` when `@tauri-apps/api` is imported).
4. **Tests (`fixtures/ts-core/`, `crates/atlas-ts/tests/ts_core.rs`)**:
   - Cover ESM/CJS/barrel/`tsconfig` paths, `extends`/`implements`, `new Cls()` exact vs interface polymorphic dispatch (negative precision test), `async`/`await`, `instanceof`, nested closures, callbacks, JSX, HTTP route, tests, and `node scripts/ts-trace.mjs` 100% recall.

---

### Phase 1B — Track 1B: CLI & HTTP/Tauri Cross-Language Merge (`feat/ts-bridges`)

**Owned files**: `crates/atlas-cli/src/{main.rs, merge.rs}`, `crates/atlas-cli/tests/ts_bridge.rs`, `fixtures/ts-bridge/`.

1. **`crates/atlas-cli/src/main.rs`**:
   - Add `Lang::Ts` (CLI aliases `ts`, `typescript`, `js`, `javascript`) and update `detect_lang`.
   - Wire `Lang::Ts` standalone build (`atlas_ts::build` + `ensure_ts_commands` + `validate`) and attach `merge_ts` on Rust, C/C++, and Python builds.
2. **`crates/atlas-cli/src/merge.rs`**:
   - `ensure_ts_commands`: if standalone TS/JS has no `HTTP API`/`Web UI` commands, emit `TS`/`ENTRY` commands from `package.json` entry or `<module>` nodes so validation passes.
   - `merge_ts`: scan for TS/JS bridge links first; **skip merge completely if zero HTTP or Tauri links match** (keeps pure backend repos with stray `.js` config files untouched).
   - HTTP route normalizer (`/api/users/:id` ↔ `/api/users/{id}` ↔ `/api/users/*` → `EdgeKind::Net`, `conf: inferred`, `via: "http"`).
   - Tauri `invoke("cmd")` → Rust function ending in `::cmd` (`EdgeKind::Call`, `conf: inferred`, `via: "tauri invoke"`).
3. **Tests (`crates/atlas-cli/tests/ts_bridge.rs`, `fixtures/ts-bridge/`)**:
   - Standalone TS build validates cleanly; mixed Python HTTP + TS frontend produces `EdgeKind::Net` (`via: "http"`) edge; mixed Rust Tauri + TS frontend produces `EdgeKind::Call` (`via: "tauri invoke"`); pure C++/Python repo with unrelated `.js` file is untouched.

---

### Phase 2 — Merge, Self-Dogfood `viewer/` & Real-Corpus Measurement Gate (Coordinator)

1. Merge `feat/ts-extractor` and `feat/ts-bridges` into `main`, remove temporary worktrees/branches.
2. Run `cargo +1.99.1 fmt --all -- --check`, `cargo +1.99.1 test --workspace` (including ignored runtime trace tests), and `node scripts/golden.mjs --check`.
3. Build release `repo-atlas.exe` and measure:
   - **Self-dogfood**: `repo-atlas build viewer --lang ts` (14 TS/TSX SolidJS files) — 0 validation errors + 80-pair precision audit.
   - **Real OSS #1 (`honojs/hono`)** & **Real OSS #2 (`markedjs/marked` or `colinhacks/zod`)** in temporary `multi-corpora-ts/` (removed afterward):
     - Runtime `node scripts/ts-trace.mjs` Recall (target **≥ 95%**)
     - 80-pair stratified Precision audit (40 direct + 40 dyn/inferred, target **≥ 90%**)
4. Apply targeted Phase 2 fixes only for empirically observed misses/FPs; stop once Recall ≥ 95% and Precision ≥ 90%.

---

## 3. Added Guards & Left Out

### Added Guards
| Guard | What the user does, in ordinary use, that reaches it | User sees |
|---|---|---|
| `exact: true` on `new Cls(...)` suppresses `ts dyn` fan-out | Calls a method on a directly constructed class instance | Only `Cls.method` appears instead of sibling/child overrides |
| Cycle-guard (`seen` set) on `export *` / barrel / CJS resolution | Builds a repo with circular module imports | Build completes without stack overflow |
| Merge TS/JS into backend builds only when ≥ 1 HTTP or Tauri link matches | Builds a Rust/C++/Python repo containing `eslint.config.js` or tooling scripts | Backend call graph stays unchanged |

### Left Out, and the Result
- **C/C++ Node-API (`napi_bridge.rs`)**: Cut from Wave 1 (avoids `atlas-cpp` cache format bump and speculative C++ N-API parser until a real target needs it); `.node` addon calls remain unresolved.
- **Optional `scip-typescript` `.scip` integration**: Deferred until Phase 2 measurements prove whether pure Rust clears ≥ 95% Recall.
- **Monorepo conditional `package.json` `exports` maps**: Cross-package bare specifiers not listed in `tsconfig.json` `paths` stay external.
- **Svelte/Vue SFC (`.vue`/`.svelte`), NestJS/Angular DI reflection, `eval()`/`new Function()`/computed `import(var)`/`Proxy`**: Remain unresolved rather than guessing targets.

---

## 4. Worker Briefs (Ready for Parallel Codex Seats After Phase 0)

### Brief 1A (`feat/ts-extractor`)
```text
Goal: Implement pure-Rust TypeScript/JavaScript call-graph extraction in crates/atlas-ts using oxc_parser with >= 95% recall and >= 90% precision design.
Size: core about 380 lines; stop and report if the change passes 1,140 lines
Don't: states, receipts or flags for re-runnable actions; limits the request did not set; checks the acceptance criteria did not ask for; C++ N-API, monorepo conditional exports maps, Vue/Svelte SFC parsers, scip-typescript, or eval/Proxy guessing
Done when: parse.rs, resolve.rs, and entries.rs implement Phase 1A items 1-3 (discovery + tsconfig paths + ESM/CJS/barrel resolution; functions/classes/nested <locals>/object methods/extends/implements; compact Value lattice unwrapping Promise/Partial/Required/Readonly/generics + instanceof + 2-pass return/arg propagation; exact: true on new Cls() suppressing ts dyn; callbacks/setTimeout/JSX; HTTP/UI/test entries + TsExport), fixtures/ts-core passes node scripts/ts-trace.mjs 100%, a negative test confirms new Sub().m() does not fan out via ts dyn, cargo +1.99.1 test -p atlas-ts (including ignored trace test) and cargo +1.99.1 fmt --all -- --check pass, and report-ts-1a.md is written
Objections: one section in the report, with file:line evidence
```

### Brief 1B (`feat/ts-bridges`)
```text
Goal: Wire --lang ts/js detection and guarded HTTP/Tauri cross-language merging into crates/atlas-cli.
Size: core about 130 lines; stop and report if the change passes 390 lines
Don't: states, receipts or flags for re-runnable actions; limits the request did not set; checks the acceptance criteria did not ask for; touching atlas-cpp or merging TS/JS into a backend repo when zero HTTP/Tauri links match
Done when: crates/atlas-cli supports --lang ts/js and detect_lang plus ensure_ts_commands and guarded merge_ts (HTTP net edges with normalized path params, Tauri invoke call edges), fixtures/ts-bridge + crates/atlas-cli/tests/ts_bridge.rs verify standalone TS, HTTP bridge, Tauri bridge, and pure-backend no-op guard, cargo +1.99.1 test -p atlas-cli --test ts_bridge --test cpp_py_bridge --test cpp_tcl_bridge and cargo +1.99.1 fmt --all -- --check pass, and report-ts-1b.md is written
Objections: one section in the report, with file:line evidence
```
