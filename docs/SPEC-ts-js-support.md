# Specification: TypeScript & JavaScript Support (+ HTTP/Tauri Bridges) in `repo-atlas`

- **Status**: Refined with `anti-defensive-build` (ready for Phase 0)
- **Target Repository**: `repo-atlas` (`crates/atlas-model`, `atlas-ts` [new], `atlas-cli`, `atlas-tui`, `viewer`)
- **Schema Compatibility**: Preserves `repo-atlas/1` (`crates/atlas-model`) with zero breaking changes
- **Hard Constraints**:
  - `#![forbid(unsafe_code)]` across all workspace crates (Rust 1.99+, Edition 2024)
  - Windows + Linux + macOS parity; zero mandatory Node.js/npm runtime for default `repo-atlas build`
  - Auto-detection on standalone TS/JS repos and guarded auto-bridging on mixed repos (`TS/JS + Rust/Python/C++`)
  - Zero CLI precision-toggle flags

---

## 1. Motivation & End-to-End Scenarios

`repo-atlas` currently achieves ≥ 95% static recall and ≥ 95% audited precision across **Rust**, **C/C++**, **Python**, and **Tcl/Tk**. Adding **TypeScript / JavaScript** covers modern web/Node applications and frontend/desktop UIs talking to existing Rust, Python, or C/C++ backends.

```mermaid
flowchart LR
    subgraph TS_Layer["TypeScript / JavaScript (.ts, .tsx, .js, .jsx)"]
        UI["JSX Components / DOM Events / HTTP / Tests"]
        MOD["ESM & CJS Modules / Classes / Closures"]
        OUT["fetch() / Tauri invoke()"]
    end
    subgraph Backend["Existing repo-atlas Backends"]
        HTTP["Rust / Python / C++ HTTP API Routes"]
        TAURI["Rust Tauri Commands"]
    end

    UI --> MOD
    MOD --> OUT
    OUT -.->|"http (net)"| HTTP
    OUT -.->|"tauri invoke"| TAURI
```

Supported topologies in Wave 1:
1. **Standalone TypeScript / JavaScript**: Frontend apps (React, SolidJS — including `repo-atlas`'s own `viewer/`), Node/web backends (Hono, Express, Fastify), and pure TS/JS libraries (`zod`, `marked`).
2. **TS/JS Frontend ↔ Rust / Python / C++ HTTP Backend**: Matches literal/template `fetch("/api/...")` or `axios.*("/api/...")` calls against existing `Command` entries in `group: "HTTP API"` (`EdgeKind::Net`, `via: "http"`).
3. **TS/JS Desktop UI ↔ Rust Tauri Commands**: Matches `invoke("cmd_name", ...)` (from `@tauri-apps/api`) against Rust command functions (`EdgeKind::Call`, `via: "tauri invoke"`).

---

## 2. `search-first` Parser & Tooling Decision

### 2.1 Channels Searched
- **Internal codebase**: `Cargo.toml`, `crates/atlas-model/src/{lib.rs,schema.rs}`, `crates/atlas-cli/src/{main.rs,merge.rs}`, `crates/atlas-tui/src/code.rs`, `crates/atlas-extract/Cargo.toml` (`scip = "=0.10.0"`), `viewer/package.json`, `viewer/src/` (14 TS/TSX files), `desktop/` (Tauri app).
- **External (crates.io / docs / GitHub)**: `oxc_parser` + `oxc_ast` + `oxc_allocator` + `oxc_span`, `swc_ecma_parser`, `biome_js_parser` (`biome_parser`/`biome_js_syntax`), `@sourcegraph/scip-typescript`.
- **Skipped**: CodeGraph (`.codegraph/` does not exist in `repo-atlas-latest`).

### 2.2 Candidate Comparison

| Candidate | Functional Fit | Compatibility | Maintenance | Adoption / Docs | License | Integration Cost | Verdict |
|---|:---:|:---:|:---:|:---:|:---:|:---:|---|
| **`oxc_parser` + `oxc_ast` + `oxc_allocator` + `oxc_span` v0.160.0** | **2** (full ES2025, TS, JSX, TSX, arena AST, trivia/comments) | **2** (pure Rust, 0 C/Node deps, Windows/macOS/Linux) | **2** (very active Oxc project) | **2** (Rolldown, oxlint) | **2** (MIT) | **2** (4 small crates, clean `Parser::new(&alloc, src, source_type)`) | **Reuse (Default AST)** |
| `swc_ecma_parser` v48.1.0 | 2 (full JS/TS/JSX/TSX) | 2 (pure Rust) | 2 (active SWC) | 2 (Next.js, Deno) | 2 (Apache-2.0) | 1 (larger dep tree, heavier AST macros/atoms) | Fallback only |
| `biome_js_parser` (`biome_parser` / `biome_js_syntax` `0.5.x`) | 1 (CST oriented for formatting/linting; internal workspace crate) | 2 (pure Rust) | 2 (active) | 1 (workspace-centric API) | 2 (MIT OR Apache-2.0) | 1 (CST-to-AST lowering overhead) | Reject |
| `@sourcegraph/scip-typescript` (npm) + `scip = "=0.10.0"` | 2 (full `tsc` type inference) | 1 (requires Node.js + npm + `tsconfig`) | 2 (Sourcegraph) | 2 | 2 (Apache-2.0) | 2 (`scip` crate already in workspace) | **Defer (Phase 3 gate only if pure-Rust recall < 95%)** |

**Decision**: **Reuse `oxc_parser` / `oxc_ast` / `oxc_allocator` / `oxc_span` (`0.160.x`, MIT)** as the pure-Rust default parser in `crates/atlas-ts`. Verify compilation on Windows Rust 1.99.1 / Edition 2024 during Phase 0; use `swc_ecma_parser` only if a build blocker appears.

---

## 3. Data Model & Schema (`repo-atlas/1`) Compatibility

1. **`repo.lang` (`LANGS`)**:
   - Extend `LANGS` in `crates/atlas-model/src/lib.rs` to `["rust", "c", "cpp", "python", "tcl", "typescript", "javascript"]`.
   - Extend `atlas_model::Lang` with `TypeScript` and `JavaScript`.
   - Standalone repo uses `"typescript"` if any `.ts`/`.tsx`/`.mts`/`.cts` file exists, else `"javascript"`.
   - Mixed repos keep their primary backend language (`"rust"`, `"cpp"`, `"c"`, `"python"`) in `repo.lang`; TS/JS files appear in their own `Crate` entries with `.ts`/`.tsx`/`.js`/`.jsx` badges.
2. **Function IDs**:
   - `<module_path>::<QualName>` where `<module_path>` is the normalized relative path without extension (e.g. `src/app/actions::selectNode`, `src/app/store::Store.update`, nested `src/app/panels::DetailPanel.<locals>.onSave`, module top-level `src/main::<module>`).
   - `symbol: Some(id.clone())`.
3. **Edges (`EdgeKind` + `via` + `conf`)**:

| Pattern | `kind` | `conf` | `via` |
|---|---|---|---|
| Direct function / constructor / exact-instance method / JSX component call | `call` | `None` | `None` |
| Polymorphic base/interface method call (`!exact`) | `dyn` | `inferred` | `"ts dyn"` |
| Variable-held callable (`const fn = h; fn()`) | `dyn` | `inferred` | `"ts var"` |
| Dispatch object/map lookup (`HANDLERS[k]()`) | `dyn` | `inferred` | `"ts dict"` |
| Higher-order / JSX prop callback (`.map`/`.filter`/`.forEach`/`.reduce`/`.sort`/`.then`/`.catch`/`.finally`, `onClick={fn}`) | `call` | `inferred` | `"ts callback"` |
| Timer scheduling (`setTimeout`, `setInterval`) | `spawn` | `inferred` | `"ts spawn"` |
| `fetch("/api/...")` / `axios.*("/api/...")` → backend HTTP route | `net` | `inferred` | `"http"` |
| Tauri `invoke("cmd")` → Rust command | `call` | `inferred` | `"tauri invoke"` |

4. **Entry Points (`Command`) & Tests (`Test`)**:
   - **Web UI**: `group: "Web UI"`, `verb: "MOUNT" | "EVENT"` (`render`/`createRoot`, `addEventListener`).
   - **HTTP API**: `group: "HTTP API"`, `verb: "GET" | "POST" | "PUT" | "DELETE" | "PATCH"`, `label: "/route"` (`app.get("/path", handler)`).
   - **TS Entry**: `group: "TS"`, `verb: "ENTRY"` (`package.json` `main`/`bin` or fallback `<module>` nodes).
   - **Tests**: `test("name", fn)`, `it("name", fn)` → `Test` (`framework: "js-test"`).

---

## 4. `crates/atlas-ts` Design

### 4.1 Discovery & Module Resolution (`parse.rs`)
- Walk `.ts`, `.tsx`, `.mts`, `.cts`, `.js`, `.jsx`, `.mjs`, `.cjs`; skip `.git`, `node_modules`, `dist`, `build`, `out`, `.next`, `coverage`, `target`, `*.d.ts`, `*.min.js`, and `config.exclude`.
- Assign `Crate` from nearest enclosing `package.json` `name` (fallback: top-level directory or repo name).
- Resolve relative specifiers (`./foo`, `../bar`, `.js`→`.ts`/`.tsx` NodeNext mapping, extension probing, `index.{ts,tsx,js}`) and root `tsconfig.json` JSONC `compilerOptions.baseUrl` + `paths` aliases.
- Extract leading `/** ... */` JSDoc first non-tag line as `Function.summary`.

### 4.2 Indexing & 2-Pass Resolution (`resolve.rs`)
- **Indexed definitions**: `function`, `export default function`, `const f = () => ...` / `function(...)`, `class` (`constructor`, methods, `get`/`set`, arrow class fields, static methods), top-level object-literal methods (`obj.run`), nested functions (`<outer>.<locals>.<name>`), and executed `<module>` nodes.
- **Module linkage**: ESM (`import`, `export`, `export default`, `export { a as b } from`, `export * from`, `export * as ns from`) and basic CJS (`require("./...")`, `module.exports`, `exports.x`), cycle-guarded with a `seen` set.
- **Lineage**: `class Sub extends Base<T>` (unwrapping generics) and `class Impl implements Iface` / `interface Sub extends Base` (`implementors[Iface]`).
- **Compact `Value` lattice**: `Unknown`, `Known(String)`, `Module(String)`, `External(String, String)`, `Instance { class: String, exact: bool }` (used for both classes and interfaces — interfaces always have `exact: false`), `Union(Vec<Value>)`, `Seq(Box<Value>)`, `Mapping(Box<Value>)`, `Obj(BTreeMap<String, Value>)`, `Var(Box<Value>)`.
  - `TSType` resolution: `A | B` (drop `null`/`undefined`/`void`), `T[]`/`Array<T>`/`ReadonlyArray<T>`/`Set<T>` → `Seq(T)`, `Map<K, V>`/`Record<K, V>` → `Mapping(V)` (resolved on `.get()`/`[k]`), `Promise<T>`/`Partial<T>`/`Required<T>`/`Readonly<T>`/`Pick<T>`/`Omit<T>` → unwrap directly to `T`, generic `Cls<T>` → `Cls`.
  - `if (x instanceof Cls)` narrows `x` inside the `then` branch; `for (const x of seq)` unwraps `Seq(T)`; destructuring `const { a, b } = obj` / `[x, y] = arr`; `this` and `super`.
  - **Precision guard**: `new Cls(...)` sets `exact: true` and suppresses `ts dyn` subclass fan-out.
  - **Fixed 2-pass walk**: Pass 1 collects `this.field` types, inferred return types (when return annotation is absent/`Unknown` or returns a `<locals>` function), and positional call-site argument types; Pass 2 emits final edges.
- **Indirect calls & JSX**: callable vars (`"ts var"`), dispatch objects/maps (`"ts dict"`), `.map`/`.filter`/`.forEach`/`.reduce`/`.sort`/`.then`/`.catch`/`.finally` (`"ts callback"`), `setTimeout`/`setInterval` (`EdgeKind::Spawn`, `"ts spawn"`), JSX `<Comp prop={fn} />` (capitalized component call + function prop callback).

### 4.3 Entries & Bridge Exports (`entries.rs`)
- HTTP routes (`app.get/post/put/delete/patch("/path", handler)`), Web UI (`render`/`createRoot`, `addEventListener`), tests (`test`/`it`).
- `TsExport`: `functions`, `http_calls` (`fetch`/`axios` literal or normalized template paths), `tauri_invokes` (`invoke("cmd")` when `@tauri-apps/api` is imported).

---

## 5. CLI, Merge & TUI Integration

- **`atlas-cli/src/main.rs`**: Add `Lang::Ts` (aliases `ts`, `typescript`, `js`, `javascript`) and update `detect_lang` (`Cargo.toml` → `Rust`; C/C++ files → `Cpp`; Python → `Python`; `tsconfig.json`/`package.json`/`.ts`/`.tsx`/`.js`/`.jsx` → `Ts`; `.tcl`/`.tk` → `Tcl`).
- **`atlas-cli/src/merge.rs`**: Add `ensure_ts_commands` and guarded `merge_ts`: merge TS/JS into Rust/C++/Python builds only when at least one HTTP route match (`EdgeKind::Net`, `"http"`, normalizing `:id`/`{id}`/`${id}`/`*`) or Tauri command match (`EdgeKind::Call`, `"tauri invoke"`) resolves.
- **`atlas-tui/src/{app.rs, code.rs}` & `viewer/src/schema.ts`**: `"TypeScript"`/`"JavaScript"` labels, `.ts`/`.tsx`/`.js`/`.jsx` badges, JS/TS highlight regex.

---

## 6. Verification & Accuracy Gates

- **Fixtures**: `fixtures/ts-core/` (`node scripts/ts-trace.mjs` 100% recall + negative `new Sub().m()` precision test) and `fixtures/ts-bridge/` (TS ↔ HTTP + Tauri E2E).
- **Self-dogfood**: `repo-atlas build viewer --lang ts` (14 TS/TSX SolidJS files) — 0 validation errors + 80-pair precision audit.
- **Real OSS corpora**: 2 pure TS/JS repos runnable on Node 24 (`honojs/hono` + `markedjs/marked` or `colinhacks/zod`) — runtime Recall **≥ 95%**, 80-pair Precision **≥ 90%**.
- **Phase 3 (`scip-typescript`) gate**: Only opened if Phase 2 pure-Rust Recall stays below 95%.

---

## 7. Added Guards & Left Out

### Added Guards
| Guard | What the user does, in ordinary use, that reaches it | User sees |
|---|---|---|
| `exact: true` on `new Cls(...)` suppresses `ts dyn` fan-out | Calls a method on a directly constructed object (`const s = new Sub(); s.run()`) | Only `Sub.run` appears instead of sibling/child overrides |
| Cycle-guard (`seen` set) on ESM `export *` / barrel / CJS re-exports | Builds a repo with circular module imports (`a.ts` ↔ `b.ts`) | Build finishes cleanly instead of overflowing the stack |
| Merge TS/JS into backend builds only when ≥ 1 HTTP or Tauri link matches | Builds a Rust/C++/Python repo containing `eslint.config.js` or tooling scripts | Backend call graph stays unchanged |

### Left Out, and the Result
- **C/C++ Node-API (`napi_bridge.rs`)**: Omitted from Wave 1; native `.node` C++ addon calls remain unresolved until a real N-API target repo requires it.
- **Optional `scip-typescript` `.scip` reader**: Deferred until Phase 2 measurements; heavily unannotated dynamic JS repos rely on 2-pass AST inference.
- **Monorepo `package.json` conditional `exports` maps & workspace symlinks**: Only nearest `package.json` `name`/`main`/`bin` plus relative paths and `tsconfig.json` `paths` are resolved; cross-workspace bare specifiers not in `tsconfig` `paths` stay external.
- **Svelte/Vue SFC (`.vue`/`.svelte`), NestJS/Angular DI reflection, `eval()`/`new Function()`/computed `import(var)`/`Proxy`**: Not resolved statically; those call sites remain unresolved rather than guessing targets.
