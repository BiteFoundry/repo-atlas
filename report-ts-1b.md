# Track 1B

The CLI wiring and guarded HTTP/Tauri merge are complete against the Phase 0 `atlas-ts` public API. Core estimate was 130 lines, with 134 bridge and entry-command lines added in `merge.rs`. The patch adds 195 production and 180 test lines.

- `cargo +1.99.1 test -p atlas-cli --test ts_bridge --test cpp_py_bridge --test cpp_tcl_bridge` passed all 8 tests.
- `cargo +1.99.1 test -p atlas-cli --bin repo-atlas` passed all 15 unit tests. The crate defines a binary target.
- `cargo +1.99.1 fmt --all -- --check` passed. A Python CLI smoke test also produced byte-identical JSON before and after adding `eslint.config.js`.

The merge requires a resolved bridge, and a Tauri name with more than four Rust matches contributes no edges. See `crates/atlas-cli/src/merge.rs:335` and `crates/atlas-cli/src/merge.rs:365`.

## Objections

- Full CLI builds from TS/JS source require Track 1A. This branch's Phase 0 extractor returns zero files, which produced `cmd_none` in the standalone smoke test. The graph tests supply the public `Built` type and validate the resulting atlases. See `crates/atlas-ts/src/lib.rs:50` and `crates/atlas-cli/tests/ts_bridge.rs:66`.
- The C/C++ hook runs for snapshot builds. The C/C++ history path indexes through its own per-commit extractor. See `crates/atlas-cli/src/main.rs:563` and `crates/atlas-cli/src/main.rs:567`.
