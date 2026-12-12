use super::*;

/// A type as written; `pos` turns a span into a position.
fn trait_bound(bound: &syn::TypeParamBound, pos: &dyn Fn(Span) -> Pos) -> Option<TraitBound> {
    let syn::TypeParamBound::Trait(t) = bound else {
        return None;
    };
    let segment = t.path.segments.last()?;
    Some(TraitBound {
        at: pos(segment.ident.span()),
        args: type_args(&segment.arguments, pos),
    })
}

fn ty_raw(t: &syn::Type, pos: &dyn Fn(Span) -> Pos) -> TyRaw {
    match t {
        syn::Type::Path(p) => {
            let segs = &p.path.segments;
            let (Some(first), Some(last)) = (segs.first(), segs.last()) else {
                return TyRaw::Other;
            };
            TyRaw::Path {
                first: first.ident.to_string(),
                name: last.ident.to_string(),
                segs: segs.len(),
                args: type_args(&last.arguments, pos),
                at: pos(last.ident.span()),
                qself: p.qself.is_some(),
            }
        }
        syn::Type::Reference(r) => TyRaw::Ref(Box::new(ty_raw(&r.elem, pos))),
        syn::Type::Ptr(r) => TyRaw::Ref(Box::new(ty_raw(&r.elem, pos))),
        syn::Type::Paren(p) => ty_raw(&p.elem, pos),
        syn::Type::Group(g) => ty_raw(&g.elem, pos),
        syn::Type::Tuple(t) => TyRaw::Tuple(t.elems.iter().map(|e| ty_raw(e, pos)).collect()),
        syn::Type::Slice(s) => TyRaw::Slice(Box::new(ty_raw(&s.elem, pos))),
        syn::Type::Array(a) => {
            let len = match &a.len {
                syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Int(n),
                    ..
                }) => n.base10_parse::<usize>().ok(),
                _ => None,
            };
            TyRaw::Array(Box::new(ty_raw(&a.elem, pos)), len)
        }
        syn::Type::TraitObject(t) => TyRaw::Dyn(
            t.bounds
                .iter()
                .filter_map(|b| trait_bound(b, pos))
                .collect(),
        ),
        syn::Type::ImplTrait(i) => TyRaw::Impl(pos(i.impl_token.span)),
        _ => TyRaw::Other,
    }
}

/// The type arguments in `<…>` (lifetimes, constants and `Item = T` bindings left out).
fn type_args(a: &syn::PathArguments, pos: &dyn Fn(Span) -> Pos) -> Vec<TyRaw> {
    match a {
        syn::PathArguments::AngleBracketed(a) => a
            .args
            .iter()
            .filter_map(|g| match g {
                syn::GenericArgument::Type(t) => Some(ty_raw(t, pos)),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// A type in the text rust-analyzer writes in a signature (`IdData<Arc<TaskStats, Global>>`).
/// Positions in it mean nothing.
pub fn parse_type(text: &str) -> Option<TyRaw> {
    thread_local! {
        // the same few signature types come back again and again; the answer depends on the text
        // alone (and each parse would keep a copy of the text in proc-macro2's span table)
        static SEEN: std::cell::RefCell<HashMap<String, Option<TyRaw>>> =
            std::cell::RefCell::new(HashMap::new());
    }
    if let Some(t) = SEEN.with(|s| s.borrow().get(text).cloned()) {
        return t;
    }
    let t = syn::parse_str::<syn::Type>(text)
        .ok()
        .map(|t| ty_raw(&t, &|_| Pos { line: 0, col: 0 }));
    SEEN.with(|s| s.borrow_mut().insert(text.to_string(), t.clone()));
    t
}

impl Walker<'_> {
    /// A type as written (see [`TyRaw`]).
    pub(super) fn ty(&self, t: &syn::Type) -> TyRaw {
        ty_raw(t, &|s| self.pos(s.start()))
    }

    pub(super) fn type_args(&self, a: &syn::PathArguments) -> Vec<TyRaw> {
        type_args(a, &|s| self.pos(s.start()))
    }

    pub(super) fn type_params(&self, g: &syn::Generics) -> Vec<(String, Pos)> {
        g.type_params()
            .map(|p| (p.ident.to_string(), self.pos(p.ident.span().start())))
            .collect()
    }

    pub(super) fn generic_owner(&mut self, whole: Span, g: &syn::Generics) {
        let range = self.range(whole);
        let params = self.type_params(g);
        let const_params = g.const_params().map(|p| p.ident.to_string()).collect();
        let mut trait_bounds = Vec::new();
        let mut add_bounds = |name: String,
                              bounds: &syn::punctuated::Punctuated<
            syn::TypeParamBound,
            syn::Token![+],
        >| {
            trait_bounds.extend(bounds.iter().filter_map(|b| {
                trait_bound(b, &|s| self.pos(s.start())).map(|b| (name.clone(), b))
            }));
        };
        for p in g.type_params() {
            add_bounds(p.ident.to_string(), &p.bounds);
        }
        if let Some(clause) = &g.where_clause {
            for predicate in &clause.predicates {
                if let syn::WherePredicate::Type(t) = predicate
                    && let syn::Type::Path(p) = &t.bounded_ty
                    && let Some(ident) = p.path.get_ident()
                {
                    add_bounds(ident.to_string(), &t.bounds);
                }
            }
        }
        self.out.generics.push(GenericOwner {
            range,
            params,
            const_params,
            trait_bounds,
        });
    }

    pub(super) fn fn_sig(&mut self, sig: &syn::Signature, body: Option<&syn::Block>) {
        let inputs = sig
            .inputs
            .iter()
            .map(|a| match a {
                syn::FnArg::Receiver(r) => FnInput {
                    at: Some(self.pos(r.self_token.span.start())),
                    ty: self.ty(&r.ty),
                    is_self: true,
                },
                syn::FnArg::Typed(t) => FnInput {
                    at: match &*t.pat {
                        syn::Pat::Ident(i) => Some(self.pos(i.ident.span().start())),
                        _ => None,
                    },
                    ty: self.ty(&t.ty),
                    is_self: false,
                },
            })
            .collect();
        let output = match &sig.output {
            syn::ReturnType::Default => None,
            syn::ReturnType::Type(_, t) => Some(self.ty(t)),
        };
        let generics = self.type_params(&sig.generics);
        let returned_param = body.and_then(|block| {
            let [syn::Stmt::Expr(expr, semi)] = &block.stmts[..] else { return None };
            let returned = match expr {
                syn::Expr::Return(ret) => ret.expr.as_deref()?,
                _ if semi.is_none() => expr,
                _ => return None,
            };
            let name = plain_ident(returned)?;
            sig.inputs.iter().position(|arg| match arg {
                syn::FnArg::Typed(t) => matches!(&*t.pat, syn::Pat::Ident(p) if p.subpat.is_none() && p.by_ref.is_none() && p.ident == name),
                syn::FnArg::Receiver(_) => name == "self",
            })
        });
        self.out.fn_sigs.push(FnSig {
            returned_param,
            at: self.pos(sig.ident.span().start()),
            inputs,
            output,
            generics,
        });
    }

    pub(super) fn signature(&mut self, ident: &syn::Ident, sig: &syn::Signature) {
        let text = one_line(&self.text(sig.span()));
        self.out
            .signatures
            .push((self.pos(ident.span().start()), text));
    }

    pub(super) fn fn_item(&mut self, ident: &syn::Ident, whole: Span) {
        let r = self.range(whole);
        self.out.fn_items.push((self.pos(ident.span().start()), r));
    }
}
