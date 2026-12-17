//! Cross-language graph merging for native, Python, Tcl/Tk, and TS/JS code.
use atlas_model::schema::{
    Atlas, Command, Confidence, Edge, EdgeKind, Function, Lang, PublicSurface, Test,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

/// Assemble external surfaces (`Atlas.surfaces`) from resolved C/C++ Tcl/app-var/message facts
/// (C8): one entry per `(kind, name)`, with the graph functions behind it.
pub fn apply_cpp_surfaces(cpp: &mut atlas_cpp::Built) {
    if cpp.tcl.is_empty() {
        return;
    }
    let live = function_ids(&cpp.atlas.base.functions);
    // (kind, name) -> (handlers, registration site, detail)
    let mut found = BTreeMap::<_, (BTreeSet<&str>, &str, Option<&str>)>::new();
    let tcl = &cpp.tcl;
    for cmd in &tcl.commands {
        let handler = cmd.swig_target_id.as_ref().unwrap_or(&cmd.handler_id);
        let entry = found.entry(("tcl_command", cmd.tcl_name.as_str()));
        entry
            .or_insert((BTreeSet::new(), &cmd.reg, None))
            .0
            .insert(handler);
    }
    // definitions first, so that a variable's site is where it is defined
    let (defines, reads): (Vec<_>, Vec<_>) = tcl.app_vars.iter().partition(|v| v.is_define);
    for var in defines.into_iter().chain(reads) {
        let entry = found.entry(("app_var", var.name.as_str()));
        let (handlers, _, detail) = entry.or_insert((BTreeSet::new(), &var.reg, None));
        handlers.insert(&var.caller_id);
        if let Some(check) = &var.check_handler_id {
            handlers.insert(check);
            *detail = Some("write_check");
        }
    }
    for msg in &tcl.messages {
        let entry = found.entry(("message", msg.id.as_str()));
        let (handlers, ..) = entry.or_insert((BTreeSet::new(), &msg.reg, None));
        handlers.insert(&msg.caller_id);
    }
    let surfaces: Vec<_> = found
        .into_iter()
        .map(|((kind, name), (handlers, reg, detail))| PublicSurface {
            kind: kind.into(),
            name: name.into(),
            handlers: handlers
                .into_iter()
                .filter(|id| live.contains(id))
                .map(str::to_owned)
                .collect(),
            reg: Some(reg.into()),
            detail: detail.map(str::to_owned),
        })
        .collect();
    if tcl.non_literal_registrations > 0 {
        eprintln!(
            "INFO  surfaces: 비리터럴 등록/참조 {}건은 정적 추출에서 제외됨",
            tcl.non_literal_registrations
        );
    }
    cpp.atlas.surfaces = (!surfaces.is_empty()).then_some(surfaces);
}

/// Expose native command registrations as entry points, beside `main` when there is one (C8).
pub fn ensure_cpp_tcl_commands(cpp: &mut atlas_cpp::Built, export: &atlas_tcl::TclExport) {
    let functions = function_ids(&cpp.atlas.base.functions);
    let commands = cpp.tcl.commands.iter().filter_map(|cmd| {
        let root = cmd.swig_target_id.as_ref().unwrap_or(&cmd.handler_id);
        functions.contains(root.as_str()).then(|| Command {
            id: format!("tcl:cmd:{}:{}", cmd.tcl_name, cmd.reg),
            group: "Tcl".into(),
            verb: "CMD".into(),
            label: cmd.tcl_name.clone(),
            root: root.clone(),
            desc: None,
            reg: Some(cmd.reg.clone()),
        })
    });
    extend_unique(&mut cpp.atlas.base.commands, commands, |c| c.id.clone());
    ensure_tcl_commands(&mut cpp.atlas, export);
}

/// Ensures standalone Tcl graphs without Tk registrations still have script-entry commands so
/// `atlas_model::validate` (`cmd_none`) succeeds.
pub fn ensure_tcl_commands(atlas: &mut atlas_model::Atlas, export: &atlas_tcl::TclExport) {
    if !atlas.base.commands.is_empty() {
        return;
    }
    let mut scripts: Vec<_> = export.scripts.iter().collect();
    scripts.sort_by(|a, b| a.0.cmp(b.0));
    let functions = function_ids(&atlas.base.functions);
    for (rel, id) in scripts
        .into_iter()
        .filter(|(_, id)| functions.contains(id.as_str()))
    {
        atlas.base.commands.push(Command {
            id: format!("tcl:{rel}"),
            group: "Tcl".into(),
            verb: "SCRIPT".into(),
            label: rel.clone(),
            root: id.clone(),
            desc: None,
            reg: Some(format!("{rel}:1")),
        });
    }
}

/// Merges a Tcl/Tk graph into a C/C++ build and resolves bidirectional C/C++ <-> Tcl edges.
pub fn merge_tcl(cpp: &mut atlas_cpp::Built, tcl: &atlas_tcl::Built) {
    if tcl.files == 0 {
        return;
    }
    let existing_fns = function_ids(&cpp.atlas.base.functions);
    let mut bridges = BridgeEdges::new(&tcl.atlas);
    let (tests, commands) = resolve_tcl_bridges(cpp, tcl, &existing_fns, &mut bridges);
    if !tests.is_empty() {
        let dest = cpp.atlas.tests.get_or_insert_with(Vec::new);
        extend_unique(dest, tests, |t| t.identity_key().into_owned());
    }
    merge_connected(&mut cpp.atlas, &tcl.atlas, bridges.edges, commands);
}

type TclTarget = (String, &'static str, bool);

fn resolve_tcl_bridges(
    cpp: &atlas_cpp::Built,
    tcl: &atlas_tcl::Built,
    existing_fns: &HashSet<&str>,
    bridges: &mut BridgeEdges<'_>,
) -> (Vec<Test>, Vec<Command>) {
    // Index C/C++ Tcl command registrations and subcommands.
    let mut cmds_by_name: HashMap<&str, Vec<&atlas_cpp::tcl_bridge::TclCommand>> = HashMap::new();
    for cmd in &cpp.tcl.commands {
        cmds_by_name
            .entry(cmd.tcl_name.as_str())
            .or_default()
            .push(cmd);
    }
    let mut subcmds: HashMap<(&str, &str), Vec<&str>> = HashMap::new();
    for sc in &cpp.tcl.subcommands {
        subcmds
            .entry((sc.tcl_name.as_str(), sc.subcmd_name.as_str()))
            .or_default()
            .extend(sc.target_ids.iter().map(String::as_str));
    }

    let resolve_c_targets = |name: &str, first_arg: Option<&str>| -> Vec<TclTarget> {
        if let Some(sub) = first_arg
            && let Some(targets) = subcmds.get(&(name, sub))
            && !targets.is_empty()
        {
            return targets
                .iter()
                .map(|t| ((*t).to_string(), "tcl subcommand", true))
                .collect();
        }
        let Some(regs) = cmds_by_name.get(name) else {
            return Vec::new();
        };
        let ambiguous = regs.len() > 1;
        regs.iter()
            .map(|r| match &r.swig_target_id {
                Some(target) => (target.clone(), "swig tcl", true),
                None => (r.handler_id.clone(), "tcl command", ambiguous),
            })
            .collect()
    };

    // 0. Static Tcl test scripts -> the C/C++ handlers of the commands they invoke (C7).
    let mut tests = Vec::new();
    for ts in &tcl.export.test_scripts {
        let entry: BTreeSet<_> = ts
            .commands
            .iter()
            .flat_map(|(name, first_arg)| resolve_c_targets(name, first_arg.as_deref()))
            .map(|(id, ..)| id)
            .filter(|id| existing_fns.contains(id.as_str()))
            .collect();
        tests.push(Test {
            id: None,
            name: ts.name.clone(),
            krate: Some("tcl".into()),
            kind: Some("tcl".into()),
            framework: Some("tcl".into()),
            entry: Some(entry.into_iter().collect()),
            deps: None,
            entry_ctx: None,
            input_files: Some(vec![ts.file.clone()]),
            unresolved: None,
            since: None,
        });
    }

    // 1. Tcl -> C/C++ command & subcommand & SWIG edges.
    for call in &tcl.export.unresolved_calls {
        for (to, via, inferred) in resolve_c_targets(&call.cmd_name, call.first_arg.as_deref()) {
            if existing_fns.contains(to.as_str()) {
                bridges.push(
                    &call.from_id,
                    Edge {
                        from: call.from_id.clone(),
                        to,
                        kind: EdgeKind::Call,
                        cond: None,
                        via: Some(via.into()),
                        conf: inferred.then_some(Confidence::Inferred),
                        ctx: None,
                        sites: None,
                        candidates: None,
                    },
                );
            }
        }
    }

    let commands = tk_commands(tcl, existing_fns, resolve_c_targets);
    native_to_tcl(cpp, tcl, existing_fns, bridges, resolve_c_targets);
    (tests, commands)
}

fn tk_commands(
    tcl: &atlas_tcl::Built,
    existing_fns: &HashSet<&str>,
    resolve_c_targets: impl Fn(&str, Option<&str>) -> Vec<TclTarget>,
) -> Vec<Command> {
    let mut commands = Vec::new();
    let mut existing_cmds = HashSet::new();

    // 2. Tk UI -> C/C++ command entry points.
    for ui in &tcl.export.unresolved_ui_commands {
        let targets = resolve_c_targets(&ui.cmd_name, ui.first_arg.as_deref());
        for (idx, (root, _, _)) in targets.into_iter().enumerate() {
            if !existing_fns.contains(root.as_str()) {
                continue;
            }
            let id = if idx == 0 {
                ui.id.clone()
            } else {
                format!("{}#{}", ui.id, idx + 1)
            };
            if existing_cmds.insert(id.clone()) {
                commands.push(Command {
                    id,
                    group: ui.group.clone(),
                    verb: ui.verb.clone(),
                    label: ui.label.clone(),
                    root,
                    desc: None,
                    reg: Some(ui.reg.clone()),
                });
            }
        }
    }

    commands
}

fn native_to_tcl(
    cpp: &atlas_cpp::Built,
    tcl: &atlas_tcl::Built,
    existing_fns: &HashSet<&str>,
    bridges: &mut BridgeEdges<'_>,
    resolve_c_targets: impl Fn(&str, Option<&str>) -> Vec<TclTarget>,
) {
    // 3. C/C++ Tcl_Eval* / Tcl_EvalFile -> Tcl procs & scripts.
    for eval in &cpp.tcl.evals {
        if !existing_fns.contains(eval.caller_id.as_str()) {
            continue;
        }
        if eval.is_file {
            if let Some(script_id) = match_script(&eval.text, &tcl.export.scripts) {
                bridges.push(
                    script_id,
                    Edge {
                        from: eval.caller_id.clone(),
                        to: script_id.to_string(),
                        kind: EdgeKind::Call,
                        cond: None,
                        via: Some("tcl file".into()),
                        conf: Some(Confidence::Inferred),
                        ctx: None,
                        sites: None,
                        candidates: None,
                    },
                );
            }
            continue;
        }
        for (cmd, first_arg) in atlas_tcl::extract_snippet_commands(&eval.text) {
            let norm = cmd.trim_start_matches(':');
            if let Some(proc_id) = tcl.export.procs.get(norm) {
                bridges.push(
                    proc_id,
                    Edge {
                        from: eval.caller_id.clone(),
                        to: proc_id.clone(),
                        kind: EdgeKind::Call,
                        cond: None,
                        via: Some("tcl eval".into()),
                        conf: Some(Confidence::Inferred),
                        ctx: None,
                        sites: None,
                        candidates: None,
                    },
                );
            } else {
                for (to, via, _) in resolve_c_targets(norm, first_arg.as_deref()) {
                    if existing_fns.contains(to.as_str()) && to != eval.caller_id {
                        let edge = inferred_bridge(&eval.caller_id, &to, EdgeKind::Call, via);
                        bridges.edges.push(edge);
                    }
                }
            }
        }
    }
}

fn match_script<'a>(raw: &str, scripts: &'a HashMap<String, String>) -> Option<&'a str> {
    let norm = raw.replace('\\', "/");
    let norm = norm.trim_start_matches("./");
    if let Some(id) = scripts.get(norm) {
        return Some(id.as_str());
    }
    let suffix = format!("/{norm}");
    let mut found = scripts
        .iter()
        .filter(|(k, _)| k.ends_with(&suffix) || k.as_str() == norm);
    let first = found.next()?.1.as_str();
    found.next().is_none().then_some(first)
}

/// Ensures standalone Python graphs without explicit CLI/HTTP/UI commands still expose module
/// entry points so `atlas_model::validate` (`cmd_none`) succeeds.
pub fn ensure_py_commands(atlas: &mut atlas_model::Atlas) {
    ensure_module_commands(atlas, "py", "Python", "MOD");
}

pub fn ensure_ts_commands(atlas: &mut Atlas) {
    ensure_module_commands(atlas, "ts", "TS", "ENTRY");
}

/// Ensures standalone Go library graphs without `main`/HTTP/CLI registrations still expose
/// package entry points so `atlas_model::validate` (`cmd_none`) succeeds.
pub fn ensure_go_commands(atlas: &mut Atlas) {
    if !atlas.base.commands.is_empty() {
        return;
    }
    let mut by_pkg: HashMap<&str, (&str, &str, bool)> = HashMap::new();
    for f in &atlas.base.functions {
        let exported = f
            .name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_uppercase())
            && !f.name.contains('.')
            && !f.file.ends_with("_test.go");
        by_pkg
            .entry(&f.krate)
            .and_modify(|cur| {
                if exported && !cur.2 {
                    *cur = (&f.id, &f.file, true);
                }
            })
            .or_insert((&f.id, &f.file, exported));
    }
    let mut pkgs: Vec<_> = by_pkg.into_iter().collect();
    pkgs.sort_by_key(|(pkg, _)| *pkg);
    for (pkg, (id, file, _)) in pkgs {
        atlas.base.commands.push(Command {
            id: format!("go:pkg:{pkg}"),
            group: "Go".into(),
            verb: "PKG".into(),
            label: pkg.into(),
            root: id.into(),
            desc: None,
            reg: Some(format!("{file}:1")),
        });
    }
}

fn ensure_module_commands(atlas: &mut Atlas, prefix: &str, group: &str, verb: &str) {
    if !atlas.base.commands.is_empty() {
        return;
    }
    let mut entries: Vec<_> = atlas
        .base
        .functions
        .iter()
        .filter(|f| f.id.ends_with("::<module>"))
        .map(|f| (f.file.clone(), f.id.clone()))
        .collect();
    if entries.is_empty() {
        entries = atlas
            .base
            .functions
            .iter()
            .take(1)
            .map(|f| (f.file.clone(), f.id.clone()))
            .collect();
    }
    entries.sort();
    for (file, id) in entries {
        atlas.base.commands.push(Command {
            id: format!("{prefix}:{file}"),
            group: group.into(),
            verb: verb.into(),
            label: file.clone(),
            root: id,
            desc: None,
            reg: Some(format!("{file}:1")),
        });
    }
}

pub(crate) fn can_bridge_ts(backend: &Atlas) -> bool {
    backend.repo.lang() == Lang::Rust || backend.base.commands.iter().any(|c| c.group == "HTTP API")
}

pub(crate) fn build_and_merge_ts(
    backend: &mut Atlas,
    dir: &Path,
    exclude: &[String],
) -> anyhow::Result<()> {
    if !can_bridge_ts(backend) {
        return Ok(());
    }
    let ts = build_ts(backend, dir, exclude)?;
    merge_ts(backend, ts);
    Ok(())
}

/// The TS/JS graph of `dir`, for `merge_ts` into `backend`.
pub(crate) fn build_ts(
    backend: &Atlas,
    dir: &Path,
    exclude: &[String],
) -> anyhow::Result<atlas_ts::Built> {
    atlas_ts::build(&atlas_ts::Options {
        dir: dir.to_path_buf(),
        repo: backend.repo.clone(),
        commit: backend.base.commit.clone(),
        exclude: exclude.to_vec(),
    })
}

fn normalized_route(path: &str) -> String {
    let path = path.split('?').next().unwrap_or(path);
    let path = match path.split_once("://") {
        Some((_, rest)) => rest.find('/').map_or("/", |slash| &rest[slash..]),
        None => path,
    };
    path.trim_end_matches('/')
        .split('/')
        .map(|segment| {
            if segment.starts_with([':', '{', '<']) || segment.starts_with("${") {
                "*"
            } else {
                segment
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn known_http_method(method: &str) -> bool {
    [
        "GET", "POST", "PUT", "DELETE", "PATCH", "HEAD", "OPTIONS", "CONNECT", "TRACE",
    ]
    .iter()
    .any(|known| method.eq_ignore_ascii_case(known))
}

fn inferred_bridge(from: &str, to: &str, kind: EdgeKind, via: &str) -> Edge {
    Edge {
        from: from.into(),
        to: to.into(),
        kind,
        via: Some(via.into()),
        conf: Some(Confidence::Inferred),
        cond: None,
        ctx: None,
        sites: None,
        candidates: None,
    }
}

fn function_ids(functions: &[Function]) -> HashSet<&str> {
    functions.iter().map(|f| f.id.as_str()).collect()
}

struct BridgeEdges<'a> {
    script_ids: HashSet<&'a str>,
    edges: Vec<Edge>,
}

impl<'a> BridgeEdges<'a> {
    fn new(script: &'a Atlas) -> Self {
        Self {
            script_ids: function_ids(&script.base.functions),
            edges: Vec::new(),
        }
    }

    fn push(&mut self, script_id: &str, edge: Edge) {
        if self.script_ids.contains(script_id) {
            self.edges.push(edge);
        }
    }
}

/// Follow script callers and callees from matched endpoints and UI registration sites.
fn merge_connected(
    backend: &mut Atlas,
    script: &Atlas,
    bridges: Vec<Edge>,
    commands: Vec<Command>,
) {
    if bridges.is_empty() && commands.is_empty() {
        return;
    }
    let snapshot = atlas_model::History::new(script).snapshot(0);
    let graph = atlas_engine::Graph::new(&snapshot);
    let mut pending: Vec<_> = bridges
        .iter()
        .flat_map(|e| [&e.from, &e.to])
        .filter_map(|id| graph.node(id))
        .collect();
    let registrations = commands.iter().filter_map(|cmd| {
        let (file, line) = cmd.reg.as_ref()?.rsplit_once(':')?;
        Some((file, line.parse::<u32>().ok()?))
    });
    let mut by_file: HashMap<_, Vec<_>> = registrations
        .clone()
        .map(|(file, _)| (file, Vec::new()))
        .collect();
    for f in &script.base.functions {
        if let Some(scopes) = by_file.get_mut(f.file.as_str()) {
            scopes.push((f, f.code.lines().count()));
        }
    }
    for (file, line) in registrations {
        if let Some(owner) = ui_owner(&by_file[file], line) {
            pending.extend(graph.node(&owner.id));
        }
    }
    let mut connected = HashSet::new();
    while let Some(node) = pending.pop() {
        if graph.is_function(node) && connected.insert(graph.id(node)) {
            pending.extend(graph.adjacent(node));
        }
    }
    let source = &script.base;
    let base = &mut backend.base;
    let has = |id: &str| connected.contains(id);
    let functions = source.functions.iter().filter(|f| has(&f.id));
    let crates: HashSet<_> = functions.clone().map(|f| &f.krate).collect();
    let crates = script.crates.iter().filter(|c| crates.contains(&c.id));
    let edges = source.edges.iter().filter(|e| has(&e.from) && has(&e.to));
    let entries = source.commands.iter().filter(|c| has(&c.root));
    extend_unique(&mut backend.crates, crates.cloned(), |c| c.id.clone());
    extend_unique(&mut base.functions, functions.cloned(), |f| f.id.clone());
    extend_unique(&mut base.edges, edges.cloned().chain(bridges), |e| {
        (e.from.clone(), e.to.clone(), e.kind)
    });
    extend_unique(&mut base.commands, entries.cloned().chain(commands), |c| {
        c.id.clone()
    });
}

/// UI exports provide a registration location. Prefer its innermost enclosing function.
fn ui_owner<'a>(scopes: &[(&'a Function, usize)], line: u32) -> Option<&'a Function> {
    scopes
        .iter()
        .copied()
        .filter(|(f, span)| {
            line.checked_sub(f.line)
                .is_some_and(|offset| (offset as usize) < *span)
        })
        .min_by_key(|(f, span)| (*span, f.name == "<module>" || f.name.ends_with("::<init>")))
        .map(|(f, _)| f)
}

fn extend_unique<T, K: Eq + std::hash::Hash>(
    dest: &mut Vec<T>,
    source: impl IntoIterator<Item = T>,
    key: impl Fn(&T) -> K,
) {
    let mut seen: HashSet<_> = dest.iter().map(&key).collect();
    dest.extend(source.into_iter().filter(|item| seen.insert(key(item))));
}

/// Merge a TS/JS graph only when it connects to the backend through HTTP or Tauri IPC.
pub fn merge_ts(backend: &mut Atlas, ts: atlas_ts::Built) {
    if ts.files == 0 {
        return;
    }
    let mut routes: HashMap<_, Vec<_>> = HashMap::new();
    let commands = backend.base.commands.iter();
    for cmd in commands.filter(|cmd| cmd.group == "HTTP API") {
        let path = normalized_route(&cmd.label);
        routes.entry(path).or_default().push(cmd);
    }
    let mut bridges = Vec::new();
    for call in &ts.export.http_calls {
        let path = normalized_route(&call.path);
        for cmd in routes.get(&path).into_iter().flatten() {
            if call.method.eq_ignore_ascii_case(&cmd.verb)
                || !known_http_method(&call.method)
                || !known_http_method(&cmd.verb)
            {
                let edge = inferred_bridge(&call.from_id, &cmd.root, EdgeKind::Net, "http");
                bridges.push(edge);
            }
        }
    }
    if backend.repo.lang() == Lang::Rust {
        bridges.extend(tauri_bridges(
            &backend.base.functions,
            &ts.export.tauri_invokes,
        ));
    }
    if bridges.is_empty() {
        return;
    }

    extend_unique(&mut backend.crates, ts.atlas.crates, |c| c.id.clone());
    let base = &mut backend.base;
    let ts_base = ts.atlas.base;
    extend_unique(&mut base.functions, ts_base.functions, |f| f.id.clone());
    extend_unique(&mut base.commands, ts_base.commands, |c| c.id.clone());
    extend_unique(
        &mut base.edges,
        ts_base.edges.into_iter().chain(bridges),
        |e| (e.from.clone(), e.to.clone(), e.kind),
    );
    if let Some(tests) = ts.atlas.tests {
        let dest = backend.tests.get_or_insert_with(Vec::new);
        extend_unique(dest, tests, |t| t.identity_key().into_owned());
    }
}

/// Tauri `invoke` calls to the Rust functions of the command's name, when there are at most 4.
fn tauri_bridges(functions: &[Function], invokes: &[atlas_ts::TauriInvoke]) -> Vec<Edge> {
    if invokes.is_empty() {
        return Vec::new();
    }
    let mut by_name: HashMap<&str, Vec<&str>> = HashMap::new();
    for f in functions {
        let name = f.id.rsplit("::").next().unwrap_or_default();
        by_name.entry(name).or_default().push(&f.id);
    }
    let mut bridges = Vec::new();
    for invoke in invokes {
        let targets = by_name
            .get(invoke.command.as_str())
            .map_or(&[][..], Vec::as_slice);
        if targets.len() <= 4 {
            bridges.extend(
                targets
                    .iter()
                    .map(|to| inferred_bridge(&invoke.from_id, to, EdgeKind::Call, "tauri invoke")),
            );
        }
    }
    bridges
}

/// Merges a Python graph into a C/C++ build and resolves bidirectional C/C++ <-> Python edges.
pub fn merge_py(cpp: &mut atlas_cpp::Built, py: atlas_py::Built) {
    if py.files == 0 {
        return;
    }
    let has_bridge = !cpp.py.bindings.is_empty()
        || !cpp.py.embeds.is_empty()
        || !py.export.ctypes_calls.is_empty();
    if !has_bridge {
        return;
    }

    let existing_fns = function_ids(&cpp.atlas.base.functions);
    let mut bridges = BridgeEdges::new(&py.atlas);
    let commands = python_to_native(cpp, &py, &existing_fns, &mut bridges);
    native_to_python(cpp, &py, &existing_fns, &mut bridges);
    merge_connected(&mut cpp.atlas, &py.atlas, bridges.edges, commands);
}

fn python_to_native(
    cpp: &atlas_cpp::Built,
    py: &atlas_py::Built,
    existing_fns: &HashSet<&str>,
    bridges: &mut BridgeEdges<'_>,
) -> Vec<Command> {
    // Index CPython / pybind11 bindings by (module, class_name, py_name).
    let mut bindings: HashMap<(&str, Option<&str>, &str), Vec<&atlas_cpp::py_bridge::PyBinding>> =
        HashMap::new();
    for b in &cpp.py.bindings {
        bindings
            .entry((
                b.module.as_str(),
                b.class_name.as_deref(),
                b.py_name.as_str(),
            ))
            .or_default()
            .push(b);
    }
    let resolve_binding =
        |module: &str, class_name: Option<&str>, attr: &str| -> Vec<(String, String, bool)> {
            let mut found = Vec::new();
            let direct = bindings.get(&(module, class_name, attr));
            let ctor = (class_name.is_none())
                .then(|| bindings.get(&(module, Some(attr), "__init__")))
                .flatten();
            let list: Vec<&atlas_cpp::py_bridge::PyBinding> = direct
                .into_iter()
                .flatten()
                .chain(ctor.into_iter().flatten())
                .copied()
                .collect();
            let ambiguous =
                list.len() > 1 || list.iter().map(|b| b.target_ids.len()).sum::<usize>() > 1;
            for b in list {
                for target in &b.target_ids {
                    found.push((target.clone(), b.via.clone(), ambiguous));
                }
            }
            found
        };

    // 1. Python -> C/C++ CPython & pybind11 calls.
    for call in &py.export.external_calls {
        for (to, via, inferred) in
            resolve_binding(&call.module, call.class_name.as_deref(), &call.attr)
        {
            if existing_fns.contains(to.as_str()) {
                bridges.push(
                    &call.from_id,
                    Edge {
                        from: call.from_id.clone(),
                        to,
                        kind: EdgeKind::Call,
                        cond: None,
                        via: Some(via),
                        conf: inferred.then_some(Confidence::Inferred),
                        ctx: None,
                        sites: None,
                        candidates: None,
                    },
                );
            }
        }
    }

    ctypes_calls(cpp, py, existing_fns, bridges);
    let mut commands = Vec::new();
    let mut existing_cmds = HashSet::new();

    // 3. Python UI -> C/C++ bindings.
    for ui in &py.export.unresolved_ui_commands {
        for (idx, (root, _, _)) in resolve_binding(&ui.module, None, &ui.attr)
            .into_iter()
            .enumerate()
        {
            if !existing_fns.contains(root.as_str()) {
                continue;
            }
            let id = if idx == 0 {
                ui.id.clone()
            } else {
                format!("{}#{}", ui.id, idx + 1)
            };
            if existing_cmds.insert(id.clone()) {
                commands.push(Command {
                    id,
                    group: ui.group.clone(),
                    verb: ui.verb.clone(),
                    label: ui.label.clone(),
                    root,
                    desc: None,
                    reg: Some(ui.reg.clone()),
                });
            }
        }
    }

    commands
}

fn ctypes_calls(
    cpp: &atlas_cpp::Built,
    py: &atlas_py::Built,
    existing_fns: &HashSet<&str>,
    bridges: &mut BridgeEdges<'_>,
) {
    let mut exports_by_sym: HashMap<&str, Vec<&str>> = HashMap::new();
    for ex in &cpp.py.c_exports {
        exports_by_sym
            .entry(ex.symbol.as_str())
            .or_default()
            .push(ex.target_id.as_str());
    }

    // 2. Python -> C/C++ ctypes calls.
    for call in &py.export.ctypes_calls {
        if let Some(targets) = exports_by_sym.get(call.symbol.as_str()) {
            for &to in targets {
                if existing_fns.contains(to) {
                    bridges.push(
                        &call.from_id,
                        Edge {
                            from: call.from_id.clone(),
                            to: to.to_string(),
                            kind: EdgeKind::Call,
                            cond: None,
                            via: Some("ctypes".into()),
                            conf: Some(Confidence::Inferred),
                            ctx: None,
                            sites: None,
                            candidates: None,
                        },
                    );
                }
            }
        }
    }
}

fn native_to_python(
    cpp: &atlas_cpp::Built,
    py: &atlas_py::Built,
    existing_fns: &HashSet<&str>,
    bridges: &mut BridgeEdges<'_>,
) {
    // 4. C/C++ embedded Python calls -> Python functions.
    for embed in &cpp.py.embeds {
        if !existing_fns.contains(embed.caller_id.as_str()) {
            continue;
        }
        let key_colon = format!("{}::{}", embed.module, embed.attr);
        let key_dot = format!("{}.{}", embed.module, embed.attr);
        if let Some(to) = py
            .export
            .functions
            .get(&key_colon)
            .or_else(|| py.export.functions.get(&key_dot))
        {
            bridges.push(
                to,
                Edge {
                    from: embed.caller_id.clone(),
                    to: to.clone(),
                    kind: EdgeKind::Call,
                    cond: None,
                    via: Some("py embed".into()),
                    conf: Some(Confidence::Inferred),
                    ctx: None,
                    sites: None,
                    candidates: None,
                },
            );
        }
    }
}
