use super::bin_of;
use super::clap_tree::{ClapTree, TopParsers, clap_tree};
use crate::Ctx;
use crate::index::Pos;
use crate::symbol::Symbol;
use std::collections::{HashMap, HashSet};

/// Subcommand variants, clap types and about texts of every package, keyed by (package, name).
struct ClapTables<'s> {
    variants: HashMap<(String, String), Vec<&'s crate::syntax::Variant>>,
    types: HashMap<(String, String), &'s crate::syntax::ClapType>,
    abouts: HashMap<(String, String), String>,
}

/// What an arm of a `match` picks: (doc, arm, words after the binary, description, the variant
/// it picks) for each alternative of an arm that picks a subcommand.
pub(super) struct Pick<'s> {
    pub(super) doc: usize,
    pub(super) arm: &'s crate::syntax::Arm,
    pub(super) words: Vec<String>,
    pub(super) desc: Option<String>,
    pub(super) last: Option<*const crate::syntax::Variant>,
    /// the builder command it names (crate::clap_builder)
    pub(super) node: Option<usize>,
}

/// per arm that picks a subcommand: its alternatives; a flattened variant
/// (`#[command(flatten)]`) adds no name
struct Alt<'v> {
    names: Vec<String>,
    desc: Option<String>,
    picked: Vec<&'v crate::syntax::Variant>,
}

/// An arm that picks subcommands, with its alternatives.
type NamedArm<'s> = (&'s crate::syntax::Arm, Vec<Alt<'s>>);

/// What one document's arms are read against.
struct ArmEnv<'s, 'e> {
    ctx: &'s Ctx<'s>,
    tree: &'e ClapTree,
    /// (document, arm start) of every builder dispatch, which the derive adapter leaves alone
    builder_arms: &'e HashSet<(usize, Pos)>,
    doc: usize,
    bin: String,
}

/// Stage 7a: the clap types, variants and about texts of every document.
fn clap_tables<'s>(ctx: &'s Ctx<'s>) -> ClapTables<'s> {
    let mut variants: HashMap<(String, String), Vec<&crate::syntax::Variant>> = HashMap::new();
    let mut clap_types: HashMap<(String, String), &crate::syntax::ClapType> = HashMap::new();
    let mut abouts: HashMap<(String, String), String> = HashMap::new();
    for doc in 0..ctx.ix.documents.len() {
        let Some(syn) = &ctx.syntax[doc] else {
            continue;
        };
        let pkg = ctx
            .ws
            .package_of(&ctx.ix.documents[doc].path)
            .map(|p| p.name.clone())
            .unwrap_or_default();
        for v in &syn.variants {
            variants
                .entry((pkg.clone(), v.enum_name.clone()))
                .or_default()
                .push(v);
        }
        for t in &syn.clap_types {
            clap_types.entry((pkg.clone(), t.name.clone())).or_insert(t);
        }
        for (n, a) in &syn.abouts {
            abouts
                .entry((pkg.clone(), n.clone()))
                .or_insert_with(|| a.clone());
        }
    }
    ClapTables {
        variants,
        types: clap_types,
        abouts,
    }
}

/// The variant a pattern path names, looked up in the package that owns its enum.
fn variant_lookup<'s>(
    ctx: &Ctx,
    variants: &HashMap<(String, String), Vec<&'s crate::syntax::Variant>>,
    doc: usize,
    pkg: &str,
    p: &crate::syntax::PatPath,
) -> Option<&'s crate::syntax::Variant> {
    let [.., e, v] = p.segs.as_slice() else {
        return None;
    };
    // the enum may be in another package (`uv-cli` for `uv`): the index says which
    let owner = ctx
        .symbol_at(doc, p.at)
        .and_then(Symbol::parse)
        .map(|s| s.package);
    let list = owner
        .as_deref()
        .and_then(|o| variants.get(&(o.to_string(), e.clone())))
        .or_else(|| variants.get(&(pkg.to_string(), e.clone())))?;
    list.iter().find(|x| &x.ident == v).copied()
}

/// Stage 7b: the arms of one document that pick subcommands (not builder dispatches, not tests),
/// without those that only match again on what an outer arm picked.
fn named_arms<'s>(
    env: &ArmEnv<'s, '_>,
    variants: &HashMap<(String, String), Vec<&'s crate::syntax::Variant>>,
    syn: &'s crate::syntax::Syntax,
    pkg: &str,
) -> Vec<NamedArm<'s>> {
    let (ctx, doc, builder_arms) = (env.ctx, env.doc, env.builder_arms);
    let mut named: Vec<NamedArm> = Vec::new();
    for a in &syn.arms {
        // matches in test code check what the parser gives; they run nothing
        if ctx
            .enclosing(doc, a.range.start)
            .is_some_and(|i| !ctx.is_graph(i))
        {
            continue;
        }
        // a builder dispatch: crate::clap_builder names it
        if builder_arms.contains(&(doc, a.range.start)) {
            continue;
        }
        let alts: Vec<Alt> = a
            .alts
            .iter()
            .filter_map(|alt| {
                let picked: Vec<&crate::syntax::Variant> = alt
                    .iter()
                    .filter_map(|p| variant_lookup(ctx, variants, doc, pkg, p))
                    .collect();
                let desc = picked.last()?.doc.clone();
                let names = picked
                    .iter()
                    .filter(|v| !v.flatten)
                    .map(|v| v.name.clone())
                    .collect();
                Some(Alt {
                    names,
                    desc,
                    picked,
                })
            })
            .collect();
        if !alts.is_empty() {
            named.push((a, alts));
        }
    }
    // an arm inside another that matches again on what the outer one picked
    // (`v @ (Cmd::A(_) | Cmd::B(_)) => match v { Cmd::A(x) => … }`) picks nothing new
    let again: Vec<bool> = named
        .iter()
        .map(|(a, alts)| {
            let Some(first) = alts.iter().find_map(|x| x.picked.first()) else {
                return false;
            };
            named.iter().any(|(o, oalts)| {
                o.body.contains(a.range.start)
                    && o.range.start != a.range.start
                    && oalts
                        .iter()
                        .flat_map(|x| &x.picked)
                        .any(|v| std::ptr::eq(*v, *first))
            })
        })
        .collect();
    let mut again = again.into_iter();
    named.retain(|_| !again.next().unwrap_or(false));
    named
}

fn enclosing_commands<'s>(
    a: &crate::syntax::Arm,
    named: &[NamedArm<'s>],
) -> (Vec<String>, Option<Option<&'s crate::syntax::Variant>>) {
    let mut parents: Vec<&(&crate::syntax::Arm, _)> = named
        .iter()
        .filter(|(o, _)| o.body.contains(a.range.start) && o.range.start != a.range.start)
        .collect();
    parents.sort_by_key(|(o, _)| o.range.start);
    // the names the enclosing arms pick, and the first variant they pick: where the path
    // from the top of the command line starts (none when an enclosing arm is a builder's)
    let mut outer: Vec<String> = Vec::new();
    let mut head: Option<Option<&crate::syntax::Variant>> = None;
    for (_, oalts) in parents {
        outer.extend(oalts[0].names.iter().cloned());
        head.get_or_insert(oalts[0].picked.first().copied());
    }
    (outer, head)
}

/// Stage 7c: the commands the arms pick, one per path from the top of the command line.
fn derive_picks<'s>(env: &ArmEnv<'s, '_>, named: &[NamedArm<'s>], picks: &mut Vec<Pick<'s>>) {
    let (tree, doc, bin) = (env.tree, env.doc, &env.bin);
    for (a, alts) in named {
        // the arm that holds further subcommands is not a command of its own
        if named
            .iter()
            .any(|(o, _)| a.body.contains(o.range.start) && o.range.start != a.range.start)
        {
            continue;
        }
        let (outer, head) = enclosing_commands(a, named);
        for Alt {
            names,
            desc,
            picked,
        } in alts
        {
            if names.is_empty() {
                // only a flattened variant: its subcommands are matched elsewhere
                continue;
            }
            // a subcommand that holds subcommands of its own (`daemon` in `daemon run`) is a
            // group: the arm hands its subcommand on
            if picked
                .last()
                .is_some_and(|v| tree.groups.contains(&std::ptr::from_ref(*v)))
            {
                continue;
            }
            let mut tail = outer.clone();
            tail.extend(names.iter().cloned());
            // every path from a `Parser` down to the enum (one per parent when an enum is
            // used under several); without one, the binary and the names the arms give
            let tops = head
                .unwrap_or_else(|| picked.first().copied())
                .and_then(|v| tree.tops(v))
                .filter(|p| !p.is_empty());
            let lists: Vec<Vec<String>> = match tops {
                Some(tops) => {
                    let mut lists: Vec<Vec<String>> = Vec::new();
                    for (top, path) in tops {
                        let mut words = vec![top.clone().unwrap_or_else(|| bin.clone())];
                        words.extend(path.iter().cloned());
                        words.extend(tail.iter().cloned());
                        if !lists.contains(&words) {
                            lists.push(words);
                        }
                    }
                    lists
                }
                None => {
                    let mut words = vec![bin.clone()];
                    words.extend(tail);
                    vec![words]
                }
            };
            for words in lists {
                picks.push(Pick {
                    doc,
                    arm: a,
                    words,
                    desc: desc.clone(),
                    last: picked.last().map(|v| std::ptr::from_ref(*v)),
                    node: None,
                });
            }
        }
    }
}

fn sibling_parsers(tree: &ClapTree, a: &crate::syntax::Arm, named: &[NamedArm]) -> TopParsers {
    let mut parsers: Vec<(Option<String>, Option<String>)> = Vec::new();
    for (o, oalts) in named {
        if o.match_at != a.match_at || !o.pat_some {
            continue;
        }
        for alt in oalts {
            let Some(first) = alt.picked.first() else {
                continue;
            };
            let Some(enum_key) = tree.enum_of.get(&std::ptr::from_ref(*first)) else {
                continue;
            };
            for entry in tree.top_parsers.get(enum_key).into_iter().flatten() {
                if !parsers.contains(entry) {
                    parsers.push(entry.clone());
                }
            }
        }
    }
    parsers
}

/// `None => …` in a match whose sibling `Some(…)` arms pick a top-level `Subcommand` enum:
/// running the CLI without a subcommand (E1). Skip empty/no-op `None` arms with no calls to
/// workspace functions (`None => {}`, `None => Ok(())`).
fn none_picks<'s>(
    env: &ArmEnv<'s, '_>,
    syn: &'s crate::syntax::Syntax,
    named: &[NamedArm<'s>],
    picks: &mut Vec<Pick<'s>>,
) {
    let (ctx, tree, doc, bin) = (env.ctx, env.tree, env.doc, &env.bin);
    let builder_arms = env.builder_arms;
    for a in &syn.arms {
        if !a.pat_none
            || ctx
                .enclosing(doc, a.range.start)
                .is_some_and(|i| !ctx.is_graph(i))
            || builder_arms.contains(&(doc, a.range.start))
            || named
                .iter()
                .any(|(o, _)| o.body.contains(a.range.start) && o.range.start != a.range.start)
        {
            continue;
        }
        let parsers = sibling_parsers(tree, a, named);
        if parsers.is_empty() || ctx.functions_in(doc, a.body).is_empty() {
            continue;
        }
        for (top, about) in parsers {
            picks.push(Pick {
                doc,
                arm: a,
                words: vec![top.unwrap_or_else(|| bin.clone())],
                desc: about,
                last: None,
                node: None,
            });
        }
    }
}

/// Stage 7d: every pick of the derive adapter, document by document.
fn clap_picks<'s>(
    ctx: &'s Ctx<'s>,
    variants: &HashMap<(String, String), Vec<&'s crate::syntax::Variant>>,
    tree: &ClapTree,
    builder_arms: &HashSet<(usize, Pos)>,
) -> Vec<Pick<'s>> {
    let mut picks: Vec<Pick> = Vec::new();
    for doc in 0..ctx.ix.documents.len() {
        let Some(syn) = &ctx.syntax[doc] else {
            continue;
        };
        let file = &ctx.ix.documents[doc].path;
        let pkg = ctx
            .ws
            .package_of(file)
            .map(|p| p.name.clone())
            .unwrap_or_default();
        let env = ArmEnv {
            ctx,
            tree,
            builder_arms,
            doc,
            bin: bin_of(ctx, file),
        };
        let named = named_arms(&env, variants, syn, &pkg);
        derive_picks(&env, &named, &mut picks);
        none_picks(&env, syn, &named, &mut picks);
    }
    picks
}

pub(super) fn collect_picks<'s>(ctx: &'s Ctx<'s>) -> Vec<Pick<'s>> {
    let tables = clap_tables(ctx);
    let tree = clap_tree(&tables.variants, &tables.types);
    let builder = crate::clap_builder::find(ctx, &tables.abouts);
    let mut picks = clap_picks(ctx, &tables.variants, &tree, &builder.arms);
    picks.extend(builder.picks.into_iter().map(|p| Pick {
        doc: p.doc,
        arm: p.arm,
        words: p.words,
        desc: p.desc,
        last: None,
        node: p.node,
    }));
    picks
}
