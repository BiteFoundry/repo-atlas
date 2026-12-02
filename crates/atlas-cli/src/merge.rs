//! Cross-language graph merging (C/C++ <-> Tcl/Tk; extended for Python in Phase 2).
use atlas_model::schema::{Command, Confidence, Edge, EdgeKind};
use std::collections::{HashMap, HashSet};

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
