# Work Plan (Polished): C/C++ ↔ Tcl/Tk UI & Python Support

- **Specification**: `docs/SPEC-tcl-python-interface.md`
- **Base Commit**: `main` at `014dfae`
- **Local Runtimes Verified**: Rust `1.99.1`, Clang `23.1.5`, CMake `4.4.4`, Ninja `1.13.2`, `tclsh.exe`/`wish.exe` (`C:\Program Files\Git\mingw64\bin\`), `Python 3.12.10`.
- **Rule Precedence (`anti-defensive-build`)**: When scope and the `3 × N` stop line disagree, **the stop line wins** — drop the lower-priority pattern and record it under `Left out, and the result`. Never add CLI precision toggles, speculative config blocks, or fallback abstractions.

---

## 1. Size Budget (After `anti-defensive-build` Trim)

| Phase / Track | Core Estimate (`N`) | Stop Line (`3 × N`) | Parallel? |
|---|---:|---:|---|
| **Phase 0**: `LANGS` (`python`, `tcl`), TUI badges, parser crate pin, tiny trace emitters | ~80 LOC | 240 LOC | Prep on `main` |
| **Phase 1A**: `crates/atlas-tcl` (Dodekalogue parser, proc/ns/`$var`/Tk `-command` & `bind`) | ~280 LOC | 840 LOC | Parallel with 1B |
| **Phase 1B**: `crates/atlas-cpp/src/tcl_bridge.rs` (`Tcl_Create[Obj]Command`, `Tcl_GetIndexFromObj`, SWIG, `Tcl_Eval*`/`File`) | ~220 LOC | 660 LOC | Parallel with 1A |
| **Phase 1 Merge**: `crates/atlas-cli/src/merge.rs` + `fixtures/cpp-tcl-ui` | ~140 LOC | 420 LOC | After 1A+1B |
| **Phase 2A**: `crates/atlas-py` (Python AST, imports, MRO, local types, dicts, CLI/HTTP/UI entries) | ~380 LOC | 1,140 LOC | Parallel with 2B |
| **Phase 2B**: `crates/atlas-cpp/src/py_bridge.rs` (`PyMethodDef`/`PyTypeObject`, `pybind11`, `extern "C"`, embedded call) | ~240 LOC | 720 LOC | Parallel with 2A |
| **Phase 2 Merge**: extend `merge.rs` + `fixtures/cpp-py-bridge` | ~80 LOC | 240 LOC | After 2A+2B |
| **Phase 3 (Gate Only)**: Real-corpus trace recall + 80-pair audit; add `scip-python` **only if** recall < 95% or precision < 90% | 0 LOC until measured | — | After Phase 2 |

---

## 2. Phase Details & Explicit Skip Lists

### Phase 0 — Schema, Badges, Parser Pin & Minimal Trace Emitters
- **Core**: ~80 net prod LOC (stop line: 240 LOC).
- **Do**:
  1. `crates/atlas-model/src/{lib.rs, schema.rs}` + `fixtures/validate/cases.json`: add `"python"` and `"tcl"` to `LANGS` and `enum Lang`.
  2. `crates/atlas-tui/src/{app.rs, code.rs}` + `viewer/src/schema.ts`: add `"Python"` / `"Tcl"` labels and `.py` / `.tcl` / `.tk` `file_badge` (including inside mixed C/C++ repos).
  3. Smoke-check ONE Python parser crate (`rustpython-ruff_python_parser`) on Rust 1.99.1 Windows; if it fails to compile cleanly, pin `rustpython-parser` v0.4.0 instead. Never build a dual-parser wrapper.
  4. Write two tiny ~30-line runtime trace emitters: `scripts/tcl-trace.tcl` (`trace add execution`) and `scripts/py-trace.py` (`sys.setprofile`), printing sorted unique `[caller, callee]` JSON pairs.
  5. Commit `docs/SPEC-tcl-python-interface.md`, `docs/PLAN-tcl-python-interface.md`, and Phase 0 on `main`.
- **Skip**:
  - No `[tcl]` or `[python]` sections in `atlas.toml` yet (top-level `exclude` and CLI `--scip` already exist).
  - No `viewer/dist/atlas.wasm` rebuild yet.
  - No standalone JS oracle scoring harness until Phase 1/2 graphs exist.
- **Done when**: `cargo +1.99.1 fmt --all --check`, `cargo +1.99.1 clippy --workspace --all-targets -- -D warnings`, `cargo +1.99.1 test -p atlas-model -p atlas-tui`, `node scripts/golden.mjs --check`, and both trace scripts execute on a 5-line test snippet.

---

### Phase 1 — Tcl/Tk + C/C++ ↔ Tcl Bridge (2 Parallel Codex Seats)

#### Track 1A — `crates/atlas-tcl` (`wt-tcl-core`, branch `feat/tcl-extractor`)
- **Goal**: Parse `.tcl`/`.tk` files with a pure-Rust Dodekalogue parser, extract procs/namespaces/calls/variable callbacks and Tk `-command`/`bind` entry points, and pass `fixtures/tcl-ui`.
- **Size**: Core ~280 net prod LOC; stop line **840 LOC**.
- **Owned files**: `Cargo.toml` (add member), `crates/atlas-tcl/**`, `fixtures/tcl-ui/**`.
- **Do**:
  - `parse.rs`: 12-rule Tcl parser preserving 1-based line/col spans; recursively parse braced sub-scripts of `proc`, `namespace eval`, `if`/`elseif`/`else`, `while`, `for`, `foreach`, `switch`, `catch`, `try`, `uplevel`, `eval`, `bind`, `-command`.
  - `resolve.rs`: canonical `proc` names (`::` normalized), relative-then-global namespace lookup, literal `source` file edges, intra-proc `set v lit` / `set v [list cmd ...]` → `$v` / `eval $v` / `-command $v` callback resolution, and Tk UI `Command`s (`-command`, `menu ... add command -command`, `bind <tag> <event>`).
  - `lib.rs`: `build(...)` + `TclExport` (procs, script inits, unresolved command call sites with first arg for subcommand matching, Tk UI commands).
  - `tests/tcl_ui.rs` + `fixtures/tcl-ui/` (verified against `scripts/tcl-trace.tcl` via `tclsh`).
- **Skip**: `oo::class` / `[incr Tcl]` (`itcl::class`/`itcl::body`), `namespace import` globbing, `trace`, `after`, `wm protocol`, `-validatecommand`/`-xscrollcommand` widget options. Add only if a real corpus hits them.
- **Don't**: `unsafe` code, external Tcl parser crates, edits outside owned files.
- **Done when**: `cargo +1.99.1 test -p atlas-tcl`, `tclsh scripts/tcl-trace.tcl` confirms 100% recall on `fixtures/tcl-ui`, `fmt --check` and `clippy -D warnings` pass.

#### Track 1B — `crates/atlas-cpp/src/tcl_bridge.rs` (`wt-cpp-tcl-bridge`, branch `feat/cpp-tcl-bridge`)
- **Goal**: Extract C/C++ ↔ Tcl registrations, `Tcl_GetIndexFromObj` subcommands, SWIG `_wrap_*` targets, and `Tcl_Eval*`/`Tcl_EvalFile` calls inside `atlas-cpp`'s existing libclang pass and expose `ResolvedTclBridge` on `Built`.
- **Size**: Core ~220 net prod LOC; stop line **660 LOC**.
- **Owned files**: `crates/atlas-cpp/src/tcl_bridge.rs` (new), minimal hooks in `crates/atlas-cpp/src/{parse.rs, lib.rs, cache.rs}`, `crates/atlas-cpp/tests/tcl_bridge.rs`.
- **Do**:
  - `Tcl_CreateObjCommand` / `Tcl_CreateCommand` (string literal + struct-table loop registration reusing `tables.rs`).
  - `Tcl_GetIndexFromObj` + `switch (index)` subcommand map `(parent_handler_usr, subcmd_name) -> target_usrs`.
  - SWIG `*_Init` → `_wrap_*` single-hop contraction to the wrapped C/C++ repo function/method.
  - `Tcl_Eval` / `Tcl_EvalEx` / `Tcl_GlobalEval` / `Tcl_EvalFile` with string literal arguments.
  - Store `Facts` on `Tu` (`#[serde(default, skip_serializing_if = "Facts::is_empty")]`), bump `cache::FORMAT` `5 → 6`, and verify warm cache hits = 0 Clang runs.
  - `tests/tcl_bridge.rs` using a 30-line mock `tcl.h` header (no system `libtcl` required).
- **Skip**: `Tcl_CreateEnsemble`, `Tcl_TraceVar*`, `Tcl_CreateTimerHandler`/`FileHandler`/`ChannelHandler`, `deleteProc` teardown edges, `snprintf`-formatted dynamic `Tcl_Eval` strings.
- **Don't**: System `libtcl` dependency, edits to `crates/atlas-tcl/`, behavior changes on non-Tcl repos.
- **Done when**: `cargo +1.99.1 test -p atlas-cpp --lib --test tcl_bridge --test core --test sfinae_overload --test tpl_inst --test virtual_origin`, `fmt --check`, `clippy -D warnings` pass.

#### Phase 1 Coordinator Merge (~140 LOC)
- Merge Track 1A + 1B (0 overlapping files).
- Add `crates/atlas-cli/src/merge.rs` + wire `--lang tcl` and automatic C/C++ + Tcl merge in `crates/atlas-cli/src/{main.rs, build.rs}`.
- Add `fixtures/cpp-tcl-ui` end-to-end test (`Tk button/bind → Tcl proc/$cb → Tcl_CreateObjCommand + Tcl_GetIndexFromObj subcommand + SWIG → C++ engine → Tcl_Eval → Tcl proc`) and confirm `atlas_model::validate` OK.

---

### Phase 2 — Python + C/C++ ↔ Python Bridge (2 Parallel Codex Seats)

#### Track 2A — `crates/atlas-py` (`wt-py-core`, branch `feat/py-extractor`)
- **Goal**: Parse `.py` files with the Phase 0 pure-Rust Python parser, resolve imports/MRO/local receiver types/callable vars/dispatch dicts, extract core CLI/HTTP/UI/pytest entry points, and pass `fixtures/py-core`.
- **Size**: Core ~380 net prod LOC; stop line **1,140 LOC**.
- **Owned files**: `Cargo.toml` (add member), `crates/atlas-py/**`, `fixtures/py-core/**`.
- **Do**:
  - `parse.rs`: `.py` walk (skip `.venv`/`venv`/`__pycache__`/`build`/`dist`/`.git`), module path from `pyproject.toml`/`__init__.py`, functions/`async def`/classes/methods/docstrings/imports/decorators/calls.
  - `resolve.rs`: `import`/`from ... import`/relative imports/`__init__.py` re-exports (cycle-guarded), class MRO + `super()`/`self.m()`, local receiver types (`x = Cls()`, annotations `x: Cls`, `self.attr = Cls()`), function variables (`f = h; f()`), literal dispatch dicts (`OPS = {"k": fn}; OPS[k]()`), `ctypes.CDLL` handle attribute calls (exported on `PyExport` for 2B bridge).
  - `entries.rs`: `if __name__ == "__main__"`, `click`/`FastAPI`/`Flask` decorators, `tkinter` (`command=`, `.bind`), `PyQt`/Qt (`.connect`), `pytest` (`def test_*`).
  - `tests/py_core.rs` + `fixtures/py-core/` (verified against `scripts/py-trace.py` via `Python 3.12.10`).
- **Skip**: `from x import *` / `__all__`, `isinstance()` narrowing, decorator wrapper-body execution analysis, `typer`/`argparse`/`unittest.TestCase`/`multiprocessing`/`asyncio.loop.call_soon`, `scip-python` reader (deferred to Phase 3 gate).
- **Don't**: `unsafe` code, Python/Node subprocess during default extraction, edits outside owned files.
- **Done when**: `cargo +1.99.1 test -p atlas-py`, `python scripts/py-trace.py` confirms 100% recall on `fixtures/py-core`, `fmt --check` and `clippy -D warnings` pass.

#### Track 2B — `crates/atlas-cpp/src/py_bridge.rs` (`wt-cpp-py-bridge`, branch `feat/cpp-py-bridge`)
- **Goal**: Extract CPython (`PyMethodDef`/`PyModuleDef`/`PyTypeObject`), `pybind11` (`PYBIND11_MODULE`/`class_`/`.def`), exported `extern "C"` symbols, and embedded `PyObject_Call*`/`py::module_::import` calls in `atlas-cpp`, exposing `ResolvedPyBridge` on `Built`.
- **Size**: Core ~240 net prod LOC; stop line **720 LOC**.
- **Owned files**: `crates/atlas-cpp/src/py_bridge.rs` (new), minimal hooks in `crates/atlas-cpp/src/{parse.rs, lib.rs, cache.rs}`, `crates/atlas-cpp/tests/py_bridge.rs`.
- **Do**:
  - `PyMethodDef[]` + `PyModuleDef` + `PyTypeObject.tp_methods` → `(<mod>, <py_name>)` and `(<mod>, <Type>, <method>)` maps.
  - `PYBIND11_MODULE` / `PYBIND11_EMBEDDED_MODULE`, `.def("name", &fn / lambda)`, `class_<T>(m, "Cls").def("m", &T::m)`.
  - Exported C / `extern "C"` symbol names (for `ctypes` matching).
  - Embedded Python calls: `PyImport_ImportModule` + `PyObject_GetAttrString` + `PyObject_Call*` and `py::module_::import("m").attr("f")(...)`.
  - Store `Facts` on `Tu`, bump `cache::FORMAT` `6 → 7`, verify warm cache hits = 0 Clang runs.
  - `tests/py_bridge.rs` using a 40-line mock `Python.h` + `pybind11.h` stub (no system Python headers required).
- **Skip**: `nanobind`, `cffi`, `tp_getset`/`tp_dealloc`, `def_submodule`, `def_property`, `PyRun_SimpleString`/`PyRun_SimpleFile`, SWIG Python contraction.
- **Don't**: System `Python.h` dependency, edits to `crates/atlas-py/`, behavior changes on non-Python repos.
- **Done when**: `cargo +1.99.1 test -p atlas-cpp --lib --test py_bridge --test tcl_bridge --test core`, `fmt --check`, `clippy -D warnings` pass.

#### Phase 2 Coordinator Merge (~80 LOC)
- Merge Track 2A + 2B (0 overlapping files).
- Extend `crates/atlas-cli/src/{merge.rs, main.rs, build.rs}` with `--lang python` and automatic C/C++ + Python (+ Tcl) bridging.
- Add `fixtures/cpp-py-bridge` end-to-end test and confirm `atlas_model::validate` OK.

---

### Phase 3 — Real-Corpus Measurement Gate (Evidence Before Any Extra Code)
- Clone 2–3 pinned OSS corpora (read-only under `C:\Users\user\source\repo-atlas\multi-corpora\`):
  - 1 C/C++ + Tcl repo (e.g., SQLite `tclsqlite.c` + Tcl scripts) → trace with `tclsh scripts/tcl-trace.tcl`
  - 1 pure Python repo (e.g., `click`) + 1 C/C++ + Python repo (e.g., `ujson` or `pybind11` examples) → trace with `python scripts/py-trace.py`
- Run fixed 80-pair source audit.
- **Decision rule**:
  - If Direct+Bridge Recall **≥ 95%** and 80-pair Precision **≥ 90%**: **STOP and ship!**
  - Only if a measured gap falls below gate: add the smallest targeted fix (e.g., `scip-python` `.scip` consumer if Python dynamic receiver misses dominate, or `[incr Tcl]`/`nanobind` only if observed in the corpus).

---

## 3. Added Guards (Plan Audit)

| Guard | What ordinary use reaches it | User sees |
|---|---|---|
| Skip Tcl/Tk & Python built-in commands/functions | Every `.tcl` file calls `set`/`expr`/`pack`; every `.py` file calls `len`/`print` | Builtins stay out of the repo graph and unresolved lists. |
| Visited-set cycle check in `source`, Python `__init__.py` re-exports, and MRO walk | Circular imports (`a.py` ↔ `b.py`) or cyclic `source` scripts | Build finishes without stack overflow. |
| Auto-bridge activates only when both C/C++ bindings and `.tcl`/`.py` files exist | Existing pure Rust or pure C/C++ repos (`lz4`, `leveldb`, `ninja`, `fmt`) | Zero overhead and identical output to `014dfae`. |
| Bump `atlas-cpp` cache format (`5 → 6 → 7`) | Existing cache folder from an older `repo-atlas` version | Old entries miss once, re-parse with bridge facts, then warm-hit with 0 Clang calls. |

## 4. Left Out, and the Result
- **No `[tcl]`/`[python]` `atlas.toml` sections or CLI precision flags**: Existing top-level `exclude`, `--lang`, and `--scip` suffice; mixed-repo bridging runs automatically.
- **No `oo::class`/`itcl::class`, `Tcl_CreateEnsemble`, `Tcl_TraceVar`, `nanobind`, `cffi`, `from x import *`, `isinstance` narrowing, or decorator-wrapper execution analysis in Phase 1–2**: Repos using those patterns keep direct calls and record unresolved edges cleanly; any pattern proven necessary by Phase 3 real-corpus evidence can be added in a small follow-up.
- **No `scip-python` consumer until Phase 3 proves pure-Rust AST misses the 95%/90% gate**: Avoids building a Node.js/Pyright integration if pure-Rust AST already meets accuracy targets.
- **No dynamic string-constructed calls (`eval $computed`, `exec()`, `getattr(obj, var)`, runtime-formatted `Tcl_Eval`)**: Static analysis cannot resolve runtime-computed names; those sites stay unresolved rather than emitting speculative edges.
