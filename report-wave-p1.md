# Wave P1 Python call graph

Done. The P1 resolver changes and fixture acceptance checks passed on `feat/py-accuracy-p1`.

Core: estimated 250, actual 583. Added: code 741 lines, tests 232 lines.

Core is the net production diff after 158 deletions. Test additions include the Python fixtures. The original exact graph snapshot still runs against the original fixture modules, and the profiler test runs the expanded fixture.

## Added guards

| Guard | Trigger | Graph behavior |
| --- | --- | --- |
| Exact receiver | A call uses an instance created directly by a resolved constructor | The call follows the class MRO and skips subclass fan-out. |
| Wildcard and member cycles | Modules re-export each other | Lookup terminates and retains resolvable definitions. |
| Scoped bindings | An `isinstance` branch or exception handler introduces a type | The branch or handler sees the type, and subsequent statements see the prior binding. |
| Attribute lookup | A repository module defines `__getattr__` | Unknown reads and imports use `py getattr`. Known names and attribute writes skip the hook. |
| Field precedence | A method writes a field already typed by an initializer or class body | Initializer types take precedence over other method writes. |

## Left out

- `typing.cast`, property setter calls, implicit `__iter__` edges, and decorator wrapper rewriting are outside P1. Those mechanisms add no new targets in this wave.
- Whole-corpus recall and the 80-pair precision audit belong to the Phase 2 measurement gate. The fixture recall and dispatch regression are the P1 measurements.

## Objections

The fixed two-pass walk can miss a return whose value depends on a positional type learned after the callee was visited during collection. This also limits longer chains of unannotated calls. See `crates/atlas-py/src/resolve.rs:552` and `crates/atlas-py/src/resolve.rs:1086`.

## Verification

| Command | Result |
| --- | --- |
| `cargo +1.99.1 test -p atlas-py` | 2 passed. The Python profiler test runs separately. |
| `python scripts/py-trace.py fixtures/py-core fixtures/py-core/run.py` | 93 total pairs, including 83 workspace-to-workspace pairs. |
| `cargo +1.99.1 test -p atlas-py -- --ignored --nocapture` | 1 passed. `83/83 executed workspace pairs recalled` (100%). |
| `cargo +1.99.1 test -p atlas-cli --test cpp_py_bridge` | 2 passed, including standalone validation and mixed-language bridges. |
| `cargo +1.99.1 fmt --all` and `cargo +1.99.1 fmt --all -- --check` | Passed. |
