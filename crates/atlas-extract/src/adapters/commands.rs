use super::handlers::{block_handler, shared_calls};
use super::picks::{Pick, collect_picks};
use super::{CliSubcommand, Found};
use crate::index::Pos;
use crate::symbol::Symbol;
use crate::{Ctx, Site};
use atlas_model::schema::{Command, EdgeKind};
use std::collections::{HashMap, HashSet};

/// a subcommand that has subcommands of its own (`uv pip` for `uv pip install`) is not a
/// command: an arm that picks only it reads its arguments. Length 1 is a top-level `None` arm
/// (the binary itself without a subcommand), not a subcommand group.
/// The same subcommand picked in several matches (one that reads an option, one that runs it)
/// keeps the match that picks the most subcommands.
fn best_picks(picks: &[Pick]) -> Vec<usize> {
    let groups: HashSet<&[String]> = picks
        .iter()
        .flat_map(|p| (2..p.words.len()).map(|n| &p.words[..n]))
        .collect();
    let mut per_match: HashMap<(usize, Pos), usize> = HashMap::new();
    for p in picks {
        *per_match.entry((p.doc, p.arm.match_at)).or_default() += 1;
    }
    type Key<'k> = (
        &'k [String],
        Option<*const crate::syntax::Variant>,
        Option<usize>,
    );
    let mut best: HashMap<Key, usize> = HashMap::new();
    for (k, p) in picks.iter().enumerate() {
        if groups.contains(p.words.as_slice()) {
            continue;
        }
        let size = per_match[&(p.doc, p.arm.match_at)];
        best.entry((p.words.as_slice(), p.last, p.node))
            .and_modify(|b| {
                let q = &picks[*b];
                if size > per_match[&(q.doc, q.arm.match_at)] {
                    *b = k;
                }
            })
            .or_insert(k);
    }
    let mut kept: Vec<usize> = best.into_values().collect();
    kept.sort_unstable();
    kept
}

/// Stage 7f: a name for each kept pick. Two subcommands that get the same name are both kept: the
/// later ones get ` #2`, ` #3` and the report lists them.
fn name_picks(ctx: &Ctx, f: &mut Found, picks: &[Pick], kept: &[usize]) -> HashMap<usize, String> {
    let mut ids: HashMap<usize, String> = HashMap::new();
    let mut same: Vec<(&[String], Vec<usize>)> = Vec::new();
    for &k in kept {
        let words = picks[k].words.as_slice();
        let n = match same.iter_mut().find(|(w, _)| *w == words) {
            Some((_, ks)) => {
                ks.push(k);
                ks.len()
            }
            None => {
                same.push((words, vec![k]));
                1
            }
        };
        let label = words.join(" ");
        ids.insert(
            k,
            if n == 1 {
                label
            } else {
                format!("{label} #{n}")
            },
        );
    }
    for (words, ks) in &same {
        if ks.len() > 1 {
            let at: Vec<String> = ks
                .iter()
                .map(|&k| {
                    let p = &picks[k];
                    format!(
                        "{}:{}",
                        ctx.ix.documents[p.doc].path,
                        p.arm.range.start.line + 1
                    )
                })
                .collect();
            f.report
                .command_collisions
                .push(format!("{} {}", words.join(" "), at.join(" ")));
        }
    }
    ids
}

/// Stage 7g: a CLI command per named pick, rooted at the function its arm hands the work to.
fn cli_commands(ctx: &Ctx, f: &mut Found, picks: &[Pick], ids: &HashMap<usize, String>) {
    let mut shared: HashMap<(usize, Pos), HashSet<usize>> = HashMap::new();
    for (k, p) in picks.iter().enumerate() {
        let Some(id) = ids.get(&k) else {
            continue;
        };
        let (a, doc) = (p.arm, p.doc);
        let file = &ctx.ix.documents[doc].path;
        let label = p.words.join(" ");
        // the function the arm hands the work to
        let first = if !a.stmts.is_empty() {
            let shared = shared
                .entry((doc, a.match_at))
                .or_insert_with(|| shared_calls(ctx, doc, a.match_at));
            block_handler(ctx, doc, a, shared)
        } else if a.inline {
            None
        } else {
            ctx.functions_in(doc, a.body).first().map(|&(_, i)| i)
        };
        let Some(root) = first else {
            f.report
                .inline_handlers
                .push(format!("{id} {file}:{}", a.range.start.line + 1));
            continue;
        };
        if p.words.len() >= 2 {
            f.cli_subcommands.push(CliSubcommand {
                dispatch_fn: ctx.enclosing(doc, a.range.start),
                subcommand: p.words[1..].to_vec(),
                root,
                label: label.clone(),
            });
        }
        f.commands.push(Command {
            id: id.clone(),
            group: "CLI".into(),
            verb: "CLI".into(),
            label,
            root: ctx.ids[root].clone(),
            desc: p.desc.clone().or_else(|| ctx.summary(root)),
            reg: Some(format!("{file}:{}", a.range.start.line + 1)),
        });
        f.report.subcommands += 1;
    }
}

fn parser_fields<'a>(
    ctx: &'a Ctx,
    doc: usize,
    syn: &crate::syntax::Syntax,
    children: &mut HashMap<&'a str, Vec<&'a str>>,
    callbacks: &mut HashMap<&'a str, Vec<usize>>,
) {
    if syn.clap_fields.is_empty() {
        return;
    }
    let owners: HashMap<_, _> = ctx.ix.documents[doc]
        .defs
        .iter()
        .filter(|d| ctx.ix.kind(&d.symbol) == crate::index::Kind::Type)
        .map(|d| (d.at, d.symbol.as_ref()))
        .collect();
    let symbol_at = |&at: &Pos| ctx.symbol_at(doc, at);
    for fields in &syn.clap_fields {
        let Some(&owner) = owners.get(&fields.owner) else {
            continue;
        };
        let nested = fields.children.iter().filter_map(symbol_at);
        children.entry(owner).or_default().extend(nested);
        for &(key, path) in &fields.parsers {
            if let Some(api) = ctx.symbol_at(doc, key).and_then(Symbol::parse)
                && matches!(api.package.as_str(), "clap" | "clap_builder")
                && api.impl_of() == Some(("Arg", None))
                && api.method() == Some("value_parser")
                && let Some(symbol) = ctx.symbol_at(doc, path)
                && let Some(to) = ctx.resolve(symbol, doc, path)
            {
                callbacks.entry(owner).or_default().push(to);
            }
        }
    }
}

/// Resolve containment by type symbol so module-qualified and imported names share an identity.
fn clap_parser_sites(ctx: &Ctx, f: &mut Found) {
    let mut children = HashMap::<&str, Vec<&str>>::new();
    let mut callbacks = HashMap::<&str, Vec<usize>>::new();
    let documents = ctx
        .syntax
        .iter()
        .enumerate()
        .filter_map(|(i, s)| Some((i, s.as_ref()?)));
    for (doc, syn) in documents.clone() {
        parser_fields(ctx, doc, syn, &mut children, &mut callbacks);
    }
    if callbacks.is_empty() {
        return;
    }
    for (doc, syn) in documents {
        for call in &syn.calls {
            if !matches!(
                call.name.as_str(),
                "parse" | "parse_from" | "try_parse" | "try_parse_from"
            ) {
                continue;
            }
            if let Some(qual) = &call.qual
                && let Some(api) = ctx.symbol_at(doc, call.at).and_then(Symbol::parse)
                && matches!(api.package.as_str(), "clap" | "clap_builder")
                && api.owner_type() == Some("Parser")
                && api.method() == Some(call.name.as_str())
                && let Some(from) = ctx.enclosing(doc, call.at)
            {
                let at = match &qual.qself {
                    Some(crate::syntax::TyRaw::Path { at, .. }) => *at,
                    _ => qual.at,
                };
                let mut pending: Vec<_> = ctx.symbol_at(doc, at).into_iter().collect();
                let mut seen = HashSet::new();
                let mut targets = std::collections::BTreeSet::new();
                while let Some(owner) = pending.pop() {
                    if seen.insert(owner) {
                        pending.extend(children.get(owner).into_iter().flatten().copied());
                        targets.extend(callbacks.get(owner).into_iter().flatten().copied());
                    }
                }
                for to in targets {
                    let site = Site {
                        to,
                        kind: EdgeKind::Call,
                        cond: ctx.cond_at(doc, call.at, from),
                        via: Some("clap value_parser".into()),
                        inferred: true,
                        site: None,
                    };
                    f.extra.push((from, site));
                }
            }
        }
    }
}

/// Stage 7: clap subcommand matches (builder) and Subcommand enum variants (derive).
pub(super) fn clap_commands(ctx: &Ctx, f: &mut Found) {
    clap_parser_sites(ctx, f);
    let picks = collect_picks(ctx);
    let kept = best_picks(&picks);
    let ids = name_picks(ctx, f, &picks, &kept);
    cli_commands(ctx, f, &picks, &ids);
}

/// Stage 8: FFI exports.
pub(super) fn export_commands(ctx: &Ctx, f: &mut Found) {
    for doc in 0..ctx.ix.documents.len() {
        let Some(syn) = &ctx.syntax[doc] else {
            continue;
        };
        let file = &ctx.ix.documents[doc].path;
        for e in &syn.exports {
            let Some(i) = ctx.def_at(doc, e.at) else {
                continue;
            };
            f.commands.push(Command {
                id: format!("{} {}", e.verb, e.label),
                group: "FFI".into(),
                verb: e.verb.into(),
                label: e.label.clone(),
                root: ctx.ids[i].clone(),
                desc: ctx.summary(i),
                reg: Some(format!("{file}:{}", e.at.line + 1)),
            });
            f.report.exports += 1;
        }
    }
}
