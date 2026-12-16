use crate::commands::{build_commands, mark_handler_candidates};
use crate::compiler_ir::mono_sites;
use crate::counts::count_calls;
use crate::ctx::{Ctx, Site};
use crate::defs::{Collected, DefInputs, Role, TypeKey, collect_defs};
use crate::ids::{assign_ids, index_by_symbol};
use crate::modules::{
    DocModules, cfg_module_symbols, doc_cfgs, in_test_dir, parse_sources, skip_graph_documents,
    test_module_dirs,
};
use crate::records::{
    FunctionStats, build_edges, build_functions, display_names, hub_threshold, repo_of, used_crates,
};
use crate::report::{BuildReport, PhaseTiming, measure_reach, ratio};
use crate::sites::{CollectedSites, SiteInputs, collect_sites};
use crate::test_rows::{TestInputs, build_tests};
use crate::traits::{InheritedDefaults, TraitImpls, narrowed_impls, trait_impls};
use crate::workspace::Workspace;
use crate::{
    Input, adapters, callable, cfg, conditions, context, generic, implicit_drop, reach,
    source_input, syntax, workspace,
};
use atlas_common::{config, mono_ir, par};
use atlas_model::schema::{Atlas, Base, Command, Edge, Function, Policy, Test};
use std::collections::{HashMap, HashSet};
use std::time::Instant;

fn default_policy() -> Policy {
    Policy {
        full_run_paths: vec![
            r"(^|/)(Cargo\.lock|Cargo\.toml|build\.rs)$".into(),
            r"\.proto$".into(),
            r"(^|/)migrations/".into(),
        ],
        full_run_label: Some("Cargo.lock, Cargo.toml, build.rs, .proto, migrations".into()),
    }
}

struct Sources {
    texts: Vec<Option<String>>,
    syntax: Vec<Option<syntax::Syntax>>,
    skip_doc: Vec<bool>,
    example_docs: reach::ExampleDocs,
    test_dirs: Vec<String>,
    doc_test_only: Vec<bool>,
    modules: DocModules,
}

fn prepare_sources(
    input: &Input,
    resolved: Option<&workspace::ResolvedFeatures>,
    target_cfg: Option<&cfg::TargetCfg>,
    report: &mut BuildReport,
) -> Sources {
    let ix = input.index;
    let ws = input.workspace;
    let mut texts = source_input::read_workspace(input);
    let mut syntax = parse_sources(&texts);
    let mut example_docs = reach::find_example_docs(input, &texts, &syntax);
    let skip_doc = skip_graph_documents(input, &example_docs, report);
    for (di, &skip) in skip_doc.iter().enumerate() {
        if skip {
            let (text, facts) = (texts[di].take(), syntax[di].take());
            if example_docs.example_only[di]
                && let Some(text) = text
            {
                example_docs.sources.insert(di, (text, facts));
            }
        } else if texts[di].is_some() && syntax[di].is_none() {
            report.unparsed.push(ix.documents[di].path.clone());
        }
    }
    let test_dirs = test_module_dirs(ix, &syntax);
    let modules = doc_cfgs(ix, ws, &syntax);
    let doc_cfg_list = &modules.cfgs;
    let doc_test_only: Vec<bool> = ix
        .documents
        .iter()
        .enumerate()
        .map(|(di, d)| {
            if in_test_dir(&test_dirs, &d.path) {
                return true;
            }
            let Some(pkg) = ws.package_of(&d.path) else {
                return false;
            };
            let prod_ctx = cfg::CfgContext {
                test: false,
                features: resolved.and_then(|r| r.product.get(&pkg.name)),
                target: target_cfg,
            };
            doc_cfg_list[di].eval(&prod_ctx) == cfg::Tri::False
        })
        .collect();

    Sources {
        texts,
        syntax,
        skip_doc,
        example_docs,
        test_dirs,
        doc_test_only,
        modules,
    }
}

fn prepare_conditions(
    input: &Input,
    env: &conditions::BuildEnv,
    report: &mut BuildReport,
) -> (
    workspace::FeatureRequest,
    Option<workspace::ResolvedFeatures>,
) {
    let ws = input.workspace;
    let feat_req = workspace::FeatureRequest::from_index_config(input.config.index.as_ref());
    let target_cfg = env.target_cfg.as_ref();
    let resolved = ws.resolve_features(&feat_req, target_cfg, env.target_triple.as_deref());
    report.build_conditions = Some(conditions::build_report(
        env,
        ws,
        &feat_req,
        resolved.as_ref(),
    ));

    (feat_req, resolved)
}

fn definitions<'a>(
    input: &Input<'a>,
    sources: &Sources,
    members: &HashSet<&str>,
    resolved: Option<&workspace::ResolvedFeatures>,
    target_cfg: Option<&cfg::TargetCfg>,
    report: &mut BuildReport,
) -> Collected<'a> {
    let cfg_modules = cfg_module_symbols(input.index, &sources.texts);
    collect_defs(
        DefInputs {
            ix: input.index,
            ws: input.workspace,
            members,
            texts: &sources.texts,
            syntax: &sources.syntax,
            cfg_modules: &cfg_modules,
            modules: &sources.modules,
            test_dirs: &sources.test_dirs,
            resolved,
            target_cfg,
        },
        report,
    )
}

struct Prepared<'a> {
    request: workspace::FeatureRequest,
    resolved: Option<workspace::ResolvedFeatures>,
    members: HashSet<&'a str>,
    sources: Sources,
    collected: Collected<'a>,
    ids: Vec<String>,
}

fn prepare<'a>(
    input: &Input<'a>,
    env: &conditions::BuildEnv,
    report: &mut BuildReport,
) -> Prepared<'a> {
    let members = input
        .workspace
        .packages
        .iter()
        .map(|p| p.name.as_str())
        .collect();
    let (request, resolved) = prepare_conditions(input, env, report);
    let target = env.target_cfg.as_ref();
    let sources = prepare_sources(input, resolved.as_ref(), target, report);
    let collected = definitions(input, &sources, &members, resolved.as_ref(), target, report);
    let ids = assign_ids(input.index, &collected.defs);
    Prepared {
        request,
        resolved,
        members,
        sources,
        collected,
        ids,
    }
}

pub(super) fn extract_compiler(
    input: &Input,
    env: &conditions::BuildEnv,
    mir: &[implicit_drop::MirUnit],
    ir: Option<&mono_ir::Input>,
) -> (Atlas, BuildReport) {
    let start = Instant::now();
    let mut report = BuildReport::default();
    let mut prepared = prepare(input, env, &mut report);
    let sources = &mut prepared.sources;
    let defs = &prepared.collected.defs;
    let by_symbol = index_by_symbol(defs.iter().map(|d| &*d.symbol));
    let mut ctx = Ctx::new(
        input.index,
        input.workspace,
        defs,
        &prepared.ids,
        &by_symbol,
        std::mem::take(&mut sources.syntax),
        &sources.texts,
    );
    ctx.compiler_workspace = ir.map(|ir| (ir.workspace.as_path(), &prepared.request));
    ctx.module_units = std::mem::take(&mut sources.modules.units);
    let (impls, inherited) = trait_impls(&ctx, &prepared.members, &sources.modules.cfgs);
    let sites = SiteInputs {
        ctx: &ctx,
        skip_doc: &sources.skip_doc,
        members: &prepared.members,
        resolved: prepared.resolved.as_ref(),
        target_cfg: env.target_cfg.as_ref(),
        commands: &input.config.commands,
    };
    report.timings.push(PhaseTiming::new(
        "extract.prepare",
        start,
        &[("definitions", defs.len())],
    ));
    let analysis = analyze(
        &sites,
        &impls,
        &inherited,
        mir,
        ir,
        &prepared.collected.derived_types,
        &mut report,
    );
    let atlas = assemble_atlas(
        input,
        &sites,
        analysis,
        &impls,
        sources,
        &prepared.collected,
        &mut report,
    );
    (atlas, report)
}

fn assemble_atlas(
    input: &Input,
    sites: &SiteInputs,
    analysis: Analysis,
    impls: &TraitImpls,
    sources: &Sources,
    collected: &Collected,
    report: &mut BuildReport,
) -> Atlas {
    let rows = assemble(
        sites,
        analysis,
        &collected.prod_non_fn_symbols,
        &sources.test_dirs,
        &sources.doc_test_only,
        input.config,
        report,
    );
    let example_roots = reach::collect_example_roots(
        input,
        &sources.example_docs,
        sites.ctx,
        sites.members,
        impls,
        &rows.out,
    );
    let atlas = finish(input, sites, rows, report);
    let start = Instant::now();
    measure_reach(
        input,
        &atlas,
        sites.skip_doc,
        &sources.texts,
        &sources.test_dirs,
        &example_roots,
        report,
    );
    report
        .timings
        .push(PhaseTiming::new("extract.reach", start, &[]));
    atlas
}

struct Analysis<'s, 'a> {
    dyn_sites: Vec<generic::DynSite>,
    solver: generic::Solver<'s, 'a>,
    chan_origins: context::ChanOrigins<'s>,
    found: adapters::Found,
    exec: callable::ExecEvidence,
    sites: CollectedSites,
}

fn analyze<'s, 'a>(
    input: &SiteInputs<'s, 'a>,
    impls: &TraitImpls<'a>,
    inherited: &InheritedDefaults,
    mir: &[implicit_drop::MirUnit],
    ir: Option<&mono_ir::Input>,
    derived_types: &HashMap<TypeKey, HashSet<String>>,
    report: &mut BuildReport,
) -> Analysis<'s, 'a> {
    let SiteInputs {
        ctx,
        members,
        skip_doc,
        ..
    } = *input;
    let start = Instant::now();
    // Narrowing trait calls runs independently of adapter discovery.
    let ((dyn_sites, solver, mut narrowed, timing), (chan_origins, mut found)) = par::both(
        || narrowed_impls(input, impls, inherited),
        || {
            let chan_origins = context::ChanOrigins::analyze(ctx, skip_doc);
            let found = adapters::find(ctx, &chan_origins);
            (chan_origins, found)
        },
    );
    report
        .timings
        .push(PhaseTiming::new("extract.setup", start, &[]));
    report.timings.push(timing);
    let analyze_calls = |timings: &mut Vec<PhaseTiming>| {
        callable::ExecEvidence::analyze(ctx, members, skip_doc, impls, &found, timings)
    };
    let (mono, exec) = if let Some(ir) = ir.filter(|ir| !ir.files.is_empty()) {
        let mut mono_timings = Vec::new();
        let (mono, exec) = par::both(
            || mono_sites(ctx, ir, &mut narrowed, &mut mono_timings),
            || analyze_calls(&mut report.timings),
        );
        report.timings.extend(mono_timings);
        (mono, exec)
    } else {
        (None, analyze_calls(&mut report.timings))
    };
    let start = Instant::now();

    let mut sites = collect_sites(input, &narrowed, &mut found, &exec, mir, mono);
    count_calls(input, derived_types, &sites.generated.derives, report);
    record_sites(ctx, &mut sites, start, mir, report);
    Analysis {
        dyn_sites,
        solver,
        chan_origins,
        found,
        exec,
        sites,
    }
}

fn record_sites(
    ctx: &Ctx,
    sites: &mut CollectedSites,
    start: Instant,
    mir: &[implicit_drop::MirUnit],
    report: &mut BuildReport,
) {
    report.unresolved_process_sites = sites
        .processes
        .unresolved
        .iter()
        .map(|&(doc, at)| {
            format!(
                "{}:{}:{}",
                ctx.ix.documents[doc].path,
                at.line + 1,
                at.col + 1
            )
        })
        .collect();
    report
        .timings
        .push(PhaseTiming::new("extract.sites", start, &[]));
    report.timings.append(&mut sites.mir_timings);
    if !mir.is_empty() {
        report.implicit_drop_resolution = Some(std::mem::take(&mut sites.drop_stats));
    }
}

struct Rows {
    functions: Vec<Function>,
    edges: Vec<Edge>,
    tests: Vec<Test>,
    commands: Vec<Command>,
    out: Vec<Vec<Site>>,
}

fn assemble(
    input: &SiteInputs,
    mut analysis: Analysis,
    prod_non_fn_symbols: &HashSet<&str>,
    test_dirs: &[String],
    doc_test_only: &[bool],
    config: &config::Config,
    report: &mut BuildReport,
) -> Rows {
    let SiteInputs { ctx, members, .. } = *input;
    let defs = ctx.defs;
    let sites = &analysis.sites.reference_counts;
    let graph: Vec<usize> = (0..defs.len())
        .filter(|&i| defs[i].role == Role::Graph)
        .collect();
    let threshold = hub_threshold(&graph, sites);
    report.hub_threshold = threshold;
    let names = display_names(defs, &graph);

    let functions = build_functions(
        ctx,
        FunctionStats {
            graph: &graph,
            names: &names,
            sites,
            threshold,
        },
        members,
        report,
        &analysis.sites.generated.serde_callbacks,
    );
    let (mut edges, incoming) =
        build_edges(defs, ctx.ids, &graph, &analysis.sites.outgoing, report);
    let tests = attach_tests(
        input,
        &graph,
        &mut edges,
        &mut analysis,
        prod_non_fn_symbols,
        report,
    );
    let commands = build_commands(
        ctx,
        analysis.found.commands,
        &functions,
        test_dirs,
        doc_test_only,
        config,
        report,
    );
    mark_handler_candidates(ctx, &graph, &functions, &incoming, &commands, report);
    Rows {
        functions,
        edges,
        tests,
        commands,
        out: analysis.sites.outgoing,
    }
}

fn attach_tests(
    input: &SiteInputs,
    graph: &[usize],
    edges: &mut Vec<Edge>,
    analysis: &mut Analysis,
    prod_non_fn_symbols: &HashSet<&str>,
    report: &mut BuildReport,
) -> Vec<Test> {
    let SiteInputs {
        ctx,
        skip_doc,
        members,
        ..
    } = *input;
    let mut timings = [
        "context.transitions",
        "context.prune",
        "context.test_entries",
    ]
    .map(PhaseTiming::empty);

    let test_entry_ctxs = attach_contexts(input, graph, edges, analysis, &mut timings);
    report.adapters = std::mem::take(&mut analysis.found.report);
    let start_tests = Instant::now();
    let tests = build_tests(
        &TestInputs {
            ctx,
            out: &analysis.sites.outgoing,
            processes: &analysis.sites.processes,
            prod_non_fn_symbols,
            members,
            skip_doc,
            test_entry_ctxs: &test_entry_ctxs,
        },
        report,
    );
    timings[2].wall_ms += start_tests.elapsed().as_secs_f64() * 1000.0;
    timings[2].work.insert("testsBuilt", tests.len());
    report.timings.extend(timings);

    tests
}

fn attach_contexts(
    input: &SiteInputs,
    graph: &[usize],
    edges: &mut Vec<Edge>,
    analysis: &Analysis,
    timings: &mut [PhaseTiming; 3],
) -> HashMap<(usize, usize), Vec<String>> {
    let SiteInputs { ctx, skip_doc, .. } = *input;
    let defs = ctx.defs;
    let Analysis {
        sites,
        found,
        exec,
        solver,
        chan_origins,
        dyn_sites,
    } = analysis;
    let out = &sites.outgoing;
    let process_res = &sites.processes;
    let test_targets: Vec<_> = defs
        .iter()
        .zip(out)
        .map(|(def, sites)| {
            let mut seen = HashSet::new();
            sites
                .iter()
                .filter(|_| def.role != Role::Graph)
                .filter_map(|s| seen.insert(s.to).then_some(s.to))
                .collect()
        })
        .collect();
    context::attach_edge_contexts(
        &context::ContextInput {
            ctx,
            graph,
            skip_doc,
            out,
            exec,
            process_res,
            solver,
            chan_origins,
            found,
            dyn_sites,
            test_targets: &test_targets,
        },
        edges,
        timings,
    )
}

fn finish(input: &Input, sites: &SiteInputs, rows: Rows, report: &mut BuildReport) -> Atlas {
    let ws = input.workspace;
    let Rows {
        functions,
        edges,
        tests,
        commands,
        ..
    } = rows;
    let crates = used_crates(ws, &functions);
    report.functions = functions.len();
    report.inferred_edge_ratio = ratio(report.inferred_edges, edges.len());
    report.commands = commands.len();
    report.tests = tests.len();
    report.workspace_crates = ws.packages.len();
    report.graph_crates = crates.len();
    report.excluded_crates =
        reach::excluded_crates(input, &crates, sites.ctx.defs, &tests, sites.skip_doc);
    let cfg = input.config;
    Atlas {
        schema: atlas_model::SCHEMA.into(),
        repo: repo_of(input),
        index: None,
        snapshot: None,
        compile_config: None,
        surfaces: None,
        refs: None,
        file_hashes: None,
        no_code: None,
        crates,
        base: Base {
            test_coverage: Some(test_coverage(ws)),
            commit: input.commit.clone(),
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

fn test_coverage(ws: &Workspace) -> Vec<atlas_model::schema::TestPackage> {
    ws.packages
        .iter()
        .map(|p| {
            let mut deps: Vec<_> = p
                .dep_edges
                .iter()
                .flatten()
                .map(|d| d.package.clone())
                .chain(p.deps.iter().flatten().cloned())
                .chain(p.dev_deps.iter().flatten().cloned())
                .collect();
            deps.sort_unstable();
            deps.dedup();
            atlas_model::schema::TestPackage {
                name: p.name.clone(),
                dir: p.dir.clone(),
                deps: (p.dep_edges.is_some() || (p.deps.is_some() && p.dev_deps.is_some()))
                    .then_some(deps),
            }
        })
        .collect()
}
