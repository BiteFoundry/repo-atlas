# @bitefoundry/repo-atlas

Static call-graph builder, offline HTML/TUI explorer, MCP server, and refactoring/performance agent harness for **Rust** and **C/C++** repositories (with Go, Python, TypeScript/JavaScript, and Tcl extractors).

This package ships prebuilt native binaries (`repo-atlas` and `atlas-harness`) for Linux (`x64`/`arm64`, glibc 2.28+ / AlmaLinux 8+), Windows (`x64`/`arm64`), and macOS (`arm64`/`x64`).

## Install

```bash
npm install -g @bitefoundry/repo-atlas
```

Or run directly without a global install:

```bash
npx -y @bitefoundry/repo-atlas --help
npx -y -p @bitefoundry/repo-atlas atlas-harness --help
```

## Quick Start

### 1. Build a repository map & view it

```bash
# Index + extract + validate (add --library for commandless libraries)
repo-atlas build /path/to/repo --out myrepo.json --report myrepo.report.json

# Generate compile_commands.json from make / custom make-wrapper logs
repo-atlas cdb generate /path/to/repo --log make.log --dir-marker 'Making (\S+)' --out compile_commands.json

# Pack into a single offline HTML file
repo-atlas pack myrepo.json --out myrepo.html

# Or browse in your terminal (? for keys, o to open in browser)
repo-atlas tui myrepo.json
```

### 2. Incremental updates & refactor verification

```bash
# Fast working-tree delta (seconds, no full re-index)
repo-atlas update myrepo.json /path/to/repo --out delta.json

# Commit history impact & tests to re-run
repo-atlas build /path/to/repo --last 10 --out myrepo.json
repo-atlas diff myrepo.json

# Verify direct call-graph preservation across a refactor
repo-atlas diff-data base.json head.json --expect refactor
```

### 3. MCP Server for AI Coding Agents

```bash
repo-atlas mcp myrepo.json --delta delta.json --report myrepo.report.json
```

Exposes 11 read-only tools over stdio JSON-RPC: `atlas_search`, `atlas_trace`, `atlas_path`, `atlas_symbol`, `atlas_graph_diff`, `atlas_coverage`, `atlas_impact`, `atlas_tests_for`, `atlas_hotspots`, `atlas_refs`, and `atlas_smells`.

An agent usage guide is bundled inside this package at `skills/repo-atlas/SKILL.md`.

### 4. Refactoring & Performance Agent Harness (`atlas-harness`)

```bash
atlas-harness triage myrepo.json --mode struct
atlas-harness run /path/to/repo --mode struct --agent codex --atlas myrepo.json
atlas-harness run /path/to/repo --config rsi.toml --agent claude
atlas-harness plan /work/dev/product --vcs p4 --config atlas-rsi.toml --format json
atlas-harness run /work/dev/product --vcs p4 --config atlas-rsi.toml --agent-cmd /tools/agent
atlas-harness report /path/to/repo
```

For Git-free C/C++ runs with Perforce or a prepared workspace, see the bundled Korean guide at `docs/P4-RSI-GUIDE.md` inside `@bitefoundry/repo-atlas`.

## External Tooling Requirements

The binaries themselves require no Rust toolchain to install or run. Depending on the target language you index:

| Command / Language | External Tools Required |
|---|---|
| `pack`, `tui`, `validate`, `diff`, `diff-data`, `mcp`, `gate`, `ingest-*` | None |
| Go, Python, TypeScript/JS, Tcl indexing | None |
| Rust indexing (`build` / `update`) | `rust-analyzer` on `PATH` (target workspace must pass `cargo check`) |
| C/C++ indexing (`build` / `update`) | Bundled single-pass `libclang` (LLVM 21.1.8) is installed automatically via optional platform packages — no host LLVM/Clang needed. Provide `compile_commands.json` (or `cmake`). Set `LIBCLANG_PATH` to override with a host `libclang` (falls back to host `clang`/`clang++` for Mono-IR; `--no-ir` skips IR). |

## License

Copyright (c) 2026 BiteFoundry. Free for personal, educational, open-source, and internal business use; redistribution, resale, and hosted/SaaS offerings require commercial permission. See [LICENSE](./LICENSE) and [THIRD-PARTY-NOTICES.md](./THIRD-PARTY-NOTICES.md).
