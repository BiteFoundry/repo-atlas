use super::*;

// Rustc can print the defining crate's name after the facade, even when the
// public extern crate declaration has an alias used by all source references.
fn crate_reexports(ctx: &Ctx) -> HashSet<(Target, Target)> {
    let mut routes = HashSet::new();
    for (di, doc) in ctx.ix.documents.iter().enumerate() {
        let Some(facade) = ctx.target_of_doc(di) else {
            continue;
        };
        let package = &ctx.ws.packages[facade.0];
        let root = &package.targets[facade.1];
        let Some(deps) = package.deps.as_ref() else {
            continue;
        };
        if deps.is_empty() || root.src_path != doc.path {
            continue;
        }
        // only a file with an `extern crate` item has one to re-export
        let Some(text) = ctx.texts[di].as_deref().filter(|t| t.contains("extern")) else {
            continue;
        };
        if let Ok(file) = syn::parse_file(text) {
            for item in file.items {
                let syn::Item::ExternCrate(export) = item else {
                    continue;
                };
                if !matches!(export.vis, syn::Visibility::Public(_)) {
                    continue;
                }
                add_reexports(ctx, facade, deps, &export, &mut routes);
            }
        }
        proc_macro2::extra::invalidate_current_thread_spans();
    }
    routes
}

fn add_reexports(
    ctx: &Ctx,
    facade: Target,
    deps: &[String],
    export: &syn::ItemExternCrate,
    routes: &mut HashSet<(Target, Target)>,
) {
    let package = &ctx.ws.packages[facade.0];
    for (pkg, origin) in ctx.ws.packages.iter().enumerate() {
        if !deps.contains(&origin.name) {
            continue;
        }
        for (ti, lib) in origin.targets.iter().enumerate() {
            if lib.kind.iter().any(|k| LIB_KINDS.contains(&k.as_str()))
                && package.dep_edges.as_ref().map_or_else(
                    || export.ident == lib.name.replace('-', "_"),
                    |edges| {
                        edges.iter().any(|edge| {
                            edge.kind == DepKind::Normal
                                && edge.package == origin.name
                                && export.ident
                                    == edge.rename.as_ref().unwrap_or(&lib.name).replace('-', "_")
                        })
                    },
                )
            {
                routes.insert((facade, (pkg, ti)));
            }
        }
    }
}

fn self_path(ctx: &Ctx, d: &Def, ty: &TyRaw, spelling: &str) -> Option<String> {
    match ty {
        TyRaw::Path { at, .. } => owner_path(ctx, d, *at),
        TyRaw::Ref(inner) => {
            let (borrow, rest) = receiver_borrow(spelling);
            let path = self_path(ctx, d, inner, rest)?;
            Some(format!("{borrow}{path}"))
        }
        _ => None,
    }
}

fn candidate_types<'a>(
    ctx: &Ctx<'a>,
    index: &DropIndex,
    d: &'a Def,
    impl_of: Option<(&str, Option<&str>)>,
) -> (Option<String>, Option<String>, Option<&'a str>, bool) {
    let info = impl_of.and_then(|_| innermost_impl(ctx, d.doc, d.at).map(|(_, info)| info));
    let self_ty = impl_of.and_then(|(ty, _)| {
        info.and_then(|im| self_path(ctx, d, &im.self_ty, ty))
            .or_else(|| receiver_path(ty))
    });
    let trait_symbol = info
        .and_then(|info| info.trait_.as_ref())
        .and_then(|(_, at)| ctx.symbol_at(d.doc, *at))
        .or_else(|| {
            ctx.ix
                .is_trait_method(&d.symbol)
                .then(|| &d.symbol[..=d.symbol.rfind('#').unwrap()])
        });
    let trait_def = trait_symbol.and_then(Symbol::parse);
    let workspace_trait = trait_symbol.filter(|_| {
        trait_def
            .as_ref()
            .is_some_and(|sym| index.members.contains(sym.package.as_str()))
    });
    let trait_ty = trait_def
        .map(|sym| sym.path())
        .or_else(|| impl_of.and_then(|(_, tr)| tr.and_then(path_base)));
    let workspace_from_arg = trait_ty.as_deref() == Some("core::convert::From")
        && info.is_some_and(|im| workspace_argument(index, d, im));
    (self_ty, trait_ty, workspace_trait, workspace_from_arg)
}

pub(super) fn candidates<'a>(
    ctx: &Ctx<'a>,
    index: &DropIndex,
    compiled: &HashMap<usize, HashSet<Target>>,
) -> HashMap<String, Vec<Candidate<'a>>> {
    let mut result = HashMap::<String, Vec<Candidate<'a>>>::new();
    let reexports = crate_reexports(ctx);
    for (&i, targets) in compiled {
        let d = &ctx.defs[i];
        let Some(name) = d.sym.method() else { continue };
        let impl_of = d.sym.impl_of();
        let (self_ty, trait_ty, workspace_trait, workspace_from_arg) =
            candidate_types(ctx, index, d, impl_of);
        let path = d.sym.crate_path();
        let module_len = path.len() - d.sym.item_path().len();
        let lexical_path = (impl_of.is_none() && d.sym.owner_type().is_none())
            .then(|| lexical_path(ctx, i))
            .filter(|lexical| lexical != &path);
        let arity = ctx.syntax[d.doc]
            .as_ref()
            .and_then(|syn| syn.fn_sig_at(d.at))
            .map(|sig| sig.inputs.len());
        for &owner in targets {
            let crate_name = index.ctx.ws.packages[owner.0].targets[owner.1]
                .name
                .replace('-', "_");
            let self_ty = self_ty
                .as_deref()
                .map(|ty| owner_type(index, owner, &crate_name, ty));
            let defines_self = self_ty
                .as_deref()
                .and_then(|ty| ty.split_once("::"))
                .is_some_and(|(root, _)| root == crate_name);
            let facades = reexports
                .iter()
                .filter(|&&(_, origin)| origin == owner && defines_self && trait_ty.is_some())
                .map(|&(facade @ (pkg, target), _)| {
                    let name = ctx.ws.packages[pkg].targets[target].name.replace('-', "_");
                    (facade, format!("{name}::{crate_name}::"))
                })
                .collect();
            result.entry(name.to_string()).or_default().push(Candidate {
                def: i,
                owner,
                arity,
                module_end: crate_name.len() + module_len,
                path: format!("{crate_name}::{path}"),
                lexical_path: lexical_path.as_ref().map(|p| format!("{crate_name}::{p}")),
                self_ty,
                facades,
                trait_ty: trait_ty.clone(),
                workspace_trait,
                workspace_from_arg,
                is_impl: impl_of.is_some(),
            });
        }
    }
    result
}

fn workspace_argument(index: &DropIndex, d: &Def, im: &ImplInfo) -> bool {
    let ctx = index.ctx;
    match im.trait_args.as_slice() {
        [TyRaw::Path { at, .. }] => ctx.symbol_at(d.doc, *at).is_some_and(|sym| {
            index.type_def_count.contains_key(&TypeId {
                sym: sym.into(),
                local_scope: None,
            })
        }),
        _ => false,
    }
}

fn owner_type(index: &DropIndex, owner: Target, crate_name: &str, ty: &str) -> String {
    let ctx = index.ctx;
    let (borrow, path) = receiver_borrow(ty);
    let package = &ctx.ws.packages[owner.0].name;
    let package_prefix = package.replace('-', "_");
    if let Some(rest) = path
        .strip_prefix("crate::")
        .or_else(|| path.strip_prefix(&format!("{package_prefix}::")))
    {
        format!("{borrow}{crate_name}::{rest}")
    } else if !path.contains("::")
        && index
            .type_by_path
            .contains_key(&(owner.0, path.to_string()))
    {
        format!("{borrow}{crate_name}::{path}")
    } else {
        ty.to_owned()
    }
}
