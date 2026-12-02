# Work Plan: Python & Tcl/Tk Static Analysis Accuracy Wave 1 (Wave P1 + Wave T1)

- **Target Repository**: `C:\Users\user\source\repo-atlas\repo-atlas-latest`
- **Base Commit**: `3b51752` (`main`, synced with `origin/main`)
- **Reference Spec**: [SPEC-tcl-python-interface.md](./SPEC-tcl-python-interface.md)
- **Fixed Rules**: `#![forbid(unsafe_code)]`, `repo-atlas/1` schema unchanged, zero new external crates, zero CLI flags.

---

## 1. Baseline vs Target

| Track | Current Baseline | Target |
|---|---|---|
| **Python (`crates/atlas-py`)** | `pallets/click` Recall **89.6%** (180/201 all) / **93.3%** (180/193 excl. PEP 562 `__getattr__`); Precision not yet audited | Runtime Recall **≥ 95%** (2 real Python repos); 80-pair Precision **≥ 90%** |
| **Tcl/Tk (`crates/atlas-tcl`)** | `tcltk/tk/library` 0-error build (1,124 fns / 1,010 edges / 475 UI cmds); fixture Recall 100%; real OSS Recall & Precision not yet measured | Runtime Recall **≥ 95%**; 80-pair Precision **≥ 90%** |
| **C/C++ ↔ Tcl / Py Bridges** | Synthetic E2E + CPython 3.12 / pybind11 3.0.1 header tests PASS | Real mixed OSS bridge Recall **≥ 95%** |

---

## 2. Sizing (Before Writing)

- **Phase 0 (Baseline Audit)**: Dump the exact 21 missed pairs on `pallets/click`, plus baseline Recall on a 2nd Python repo and a runnable Tcl/Tk harness. `0` prod lines.
- **Track P1 (`crates/atlas-py`, branch `feat/py-accuracy-p1`)**:
  `Core: unwrap Union/Optional/Seq annotations and isinstance narrowing, resolve Instance.__call__/__new__/cached_property/module __getattr__, index and walk nested defs with captured vars, expand wildcard imports, run a second pass with inferred returns and call-site argument types, and keep py dyn off exact constructor instances — about 230 lines.`
  Stop line (`3 × N`): **690 lines** (tests excluded).
- **Track T1 (`crates/atlas-tcl`, branch `feat/tcl-accuracy-t1`)**:
  `Core: resolve namespace import/export/ensemble, oo::class methods and my calls, Tk after/wm protocol/configure -command/namespace code callbacks, and global/variable/literal-array callback vars — about 170 lines.`
  Stop line (`3 × N`): **510 lines** (tests excluded).
- **Phase 2 (Merge & Measurement Gate)**: Merge P1 and T1 into `main`, run workspace tests + `golden.mjs`, measure real-corpus Recall and 80-pair Precision. `0–60` lines (only for defects found during measurement).
- **Phase 3 (`scip-python` `.scip` reader)**: Not built in this wave; only opened if Phase 2 Python Recall stays under 95% due to unannotated dynamic receivers.

---

## 3. Phase Details

### Phase 0 — Baseline Missed-Pair Dump (Coordinator)

Run in scratch folder `multi-corpora-acc/` (deleted after Phase 2):
1. `pallets/click` (`08b803c`): run `scripts/py-trace.py` on pytest and print the exact 21 missed `(caller, callee)` pairs by bucket.
2. Second pure-Python repo (`pallets/flask` or `pallets/jinja`, whichever runs locally with Python 3.12 + pytest): record baseline Recall.
3. Tcl/Tk (`tcltk/tk/library` `54eeb68` + a runnable `tclsh scripts/tcl-trace.tcl` driver exercising Tk library/namespace procs): record baseline Recall.
4. If Phase 0 surfaces a dominant missed pattern missing from Track P1 or T1, add it to the worker brief before spawning.

---

### Phase 1 — Track P1: `crates/atlas-py` (`feat/py-accuracy-p1`)

**Files**: `crates/atlas-py/src/{parse.rs, resolve.rs}`, `crates/atlas-py/tests/`, `fixtures/py-core/`.

1. **Types & Narrowing (`resolve.rs`)**
   - Change `Value::Instance(String)` to `Value::Instance { class: String, exact: bool }`.
   - Add `Value::Union(Vec<Value>)` (flattened, deduplicated) and `Value::Seq(Box<Value>)`.
   - Extend `Index::annotation()` for `A | None`, `A | B` (`BinOp::BitOr`), `Optional[T]`, `Union[A, B]`, `list[T]`/`Sequence[T]`/`Iterable[T]`/`set[T]`/`Iterator[T]` → `Value::Seq(T)`, `dict[K, V]`/`Mapping[K, V]` → `V`, and `Self` → enclosing class (`exact: false`).
   - In `Stmt::If`, narrow `isinstance(x, Cls)` / `isinstance(x, (A, B))` inside the `then` body and restore `x` afterward.
2. **Dunder & Module Calls (`resolve.rs`)**
   - Calling `Value::Instance { class, exact }`: resolve `class.__call__` via MRO (and subclass overrides as `py dyn` only when `!exact`).
   - Calling `Value::Known(class)`: emit `class.__new__` (if defined in repo) alongside `class.__init__`.
   - Treat `@cached_property` / `@functools.cached_property` like `@property` on attribute reads.
   - In `Stmt::For`, unwrap `Value::Seq(elem)` from locals, params, `self.attr`, and return annotations.
   - If a repo module defines top-level `def __getattr__`, resolve otherwise-unknown `mod.attr` reads to `mod::__getattr__` (`EdgeKind::Dyn`, `via: "py getattr"`).
3. **Nested Functions & Closures (`resolve.rs`)**
   - Index nested `Stmt::FunctionDef` inside functions/methods as `<outer>.<locals>.<inner>` (matching `co_qualname` / `py-trace.py`).
   - Bind the nested function name in enclosing `self.vars` as `Value::Known(nested_id)` and visit its body with a snapshot of enclosing `self.vars`.
4. **Wildcard Imports & 2-Pass Propagation (`parse.rs`, `resolve.rs`)**
   - Keep `from mod import *` in `parse.rs` and expand against the target module's literal `__all__` (or non-`_` defs/classes/re-exports), cycle-guarded.
   - Record `self.attr = ...` in `__init__`, `__post_init__`, class-body annotated fields, and other methods when `(class, attr)` is not yet set.
   - Run a fixed 2-pass function walk: Pass 1 collects inferred return types (`Stmt::Return`, including `return self`) for unannotated functions and positional call-site argument types for unannotated parameters; Pass 2 resolves edges using those inferred types.
5. **Exact vs Polymorphic Dispatch (`resolve.rs`)**
   - Direct constructors `Cls(...)` produce `exact: true`; parameters, `self` on non-leaf classes, inferred returns, and union members produce `exact: false`.
   - Emit `EdgeKind::Dyn` (`via: "py dyn"`) to overriding subclasses only when `!exact`.

---

### Phase 1 — Track T1: `crates/atlas-tcl` (`feat/tcl-accuracy-t1`)

**Files**: `crates/atlas-tcl/src/resolve.rs` (plus `parse.rs` only if needed), `crates/atlas-tcl/tests/`, `fixtures/tcl-ui/`.

1. **Namespace Imports & Ensembles (`resolve.rs`)**
   - Record `namespace export` and `namespace import [-force] <ns>::<pat>...` per namespace; resolve `ns::name` → imported names in `ns` → global `name` (cycle-guarded).
   - Record `namespace ensemble create [-command <name>] [-map {sub target ...}]` inside `namespace eval ns` and resolve `<ensemble> <subcmd>` to explicit map target or `ns::subcmd`.
2. **TclOO Methods (`resolve.rs`)**
   - Inside `oo::class create Cls { ... }`, index `method`, `constructor`, and `destructor` as `tcl::<Cls>::<name>`.
   - Inside an `oo::class` method, resolve `my <method>` to `tcl::<Cls>::<method>`, and track `set obj [Cls new ...]` so `$obj <method>` resolves to `tcl::<Cls>::<method>`.
3. **Tk UI & Async Callbacks (`resolve.rs`)**
   - `after <ms|idle> {script}` (when `w.len() >= 3`, skipping `cancel`/`info`): emit `EdgeKind::Spawn` (`via: "tk after"`).
   - `wm protocol <win> <proto> {script}`: emit Tk UI `Command` (`group: "Tk UI"`, `verb: "WM"`).
   - Widget post-creation `.w configure -command ...` and `.m entryconfigure <idx> -command ...`: register Tk UI `Command` and callback edge.
   - Unwrap `[namespace code {cmd ...}]` inside `prefix()` / `ui()` using the enclosing `scope.ns` instead of global `""`.
4. **Namespace/Global & Literal-Array Callback Vars (`resolve.rs`)**
   - Populate `ns_vars` on Pass 1 from top-level `set`, `set ::ns::var`, and `variable var val`; seed local `vars` on `global` / `variable` inside `proc`s.
   - Resolve literal array entries `set arr(key) cmd` when invoked via `$arr(key)`.

---

## 4. Added Guards

| Guard | What the user does, in ordinary use, that reaches it | User sees |
|---|---|---|
| `exact: true` on `Cls(...)` suppresses `py dyn` subclass fan-out | Calls a method on a freshly constructed object (`x = Sub(); x.run()`) in a repo with subclasses | Only `Sub.run` appears in the call graph instead of unrelated subclass overrides |
| Cycle-guard (`seen` set) on `from mod import *` and `namespace import` | Builds a repo whose two modules/namespaces mutually re-export each other | Build finishes cleanly instead of overflowing the stack |

---

## 5. Left Out, and the Result

- **Optional `scip-python` `.scip` reader**: Deferred until Phase 2 proves pure Rust cannot hit 95% Recall; heavily unannotated dynamic Python codebases remain limited to 2-pass AST propagation for now.
- **`typing.cast`, `Annotated`/`ClassVar`/`Final`/`type[T]`, `@prop.setter`, `for`-loop `__iter__`, decorator wrapper body rewriting**: Omitted unless Phase 0 misses show them; calls relying solely on those annotations or setter triggers will not get edges in Wave P1.
- **`itcl::class`/`itcl::body`/`oo::define`/`superclass`/`next`, `trace add`, dynamic Tcl `$arr($dyn)` fan-out, and scroll/validate widget options**: Omitted from Wave T1; repos using `[incr Tcl]` or runtime-keyed array dispatch will leave those calls unresolved.
- **Arbitrary member/type caps (`Union` max 8, `call_arg_types` max 4, Tcl array max 8) and dunder denylist**: Cut as speculative limits; deduplicated sets stay naturally small, and any real precision blowup observed in Phase 2 will be addressed with evidence.
- **Dynamic string execution (`exec()`, `eval()`, `getattr(obj, var)`, Tcl `eval $computed`) and runtime metaclass/`setattr` patching**: Cannot be resolved statically; those call sites stay dynamic/unresolved rather than guessing targets.

---

## 6. Worker Briefs

### Brief P1 (`feat/py-accuracy-p1`)
```text
Goal: Raise pure-Rust Python call-graph recall to >= 95% and keep precision >= 90% in crates/atlas-py without new dependencies.
Size: core about 230 lines; stop and report if the change passes 690 lines
Don't: states, receipts or flags for re-runnable actions; limits the request did not set (no arbitrary Union/arg-count caps); checks the acceptance criteria did not ask for; typing.cast, @prop.setter, __iter__ emission, or decorator wrapper rewriting
Done when: P1.1-P1.5 (Union/Optional/Seq/Self + isinstance narrowing; Instance.__call__/__new__/cached_property/module __getattr__; nested def <outer>.<locals>.<inner> + closure vars; wildcard import *; 2-pass return + positional arg propagation + __post_init__/class fields; exact vs polymorphic py dyn) are implemented, fixtures/py-core passes py-trace.py 100%, a negative test confirms exact Cls() does not fan out via py dyn, and cargo +1.99.1 test -p atlas-py plus cargo +1.99.1 test -p atlas-cli --test cpp_py_bridge pass
Objections: one section in the report, with file:line evidence
```
Write a short `report-wave-p1.md` following `anti-defensive-build` section 5 (`Core: estimated N, actual M`, Added guards, Left out, Objections).

### Brief T1 (`feat/tcl-accuracy-t1`)
```text
Goal: Cover real-world Tcl namespace, TclOO, Tk callback, and global/array callback patterns in crates/atlas-tcl without new dependencies.
Size: core about 170 lines; stop and report if the change passes 510 lines
Don't: states, receipts or flags for re-runnable actions; limits the request did not set; checks the acceptance criteria did not ask for; itcl::class, oo::define, superclass/next, trace add, or dynamic $arr($dyn) fan-out
Done when: T1.1-T1.4 (namespace import/export/ensemble; oo::class create + method/constructor/destructor + my + Cls new; after/wm protocol/.w configure -command/.m entryconfigure -command/[namespace code {...}] with enclosing ns; global/variable/set ::ns::var and literal $arr(key)) are implemented, fixtures/tcl-ui passes tcl-trace.tcl 100%, all Tk UI commands keep non-empty labels, and cargo +1.99.1 test -p atlas-tcl plus cargo +1.99.1 test -p atlas-cli --test cpp_tcl_bridge pass
Objections: one section in the report, with file:line evidence
```
Write a short `report-wave-t1.md` following `anti-defensive-build` section 5 (`Core: estimated N, actual M`, Added guards, Left out, Objections).
