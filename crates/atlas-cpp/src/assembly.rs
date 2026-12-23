use crate::direct::{
    DirectSites, Site, Unreached, descendants, direct_sites, edge_list, populate_dyn_candidates,
};
use crate::gather::{Gather, Gathered, production_first};
use crate::mono::{IrInput, merge_mono_ir};
use crate::parse::{FnKind, Scope, Sites, Tu, Unit};
use crate::placement::{Placed, function_ids, function_targets, order_functions};
use crate::records::{
    CodeFacts, RecordInput, cut_code, dep_hashes, display_names, function_records, hub_threshold,
    ref_index, sem_hash_of,
};
use crate::report::{ERRORS_KEPT, ratio, report_sites};
use crate::targets::compile_config_of;
use crate::{
    BuildReport, IrSkipped, Laps, Options, Targets, cli, context, doc_comment, http, indirect,
    member_ptr, parse, poly, py_bridge, tcl_bridge, tests_api,
};
use atlas_common::config::Config;
use atlas_model::fx::{FxHashMap, FxHashSet, FxIndexMap};
use atlas_model::schema::{
    Atlas, Base, Command, Crate, Edge, Function, Policy, RefIndex, Repo, SnapshotMeta, Test,
};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

/// The repository record. The one place a `Repo` is made, so the language field of the data
/// (`repo.lang`, C1-3) is one line here once atlas-model has it.
fn repo_record(base: &Repo, config: &Config, lang: &str) -> Repo {
    let mut repo = base.clone();
    repo.lang = Some(lang.into());
    if let Some(n) = &config.repo.name {
        repo.name = n.clone();
    }
    repo.badge = config.repo.badge.clone().or(repo.badge);
    repo.version = config.repo.version.clone().or(repo.version);
    repo
}

fn default_policy() -> Policy {
    Policy {
        full_run_paths: vec![
            r"(^|/)(CMakeLists\.txt|Makefile|meson\.build|configure\.ac|vcpkg\.json|conanfile\.(txt|py))$".into(),
            r"\.cmake$".into(),
            r"\.proto$".into(),
        ],
        full_run_label: Some("CMakeLists.txt, *.cmake, Makefile, meson.build, vcpkg, conan, .proto".into()),
    }
}

/// One command per graph `main`, named after its executable target, else its top folder when
/// that has one `main`, else its file; and (main, program name) for the CLI commands.
fn program_commands(p: &Placed, c2: &tests_api::Found) -> (Vec<Command>, Vec<(usize, String)>) {
    let mains: Vec<usize> = p
        .merged
        .iter()
        .enumerate()
        .filter(|(i, m)| {
            m.def.name == "main"
                && m.def.scope.is_empty()
                && m.def.kind == FnKind::Function
                && c2.graph(*i)
        })
        .map(|(i, _)| i)
        .collect();
    let mut per_target: HashMap<usize, usize> = HashMap::new();
    for &i in &mains {
        *per_target.entry(p.target_of[i]).or_default() += 1;
    }
    let mut commands: Vec<Command> = Vec::new();
    let mut bins: Vec<(usize, String)> = Vec::new();
    for &i in &mains {
        let d = &p.merged[i].def;
        let t = &p.targets.list[p.target_of[i]];
        // the program's name: its executable target's, else its file's (`src/ninja.cc` → ninja),
        // or the folder's for a `main.c` (`app/main.cpp` → app). The label and the CLI paths
        // (C2-3) both start with it (C3-2)
        let path = Path::new(&d.file);
        let stem = path
            .file_stem()
            .map_or_else(|| d.file.clone(), |s| s.to_string_lossy().into_owned());
        let file_name = match path.parent().and_then(|p| p.file_name()) {
            Some(dir) if stem == "main" => dir.to_string_lossy().into_owned(),
            _ => stem,
        };
        let one = per_target[&p.target_of[i]] == 1;
        let label = if t.executable && one {
            t.name.clone()
        } else {
            file_name
        };
        let program = label.clone();
        bins.push((i, program));
        let mut id = format!("bin:{label}");
        if commands.iter().any(|c| c.id == id) {
            id = format!("{id}@{}", d.file);
        }
        commands.push(Command {
            id,
            group: "실행 파일".into(),
            verb: "BIN".into(),
            label,
            root: p.ids[i].clone(),
            desc: None,
            reg: Some(format!("{}:{}", d.file, d.start.line)),
        });
    }
    (commands, bins)
}

/// What the commands step reads besides [`Placed`].
struct CommandInput<'a> {
    config: &'a Config,
    linked: &'a [BTreeSet<usize>],
    tus: &'a [Tu],
    names: &'a [String],
    functions: &'a [Function],
    c2: &'a tests_api::Found,
    ind: indirect::Resolved,
}

/// The commands: programs, tests and API (C2-2), routes and gRPC services (C2-4, whose edges join
/// `edges`), CLI commands (C2-3), timers (C2-1) and atlas.toml's, each id once; their reports
/// in `report`.
fn build_commands(
    p: &Placed,
    i: CommandInput,
    edges: &mut Vec<Edge>,
    report: &mut BuildReport,
) -> Vec<Command> {
    let (merged, ids, c2) = (p.merged, p.ids, i.c2);
    let (mut commands, bins) = program_commands(p, c2);
    let summary_of = |k: usize| {
        merged[k]
            .def
            .comment()
            .and_then(doc_comment)
            .and_then(|c| atlas_common::source::first_sentence(&c))
    };
    commands.extend(c2.commands(ids, merged, &summary_of));
    report.tests_api = c2.report.clone();
    // routes and gRPC services (C2-4); routes in test programs (C2-2) are not entry points
    let test_targets: HashSet<String> = c2.report.test_targets.iter().cloned().collect();
    let found = {
        let names: Vec<Option<String>> = p
            .unit_targets
            .iter()
            .map(|t| t.map(|t| p.targets.list[t].name.clone()))
            .collect();
        let per_unit: Vec<&http::TuHttp> = i.tus.iter().map(|t| &t.http).collect();
        http::finish(
            &per_unit,
            &http::Context {
                functions: i.functions,
                unit_targets: &names,
                test_targets: &test_targets,
            },
        )
    };
    commands.extend(found.commands);
    edges.reserve_exact(found.edges.len());
    for e in found.edges {
        report.inferred_edges += 1;
        *report.edges.entry(e.kind.as_str().to_string()).or_default() += 1;
        edges.push(e);
    }
    report.adapters.add_http(found.report);
    // each CLI command and inline handler comes from one of these (`cli::commands`)
    let has_cli =
        |t: &Tu| !(t.cli.branches.is_empty() && t.cli.lookups.is_empty() && t.cli.cli11.is_empty());
    if i.tus.iter().any(has_cli) {
        let cli = cli::commands(
            &cli::Graph {
                ids,
                keys: merged
                    .iter()
                    .map(|m| cli::FnRef::of_merged(&m.def))
                    .collect(),
                units: merged.iter().map(|m| m.units.as_slice()).collect(),
                target_of: p.target_of,
                linked: i.linked,
                bins: &bins,
                summaries: &summary_of,
                graph: (0..merged.len()).map(|k| c2.graph(k)).collect(),
            },
            i.tus,
        );
        commands.extend(cli.commands);
        report.adapters.add_cli(cli.report);
    }
    commands.extend(indirect::commands(
        &i.ind.timers,
        ids,
        i.names,
        &summary_of,
        &|k| c2.graph(k),
    ));
    report.indirect = i.ind.report;
    let configured = i.config.commands();
    let fn_ids: FxHashSet<&str> = (i.functions.iter().filter(|_| !configured.is_empty()))
        .map(|f| f.id.as_str())
        .collect();
    for c in configured {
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

pub(super) struct AssemblyInput<'a> {
    pub scope: &'a Scope,
    pub project: &'a tests_api::Project,
    pub units: &'a [(String, Unit)],
    pub read: &'a (dyn Fn(&str) -> Option<String> + Sync),
    pub no_code: bool,
}

/// Frees `x`, which no later step reads, on another thread while the caller goes on.
fn free(x: impl Send + 'static) {
    std::thread::spawn(move || drop(x));
}

/// The data from the gathered units. `read` gives a repository file by its relative path.
pub(super) fn assemble(
    o: &Options,
    input: AssemblyInput,
    mut targets: Targets,
    gathered: Gather,
    snapshot: Option<SnapshotMeta>,
) -> (
    Atlas,
    tcl_bridge::ResolvedTclBridge,
    py_bridge::ResolvedPyBridge,
    BuildReport,
) {
    let mut laps = Laps::new("assemble");
    let mut gathered = gathered.into_parts();
    let Prepared {
        target_of,
        unit_targets,
        ids,
        mut c2,
        prod_bases,
        names,
        codes,
        facts,
    } = prepare(o, &input, &mut targets, &mut gathered, &mut laps);
    let Gathered {
        mut merged,
        unit_owners,
        mut tus,
        bases,
        sites,
        unresolved_at,
        mut report,
        unit_bad,
        ref_symbols,
        groups,
        base_groups,
        witnesses: _,
    } = gathered;
    free((groups, base_groups));
    let targets = &targets;
    laps.lap("ids");
    // 4. edges; indirect edges after the direct ones: edge_list selects the representative kind
    let linked = targets.linked();
    let prod_overrides = descendants(&prod_bases);
    let direct = direct_sites(
        &Placed {
            merged: &merged,
            target_of: &target_of,
            unit_targets: &unit_targets,
            unit_owners: &unit_owners,
            ids: &ids,
            targets,
        },
        &linked,
        (&bases, &prod_overrides),
        &c2,
        &tus,
    );
    // the calls are sites now
    let calls: Vec<_> = (merged.iter_mut())
        .map(|m| {
            (
                std::mem::take(&mut m.calls),
                std::mem::take(&mut m.implicit_dtors),
                std::mem::take(&mut m.template_bindings),
            )
        })
        .collect();
    free((bases, calls));
    laps.lap("edges");
    let placed = Placed {
        merged: &merged,
        target_of: &target_of,
        unit_targets: &unit_targets,
        unit_owners: &unit_owners,
        ids: &ids,
        targets,
    };
    let inputs = EdgeInput {
        linked: &linked,
        direct,
        prod_overrides,
        sites: &sites,
        unresolved_at,
        names,
        codes: &codes,
    };
    let calls = resolve_calls(&placed, &mut tus, &mut c2, inputs, &mut report, &mut laps);
    free(prod_bases);
    let records = RecordSources {
        config: o.config,
        scope: input.scope,
        linked: &linked,
        tus,
        c2: &c2,
        unit_bad: &unit_bad,
        ref_symbols: &ref_symbols,
        facts,
    };
    let (graph, tcl, py) = build_graph(&placed, calls, codes, records, &mut report, &mut laps);
    free((merged, unit_targets, target_of, c2, ids, ref_symbols));
    let atlas = snapshot_atlas(o, input.units, targets, snapshot, graph, &mut report);
    laps.lap("snapshot");
    report.unreached = unreached_count(&atlas);
    laps.lap("unreached");
    (atlas, tcl, py, report)
}

/// How many functions no command reaches, whether library code does or not: the lists of
/// `atlas_engine::View::unreached` together, without a view.
fn unreached_count(atlas: &Atlas) -> usize {
    let base = &atlas.base;
    let nodes: FxHashMap<&str, usize> = (base.functions.iter().enumerate())
        .map(|(i, f)| (f.id.as_str(), i))
        .collect();
    let node = |id: &str| nodes.get(id).copied();
    // the edges of one source mostly follow each other: look a source up once per run
    let arcs: Vec<(usize, usize, &Edge)> = (base.edges.chunk_by(|a, b| a.from == b.from))
        .filter_map(|run| Some((node(&run[0].from)?, run)))
        .flat_map(|(u, run)| run.iter().filter_map(move |e| Some((u, node(&e.to)?, e))))
        .collect();
    let out = context::Lists::new(
        base.functions.len(),
        arcs.iter().enumerate().map(|(k, arc)| (arc.0, k)),
    );
    // a function in a call context (`Edge::ctx`) is a state of its own
    let mut stack: Vec<(usize, Option<&str>)> = (base.commands.iter())
        .filter_map(|c| Some((node(&c.root)?, None)))
        .collect();
    let mut reached = vec![false; base.functions.len()];
    let mut plain = vec![false; base.functions.len()];
    let mut in_ctx: FxHashSet<(usize, &str)> = FxHashSet::default();
    while let Some((u, ctx)) = stack.pop() {
        let new = match ctx {
            None => !std::mem::replace(&mut plain[u], true),
            Some(c) => in_ctx.insert((u, c)),
        };
        if !new {
            continue;
        }
        reached[u] = true;
        for &k in &out[u] {
            let (_, v, e) = arcs[k];
            e.visit_step_ctx(ctx, |next| stack.push((v, next)));
        }
    }
    nodes.values().filter(|&&i| !reached[i]).count()
}

struct Prepared {
    target_of: Vec<usize>,
    unit_targets: Vec<Option<usize>>,
    ids: Vec<String>,
    c2: tests_api::Found,
    prod_bases: Bases,
    names: Vec<String>,
    codes: Vec<String>,
    facts: Vec<Option<CodeFacts>>,
}

fn prepare(
    o: &Options,
    input: &AssemblyInput,
    targets: &mut Targets,
    gathered: &mut Gathered,
    laps: &mut Laps,
) -> Prepared {
    let AssemblyInput {
        scope,
        project,
        units,
        read,
        no_code,
    } = *input;
    // 1. definitions: merged as the units came (`Gather`)
    let Gathered {
        report,
        merged,
        bases,
        tus,
        unit_owners,
        groups,
        witnesses,
        base_groups,
        ..
    } = gathered;
    let unit_targets: Vec<Option<usize>> = unit_owners.iter().map(|o| o.first().copied()).collect();
    report.translation_units = units.len();
    report.targets_from = targets.from.into();
    report_ir(tus, &unit_targets, scope, report);
    let lang = if tus.iter().all(|t| t.c) { "c" } else { "cpp" };
    report.lang = lang.into();
    let (sources, kept) = order_functions(merged, read);
    laps.lap("code");
    // 2. targets
    let target_of = function_targets(targets, scope, merged, &unit_targets, &o.repo.name);
    laps.lap("targets");
    // tests and the code only tests use leave the graph (C2-2)
    let c2 = tests_api::Found::new(&tests_api::Input {
        config: o.config,
        project,
        targets,
        unit_owners,
        tus,
        merged,
        target_of: &target_of,
    });
    let prod_bases = production_first(
        merged,
        (std::mem::take(witnesses), &kept),
        groups,
        c2.test_units(),
        bases,
        base_groups,
    );
    laps.lap("tests_api");
    // 3. ids
    let ids = function_ids(merged, &target_of, targets);
    let names = display_names(&Placed {
        merged,
        target_of: &target_of,
        unit_targets: &unit_targets,
        unit_owners,
        ids: &ids,
        targets,
    });
    laps.lap("names");
    let need_outline = !no_code || tus.iter().any(|t| t.ir.is_some());
    let (codes, facts) = cut_code(sources, merged, &names, &c2, no_code, need_outline);
    laps.lap("code_facts");
    Prepared {
        target_of,
        unit_targets,
        ids,
        c2,
        prod_bases,
        names,
        codes,
        facts,
    }
}

struct RecordSources<'a> {
    config: &'a Config,
    scope: &'a Scope,
    linked: &'a [BTreeSet<usize>],
    tus: Vec<Tu>,
    c2: &'a tests_api::Found,
    unit_bad: &'a [bool],
    ref_symbols: &'a [parse::RawRefSymbol],
    facts: Vec<Option<CodeFacts>>,
}

fn build_graph(
    placed: &Placed,
    calls: Calls,
    codes: Vec<String>,
    sources: RecordSources,
    report: &mut BuildReport,
    laps: &mut Laps,
) -> (
    Graph,
    tcl_bridge::ResolvedTclBridge,
    py_bridge::ResolvedPyBridge,
) {
    let RecordSources {
        scope,
        config,
        linked,
        tus,
        c2,
        unit_bad,
        ref_symbols,
        facts,
    } = sources;
    let Placed {
        unit_targets,
        targets,
        ..
    } = *placed;
    let Calls {
        site_targets,
        names,
        call_sites,
        unreached,
        ind,
        recovered,
        mut edges,
        mut tests,
        receivers,
    } = calls;
    // 5. hubs and names
    report.hub_threshold = hub_threshold(&call_sites);
    // 6. records
    let mut functions = function_records(
        placed,
        (codes, facts),
        RecordInput {
            scope,
            names: &names,
            call_sites: &call_sites,
            recovered: &recovered,
            unresolved_indirect: &ind.unresolved_by_owner,
            unreached: &unreached,
            unit_bad,
            c2,
        },
        report,
    );
    free((call_sites, unreached));
    let unit_target =
        |unit: usize| unit_targets[unit].map(|target| targets.list[target].name.as_str());
    let tcl = tcl_bridge::resolve(&tus, &functions, unit_target);
    let py = py_bridge::resolve(&tus, &functions, unit_target);
    laps.lap("records");
    let cmd_input = CommandInput {
        config,
        linked,
        tus: &tus,
        names: &names,
        functions: &functions,
        c2,
        ind,
    };
    let commands = build_commands(placed, cmd_input, &mut edges, report);
    laps.lap("build_commands");
    context::apply(
        placed,
        &tus,
        c2.test_units(),
        receivers,
        &commands,
        &mut tests,
        &mut edges,
        site_targets,
        report,
    );
    free((tus, names));
    laps.lap("context");
    populate_dyn_candidates(&mut edges);
    laps.lap("dyn_candidates");
    let refs = references(placed, c2, ref_symbols, &edges, &mut functions);
    laps.lap("references");
    let graph = Graph {
        functions,
        edges,
        commands,
        tests,
        refs,
    };
    (graph, tcl, py)
}

fn report_ir(tus: &[Tu], unit_targets: &[Option<usize>], scope: &Scope, report: &mut BuildReport) {
    const IR_SKIPPED_KEPT: usize = 50;
    let mut collected = HashSet::<usize>::new();
    for (tu, target) in tus.iter().zip(unit_targets) {
        if tu.ir.is_some() {
            report.units_with_ir += 1;
            report.ir_eligible_units += 1;
            collected.extend(target);
        } else if let Some(err) = &tu.ir_error {
            report.ir_eligible_units += 1;
            report.ir_error_count += 1;
            if report.ir_errors.len() < ERRORS_KEPT {
                report.ir_errors.push(format!("{}: {err}", tu.file));
            }
            if report.ir_skipped.len() < IR_SKIPPED_KEPT {
                report.ir_skipped.push(IrSkipped {
                    unit: tu.file.clone(),
                    reason: format!("ir_error: {err}"),
                });
            }
        } else if tu.ir_skipped {
            report.ir_eligible_units += 1;
            report.ir_skipped_for_errors += 1;
            if report.ir_skipped.len() < IR_SKIPPED_KEPT {
                let reason = if tu.missing_include {
                    "missing_include"
                } else if tu.error_count > 0 {
                    "ast_errors"
                } else {
                    "skipped"
                };
                report.ir_skipped.push(IrSkipped {
                    unit: tu.file.clone(),
                    reason: reason.into(),
                });
            }
        } else if let Some(fail) = &tu.failed {
            report.ir_eligible_units += 1;
            report.ir_skipped_for_errors += 1;
            if report.ir_skipped.len() < IR_SKIPPED_KEPT {
                report.ir_skipped.push(IrSkipped {
                    unit: tu.file.clone(),
                    reason: format!("parse_failed: {fail}"),
                });
            }
        }
    }
    report.targets_collected = collected.len();
    report.ir_complete = ir_complete(scope, report);
}

fn ir_complete(scope: &Scope, report: &BuildReport) -> bool {
    !scope.no_ir
        && report.ir_error_count == 0
        && report.ir_skipped_for_errors == 0
        && report.failed_units.is_empty()
        && report.units_with_errors == 0
}

type Bases = FxHashMap<String, Vec<String>>;
struct EdgeInput<'a> {
    linked: &'a [BTreeSet<usize>],
    direct: DirectSites,
    /// `direct::descendants` of production's bases
    prod_overrides: FxHashMap<&'a str, Vec<&'a str>>,
    sites: &'a Sites,
    unresolved_at: FxIndexMap<String, usize>,
    names: Vec<String>,
    codes: &'a [String],
}

struct Calls<'a> {
    site_targets: context::SiteTargets,
    names: Vec<String>,
    call_sites: Vec<u64>,
    unreached: Vec<Unreached>,
    ind: indirect::Resolved,
    recovered: HashSet<(&'a str, u32)>,
    edges: Vec<Edge>,
    tests: Vec<Test>,
    receivers: poly::ReceiverPlan,
}

fn resolve_calls<'a>(
    placed: &Placed<'a>,
    tus: &mut [Tu],
    c2: &mut tests_api::Found,
    input: EdgeInput,
    report: &mut BuildReport,
    laps: &mut Laps,
) -> Calls<'a> {
    let EdgeInput {
        linked,
        direct,
        prod_overrides,
        sites,
        unresolved_at,
        names,
        codes,
    } = input;
    let Placed {
        merged,
        target_of,
        unit_targets,
        ids,
        targets,
        ..
    } = *placed;
    let DirectSites {
        mut out,
        call_sites,
        edge_ctxs,
        unreached,
        receivers,
        base_cleanups,
    } = direct;
    member_ptr::bind(tus, c2.test_units());
    let ind = indirect::resolve(
        tus,
        &indirect::Graph {
            defs: merged
                .iter()
                .zip(target_of)
                .map(|(m, &t)| (m.def.usr.as_str(), m.def.file.as_str(), m.def.start.line, t))
                .collect(),
            def_units: merged.iter().map(|m| m.units.as_slice()).collect(),
            unit_targets,
            linked,
            bases: &prod_overrides,
            test_units: c2.test_units(),
        },
    );
    drop(prod_overrides);
    laps.lap("indirect");
    let recovered = merge_mono_ir(
        tus,
        placed,
        &mut out,
        IrInput {
            linked,
            codes,
            names: &names,
            c2,
            indirect: &ind.edges,
            unresolved_at: &unresolved_at,
        },
    );
    // a test's calls through values stay for its entries (`Found::tests`), out of the graph
    for e in ind.test_edges.iter().filter(|e| !c2.graph(e.from)) {
        out[e.from].push(Site {
            line: e.at.map_or(0, |a| a.line),
            at: e.at,
            to: e.to,
            kind: e.kind,
            inferred: e.inferred,
            via: e.via.clone(),
            macro_name: None,
            loop_depth: 0,
            cond: Vec::new(),
        });
    }
    report_sites(report, sites, unresolved_at, &recovered);
    // Partial IR may lack the base destructor definition. Keep compiler evidence first.
    for (from, site) in base_cleanups {
        if !out[from].iter().any(|existing| existing.to == site.to) {
            out[from].push(site);
        }
    }
    laps.lap("mono_ir");
    let edges = edge_list(&out, &edge_ctxs, placed, c2, report);
    drop(edge_ctxs);
    // a test's walk stops at the graph's functions, but may start at a fixture's set-up there
    let set_up = |d: &crate::merge::MergedDef| {
        matches!(d.kind, FnKind::Constructor | FnKind::Destructor)
            || d.name.starts_with("SetUp")
            || d.name.starts_with("TearDown")
    };
    let walked = |i: usize| !c2.graph(i) || set_up(&merged[i].def);
    let adj: Vec<Vec<usize>> = (out.iter().enumerate())
        .map(|(i, l)| l.iter().filter(|_| walked(i)).map(|s| s.to).collect())
        .collect();
    let tests = c2.tests(&adj, ids, targets);
    let site_targets = context::SiteTargets::new(&out, |i| c2.graph(i));
    free((out, adj));
    laps.lap("edge_list_tests");
    Calls {
        site_targets,
        names,
        call_sites,
        unreached,
        ind,
        recovered,
        edges,
        tests,
        receivers,
    }
}

fn references(
    placed: &Placed,
    c2: &tests_api::Found,
    ref_symbols: &[parse::RawRefSymbol],
    edges: &[Edge],
    functions: &mut [Function],
) -> Option<RefIndex> {
    let Placed { merged, ids, .. } = *placed;
    // C1, C5: the reference index and the hashes, once the edges are final
    let refs = ref_index(merged, ids, &|i| c2.graph(i), ref_symbols);
    let graph: Vec<bool> = (0..merged.len()).map(|i| c2.graph(i)).collect();
    let mut dep = dep_hashes(merged, ids, edges, ref_symbols, &graph);
    let graph_fns = (0..merged.len()).filter(|&i| graph[i]);
    for (f, i) in functions.iter_mut().zip(graph_fns) {
        f.sem_hash = sem_hash_of(&merged[i]);
        f.dep_hash = dep[i].take();
    }
    refs
}

struct Graph {
    functions: Vec<Function>,
    edges: Vec<Edge>,
    commands: Vec<Command>,
    tests: Vec<Test>,
    refs: Option<RefIndex>,
}

fn snapshot_atlas(
    o: &Options,
    units: &[(String, Unit)],
    targets: &Targets,
    snapshot: Option<SnapshotMeta>,
    graph: Graph,
    report: &mut BuildReport,
) -> Atlas {
    let Graph {
        functions,
        edges,
        commands,
        tests,
        refs,
    } = graph;
    let used: HashSet<&str> = functions.iter().map(|f| f.krate.as_str()).collect();
    let crates: Vec<Crate> = targets
        .list
        .iter()
        .filter(|t| used.contains(t.name.as_str()))
        .map(|t| Crate {
            id: t.name.clone(),
            name: t.name.clone(),
        })
        .collect();
    report.targets = crates.len();
    report.functions = functions.len();
    report.inferred_edge_ratio = ratio(report.inferred_edges, edges.len());
    report.commands = commands.len();
    let cfg = o.config;
    Atlas {
        schema: atlas_model::SCHEMA.into(),
        repo: repo_record(&o.repo, cfg, &report.lang),
        index: None,
        snapshot,
        compile_config: compile_config_of(units),
        surfaces: None,
        refs,
        file_hashes: None,
        no_code: None,
        crates,
        base: Base {
            test_coverage: None,
            commit: o.commit.clone(),
            functions,
            edges,
            commands,
            tests: None,
        },
        commits: None,
        tests: (!tests.is_empty()).then_some(tests),
        couplings: cfg.couplings(),
        policy: Some(cfg.policy().unwrap_or_else(default_policy)),
        ui: cfg.ui(),
        statechart: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A graph of ten functions, some reached only in one call context, from `seed`.
    fn random_atlas(seed: u64) -> Atlas {
        let mut state = seed;
        let mut below = |n: u64| {
            state = (state.wrapping_mul(6_364_136_223_846_793_005))
                .wrapping_add(1_442_695_040_888_963_407);
            (state >> 33) % n
        };
        let label = |k: u64| (k > 0).then(|| format!("c{k}"));
        let functions: Vec<_> = (0..10)
            .map(|i| {
                let lib = (below(5) == 0).then_some("fmt::Display");
                serde_json::json!({"id": format!("f{i}"), "crate": "t", "name": "f", "file": "a.cc",
                    "line": 1, "code": "", "hash": "", "libTrait": lib})
            })
            .collect();
        let edges: Vec<_> = (0..14)
            .map(|_| {
                let rules: Vec<_> = (0..below(4))
                    .map(|_| serde_json::json!({"from": label(below(3)), "to": label(below(3))}))
                    .collect();
                let (from, to) = (format!("f{}", below(10)), format!("f{}", below(10)));
                let mut edge = serde_json::json!({"from": from, "to": to, "kind": "call"});
                if !rules.is_empty() {
                    edge["ctx"] = rules.into();
                }
                edge
            })
            .collect();
        // f10 is no function
        let commands: Vec<_> = (0..below(4))
            .map(|k| {
                serde_json::json!({"id": format!("k{k}"), "group": "g", "verb": "v", "label": "l",
                    "root": format!("f{}", below(11))})
            })
            .collect();
        serde_json::from_value(serde_json::json!({
            "schema": atlas_model::SCHEMA,
            "repo": {"name": "t"},
            "crates": [],
            "base": {"commit": {"sha": "0"}, "functions": functions, "edges": edges,
                "commands": commands},
        }))
        .expect("an atlas")
    }

    #[test]
    fn unreached_count_is_the_views() {
        let mut in_ctx = 0;
        for seed in 0..3000 {
            let atlas = random_atlas(seed);
            let view = atlas_engine::View::new(atlas_model::History::new(&atlas).snapshot(0));
            let u = view.unreached();
            let want = u.library.len() + u.under_library.len() + u.nowhere.len();
            assert_eq!(unreached_count(&atlas), want, "seed {seed}");
            // the same edges without their contexts reach more: the contexts count
            let mut plain = atlas;
            plain.base.edges.iter_mut().for_each(|e| e.ctx = None);
            in_ctx += usize::from(unreached_count(&plain) < want);
        }
        assert!(in_ctx > 20, "{in_ctx}");
    }
}
