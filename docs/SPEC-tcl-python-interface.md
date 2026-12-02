# Specification: C/C++ ↔ Tcl/Tk UI & Python Support in `repo-atlas`

- **Status**: Draft for review (Specification first; implementation plan & Phase 0 follow approval)
- **Target Repository**: `repo-atlas` (`crates/atlas-model`, `atlas-cpp`, `atlas-tcl` [new], `atlas-py` [new], `atlas-cli`, `atlas-tui`, `viewer`)
- **Schema Compatibility**: Preserves `repo-atlas/1` (`crates/atlas-model`) with zero breaking changes
- **Design Constraints**:
  - Workspace enforces `#![forbid(unsafe_code)]` across all workspace crates
  - Windows + Linux + macOS parity; offline-capable default build (no mandatory Node.js or external daemon)
  - Automatic detection on mixed repositories (`C/C++ + Tcl/Tk`, `C/C++ + Python`, `C/C++ + Tcl + Python`) with zero precision-toggle CLI flags
  - Strict `anti-defensive-build` sizing, guard audit, and real-limit transparency

---

## 1. Motivation & End-to-End Scenarios

Real-world C/C++ desktop, EDA/CAD, test-automation, and scientific applications frequently separate their **UI / scripting layer** (Tcl/Tk or Python) from their **core engine** (C/C++). Standard single-language tools (`cscope`, `clangd`, `pyright`) stop cold at the language boundary.

This specification enables end-to-end call-chain and blast-radius tracing across **four concrete topologies**:

```mermaid
flowchart LR
    subgraph UI_Tcl["Tcl / Tk UI (.tcl, .tk)"]
        TK["Tk Widget (-command / bind / menu)"]
        PROC["Tcl proc / namespace / oo::class"]
    end
    subgraph Core_Cpp["C / C++ Engine (.c, .cc, .cpp, .h)"]
        TCL_REG["Tcl_CreateObjCommand / SWIG / Ensemble"]
        CPP_FN["C / C++ Core Functions & Methods"]
        PY_REG["PyMethodDef / pybind11 / nanobind / extern C"]
    end
    subgraph Py_Layer["Python Layer (.py)"]
        PY_UI["Python CLI / HTTP / Tkinter / PyQt UI"]
        PY_FN["Python Functions & Methods"]
    end

    TK -->|"tk ui"| PROC
    PROC -->|"tcl command / subcommand"| TCL_REG
    TCL_REG --> CPP_FN
    CPP_FN -.->|"tcl eval / tcl file"| PROC
    PY_UI --> PY_FN
    PY_FN -->|"cpython / pybind11 / ctypes"| PY_REG
    PY_REG --> CPP_FN
    CPP_FN -.->|"py embed"| PY_FN
```

1. **Tk UI → Tcl → C/C++ → Tcl**: Clicking a Tk button/menu/binding (`-command`, `bind`) traces through Tcl `proc`s, crosses `Tcl_CreateObjCommand` / `Tcl_GetIndexFromObj` subcommand dispatch / SWIG wrappers into C++ engine methods, and follows `Tcl_Eval` / `Tcl_EvalFile` callbacks back into Tcl.
2. **Standalone Tcl/Tk**: Pure Tcl/Tk scripts with `proc`, `namespace`, `TclOO`/`[incr Tcl]`, `source`, variable-held command callbacks (`set cb foo; $cb`), and Tk UI triggers.
3. **Standalone Python**: Pure Python projects with imports, relative re-exports, class inheritance/MRO, decorators, function-value/dict callbacks, and CLI/HTTP/UI entry points.
4. **Python ↔ C/C++**: Python calls into C/C++ extensions via CPython C API (`PyMethodDef`/`PyTypeObject`), `pybind11`/`nanobind`, SWIG, or `ctypes`; and C/C++ embedded Python calls back via `PyObject_Call*` / `py::module_::import`.

---

## 2. `search-first` Parser & Tooling Decisions

### 2.1 Hard Constraints
- Rust 1.99+, Edition 2024, `#![forbid(unsafe_code)]` in all workspace crates.
- Works offline on Windows, Linux, and macOS without requiring a C compiler for new script parsers or a mandatory Node.js runtime.
- Permissive license compatible with the workspace (MIT / Apache-2.0).

### 2.2 Channels Searched
- **Internal codebase**: `Cargo.toml`, `crates/atlas-model/src/{lib.rs,schema.rs,validate.rs}`, `crates/atlas-extract/Cargo.toml` (already depends on `scip = "=0.10.0"`, `protobuf = "=3.7.2"`), `crates/atlas-cpp/src/{tables.rs,http.rs,indirect.rs,lib.rs}`, `crates/atlas-tui/src/{app.rs,code.rs}`, `viewer/src/schema.ts`.
- **External (web / crates.io)**: Python parsers (`rustpython-ruff_python_parser`, `rustpython-parser`, `tree-sitter-python`, `scip-python`), Tcl parsers (`tree-sitter-tcl`, `bca-tree-sitter-tcl`, `molt_syntax`).

### 2.3 Tcl/Tk Parser Comparison

| Candidate | Fit | Compat | Maint | License | Integration Cost | Verdict |
|---|:---:|:---:|:---:|:---:|:---:|---|
| `bca-tree-sitter-tcl` v2.3.1 (unofficial fork; no official `tree-sitter-tcl` on crates.io) | 1 (treats `{...}` bodies as opaque tokens) | 1 (needs C compiler + C FFI) | 1 | MIT | 1 (C build + manual sub-script re-parse) | Reject |
| `molt_syntax` v0.6.0 | 1 (Tcl 8.6 runtime-oriented) | 2 (pure Rust) | 0 (low activity) | BSD | 1 | Reject |
| **Small pure-Rust Dodekalogue parser (Build, ~240 LOC)** | **2** (exact 12 rules + recursive braced body parsing for `proc`/`namespace`/`if`/`bind`/`-command`) | **2** (pure Rust, `forbid(unsafe_code)`, 0 deps) | **2** (self-owned, tiny) | **2** | **2** (zero external deps) | **Build** |

**Decision (Tcl)**: **Build** a ~240-line pure-Rust Tcl 12-rule (Dodekalogue) lossless parser in `crates/atlas-tcl`. Tcl's entire syntax consists of 12 rules (`Tcl(n)`), and recursively parsing braced arguments of control/UI commands (`proc`, `namespace eval`, `if`, `foreach`, `switch`, `bind`, `-command`) is essential for accurate call-graph extraction.

### 2.4 Python Parser & Semantic Resolution Comparison

| Candidate | Fit | Compat | Maint | License | Integration Cost | Verdict |
|---|:---:|:---:|:---:|:---:|:---:|---|
| **`rustpython-ruff_python_parser` v0.16.x** (Ruff's hand-written Python 3.13 AST parser) | **2** (full modern Python AST, error-tolerant) | **2** (pure Rust, 0 C/Node deps) | **2** (Astral/RustPython active) | MIT | **2** (single crate) | **Reuse (Default AST)** |
| `rustpython-parser` v0.4.0 | 1 (older LALRPOP lineage, slower/older 3.11) | 2 (pure Rust) | 1 (superseded by Ruff lineage) | MIT | 2 | Fallback only |
| `tree-sitter-python` | 1 (CST needs AST lowering) | 1 (C compiler + FFI) | 2 | MIT | 1 | Reject |
| **`scip-python` (Pyright → `.scip`)** | **2** (full Pyright type inference & MRO) | 1 (requires Node.js/npm) | 2 (Sourcegraph) | Apache-2.0 | **2** (`atlas-extract` already depends on `scip = "=0.10.0"`) | **Compose (Optional Precision Boost)** |

**Decision (Python)**: **Compose** — use pure-Rust `rustpython-ruff_python_parser` (verified on crates.io during Phase 0; fallback `rustpython-parser` if API mismatch) as the zero-setup default AST + resolver, and optionally consume `.scip` indexes via the **existing** `scip = "=0.10.0"` dependency (`--scip` or auto-detected `scip-python`) for Pyright-grade dynamic receiver type inference.

---

## 3. Data Model & Schema (`repo-atlas/1`) Compatibility

No breaking changes to `repo-atlas/1` (`crates/atlas-model`):

1. **`repo.lang` (`LANGS`)**:
   - Extend `LANGS` in `crates/atlas-model/src/lib.rs` from `["rust", "c", "cpp"]` to `["rust", "c", "cpp", "python", "tcl"]`.
   - Extend `atlas_model::Lang` with `Python` and `Tcl`.
   - For **mixed repositories** (`C/C++ + Tcl`, `C/C++ + Python`, or all three), `repo.lang` records the primary compiled language (`"cpp"` or `"c"`), while Tcl/Python nodes live in their own `Crate` entries (e.g., `tcl`, `ui`, `<py_pkg>`) and are badged by file extension (`.tcl`, `.tk`, `.itcl`, `.py`) in `atlas-tui` and `viewer`.
2. **Function IDs (collision-free across languages)**:
   - C/C++: unchanged (`target::ns::Class::method`).
   - Tcl: `tcl::<ns>::<proc>` (global `tcl::foo`, namespaced `tcl::gui::open_file`, class method `tcl::App::run`, top-level script init `tcl::<rel/path.tcl>::<init>`).
   - Python: `<pkg>.<module>::<QualName>` (e.g., `myapp.ui::MainWindow.on_click`, module top-level `myapp.main::<module>`).
3. **Edges (`EdgeKind` + `via` + `conf`)**:
   - Reuse existing `EdgeKind` enum (`call`, `dyn`, `spawn`, `chan`, `net`, `mw`). No new `EdgeKind` variants required.
   - Standard `via` tags for cross-language and UI edges:

| Direction / Pattern | `kind` | `conf` | `via` |
|---|---|---|---|
| Tcl proc → Tcl proc (exact resolved) | `call` | `None` | `None` |
| Tcl proc → Tcl proc via `$var` / `eval` / `uplevel` | `dyn` | `inferred` | `"tcl var"` / `"tcl eval"` |
| Tcl / Tk UI → C/C++ `Tcl_Create[Obj]Command` | `call` | `None` (unique) / `inferred` (ambiguous) | `"tcl command"` |
| Tcl → C/C++ subcommand (`Tcl_GetIndexFromObj`) | `call` | `inferred` | `"tcl subcommand"` |
| Tcl → C/C++ SWIG wrapper (contracted to C++ method) | `call` | `inferred` | `"swig tcl"` |
| C/C++ `Tcl_Eval*` / `Tcl_EvalFile` → Tcl proc/script | `call` | `inferred` | `"tcl eval"` / `"tcl file"` |
| Tk `after` timer / `trace` callback | `spawn` / `dyn` | `inferred` | `"tk after"` / `"tcl trace"` |
| Python → Python direct / annotated method call | `call` | `None` | `None` |
| Python → Python dynamic receiver / dict / callback | `dyn` | `inferred` | `"py dyn"` / `"py callback"` / `"py dict"` |
| Python → C/C++ CPython (`PyMethodDef` / `PyTypeObject`) | `call` | `None` / `inferred` | `"cpython"` |
| Python → C/C++ `pybind11` / `nanobind` | `call` | `None` / `inferred` | `"pybind11"` / `"nanobind"` |
| Python → C/C++ `ctypes` (`CDLL` symbol) | `call` | `inferred` | `"ctypes"` |
| C/C++ embedded Python (`PyObject_Call*` / `py::module_::import`) → Python | `call` | `inferred` | `"py embed"` |

4. **Entry Points (`Command`)**:
   - Tk UI: `group: "Tk UI"`, `verb: "UI" | "MENU" | "BIND" | "WM"`, `label: "<widget/event or menu label>"`, `root: <target proc or C handler>`, `reg: "file:line"`.
   - Tcl top-level command / entry script: `group: "Tcl"`, `verb: "CMD" | "SCRIPT"`.
   - Python CLI / HTTP / UI: `group: "CLI" | "HTTP API" | "Py UI"`, `verb: "MAIN" | "CLI" | "GET" | "POST" | "UI" | "SIGNAL"`.
5. **Configuration (`atlas.toml`, all optional)**:
   - `[tcl]`: `paths` (optional globs/dirs; default auto-scans `*.tcl`, `*.tk`, `*.itcl` excluding `exclude`), `exclude`.
   - `[python]`: `paths`, `exclude`, `scip` (optional prebuilt `.scip` path).
   - **No precision toggle flags** in CLI or `atlas.toml`.

---

## 4. Detailed Specification — Part A: Tcl/Tk & C/C++ ↔ Tcl Interface

### 4.1 Tcl Dodekalogue Parser (`crates/atlas-tcl/src/parse.rs`)
Implements the 12 Tcl syntax rules (`Tcl(n)`):
1. Command separation by unescaped newline or `;`; `#` comments at command start only.
2. Word splitting by whitespace; preserves exact 1-based line & byte-column spans (`At`) for `code` slicing and `reg` locations.
3. Brace grouping `{...}` (nested brace balancing, backslash-newline folding only, no inner substitution).
4. Quote grouping `"..."` (scans inner `[...]` command substitutions and `$var`).
5. Backslash escapes (`\n`, `\{`, `\[`, line continuation `\<newline>`).
6. Command substitution `[...]` (recursively parsed as an embedded command list).
7. Variable substitution `$var`, `${var}`, `$arr(idx)`.
8. Argument expansion `{*}word`.
9. **Recursive sub-script parsing** for well-known structural words:
   - `proc name {args} {body}`
   - `namespace eval ns {body}`
   - `oo::class create Cls {body}`, `oo::define Cls {body}`, `itcl::class Cls {body}`, `itcl::body Cls::m {args} {body}`
   - Control flow: `if {cond} [then] {body} [elseif {cond} {body}]* [else] {body}`, `while {cond} {body}`, `for {init} {cond} {next} {body}`, `foreach var list {body}`, `switch [opts] val {pat body ...}`, `catch {body}`, `try {body} [on/trap ... {body}] [finally {body}]`
   - Evaluation/callback wrappers: `uplevel [level] {body}`, `eval {body}`, `after ms {body}`, `bind tag event {body}`, `wm protocol win proto {body}`, widget `-command {body}` / `[list cmd ...]`.

### 4.2 Tcl Symbol & Call Resolution (`crates/atlas-tcl/src/resolve.rs`)
1. **Definitions**:
   - `proc` definitions normalized to canonical namespace path (`::` stripped from leading position, e.g., `gui::open_file`).
   - `oo::class` / `itcl::class` methods (`Cls::method`, `constructor`, `destructor`).
   - Script top-level `<file>::<init>` emitted when a `.tcl`/`.tk` file executes top-level commands (e.g., UI construction or `source` chains).
2. **Command Resolution Order** (matching Tcl 8.6/9.0 semantics):
   - Built-in Tcl/Tk commands (`set`, `expr`, `list`, `lindex`, `string`, `dict`, `pack`, `grid`, `place`, `puts`, `return`, etc.) are ignored as non-repo external calls (except structural/UI/source/eval commands handled explicitly).
   - If command starts with `::`: exact lookup in global namespace (`Tcl procs` first, then `C/C++ Tcl registrations`).
   - Otherwise, inside `namespace eval ns`: try `ns::cmd`, then `namespace import` patterns in `ns`, then global `cmd` (`Tcl procs` + `C/C++ Tcl registrations`).
   - `source <literal_path>` (handling `[file join $dir foo.tcl]` when literal segments match a unique repo file): emits `call` edge to `<foo.tcl>::<init>`.
3. **Variable-Stored Command / Callback Tracking (Intra-Procedural)**:
   - Track local `set var literal` and `set var [list cmd ...]` within a proc/script.
   - When `$var args...`, `eval $var`, `uplevel 1 $var`, or `-command $var` executes: resolve `var`'s known literal command head(s) and emit `dyn` (`inferred`, `via: "tcl var"`).
   - Also track `namespace code {cmd ...}` / `[list cmd ...]` passed directly to `-command`, `bind`, `after`, `trace`.
4. **Tk UI Entry-Point Extraction**:
   - Widget commands (`button`, `ttk::button`, `checkbutton`, `radiobutton`, `scale`, `scrollbar`, `spinbox`, `entry`, `listbox`, `canvas`, `menu`, `*.add command`, `*.configure`, `*.entryconfigure`): extract `-command`, `-postcommand`, `-validatecommand`, `-invalidcommand`, `-xscrollcommand`, `-yscrollcommand`.
   - `bind <tag> <sequence> <script>` & `wm protocol <win> <proto> <script>`.
   - If `<script>` is a single proc/C-command call (e.g., `on_run` or `on_run $x` or `[list ::app::run 1]`), register `Command` rooted directly at that proc/C-command.
   - If `<script>` is an inline multi-command block (e.g., `{ save_state; run_sim }`), emit edges from the enclosing setup proc (or synthetic inline UI handler if at top-level) to every invoked proc/C-command and register the `Command`.

### 4.3 C/C++ ↔ Tcl Bridge (`crates/atlas-cpp/src/tcl_bridge.rs`)
Runs inside `atlas-cpp`'s existing libclang TU walk (`parse.rs`) and post-merge assembly (`lib.rs`), cached in `Tu` (zero extra Clang invocations!):

1. **C/C++ → Tcl Command Registration (Tcl calls C/C++)**:
   - `Tcl_CreateObjCommand(interp, cmd_name, proc_fn, client_data, delete_proc)`
   - `Tcl_CreateCommand(interp, cmd_name, proc_fn, client_data, delete_proc)`
   - Extract `cmd_name` from string literal or `const char*` constant (including `std::string` `.c_str()` on string literal or struct table initializer `{ "cmd", handler }` passed in a registration loop — reusing `atlas-cpp/src/tables.rs`!).
   - Record `(tcl_name, handler_fn_usr, delete_proc_usr, reg_loc)` in `Tu.tcl`.
   - Also register `delete_proc` as an indirect teardown target of the registering function if non-null.
2. **Subcommand Dispatch Resolution (`Tcl_GetIndexFromObj` / `Tcl_GetIndexFromObjStruct`)**:
   - Inside a registered `proc_fn`, detect `Tcl_GetIndexFromObj[Struct](interp, objv[1], table_var, ..., &index)` where `table_var` is a `const char*[]` (or struct array whose first `const char*` field is the subcommand name).
   - Inspect the following `switch (index)` (matching `case 0:` / `case ENUM_VAL:` by evaluated integer constant from libclang!) or parallel handler table `handlers[index](...)`.
   - Record subcommand map `(parent_cmd, subcmd_name) -> target_fn_usr` (or narrowed subset of functions called inside that `case` arm!).
   - When Tcl calls `parent_cmd subcmd_name ...`, emit edge directly to the subcommand target (`via: "tcl subcommand"`), avoiding fan-out to all unrelated subcommands!
3. **SWIG Tcl Wrapper Contraction**:
   - Detect SWIG-generated registration functions (`*_Init(Tcl_Interp*)`) registering `_wrap_*` handlers (typically in files matching `*_wrap.c` / `*_wrap.cxx` or `generated`).
   - Follow the single C++ repository function/method invoked inside `_wrap_*` and connect `Tcl call → C++ method` directly (`via: "swig tcl"`), keeping generated wrapper boilerplate out of the user-facing call graph (consistent with `atlas-cpp`'s `generated` rule for `.pb.cc`).
4. **C/C++ → Tcl Evaluation (C/C++ calls Tcl)**:
   - Detect calls to `Tcl_Eval`, `Tcl_EvalEx`, `Tcl_GlobalEval`, `Tcl_VarEval`, `Tcl_EvalObjEx` with string literal (or `Tcl_NewStringObj("...", ...)` / `const char*` constant / `snprintf` format string literal prefix).
   - Pass the extracted Tcl snippet through `atlas-tcl`'s parser to find invoked Tcl procs / registered commands and emit `C/C++ fn → Tcl proc` (`via: "tcl eval"`, `inferred`).
   - Detect `Tcl_EvalFile(interp, "path.tcl")` -> emit `C/C++ fn → <path.tcl>::<init>` (`via: "tcl file"`, `inferred`).
5. **C/C++ Tcl Event/Timer/Trace Callbacks**:
   - `Tcl_CreateTimerHandler(ms, proc, ...)`, `Tcl_CreateFileHandler`, `Tcl_CreateChannelHandler`, `Tcl_TraceVar`, `Tcl_TraceVar2` -> emit `dyn` / `spawn` edge from the registering C/C++ function to `proc` (`via: "tcl callback"`).

---

## 5. Detailed Specification — Part B: Python & C/C++ ↔ Python Interface

### 5.1 Native Python Extractor (`crates/atlas-py`)
Zero-dependency pure-Rust extractor (`#![forbid(unsafe_code)]`) using `rustpython-ruff_python_parser`:

1. **Module & Package Discovery**:
   - Scan `*.py` (skipping `.venv`, `venv`, `__pycache__`, `build`, `dist`, `.git`, `node_modules`, and `atlas.toml` `exclude`).
   - Compute canonical module name from `pyproject.toml` (`src/` layout or repo root) and `__init__.py` packages.
   - Map top-level packages to `atlas_model::Crate`.
2. **Symbol Table & Definitions (`Function`)**:
   - Top-level functions (`def`, `async def`), class methods (`__init__`, `__new__`, `__call__`, instance/`@classmethod`/`@staticmethod`/`@property`), nested functions (`outer.<locals>.inner`), and module `<module>` entry (when top-level code executes calls or `if __name__ == "__main__":`).
   - Extract first-line docstring as `summary` and full first paragraph as `doc` (matching Rust & C/C++).
3. **Import & Namespace Resolution**:
   - `import a.b`, `import a.b as alias`, `from a.b import x as y`, relative imports (`from . import x`, `from ..sub import y`), `from a.b import *` (respecting `__all__` when defined), and `__init__.py` re-export chains (cycle-guarded).
   - Detect imports of compiled C/C++ extension modules (matched against `PyModuleDef.m_name` / `PYBIND11_MODULE(mod, ...)` / `NB_MODULE(mod, ...)`!).
4. **Call & Method Resolution (Proportionate Local Type Inference)**:
   - **Direct calls**: lexical scope lookup (local → enclosing → module globals/imports → builtins ignored).
   - **Class construction**: `Cls(...)` resolves to `Cls.__init__` (and `Cls.__new__` if defined in repo), walking C3 MRO.
   - **`self` / `cls` / `super()`**: resolve against enclosing class's C3 MRO; for polymorphic base calls on `self.m()` where subclasses override `m`, emit `dyn` (`inferred`) to overriding subclasses (bounded to the hierarchy).
   - **Local receiver type tracking** (intra-procedural + `__init__` `self.attr` types):
     - Variable initialized by constructor `x = Cls(...)` or type annotation `x: Cls` or function parameter annotation `def f(x: Cls)` or return-type annotation `def make() -> Cls:` or `isinstance(x, Cls)` guard.
     - `self.attr = Cls(...)` or class-body annotation `attr: Cls` -> resolves `self.attr.m()` to `Cls.m`!
     - **Optional SCIP upgrade**: If `--scip <file.scip>` is provided (or `scip-python` is configured), use Pyright's SCIP symbol occurrences for exact receiver/attribute resolution, reusing `atlas-extract`'s `scip` reader.
   - **Indirect / Callable Patterns**:
     - Function stored in local variable (`fn = helper; fn()`).
     - Dispatch dict / list (`OPS = {"run": do_run}; OPS[k]()` → `dyn`, `inferred`, `via: "py dict"`).
     - Callback arguments to stdlib/known executors (`map`, `filter`, `sorted(key=...)`, `functools.partial`, `atexit.register`, `threading.Thread(target=...)`, `multiprocessing.Process(target=...)`, `asyncio.create_task`, `loop.call_soon`, `Executor.submit`) → `call`/`spawn` (`via: "py callback"` / `"py spawn"`).
     - Decorators (`@dec` / `@dec(args)` on `def f`): emit edge from module/class setup to `dec` (`via: "decorator"`), and if `dec` is a workspace function returning an inner wrapper calling its parameter, preserve execution link.
5. **Python Entry Points (`Command`) & Tests (`Test`)**:
   - `if __name__ == "__main__":` (`group: "CLI"`, `verb: "MAIN"`)
   - `pyproject.toml` `[project.scripts]` / `[project.gui-scripts]` (`pkg.mod:func`)
   - CLI: `@click.command`, `@group.command`, `@app.command` (Typer), `parser.set_defaults(func=...)` (`argparse`)
   - HTTP: `@app.get/post/put/delete/patch/route("/path")` (FastAPI / Flask / Blueprint)
   - **Python UI**: `tkinter` (`command=fn`, `.bind("<Event>", fn)`), `PyQt`/`PySide` (`.clicked.connect(fn)`, `.triggered.connect(fn)`, `.connect(fn)`) → `group: "Py UI"`, `verb: "UI" | "SIGNAL"`
   - Tests: `def test_*` (`pytest`) and `unittest.TestCase` subclasses (`test_*` methods).

### 5.2 C/C++ ↔ Python Bridge (`crates/atlas-cpp/src/py_bridge.rs`)
Runs inside `atlas-cpp`'s existing libclang TU walk (cached in `Tu`, zero extra Clang invocations):

1. **CPython C API (Python calls C/C++)**:
   - `PyMethodDef` static arrays (`{"py_name", (PyCFunction)c_fn, flags, doc}`) linked to `PyModuleDef` (`m_name`, `m_methods`) or `Py_InitModule*` or `PyTypeObject` (`tp_name`, `tp_methods`, `tp_getset`, `tp_new`, `tp_init`, `tp_call`, `tp_dealloc`).
   - Map `(<module>, <py_name>) -> c_fn_usr` and `(<module>, <TypeName>, <method>) -> c_fn_usr`.
2. **`pybind11` & `nanobind` (Python calls C++)**:
   - Detect `PYBIND11_MODULE(mod, m)`, `PYBIND11_EMBEDDED_MODULE(mod, m)`, `NB_MODULE(mod, m)` (via the generated entry function `pybind11_init_<mod>` / `nanobind_init_<mod>` or macro expansion).
   - Follow fluent `.def("name", &fn)` / `.def("name", lambda)` on module variable `m` (and `m.def_submodule("sub")`).
   - Follow `py::class_<T>(m, "PyClass")` / `nb::class_<T>(m, "PyClass")` chained `.def("m", &T::m)`, `.def(py::init<...>())`, `.def_static(...)`, `.def_property("p", &T::get, &T::set)`, `.def_readonly` / `.def_readwrite`.
   - When `.def` passes a C++ lambda, record the repository functions called inside the lambda body as bridged targets (`via: "pybind11"`).
3. **`ctypes` / `cffi` (Python calls C `extern "C"` exports)**:
   - On the Python side (`atlas-py`), record `CDLL/WinDLL/PyDLL` handle variables and attribute calls `lib.sym(...)` (plus `lib["sym"](...)` and `cffi` `ffi.dlopen(...).sym(...)`).
   - On the C/C++ side (`atlas-cpp`), match against exported C / `extern "C"` functions by exact symbol name (`via: "ctypes"`).
4. **SWIG Python Wrappers**:
   - Same contraction as SWIG Tcl: `PyMethodDef` entries pointing to `_wrap_*` in `generated` wrapper files contract to the underlying C/C++ target (`via: "swig py"`).
5. **C/C++ → Python Embedded Calls (C/C++ calls Python)**:
   - `PyImport_ImportModule("mod")` + `PyObject_GetAttrString(mod, "fn")` + `PyObject_Call*` / `PyObject_CallMethod(obj, "method", ...)`.
   - `py::module_::import("mod").attr("fn")(...)`.
   - `PyRun_SimpleString` / `PyRun_SimpleFile` (parse string literal with `atlas-py` parser).
   - Emit `C/C++ fn → Python fn` (`via: "py embed"`, `inferred`).

---

## 6. Multi-Language Assembly & CLI UX (`crates/atlas-cli`)

- **Auto-detection (`detect_lang` + mixed-repo auto-bridging)**:
  - `Cargo.toml` → `Rust`
  - `compile_commands.json` or `CMakeLists.txt` → `Cpp` (**and** if repo contains `.tcl`/`.tk` files with Tcl C registrations or `[tcl]`, auto-attach Tcl/Tk graph + C/C++↔Tcl bridge; if repo contains `.py` files with CPython/pybind11/ctypes bindings or `[python]`, auto-attach Python graph + C/C++↔Python bridge!)
  - `pyproject.toml` / `setup.py` / `*.py` (no Rust/C++) → `Python`
  - `*.tcl` / `*.tk` (no Rust/C++/Python) → `Tcl`
  - `--lang <rust|cpp|python|tcl>` overrides auto-detection explicitly when needed.
- **Unified Graph Merge (`crates/atlas-cli/src/merge.rs`)**:
  - Combines `crates`, `functions`, `edges`, `commands`, `tests` from the participating language extractors, resolves cross-language bridge edges (`Tcl ↔ C/C++`, `Python ↔ C/C++`), recalculates hubs & unreached counts globally, and runs `atlas_model::validate` on the merged `repo-atlas/1` JSON.
- **TUI & Viewer Highlighting**:
  - `crates/atlas-tui/src/{app.rs, code.rs}` and `viewer/src/schema.ts` recognize `python` / `tcl` and display `.py` (`Python`), `.tcl`/`.tk` (`Tcl/Tk`) file badges cleanly.

---

## 7. Ground-Truth Verification & Accuracy Gates

Following the exact empirical methodology that brought Rust to 95.65% and C/C++ to 95.00%:

### 7.1 Synthetic Ground-Truth Fixtures (100% Exact Match)
1. `fixtures/cpp-tcl-ui`: Tk UI (`button -command`, `menu`, `bind`, `after`) → Tcl (`namespace eval`, `proc`, `$cb` variable callback, `source`, `oo::class`) → C/C++ (`Tcl_CreateObjCommand`, `Tcl_GetIndexFromObj` subcommands, SWIG-style wrapper, `Tcl_Eval` round-trip back to Tcl).
2. `fixtures/py-core`: Python packages, relative & `__init__.py` re-exports, C3 MRO & `super()`, `self.attr` type tracking, decorators, dict dispatch, callbacks, CLI (`argparse`/`click`), HTTP (FastAPI), and Tkinter/PyQt UI triggers.
3. `fixtures/cpp-py-bridge`: `PyMethodDef`/`PyModuleDef`/`PyTypeObject`, `pybind11` module/class/lambda, `ctypes.CDLL` calling `extern "C"`, and C++ `py::module_::import` / `PyObject_CallObject` calling back into Python.

### 7.2 Real Open-Source Corpora & Dynamic Runtime Oracles
| Track | Pinned OSS Corpus Candidates | Runtime Recall Oracle | Target Gates |
|---|---|---|---|
| **C/C++ ↔ Tcl** | 1–2 real C/C++ + Tcl repos (e.g., **SQLite Tcl interface (`tclsqlite.c` + Tcl scripts)**, **Tk/Tcllib** or **Yosys/Graphviz tclpkg** — pinned by commit SHA in Phase 0) | Tcl's native `trace add execution * enter` logs every executed Tcl proc & C command pair at runtime | Direct + Bridge Recall **≥ 95%** (stretch **≥ 98%**); 80-pair audited Precision **≥ 90%** |
| **Python & C/C++ ↔ Python** | 1 pure Python repo (e.g., **click** or **httpx**) + 1 C/C++↔Python repo (e.g., **ujson** / **msgpack-python** or **pybind11** example suite) | Python's native `sys.setprofile` captures every Python and C-extension call edge at runtime | Direct + Bridge Recall **≥ 95%** (stretch **≥ 98%**); 80-pair audited Precision **≥ 90%** |

---

## 8. Phased Roadmap & `anti-defensive-build` Sizing

Each phase is self-contained, testable, and sized before writing:

| Phase | Scope | Core Estimate (`N`) | Stop Line (`3 × N`) | Parallelizable? |
|---|---|---:|---:|---|
| **Phase 0** | Schema `LANGS` extension (`python`, `tcl`), TUI/viewer badge hooks, parser crate smoke check, pinned corpora & runtime trace oracles (`trace add execution`, `sys.setprofile`) | ~120 LOC | 360 LOC | Sequential prep |
| **Phase 1A (Tcl)** | `crates/atlas-tcl`: Dodekalogue parser, namespace/proc/OO/source/var-callback resolver, Tk UI `Command` extractor + `fixtures/cpp-tcl-ui` (Tcl half) | ~420 LOC | 1,260 LOC | Parallel with 1B |
| **Phase 1B (C++↔Tcl Bridge)** | `crates/atlas-cpp/src/tcl_bridge.rs` + `atlas-cli` merge: `Tcl_Create[Obj]Command`, `Tcl_GetIndexFromObj` subcommands, SWIG contraction, `Tcl_Eval*`/`Tcl_EvalFile` + full `fixtures/cpp-tcl-ui` | ~320 LOC | 960 LOC | Parallel with 1A |
| **Phase 2A (Python)** | `crates/atlas-py`: Ruff Python AST walk, import/re-export/MRO/local-type/callback resolver, CLI/HTTP/UI entry points + `fixtures/py-core` | ~550 LOC | 1,650 LOC | Parallel with 2B |
| **Phase 2B (C++↔Python Bridge)** | `crates/atlas-cpp/src/py_bridge.rs` + `atlas-cli` merge: `PyMethodDef`/`PyTypeObject`, `pybind11`/`nanobind`, `ctypes`, `PyObject_Call*` + `fixtures/cpp-py-bridge` | ~360 LOC | 1,080 LOC | Parallel with 2A |
| **Phase 3 (Optional Precision)** | Optional `scip-python` `.scip` consumer in `atlas-py` (reusing `scip = "=0.10.0"`) + 80-pair precision refinement across Tcl & Python corpora | ~220 LOC | 660 LOC | After Phase 1–2 measurements |

### Added Guards (Planned)
| Guard | Ordinary trigger | User sees |
|---|---|---|
| Ignore built-in Tcl/Tk commands and Python builtins | Every Tcl script calls `set`/`expr`/`pack`; every Python file calls `len`/`print` | Builtins do not pollute the repo call graph or unresolved counters. |
| Cycle-guarded `source` / Python `__init__.py` re-export / MRO traversal | Circular imports (`a.py` ↔ `b.py`) or cyclic `source` scripts | Extraction finishes cleanly without stack overflow. |
| Preserve `inferred` ambiguous targets instead of dropping when a name matches >1 C/Python/Tcl overload | Two modules expose the same `ctypes` symbol or dynamic method name `run` | Call chain stays connected with `conf: inferred` rather than breaking silently. |
| Skip cross-language bridge when no Tcl/Python files or bindings exist | Pure Rust or pure C/C++ repository (e.g., `lz4`, `leveldb`, `ninja`, `fmt`) | Zero behavior change and zero overhead on existing Rust & C/C++ builds. |

### Left Out, and the Result
- **Dynamic string-constructed evaluation (`eval $computed`, `Tcl_Eval` with runtime-formatted command names, Python `exec()` / `eval()` / `getattr(obj, dynamic_var)`)**: Not statically resolved; recorded as unresolved/dynamic rather than guessing arbitrary functions.
- **Python runtime metaclass synthesis & monkey-patching**: Attributes injected dynamically at runtime (e.g., `setattr(cls, name, fn)` outside class/module literals) are not synthesized statically.
- **Full Tcl interpreter / Tk widget geometry engine**: Only static command/callback structure is analyzed; dynamic widget-path construction (`$w.btn configure -command ...`) links the callback target without simulating widget path strings.
- **Separate `--enable-tcl-bridge` / `--enable-py-bridge` CLI flags**: Cross-language bridging runs automatically when both sides exist in the repository.
