use super::*;

/// A product logger registration (`log::set_boxed_logger` / `log::set_logger` / `set_logger_racy`).
struct LoggerReg {
    reg_fn: usize,
    log_fn: usize,
    impl_methods: Vec<usize>,
}

/// A workspace binary target with its `main` function and the set of product functions reachable
/// from it before logger emission edges are added.
struct BinProg {
    main_fn: usize,
    pkg_idx: usize,
    target_idx: usize,
    reach: HashSet<usize>,
}

fn log_emission_via(raw: &str) -> Option<(String, bool)> {
    let sym = log_symbol(raw)?;
    match sym.descriptors.as_slice() {
        [.., Desc::Macro(m)]
            if matches!(
                m.as_str(),
                "error" | "warn" | "info" | "debug" | "trace" | "log"
            ) =>
        {
            Some((format!("log::{m}!"), false))
        }
        [Desc::Type(t), Desc::Method(m, _)] if t == "Log" && m == "log" => {
            Some(("log::logger".into(), true))
        }
        _ => None,
    }
}

fn is_non_lib_target(ctx: &Ctx, doc: usize) -> Option<(usize, usize)> {
    let (pkg_idx, target_idx) = ctx.target_of_doc(doc)?;
    let t = &ctx.ws.packages[pkg_idx].targets[target_idx];
    let is_lib = t.kind.iter().any(|k| LIB_KINDS.contains(&k.as_str()));
    (!is_lib).then_some((pkg_idx, target_idx))
}

fn transitive_pkg_deps<'a>(ctx: &'a Ctx<'a>) -> HashMap<&'a str, HashSet<&'a str>> {
    let mut deps_map: HashMap<&str, &[String]> = HashMap::new();
    for p in &ctx.ws.packages {
        let Some(d) = p.deps.as_deref() else {
            return HashMap::new();
        };
        deps_map.insert(p.name.as_str(), d);
    }
    let mut out = HashMap::with_capacity(ctx.ws.packages.len());
    for p in &ctx.ws.packages {
        let mut seen: HashSet<&str> = HashSet::from([p.name.as_str()]);
        let mut stack = vec![p.name.as_str()];
        while let Some(cur) = stack.pop() {
            for dep in deps_map.get(cur).into_iter().flat_map(|v| v.iter()) {
                if seen.insert(dep.as_str()) {
                    stack.push(dep.as_str());
                }
            }
        }
        out.insert(p.name.as_str(), seen);
    }
    out
}

/// `fns` is `[emit_fn, reg_fn, log_fn]`.
fn compatible_in_bin(
    ctx: &Ctx,
    bin: &BinProg,
    fns: [usize; 3],
    resolved: Option<&ResolvedFeatures>,
    target_cfg: Option<&TargetCfg>,
    pkg_deps: &HashMap<&str, HashSet<&str>>,
) -> bool {
    let defs = ctx.defs;
    for f in fns {
        if let Some((fp, ft)) = is_non_lib_target(ctx, defs[f].doc)
            && (fp != bin.pkg_idx || ft != bin.target_idx)
        {
            return false;
        }
    }
    let bin_pkg = ctx.ws.packages[bin.pkg_idx].name.as_str();
    if let Some(res) = resolved {
        let Some(prog) = res
            .per_program
            .iter()
            .find(|p| p.unit == (bin.pkg_idx, bin.target_idx))
        else {
            return false;
        };
        for f in std::iter::once(bin.main_fn).chain(fns) {
            let pkg = defs[f].sym.package.as_str();
            if !prog.linked.contains(pkg) {
                return false;
            }
            let c = CfgContext {
                test: false,
                features: prog.features.get(pkg),
                target: target_cfg,
            };
            if defs[f].cfg.eval(&c) == Tri::False {
                return false;
            }
        }
        true
    } else if let Some(linked) = pkg_deps.get(bin_pkg) {
        fns.iter()
            .all(|&f| linked.contains(defs[f].sym.package.as_str()))
    } else {
        true
    }
}

/// `fns` is `[emit_fn, reg_fn, log_fn]`.
fn compatible_any_program(
    ctx: &Ctx,
    fns: [usize; 3],
    resolved: Option<&ResolvedFeatures>,
    target_cfg: Option<&TargetCfg>,
    pkg_deps: &HashMap<&str, HashSet<&str>>,
    dev_only: &HashSet<&str>,
) -> bool {
    let defs = ctx.defs;
    let mut non_lib: Option<(usize, usize)> = None;
    for f in fns {
        if let Some(t) = is_non_lib_target(ctx, defs[f].doc) {
            if non_lib.is_some_and(|prev| prev != t) {
                return false;
            }
            non_lib = Some(t);
        }
    }
    let required_root = non_lib.map(|(p, _)| ctx.ws.packages[p].name.as_str());
    if let Some(res) = resolved {
        res.per_program.iter().any(|prog| {
            if non_lib.is_some_and(|unit| prog.unit != unit) {
                return false;
            }
            fns.iter().all(|&f| {
                let pkg = defs[f].sym.package.as_str();
                if !prog.linked.contains(pkg) {
                    return false;
                }
                let c = CfgContext {
                    test: false,
                    features: prog.features.get(pkg),
                    target: target_cfg,
                };
                defs[f].cfg.eval(&c) != Tri::False
            })
        })
    } else if !pkg_deps.is_empty() {
        ctx.ws
            .packages
            .iter()
            .filter(|p| !dev_only.contains(p.name.as_str()))
            .any(|p| {
                if required_root.is_some_and(|r| p.name != r) {
                    return false;
                }
                pkg_deps.get(p.name.as_str()).is_some_and(|linked| {
                    fns.iter()
                        .all(|&f| linked.contains(defs[f].sym.package.as_str()))
                })
            })
    } else {
        true
    }
}

/// Connects product `log` emissions (`log::info!`, `log::error!`, …, and `log::logger().log(..)`)
/// to the `Log::log` implementation registered in the same product execution scope.
///
/// Edges are inferred `dyn` (runtime registration success and active log level determine whether
/// `Log::log` runs). Registration alone never emits an edge, and normal emission never connects
/// to `Log::flush`.
pub(crate) fn logger_edges(
    ctx: &Ctx,
    members: &HashSet<&str>,
    skip_doc: &[bool],
    skip: &HashSet<(usize, Pos)>,
    out: &[Vec<Site>],
    resolved: Option<&ResolvedFeatures>,
    target_cfg: Option<&TargetCfg>,
) -> Vec<(usize, Site)> {
    let defs = ctx.defs;
    let external = collect_external_impls(ctx, defs, members);
    let log_traits: Vec<&str> = external
        .impls
        .keys()
        .map(|(t, _)| *t)
        .filter(|t| is_log_trait(t))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    if log_traits.is_empty() {
        return Vec::new();
    }

    let regs = registrations(ctx, skip_doc, skip, &external, &log_traits);
    if regs.is_empty() {
        return Vec::new();
    }

    let scope = ProgramScope {
        bins: binary_programs(ctx, out),
        pkg_deps: transitive_pkg_deps(ctx),
        dev_only: ctx.ws.dev_only_crates(),
        resolved,
        target_cfg,
    };
    // 3. Connect product `log` emissions to registered loggers in the same program.
    let mut edges_out: Vec<(usize, Site)> = Vec::new();
    let mut seen_site: HashSet<(usize, usize, Option<crate::SiteCond>)> = HashSet::new();
    for (di, d) in ctx.ix.documents.iter().enumerate() {
        if skip_doc[di] {
            continue;
        }
        for r in &d.refs {
            if skip.contains(&(di, r.at)) {
                continue;
            }
            let Some((via, is_trait_call)) = log_emission_via(&r.symbol) else {
                continue;
            };
            let Some(emit_fn) = ctx
                .enclosing(di, r.at)
                .filter(|&i| defs[i].role == Role::Graph)
            else {
                continue;
            };
            // For `Log::log` calls, skip calls with a known concrete workspace receiver
            // (`callback::edges` handles direct trait calls on a concrete value).
            if is_trait_call && concrete_receiver(ctx, di, emit_fn, r.at) {
                continue;
            }
            let cond = ctx.cond_at(di, r.at, emit_fn);
            let emit_bins: Vec<usize> = scope
                .bins
                .iter()
                .enumerate()
                .filter(|(_, b)| b.reach.contains(&emit_fn))
                .map(|(idx, _)| idx)
                .collect();

            for reg in &regs {
                if reg.log_fn == emit_fn || reg.impl_methods.contains(&emit_fn) {
                    continue;
                }
                if scope.same_program(ctx, &emit_bins, emit_fn, reg)
                    && seen_site.insert((emit_fn, reg.log_fn, cond.clone()))
                {
                    edges_out.push((
                        emit_fn,
                        Site {
                            to: reg.log_fn,
                            kind: EdgeKind::Dyn,
                            cond: cond.clone(),
                            via: Some(via.clone()),
                            inferred: true,
                            site: None,
                        },
                    ));
                }
            }
        }
    }
    edges_out
}

fn concrete_receiver(ctx: &Ctx, di: usize, emit_fn: usize, at: Pos) -> bool {
    let Some(call) = ctx.call_at(di, at) else {
        return false;
    };
    let shape = if call.method {
        call.recv.as_ref()
    } else {
        call.shapes.first()
    };
    shape
        .and_then(|s| value_type(ctx, ctx.defs, di, emit_fn, s))
        .is_some()
}

fn registrations(
    ctx: &Ctx,
    skip_doc: &[bool],
    skip: &HashSet<(usize, Pos)>,
    external: &ExternalImpls<'_>,
    log_traits: &[&str],
) -> Vec<LoggerReg> {
    let defs = ctx.defs;
    // 1. Find every product registration (`log::set_boxed_logger` / `set_logger` / `set_logger_racy`).
    let mut regs: Vec<LoggerReg> = Vec::new();
    let mut seen_reg: HashSet<(usize, usize)> = HashSet::new();
    for (di, d) in ctx.ix.documents.iter().enumerate() {
        if skip_doc[di] {
            continue;
        }
        if ctx.syntax[di].is_none() {
            continue;
        }
        let mut in_doc: Option<HashSet<&str>> = None;
        for r in &d.refs {
            if !is_log_registration(&r.symbol) || skip.contains(&(di, r.at)) {
                continue;
            }
            let Some(reg_fn) = ctx
                .enclosing(di, r.at)
                .filter(|&i| defs[i].role == Role::Graph)
            else {
                continue;
            };
            let Some(call) = ctx.call_at(di, r.at) else {
                continue;
            };
            let Some(ty) = call
                .shapes
                .first()
                .and_then(|shape| concrete_type(ctx, defs, di, reg_fn, r.at, shape))
            else {
                continue;
            };
            let names = in_doc.get_or_insert_with(|| document_symbols(d));
            for &owner in log_traits {
                let Some(list) = logger_methods(external, owner, &ty, names) else {
                    continue;
                };
                let Some(&log_fn) = list.iter().find(|&&m| defs[m].sym.method() == Some("log"))
                else {
                    continue;
                };
                if seen_reg.insert((reg_fn, log_fn)) {
                    regs.push(LoggerReg {
                        reg_fn,
                        log_fn,
                        impl_methods: list.to_vec(),
                    });
                }
            }
        }
    }
    regs
}

fn logger_methods<'a>(
    external: &'a ExternalImpls<'_>,
    owner: &'a str,
    ty: &str,
    names: &HashSet<&str>,
) -> Option<&'a [usize]> {
    let syms = external.named.get(&(owner, ty.to_owned()))?;
    let mut picked = syms.iter().filter(|s| names.contains(**s));
    let ty_sym = match (picked.next(), picked.next()) {
        (Some(&s), None) => s,
        (None, None) if syms.len() == 1 => syms[0],
        _ => return None,
    };
    external.impls.get(&(owner, ty_sym)).map(Vec::as_slice)
}

fn binary_programs(ctx: &Ctx, out: &[Vec<Site>]) -> Vec<BinProg> {
    let defs = ctx.defs;
    // 2. Collect binary program roots and what each binary reaches.
    let mut bins: Vec<BinProg> = Vec::new();
    for (pkg_idx, pkg) in ctx.ws.packages.iter().enumerate() {
        for (target_idx, t) in pkg.targets.iter().enumerate() {
            if !t.kind.iter().any(|k| k == "bin") {
                continue;
            }
            let Some(main_fn) = (0..defs.len()).find(|&i| {
                defs[i].role == Role::Graph
                    && ctx.ix.documents[defs[i].doc].path == t.src_path
                    && defs[i].symbol.ends_with(" main().")
            }) else {
                continue;
            };
            let mut reach = HashSet::from([main_fn]);
            let mut stack = vec![main_fn];
            while let Some(u) = stack.pop() {
                for s in &out[u] {
                    if defs[s.to].role == Role::Graph && reach.insert(s.to) {
                        stack.push(s.to);
                    }
                }
            }
            bins.push(BinProg {
                main_fn,
                pkg_idx,
                target_idx,
                reach,
            });
        }
    }
    bins
}

struct ProgramScope<'a> {
    bins: Vec<BinProg>,
    pkg_deps: HashMap<&'a str, HashSet<&'a str>>,
    dev_only: HashSet<&'a str>,
    resolved: Option<&'a ResolvedFeatures>,
    target_cfg: Option<&'a TargetCfg>,
}

impl ProgramScope<'_> {
    fn same_program(
        &self,
        ctx: &Ctx,
        emit_bins: &[usize],
        emit_fn: usize,
        reg: &LoggerReg,
    ) -> bool {
        let fns = [emit_fn, reg.reg_fn, reg.log_fn];
        if self.bins.is_empty() {
            return compatible_any_program(
                ctx,
                fns,
                self.resolved,
                self.target_cfg,
                &self.pkg_deps,
                &self.dev_only,
            );
        }
        let compatible = |b: &BinProg| {
            b.reach.contains(&reg.reg_fn)
                && compatible_in_bin(ctx, b, fns, self.resolved, self.target_cfg, &self.pkg_deps)
        };
        if emit_bins.is_empty() {
            self.bins.iter().any(compatible)
        } else {
            emit_bins.iter().any(|&bi| compatible(&self.bins[bi]))
        }
    }
}
