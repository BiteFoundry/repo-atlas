use crate::defs::{STD_DERIVE_TRAITS, TypeKey, desc_prefix_key};
use crate::index::Pos;
use crate::report::{BuildReport, CallSites, UnresolvedCallBreakdown, ratio};
use crate::sites::{SiteInputs, site_cfg_context};
use crate::symbol::{Symbol, package_of};
use crate::traits::trait_name;
use crate::{DerivedCalls, cfg, symbol, syntax};
use std::collections::{HashMap, HashSet};

/// Whether `raw` is a call to a `#[derive]`-generated impl of a standard derivable trait on a
/// workspace type that carries that derive.
fn is_derived_std_call(raw: &str, derived_types: &HashMap<TypeKey, HashSet<String>>) -> bool {
    let Some(sym) = Symbol::parse(raw) else {
        return false;
    };
    let Some(impl_pos) = sym
        .descriptors
        .iter()
        .position(|d| *d == symbol::Desc::Type("impl".into()))
    else {
        return false;
    };
    let Some((ty, Some(tr))) = sym.impl_of() else {
        return false;
    };
    let tr_name = trait_name(tr);
    if !STD_DERIVE_TRAITS.contains(&tr_name) {
        return false;
    }
    let ty_short = symbol::short_type(ty);
    let ty_name = ty_short.rsplit("::").next().unwrap_or(ty_short);
    let key = (
        sym.package.clone(),
        desc_prefix_key(&sym.descriptors[..impl_pos]),
        ty_name.to_string(),
    );
    derived_types
        .get(&key)
        .is_some_and(|traits| traits.contains(tr_name))
}

/// Sorts the call expressions in the graph's functions by what the index says they call.
pub(super) fn count_calls(
    input: &SiteInputs,
    derived_types: &HashMap<TypeKey, HashSet<String>>,
    derived_mir: &HashMap<(usize, Pos), bool>,
    report: &mut BuildReport,
) {
    let SiteInputs {
        ctx,
        skip_doc,
        members,
        resolved,
        target_cfg,
        ..
    } = *input;
    let defined: HashSet<&str> = ctx
        .ix
        .documents
        .iter()
        .flat_map(|d| d.defs.iter().map(|x| &*x.symbol))
        .collect();
    let mut c = CallSites::default();
    let mut dc = DerivedCalls::default();
    let mut no_symbol_inactive_cfg = 0usize;
    let mut no_symbol_unknown_cfg = 0usize;
    for (di, d) in ctx.ix.documents.iter().enumerate() {
        let Some(syn) = ctx.syntax[di].as_ref().filter(|_| !skip_doc[di]) else {
            continue;
        };
        let cfg_context = site_cfg_context(ctx.ws.package_of(&d.path), resolved, target_cfg, false);
        for call in &syn.calls {
            let Some(from) = ctx.enclosing(di, call.at).filter(|&i| ctx.is_graph(i)) else {
                continue;
            };
            let unresolved = match ctx.symbol_at(di, call.at) {
                // a constructor: `Some(x)`, `Wrapper(x)`
                Some(raw) if !raw.ends_with(").") => continue,
                Some(raw)
                    if !package_of(raw).is_some_and(|p| members.contains(p))
                        || Symbol::parse(raw).is_none() =>
                {
                    c.external += 1;
                    None
                }
                Some(raw) if defined.contains(raw) => {
                    c.workspace += 1;
                    None
                }
                Some(raw) => {
                    c.no_definition += 1;
                    if is_derived_std_call(raw, derived_types) {
                        c.no_definition_derived += 1;
                        count_derive(
                            &mut dc,
                            derived_mir.get(&(from, call.at)).copied(),
                            &d.path,
                            call,
                        );
                    }
                    Some("no definition")
                }
                None if d.locals.binary_search(&call.at).is_ok() => {
                    c.local += 1;
                    None
                }
                None => {
                    c.no_symbol += 1;
                    let gate = cfg::CfgExpr::all(syn.cfgs_at(call.at)).eval(&cfg_context);
                    no_symbol_inactive_cfg += usize::from(gate == cfg::Tri::False);
                    no_symbol_unknown_cfg += usize::from(gate == cfg::Tri::Unknown);
                    Some("no symbol")
                }
            };
            c.total += 1;
            if let Some(why) = unresolved {
                report.unresolved_call_sites.push(format!(
                    "{}:{} {} ({why})",
                    d.path,
                    call.at.line + 1,
                    call.name
                ));
            }
        }
    }
    let raw_no_definition_other = c.no_definition.saturating_sub(c.no_definition_derived);
    let derived_remaining = dc.partial + dc.unresolved;
    let remaining_after_derived = c.no_symbol + raw_no_definition_other + derived_remaining;
    report.unresolved_calls = c.no_symbol + c.no_definition;
    report.unresolved_call_ratio = ratio(report.unresolved_calls, c.total);
    report.unresolved_call_breakdown = UnresolvedCallBreakdown {
        raw_no_definition: c.no_definition,
        raw_no_definition_derived: c.no_definition_derived,
        raw_no_definition_other,
        derived_resolved: dc.resolved,
        derived_remaining,
        no_symbol: c.no_symbol,
        no_symbol_inactive_cfg,
        no_symbol_unknown_cfg,
        no_symbol_other: c.no_symbol - no_symbol_inactive_cfg - no_symbol_unknown_cfg,
        remaining_after_derived,
        remaining_after_derived_ratio: ratio(remaining_after_derived, c.total),
    };
    report.call_sites = c;
    report.derived_calls = dc;
}

fn count_derive(dc: &mut DerivedCalls, linked: Option<bool>, path: &str, call: &syntax::Call) {
    dc.total += 1;
    if let Some(linked) = linked {
        dc.resolved += 1;
        dc.linked += usize::from(linked);
    } else {
        dc.unresolved += 1;
        *dc.unresolved_reasons
            .entry("missing_mir_body".into())
            .or_default() += 1;
        dc.unresolved_sites.push(format!(
            "{}:{} {} (missing_mir_body)",
            path,
            call.at.line + 1,
            call.name
        ));
    }
}
