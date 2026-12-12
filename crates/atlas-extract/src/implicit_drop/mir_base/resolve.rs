use super::*;

pub(super) fn resolve(
    index: &DropIndex,
    lookup: &CalleeLookup<'_, '_>,
    target: Target,
    from: usize,
    path: CalleePath<'_>,
    args: usize,
    formatting: bool,
) -> Option<usize> {
    let callee = path.raw;
    if callee.starts_with("copy ")
        || callee.starts_with("move ")
        || parse_local_id(callee).is_some()
    {
        return None;
    }
    let base = path.base;
    let (owner, name) = split_last_mir_segment(base).unwrap_or(("", base));
    let name = name.strip_prefix("r#").unwrap_or(name);
    let exact = lookup.names.get(&(name, Some(args)));
    let unknown = lookup.names.get(&(name, None));
    if exact.is_none() && unknown.is_none() {
        return None;
    }
    let candidates = exact.into_iter().chain(unknown).flatten().copied();
    let written = qualified(owner);
    let printed_impl = impl_spelling(owner);
    let raw_receiver = written
        .or_else(|| printed_impl.map(|(m, ty)| (ty, m)))
        .map_or(owner, |(recv, _)| recv);
    let receiver = receiver_path(
        raw_receiver
            .strip_prefix('<')
            .and_then(|s| s.strip_suffix('>'))
            .unwrap_or(raw_receiver),
    );
    let trait_path = written.and_then(|(_, tr)| path_base(tr));
    let source = &index.defs[from];
    if written.is_some() && unresolved_receiver(index, source, raw_receiver) {
        return None;
    }
    let query = ReceiverQuery {
        owner,
        written,
        receiver: receiver.as_deref(),
        trait_path: trait_path.as_deref(),
        printed_impl,
        base: &path.normalized,
        target,
        doc: source.doc,
        formatting,
    };
    let mut matches = Matches::default();
    for c in candidates {
        if query.accepts(index, lookup, c) {
            matches.consider(index, lookup, &query, c);
        }
    }
    matches.pick(index, &query)
}

fn unresolved_receiver(index: &DropIndex, source: &Def, raw_receiver: &str) -> bool {
    raw_receiver.starts_with("dyn ")
        || raw_receiver.starts_with('<')
        || index.ctx.syntax[source.doc].as_ref().is_some_and(|s| {
            s.generics.iter().any(|param| {
                param.range.contains(source.at)
                    && param.params.iter().any(|(name, _)| name == raw_receiver)
            })
        })
}

struct ReceiverQuery<'a> {
    owner: &'a str,
    written: Option<(&'a str, &'a str)>,
    receiver: Option<&'a str>,
    trait_path: Option<&'a str>,
    printed_impl: Option<(&'a str, &'a str)>,
    base: &'a str,
    target: Target,
    doc: usize,
    formatting: bool,
}

impl ReceiverQuery<'_> {
    fn accepts(&self, index: &DropIndex, lookup: &CalleeLookup, c: &Candidate) -> bool {
        let Self {
            formatting,
            written,
            target,
            ..
        } = *self;
        if formatting
            && (!c.is_impl
                || c.trait_ty.as_deref().is_none_or(|tr| {
                    !(tr.starts_with("core::fmt::") || tr.starts_with("std::fmt::"))
                }))
        {
            return false;
        }
        // The receiver alone cannot distinguish From<u8> from From<Local>.
        // Keep shortened nominal paths and re-exports eligible.
        if c.workspace_from_arg
            && let Some((_, tr)) = written
            && let Some((_, args)) = parse_mir_type_base_and_args(tr)
            && let [arg] = args.as_slice()
            && ((arg.bytes().all(|c| c.is_ascii_alphanumeric()) && path_base(arg).is_none())
                || arg
                    .split_once("::")
                    .is_some_and(|(root, _)| matches!(root, "std" | "core" | "alloc")))
            && !workspace_type(index, lookup.types, target, arg)
        {
            return false;
        }
        true
    }
}

#[derive(Default)]
struct Matches<'a, 'c> {
    matched: BTreeMap<usize, &'a Candidate<'c>>,
    reexported: BTreeMap<usize, &'a Candidate<'c>>,
    defaults: BTreeSet<usize>,
}

impl<'a, 'c> Matches<'a, 'c> {
    fn consider(
        &mut self,
        index: &DropIndex,
        lookup: &CalleeLookup,
        q: &ReceiverQuery,
        c: &'a Candidate<'c>,
    ) {
        let ReceiverQuery {
            trait_path,
            receiver,
            printed_impl,
            target,
            written,
            base,
            owner,
            doc,
            ..
        } = *q;
        let matches_trait = |tr: &str| {
            trait_path.is_some_and(|t| {
                matches_trait_path(tr, t)
                    && (t.contains("::")
                        || target.0 == c.owner.0
                        || c.workspace_trait
                            .is_none_or(|symbol| lookup.trait_refs[doc].contains(symbol)))
            })
        };
        let matches = match (&c.self_ty, &c.trait_ty, written) {
            (Some(ty), Some(tr), Some(_)) => receiver.is_some_and(|r| {
                if !matches_trait(tr) {
                    return false;
                }
                let direct = matches_receiver(ty, r);
                if !direct
                    && c.facades.iter().any(|(facade, prefix)| {
                        index.impl_visible(target, *facade)
                            && r.strip_prefix(prefix)
                                .is_some_and(|path| matches_path(ty, path))
                    })
                {
                    self.reexported.insert(c.def, c);
                }
                direct
            }),
            (Some(ty), None, None) => {
                receiver.is_some_and(|r| matches_receiver(ty, r))
                    && printed_impl.is_none_or(|(module, _)| {
                        module.is_empty() || matches_path(&c.path[..c.module_end], module)
                    })
            }
            (None, Some(tr), Some(_)) if !c.is_impl => {
                if matches_trait(tr)
                    && receiver
                        .as_ref()
                        .is_some_and(|ty| workspace_type(index, lookup.types, target, ty))
                {
                    self.defaults.insert(c.def);
                }
                false
            }
            (None, _, None) if !c.is_impl => {
                matches_path(&c.path, base)
                    || (!owner.is_empty()
                        && c.lexical_path
                            .as_deref()
                            .is_some_and(|p| matches_path(p, base)))
            }
            _ => false,
        };
        if matches {
            self.matched.insert(c.def, c);
        }
    }

    fn pick(self, index: &DropIndex, q: &ReceiverQuery) -> Option<usize> {
        let ReceiverQuery {
            target,
            written,
            base,
            owner,
            formatting,
            ..
        } = *q;
        let Self {
            mut matched,
            reexported,
            defaults,
        } = self;
        // Use the re-export spelling only for the trait-argument tie-break.
        if matched.is_empty() && defaults.is_empty() && (formatting || reexported.len() > 1) {
            matched = reexported;
        }
        if matched.len() <= 1 {
            return matched
                .into_keys()
                .next()
                .or_else(|| unique(defaults.into_iter()));
        }
        if written.is_none() && !owner.is_empty() {
            return unique(matched.values().filter_map(|c| {
                let (_, path) = c.path.split_once("::")?;
                (c.owner == target && path == base).then_some(c.def)
            }));
        }
        let (_, printed) = written?;
        pick_by_trait(index, &matched, printed)
    }
}

fn pick_by_trait(
    index: &DropIndex,
    matched: &BTreeMap<usize, &Candidate>,
    printed: &str,
) -> Option<usize> {
    let args = trait_arg_key(printed)?;
    let first = matched.values().next()?;
    let (self_ty, _) = index.defs[first.def].sym.impl_of()?;
    let mut picked = None;
    for c in matched.values() {
        let d = &index.defs[c.def];
        if c.self_ty != first.self_ty
            || c.trait_ty != first.trait_ty
            || d.sym.impl_of().map(|(ty, _)| ty) != Some(self_ty)
        {
            return None;
        }
        let (_, info) = innermost_impl(index.ctx, d.doc, d.at)?;
        if trait_arg_key(info.trait_spelling.as_deref()?)? == args
            && picked.replace(c.def).is_some()
        {
            return None;
        }
    }
    picked
}

fn workspace_type(
    index: &DropIndex,
    paths: &TypePathsByName<'_>,
    target: Target,
    ty: &str,
) -> bool {
    let name = ty.rsplit("::").next().unwrap_or(ty);
    paths
        .get(name)
        .into_iter()
        .flatten()
        .any(|&(pkg, path, entries)| {
            let package = index.ctx.ws.packages[pkg].name.replace('-', "_");
            (matches_path(path, ty) || matches_path(&format!("{package}::{path}"), ty))
                && entries.iter().any(|(ti, _)| {
                    ti.map_or(pkg == target.0, |t| index.impl_visible(target, (pkg, t)))
                })
        })
}
