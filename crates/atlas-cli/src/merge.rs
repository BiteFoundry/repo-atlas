//! Cross-language graph merging for native, Python, Tcl/Tk, and TS/JS code.
use atlas_model::schema::{Atlas, Command, Confidence, Edge, EdgeKind, Lang};
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// Ensures standalone Tcl graphs without Tk registrations still have script-entry commands so
/// `atlas_model::validate` (`cmd_none`) succeeds.
pub fn ensure_tcl_commands(atlas: &mut atlas_model::Atlas, export: &atlas_tcl::TclExport) {
    if !atlas.base.commands.is_empty() {
        return;
    }
    let mut scripts: Vec<_> = export.scripts.iter().collect();
    scripts.sort_by(|a, b| a.0.cmp(b.0));
    for (rel, id) in scripts {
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
pub fn merge_tcl(cpp: &mut atlas_cpp::Built, tcl: atlas_tcl::Built) {
    if tcl.files == 0 {
        return;
    }
    let atlas = &mut cpp.atlas;
    let mut existing_crates: HashSet<String> = atlas.crates.iter().map(|c| c.id.clone()).collect();
    for c in tcl.atlas.crates {
        if existing_crates.insert(c.id.clone()) {
            atlas.crates.push(c);
        }
    }
    let tcl_base = tcl.atlas.base;
    let mut existing_fns: HashSet<String> =
        atlas.base.functions.iter().map(|f| f.id.clone()).collect();
    for f in tcl_base.functions {
        if existing_fns.insert(f.id.clone()) {
            atlas.base.functions.push(f);
        }
    }
    let mut existing_edges: HashSet<(String, String, EdgeKind)> = atlas
        .base
        .edges
        .iter()
        .map(|e| (e.from.clone(), e.to.clone(), e.kind))
        .collect();
    let mut push_edge = |edges: &mut Vec<Edge>, edge: Edge| {
        if existing_edges.insert((edge.from.clone(), edge.to.clone(), edge.kind)) {
            edges.push(edge);
        }
    };
    for e in tcl_base.edges {
        push_edge(&mut atlas.base.edges, e);
    }
    let mut existing_cmds: HashSet<String> =
        atlas.base.commands.iter().map(|c| c.id.clone()).collect();
    for cmd in tcl_base.commands {
        if existing_cmds.insert(cmd.id.clone()) {
            atlas.base.commands.push(cmd);
        }
    }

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

    let resolve_c_targets =
        |name: &str, first_arg: Option<&str>| -> Vec<(String, &'static str, bool)> {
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

    // 1. Tcl -> C/C++ command & subcommand & SWIG edges.
    for call in &tcl.export.unresolved_calls {
        for (to, via, inferred) in resolve_c_targets(&call.cmd_name, call.first_arg.as_deref()) {
            if existing_fns.contains(&to) {
                push_edge(
                    &mut atlas.base.edges,
                    Edge {
                        from: call.from_id.clone(),
                        to,
                        kind: EdgeKind::Call,
                        cond: None,
                        via: Some(via.into()),
                        conf: inferred.then_some(Confidence::Inferred),
                        ctx: None,
                    },
                );
            }
        }
    }

    // 2. Tk UI -> C/C++ command entry points.
    for ui in &tcl.export.unresolved_ui_commands {
        let targets = resolve_c_targets(&ui.cmd_name, ui.first_arg.as_deref());
        for (idx, (root, _, _)) in targets.into_iter().enumerate() {
            if !existing_fns.contains(&root) {
                continue;
            }
            let id = if idx == 0 {
                ui.id.clone()
            } else {
                format!("{}#{}", ui.id, idx + 1)
            };
            if existing_cmds.insert(id.clone()) {
                atlas.base.commands.push(Command {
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

    // 3. C/C++ Tcl_Eval* / Tcl_EvalFile -> Tcl procs & scripts.
    for eval in &cpp.tcl.evals {
        if !existing_fns.contains(&eval.caller_id) {
            continue;
        }
        if eval.is_file {
            if let Some(script_id) = match_script(&eval.text, &tcl.export.scripts) {
                push_edge(
                    &mut atlas.base.edges,
                    Edge {
                        from: eval.caller_id.clone(),
                        to: script_id.to_string(),
                        kind: EdgeKind::Call,
                        cond: None,
                        via: Some("tcl file".into()),
                        conf: Some(Confidence::Inferred),
                        ctx: None,
                    },
                );
            }
            continue;
        }
        for (cmd, first_arg) in atlas_tcl::extract_snippet_commands(&eval.text) {
            let norm = cmd.trim_start_matches(':');
            if let Some(proc_id) = tcl.export.procs.get(norm) {
                push_edge(
                    &mut atlas.base.edges,
                    Edge {
                        from: eval.caller_id.clone(),
                        to: proc_id.clone(),
                        kind: EdgeKind::Call,
                        cond: None,
                        via: Some("tcl eval".into()),
                        conf: Some(Confidence::Inferred),
                        ctx: None,
                    },
                );
            } else {
                for (to, via, _) in resolve_c_targets(norm, first_arg.as_deref()) {
                    if existing_fns.contains(&to) && to != eval.caller_id {
                        push_edge(
                            &mut atlas.base.edges,
                            Edge {
                                from: eval.caller_id.clone(),
                                to,
                                kind: EdgeKind::Call,
                                cond: None,
                                via: Some(via.into()),
                                conf: Some(Confidence::Inferred),
                                ctx: None,
                            },
                        );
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

pub(crate) fn build_and_merge_ts(
    backend: &mut Atlas,
    dir: &Path,
    exclude: &[String],
) -> anyhow::Result<()> {
    let ts = atlas_ts::build(&atlas_ts::Options {
        dir: dir.to_path_buf(),
        repo: backend.repo.clone(),
        commit: backend.base.commit.clone(),
        exclude: exclude.to_vec(),
    })?;
    merge_ts(backend, ts);
    Ok(())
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
    }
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
        for invoke in &ts.export.tauri_invokes {
            let targets: Vec<_> = backend
                .base
                .functions
                .iter()
                .filter(|f| f.id.rsplit("::").next() == Some(invoke.command.as_str()))
                .take(5)
                .collect();
            if targets.len() <= 4 {
                bridges.extend(targets.iter().map(|f| {
                    inferred_bridge(&invoke.from_id, &f.id, EdgeKind::Call, "tauri invoke")
                }));
            }
        }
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
        extend_unique(dest, tests, |t| t.name.clone());
    }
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

    let atlas = &mut cpp.atlas;
    let mut existing_crates: HashSet<String> = atlas.crates.iter().map(|c| c.id.clone()).collect();
    for c in py.atlas.crates {
        if existing_crates.insert(c.id.clone()) {
            atlas.crates.push(c);
        }
    }
    let py_base = py.atlas.base;
    let mut existing_fns: HashSet<String> =
        atlas.base.functions.iter().map(|f| f.id.clone()).collect();
    for f in py_base.functions {
        if existing_fns.insert(f.id.clone()) {
            atlas.base.functions.push(f);
        }
    }
    let mut existing_edges: HashSet<(String, String, EdgeKind)> = atlas
        .base
        .edges
        .iter()
        .map(|e| (e.from.clone(), e.to.clone(), e.kind))
        .collect();
    let mut push_edge = |edges: &mut Vec<Edge>, edge: Edge| {
        if existing_edges.insert((edge.from.clone(), edge.to.clone(), edge.kind)) {
            edges.push(edge);
        }
    };
    for e in py_base.edges {
        push_edge(&mut atlas.base.edges, e);
    }
    let mut existing_cmds: HashSet<String> =
        atlas.base.commands.iter().map(|c| c.id.clone()).collect();
    for cmd in py_base.commands {
        if existing_cmds.insert(cmd.id.clone()) {
            atlas.base.commands.push(cmd);
        }
    }
    if let Some(tests) = py.atlas.tests {
        let dest = atlas.tests.get_or_insert_with(Vec::new);
        let mut seen: HashSet<String> = dest.iter().map(|t| t.name.clone()).collect();
        for t in tests {
            if seen.insert(t.name.clone()) {
                dest.push(t);
            }
        }
    }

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
    let mut exports_by_sym: HashMap<&str, Vec<&str>> = HashMap::new();
    for ex in &cpp.py.c_exports {
        exports_by_sym
            .entry(ex.symbol.as_str())
            .or_default()
            .push(ex.target_id.as_str());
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
            if existing_fns.contains(&to) {
                push_edge(
                    &mut atlas.base.edges,
                    Edge {
                        from: call.from_id.clone(),
                        to,
                        kind: EdgeKind::Call,
                        cond: None,
                        via: Some(via),
                        conf: inferred.then_some(Confidence::Inferred),
                        ctx: None,
                    },
                );
            }
        }
    }

    // 2. Python -> C/C++ ctypes calls.
    for call in &py.export.ctypes_calls {
        if let Some(targets) = exports_by_sym.get(call.symbol.as_str()) {
            for &to in targets {
                if existing_fns.contains(to) {
                    push_edge(
                        &mut atlas.base.edges,
                        Edge {
                            from: call.from_id.clone(),
                            to: to.to_string(),
                            kind: EdgeKind::Call,
                            cond: None,
                            via: Some("ctypes".into()),
                            conf: Some(Confidence::Inferred),
                            ctx: None,
                        },
                    );
                }
            }
        }
    }

    // 3. Python UI -> C/C++ bindings.
    for ui in &py.export.unresolved_ui_commands {
        for (idx, (root, _, _)) in resolve_binding(&ui.module, None, &ui.attr)
            .into_iter()
            .enumerate()
        {
            if !existing_fns.contains(&root) {
                continue;
            }
            let id = if idx == 0 {
                ui.id.clone()
            } else {
                format!("{}#{}", ui.id, idx + 1)
            };
            if existing_cmds.insert(id.clone()) {
                atlas.base.commands.push(Command {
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

    // 4. C/C++ embedded Python calls -> Python functions.
    for embed in &cpp.py.embeds {
        if !existing_fns.contains(&embed.caller_id) {
            continue;
        }
        let key_colon = format!("{}::{}", embed.module, embed.attr);
        let key_dot = format!("{}.{}", embed.module, embed.attr);
        if let Some(to) = py
            .export
            .functions
            .get(&key_colon)
            .or_else(|| py.export.functions.get(&key_dot))
            && existing_fns.contains(to)
        {
            push_edge(
                &mut atlas.base.edges,
                Edge {
                    from: embed.caller_id.clone(),
                    to: to.clone(),
                    kind: EdgeKind::Call,
                    cond: None,
                    via: Some("py embed".into()),
                    conf: Some(Confidence::Inferred),
                    ctx: None,
                },
            );
        }
    }
}
