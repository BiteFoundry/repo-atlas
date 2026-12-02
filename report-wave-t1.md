# Tcl accuracy T1

Done. The Tcl extractor resolves braced expression substitutions, both switch forms, namespace imports and ensembles, TclOO methods, Tk callbacks, and namespace, global, and literal-array callback variables.

Core: estimated 200, actual 465. Added: code 549 lines, tests 171 lines.

The formatted production diff grew by 465 lines. Production and test fixtures together grew by 600 lines. The parser and two-pass resolver were reused throughout.

## Added guards

| Guard | Ordinary trigger | Result |
| --- | --- | --- |
| Cycle detection | Namespace imports or ensemble maps lead back to the same command and subcommand | The resolver stops following that path. |
| Callback label fallback | A widget is configured with empty text or an empty menu label | The command uses the callback name. If the name is blank, it uses the Tk verb. |

## Left out

- `itcl::class`, `oo::define`, superclass dispatch through `next`, and `trace add` produce no new inferred edges.
- Array callback lookups use literal keys. Runtime-computed keys receive no fan-out.
- A variable used as a `namespace eval` target must have a statically known value for its literal imports to resolve.

## Objections

- Default ensembles infer the same-named command in their target namespace. That inference can include a private command because the default path does not check exports (`crates/atlas-tcl/src/resolve.rs:303`).
- The runtime tracer observes Tcl procs. TclOO constructor, method, and destructor links are checked by graph assertions (`scripts/tcl-trace.tcl:40`, `crates/atlas-tcl/tests/tcl_ui.rs:210`).

## Verification

| Command | Result |
| --- | --- |
| `cargo +1.99.1 fmt --all` and `cargo +1.99.1 fmt --all -- --check` | Passed. |
| `cargo +1.99.1 test -p atlas-tcl` | 4 unit tests and 4 integration tests passed. The Tcl runtime test was executed separately. |
| `tclsh scripts/tcl-trace.tcl fixtures/tcl-ui/trace.test` | Exit 0 with 22 raw trace pairs. |
| `cargo +1.99.1 test -p atlas-tcl --test tcl_ui runtime_trace_has_full_proc_pair_recall -- --ignored --nocapture` | 20/20 pairs recalled after normalizing the import alias and namespace callback frame. |
| `cargo +1.99.1 test -p atlas-cli --test cpp_tcl_bridge` | Both tests passed with libclang enabled. Standalone validation reported 21 summary and reachability warnings. |

The fixture test checks that every resolved and unresolved Tk command label is non-empty.
