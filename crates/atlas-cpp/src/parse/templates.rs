use super::arguments::{filter_overloads, takes};
use super::calls::overload_set;
use super::dependent::{TYPE_DEPTH, is_const_object, is_type_param};
use super::{
    ParamTypeSource, TemplateForward, TemplateInfo, TemplateMemberCall, Walker, class_of,
    first_child, member_name, origin,
};
use crate::sfinae;
use clang::{Entity, EntityKind, EntityVisitResult};
use std::rc::Rc;

impl<'tu> Walker<'_, 'tu> {
    /// Collects and caches type-parameter receiver member calls and template forwarding calls in
    /// template definition `def`.
    pub(super) fn template_info(&mut self, def: Entity<'tu>, usr: &str) -> Rc<TemplateInfo<'tu>> {
        if let Some(cached) = self.template_infos.get(usr) {
            return Rc::clone(cached);
        }
        let fn_tps = type_parameter_names(def);
        let cls_tps = def
            .get_semantic_parent()
            .filter(|p| {
                matches!(
                    p.get_kind(),
                    EntityKind::ClassTemplate | EntityKind::ClassTemplatePartialSpecialization
                )
            })
            .map(type_parameter_names)
            .unwrap_or_default();
        let lookup_tp = |name: &str| -> Option<ParamTypeSource> {
            fn_tps
                .iter()
                .position(|n| n == name)
                .map(ParamTypeSource::FnTp)
                .or_else(|| {
                    cls_tps
                        .iter()
                        .position(|n| n == name)
                        .map(ParamTypeSource::ClsTp)
                })
        };
        let parms: Vec<Entity<'tu>> = def
            .get_children()
            .into_iter()
            .filter(|c| c.get_kind() == EntityKind::ParmDecl)
            .collect();
        let param_sources: Vec<Option<ParamTypeSource>> = parms
            .iter()
            .map(|p| {
                p.get_type()
                    .and_then(peel_type_param_name)
                    .and_then(|n| lookup_tp(&n))
            })
            .collect();

        let mut call_exprs: Vec<Entity<'tu>> = Vec::new();
        def.visit_children(|c, _| {
            if c.get_kind() == EntityKind::CallExpr {
                call_exprs.push(c);
            }
            EntityVisitResult::Recurse
        });
        let mut info = TemplateInfo {
            fn_tp_count: fn_tps.len(),
            cls_tp_count: cls_tps.len(),
            param_sources,
            ..TemplateInfo::default()
        };
        for c in call_exprs {
            self.template_call(c, usr, &parms, &lookup_tp, &mut info);
        }
        let info = Rc::new(info);
        self.template_infos
            .insert(usr.to_string(), Rc::clone(&info));
        info
    }

    fn template_call(
        &mut self,
        c: Entity<'tu>,
        usr: &str,
        parms: &[Entity<'tu>],
        lookup_tp: &impl Fn(&str) -> Option<ParamTypeSource>,
        info: &mut TemplateInfo<'tu>,
    ) {
        let callee = first_child(&c);
        let nargs = call_nargs(&c, callee.as_ref());
        // A callable parameter called (`f(x)`): its class's call operator.
        if let Some(p) = c.get_reference() {
            if p.get_kind() == EntityKind::ParmDecl
                && let Some(t) = p.get_type().filter(|&t| is_type_param(t))
            {
                info.member_calls.push(TemplateMemberCall {
                    source: peel_type_param_name(t).and_then(|n| lookup_tp(&n)),
                    arg_idx: parms.iter().position(|q| *q == p),
                    method: "operator()".into(),
                    nargs,
                    constant: is_const_object(t),
                    by_ref_or_ptr: false,
                    static_only: false,
                });
            }
            return;
        }
        // `T::make()`: a static method of the class bound to `T`.
        if let Some(k) = callee.filter(|k| k.get_kind() == EntityKind::DeclRefExpr)
            && let Some(t) = (k.get_children().into_iter())
                .find(|t| t.get_kind() == EntityKind::TypeRef)
                .and_then(|t| t.get_type())
                .filter(|&t| is_type_param(t))
            && let Some(source) = peel_type_param_name(t).and_then(|n| lookup_tp(&n))
            && let Some(method) = sfinae::tokens(&k).last().cloned()
        {
            info.member_calls.push(TemplateMemberCall {
                source: Some(source),
                arg_idx: None,
                method,
                nargs,
                constant: false,
                by_ref_or_ptr: false,
                static_only: true,
            });
            return;
        }
        // Dependent member call on a template type parameter (`h.process()`, `p->f()`),
        // or through a `std::unique_ptr<T>` / `std::shared_ptr<T>` (`p->work()`).
        if let Some(mref) = callee.filter(|k| k.get_kind() == EntityKind::MemberRefExpr) {
            info.member_calls
                .extend(template_member(mref, nargs, parms, lookup_tp));
            return;
        }
        self.template_forwards(c, callee, nargs, usr, lookup_tp, &mut info.forwards);
    }

    /// A dependent call forwarding a template type parameter to another repo template
    /// function (`inner(h)`).
    fn template_forwards(
        &mut self,
        c: Entity<'tu>,
        callee: Option<Entity<'tu>>,
        nargs: usize,
        usr: &str,
        lookup_tp: &impl Fn(&str) -> Option<ParamTypeSource>,
        forwards: &mut Vec<TemplateForward<'tu>>,
    ) {
        let Some(mut candidates) = callee.as_ref().and_then(overload_set) else {
            return;
        };
        let args = c.get_arguments().unwrap_or_default();
        let arg_sources: Vec<Option<ParamTypeSource>> = args
            .iter()
            .map(|a| {
                a.get_type()
                    .and_then(peel_type_param_name)
                    .and_then(|n| lookup_tp(&n))
            })
            .collect();
        if arg_sources.iter().all(Option::is_none) {
            return;
        }
        filter_overloads(&mut candidates, &c, callee.as_ref());
        for cand in candidates {
            let cand = origin(cand);
            if cand.get_kind() == EntityKind::FunctionTemplate
                && self.in_repo(&cand)
                && takes(&cand, nargs)
                && let Some(cu) = cand.get_usr()
                && cu.0 != usr
            {
                forwards.push(TemplateForward {
                    callee: cand,
                    callee_usr: cu.0,
                    arg_sources: arg_sources.clone(),
                });
            }
        }
    }
}

fn type_parameter_names(def: Entity) -> Vec<String> {
    def.get_children()
        .into_iter()
        .filter(|c| c.get_kind() == EntityKind::TemplateTypeParameter)
        .map(|c| c.get_name().unwrap_or_default())
        .collect()
}

fn template_member(
    mref: Entity,
    nargs: usize,
    parms: &[Entity],
    lookup_tp: &impl Fn(&str) -> Option<ParamTypeSource>,
) -> Option<TemplateMemberCall> {
    let base = *mref.get_children().first()?;
    let ty = base.get_type()?;
    let (t, held) = (class_of(ty).is_none() && is_type_param(ty))
        .then_some((ty, false))
        .or_else(|| Some((smart_param(ty, &mref)?, true)))?;
    let method = member_name(&mref)?;

    let source = peel_type_param_name(t).and_then(|n| lookup_tp(&n));
    let arg_idx = base_param_index(&base, parms).filter(|_| !held);
    if source.is_some() || arg_idx.is_some() {
        Some(TemplateMemberCall {
            source,
            arg_idx,
            method,
            nargs,
            constant: is_const_object(t),
            by_ref_or_ptr: held || base_is_ref_or_ptr(&base, t),
            static_only: false,
        })
    } else {
        None
    }
}

pub(super) fn call_nargs(c: &Entity, callee: Option<&Entity>) -> usize {
    c.get_arguments().map_or_else(
        || {
            let kids = c.get_children();
            let skip = usize::from(callee.is_some_and(|k| k.is_expression()));
            kids.iter().skip(skip).filter(|k| k.is_expression()).count()
        },
        |a| a.len(),
    )
}

/// `T` of a dependent `std::unique_ptr<T>` / `std::shared_ptr<T>` called through by `->`.
fn smart_param<'tu>(t: clang::Type<'tu>, mref: &Entity) -> Option<clang::Type<'tu>> {
    let tokens = sfinae::tokens(mref);
    let arrow = tokens.len() >= 2 && tokens[tokens.len() - 2] == "->";
    let smart = matches!(
        crate::indirect::std_class(t).as_deref(),
        Some("unique_ptr" | "shared_ptr")
    );
    let arg = t.get_template_argument_types()?.into_iter().next()??;
    (arrow && smart && is_type_param(arg)).then_some(arg)
}

/// The template type parameter name peeled from a dependent type (`const Handler&` -> `"Handler"`).
pub(crate) fn peel_type_param_name(mut t: clang::Type) -> Option<String> {
    use clang::TypeKind as K;
    for _ in 0..TYPE_DEPTH {
        match t.get_kind() {
            K::Pointer | K::LValueReference | K::RValueReference => {
                t = t.get_pointee_type()?;
            }
            K::Unexposed | K::Dependent => {
                if t.get_declaration().is_some() {
                    return None;
                }
                let raw = t.get_display_name();
                let ident = raw.split_whitespace().find(|w| {
                    !matches!(*w, "const" | "volatile" | "typename" | "struct" | "class")
                })?;
                let ident = ident.trim_end_matches(['&', '*']);
                if !ident.is_empty()
                    && ident.chars().all(|c| c.is_alphanumeric() || c == '_')
                    && ident.chars().next().is_some_and(|c| !c.is_ascii_digit())
                {
                    return Some(ident.to_string());
                }
                return None;
            }
            _ => return None,
        }
    }
    None
}

fn base_param_index(base: &Entity, parms: &[Entity]) -> Option<usize> {
    let mut cur = *base;
    for _ in 0..4 {
        if !matches!(
            cur.get_kind(),
            EntityKind::UnexposedExpr | EntityKind::ParenExpr
        ) {
            break;
        }
        match first_child(&cur) {
            Some(next) => cur = next,
            None => break,
        }
    }
    if cur.get_kind() != EntityKind::DeclRefExpr {
        return None;
    }
    let r = cur.get_reference()?;
    if r.get_kind() != EntityKind::ParmDecl {
        return None;
    }
    parms.iter().position(|p| p == &r)
}

fn base_is_ref_or_ptr(base: &Entity, t: clang::Type) -> bool {
    use clang::TypeKind as K;
    if matches!(
        t.get_kind(),
        K::Pointer | K::LValueReference | K::RValueReference
    ) {
        return true;
    }
    let mut cur = *base;
    for _ in 0..4 {
        if !matches!(
            cur.get_kind(),
            EntityKind::UnexposedExpr | EntityKind::ParenExpr
        ) {
            break;
        }
        match first_child(&cur) {
            Some(next) => cur = next,
            None => break,
        }
    }
    if matches!(
        cur.get_kind(),
        EntityKind::DeclRefExpr | EntityKind::MemberRefExpr
    ) && let Some(r) = cur.get_reference()
        && let Some(rt) = r.get_type()
    {
        return matches!(
            rt.get_kind(),
            K::Pointer | K::LValueReference | K::RValueReference
        );
    }
    false
}
