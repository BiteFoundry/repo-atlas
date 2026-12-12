use crate::ctx::Ctx;
use crate::defs::{Def, Role};
use crate::report::BuildReport;
use atlas_common::config;
use atlas_model::schema::{Command, Function};
use std::collections::HashSet;

/// Joins the commands the adapters found, the binaries' `main` functions and the configured ones,
/// dropping repeated ids.
pub(super) fn build_commands(
    ctx: &Ctx,
    found_commands: Vec<Command>,
    functions: &[Function],
    test_dirs: &[String],
    doc_test_only: &[bool],
    config: &config::Config,
    report: &mut BuildReport,
) -> Vec<Command> {
    let mut commands = found_commands;
    commands.extend(bin_commands(ctx, functions, test_dirs, doc_test_only));
    let fn_ids: HashSet<&str> = functions.iter().map(|f| f.id.as_str()).collect();
    for c in config.commands() {
        if fn_ids.contains(c.root.as_str()) {
            commands.push(c);
        } else {
            report
                .config_missing_roots
                .push(format!("{} → {}", c.id, c.root));
        }
    }
    let mut seen_cmd = HashSet::new();
    commands.retain(|c| seen_cmd.insert(c.id.clone()));
    commands
}

/// Lists public async functions nothing calls and no command starts from: likely handlers an
/// adapter missed.
pub(super) fn mark_handler_candidates(
    ctx: &Ctx,
    graph: &[usize],
    functions: &[Function],
    incoming: &[usize],
    commands: &[Command],
    report: &mut BuildReport,
) {
    let (defs, ids) = (ctx.defs, ctx.ids);
    let roots: HashSet<&str> = commands.iter().map(|c| c.root.as_str()).collect();
    for (k, &i) in graph.iter().enumerate() {
        let signature = defs[i]
            .item
            .code
            .lines()
            .find(|l| !l.trim_start().starts_with("#["))
            .unwrap_or("")
            .trim_start();
        let async_pub =
            signature.starts_with("pub async fn") || signature.starts_with("pub(crate) async fn");
        if async_pub && incoming[i] == 0 && !roots.contains(ids[i].as_str()) {
            report.handler_candidates.push(functions[k].id.clone());
        }
    }
}

/// Resolves `(package_name, bin_target_name)` to the `Role::Graph` `Def` index of that package's
/// binary `main` function.
pub(crate) fn bin_main_def(
    ctx: &Ctx,
    defs: &[Def],
    pkg_name: &str,
    bin_name: &str,
) -> Option<usize> {
    let pkg = ctx.ws.packages.iter().find(|p| p.name == pkg_name)?;
    let target = pkg
        .targets
        .iter()
        .find(|t| t.kind.iter().any(|k| k == "bin") && t.name == bin_name)?;
    defs.iter().position(|d| {
        d.role == Role::Graph
            && ctx.ix.documents[d.doc].path == target.src_path
            && d.symbol.ends_with(" main().")
    })
}

/// Binary names invoked via `CARGO_BIN_EXE_<name>` in test code.
fn test_bin_exes(ctx: &Ctx, test_dirs: &[String], doc_test_only: &[bool]) -> HashSet<String> {
    let mut names = HashSet::new();
    for (di, d) in ctx.ix.documents.iter().enumerate() {
        let Some(syn) = &ctx.syntax[di] else {
            continue;
        };
        let in_test_doc = ctx.ws.in_package(&d.path).starts_with("tests/")
            || doc_test_only.get(di).copied().unwrap_or(false)
            || test_dirs.iter().any(|t| {
                d.path
                    .strip_prefix(t.as_str())
                    .is_some_and(|rest| rest == ".rs" || rest.starts_with('/'))
            });
        for (pos, s) in &syn.strings {
            let Some(bin) = s.strip_prefix("CARGO_BIN_EXE_") else {
                continue;
            };
            if in_test_doc || ctx.enclosing(di, *pos).is_some_and(|i| !ctx.is_graph(i)) {
                names.insert(bin.to_string());
            }
        }
    }
    names
}

/// One command per binary target: its `main`. A binary that requires a non-default cargo feature
/// and is invoked via `CARGO_BIN_EXE_<name>` in test code goes into the `시험 도구` group.
fn bin_commands(
    ctx: &Ctx,
    functions: &[Function],
    test_dirs: &[String],
    doc_test_only: &[bool],
) -> Vec<Command> {
    let test_bins = test_bin_exes(ctx, test_dirs, doc_test_only);
    let mut out = Vec::new();
    for p in &ctx.ws.packages {
        for t in p
            .targets
            .iter()
            .filter(|t| t.kind.iter().any(|k| k == "bin"))
        {
            let Some(main) = functions.iter().find(|f| {
                f.file == t.src_path && f.symbol.as_deref().is_some_and(|s| s.ends_with(" main()."))
            }) else {
                continue;
            };
            let group = if t.optional_feature && test_bins.contains(&t.name) {
                "시험 도구"
            } else {
                "실행 파일"
            };
            out.push(Command {
                id: format!("bin:{}", t.name),
                group: group.into(),
                verb: "BIN".into(),
                label: t.name.clone(),
                root: main.id.clone(),
                desc: p.description.clone(),
                reg: Some(format!("{}:{}", t.src_path, main.line)),
            });
        }
    }
    out
}
