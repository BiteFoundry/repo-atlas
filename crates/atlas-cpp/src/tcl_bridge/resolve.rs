use super::wrapper::{expand, wrapper_signatures};
use super::{
    AppVarSurface, Facts, MessageSurface, RawWrapper, ResolvedTclBridge, TclCommand, TclEval,
    TclSubcommand,
};
use crate::parse::Tu;
use atlas_model::schema::Function;
use std::collections::{BTreeMap, BTreeSet, HashMap};

type Find<'a> = dyn Fn(&str, Option<&str>, Option<&str>) -> Option<&'a Function> + 'a;

#[derive(Default)]
struct Dispatch<'a> {
    wrappers: HashMap<&'a String, BTreeSet<&'a String>>,
    cases: HashMap<&'a String, BTreeMap<&'a String, BTreeSet<&'a String>>>,
}

impl<'a> Dispatch<'a> {
    fn add_unit(&mut self, facts: &'a Facts, target: Option<&str>, find: &Find<'a>) {
        for swig in &facts.swig_targets {
            if let Some(wrapper) = find(&swig.wrapper_usr, target, None)
                && let Some(callee) = find(&swig.target_usr, Some(&wrapper.krate), None)
            {
                self.wrappers
                    .entry(&wrapper.id)
                    .or_default()
                    .insert(&callee.id);
            }
        }
        for sub in &facts.subcommands {
            if let Some(handler) = find(&sub.handler_usr, target, None) {
                self.cases
                    .entry(&handler.id)
                    .or_default()
                    .entry(&sub.subcmd_name)
                    .or_default()
                    .extend(
                        sub.target_usrs
                            .iter()
                            .filter_map(|usr| find(usr, Some(&handler.krate), None).map(|f| &f.id)),
                    );
            }
        }
    }
}

impl ResolvedTclBridge {
    fn add_surfaces(&mut self, facts: &Facts, target: Option<&str>, find: &Find<'_>) {
        for var in &facts.app_vars {
            if let Some(caller) = find(&var.caller_usr, target, Some(&var.file)) {
                let check = var.check_handler_usr.as_deref();
                self.app_vars.push(AppVarSurface {
                    name: var.name.clone(),
                    caller_id: caller.id.clone(),
                    check_handler_id: check
                        .and_then(|usr| find(usr, Some(&caller.krate), Some(&var.file)))
                        .map(|f| f.id.clone()),
                    is_define: var.is_define,
                    reg: format!("{}:{}", var.file, var.line),
                });
            }
        }
        for msg in &facts.messages {
            if let Some(caller) = find(&msg.caller_usr, target, Some(&msg.file)) {
                self.messages.push(MessageSurface {
                    id: msg.id.clone(),
                    caller_id: caller.id.clone(),
                    reg: format!("{}:{}", msg.file, msg.line),
                });
            }
        }
        for eval in &facts.evals {
            if let Some(caller) = find(&eval.caller_usr, target, Some(&eval.file)) {
                self.evals.push(TclEval {
                    caller_id: caller.id.clone(),
                    is_file: eval.is_file,
                    text: eval.text.clone(),
                    loc: format!("{}:{}", eval.file, eval.line),
                });
            }
        }
    }
}

pub(crate) fn resolve<'a>(
    tus: &[Tu],
    functions: &'a [Function],
    unit_target: impl Fn(usize) -> Option<&'a str>,
) -> ResolvedTclBridge {
    if tus.iter().all(|tu| tu.tcl.is_empty()) {
        return ResolvedTclBridge::default();
    }
    let mut by_usr = HashMap::<_, Vec<_>>::new();
    for f in functions {
        if let Some(usr) = f.symbol.as_deref() {
            by_usr.entry(usr).or_default().push(f);
        }
    }
    let find = |usr: &str, target: Option<&str>, file: Option<&str>| -> Option<&Function> {
        by_usr.get(usr)?.iter().copied().min_by_key(|f| {
            (
                target.is_some_and(|t| t != f.krate),
                file.is_some_and(|p| p != f.file),
            )
        })
    };
    let mut dispatch = Dispatch::default();
    for (unit, tu) in tus.iter().enumerate() {
        dispatch.add_unit(&tu.tcl, unit_target(unit), &find);
    }
    // a forwarding wrapper registers only through a direct one
    let direct = (tus.iter().flat_map(|tu| &tu.tcl.wrappers))
        .any(|w| matches!(w, RawWrapper::Direct { .. }));
    let signatures = if direct {
        wrapper_signatures(tus)
    } else {
        HashMap::new()
    };
    let mut out = ResolvedTclBridge {
        non_literal_registrations: tus.iter().map(|tu| tu.tcl.non_literal_registrations).sum(),
        ..Default::default()
    };
    let mut subcommands = BTreeMap::<_, BTreeSet<_>>::new();
    for (unit, tu) in tus.iter().enumerate() {
        let target = unit_target(unit);
        let expanded = expand(&tu.tcl.wrapper_calls, &signatures);
        for reg in tu.tcl.registrations.iter().chain(&expanded) {
            let registrar = reg
                .registrar_usr
                .as_deref()
                .and_then(|usr| find(usr, target, Some(&reg.file)));
            let target = registrar.map(|f| f.krate.as_str()).or(target);
            let Some(handler) = find(&reg.handler_usr, target, Some(&reg.file)) else {
                continue;
            };
            let swig_target_id = dispatch
                .wrappers
                .get(&handler.id)
                .filter(|ids| ids.len() == 1)
                .and_then(|ids| ids.first().map(|id| (*id).clone()));
            out.commands.push(TclCommand {
                tcl_name: reg.tcl_name.clone(),
                handler_id: handler.id.clone(),
                swig_target_id,
                registrar_id: registrar.map(|f| f.id.clone()),
                reg: format!("{}:{}", reg.file, reg.line),
            });
            if let Some(cases) = dispatch.cases.get(&handler.id) {
                for (name, ids) in cases {
                    if !ids.is_empty() {
                        subcommands
                            .entry((reg.tcl_name.clone(), *name))
                            .or_default()
                            .extend(ids.iter().copied());
                    }
                }
            }
        }
        out.add_surfaces(&tu.tcl, target, &find);
    }
    out.subcommands = subcommands
        .into_iter()
        .map(|((name, sub), ids)| TclSubcommand {
            tcl_name: name,
            subcmd_name: sub.clone(),
            target_ids: ids.into_iter().cloned().collect(),
        })
        .collect();
    out.commands.sort_unstable();
    out.commands.dedup();
    out.evals.sort_unstable();
    out.evals.dedup();
    out.app_vars.sort_unstable();
    out.app_vars.dedup();
    out.messages.sort_unstable();
    out.messages.dedup();
    out
}
