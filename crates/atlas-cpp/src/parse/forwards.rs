use super::decls::has_body;
use super::dependent::{is_const_object, members};
use super::{
    At, ParamTypeSource, TemplateBinding, TemplateInfo, TemplateStep, TemplateTarget, Walker,
    class_of, is_function, origin,
};
use clang::{Entity, TemplateArgument};
use std::collections::HashSet;

#[derive(Debug, Clone)]
struct BoundClass<'tu> {
    class: Entity<'tu>,
    usr: String,
    constant: bool,
}

struct Bindings<'tu> {
    function: Vec<Option<BoundClass<'tu>>>,
    class: Vec<Option<BoundClass<'tu>>>,
}

struct ForwardSearch {
    visited: HashSet<(String, String)>,
    steps: Vec<TemplateStep>,
}

impl<'tu> Bindings<'tu> {
    fn specialized(r_spec: Entity<'tu>, info: &TemplateInfo) -> Self {
        // 1. Primary: template arguments exposed on the specialized cursor before `origin`.
        let mut fn_bindings: Vec<Option<BoundClass<'tu>>> = vec![None; info.fn_tp_count];
        if let Some(targs) = r_spec.get_template_arguments() {
            for (i, ta) in targs.into_iter().enumerate() {
                if i >= fn_bindings.len() {
                    break;
                }
                if let TemplateArgument::Type(ty) = ta
                    && let Some(bound) = bound_class_of(ty)
                {
                    fn_bindings[i] = Some(bound);
                }
            }
        }
        // 2. Class template arguments when calling a method of a specialized class template.
        let mut cls_bindings: Vec<Option<BoundClass<'tu>>> = vec![None; info.cls_tp_count];
        if info.cls_tp_count > 0
            && let Some(parent) = r_spec.get_semantic_parent()
            && origin(parent) != parent
            && let Some(targs) = parent
                .get_type()
                .and_then(|t| t.get_template_argument_types())
        {
            for (i, ty) in targs.into_iter().enumerate() {
                if i >= cls_bindings.len() {
                    break;
                }
                if let Some(bound) = ty.and_then(bound_class_of) {
                    cls_bindings[i] = Some(bound);
                }
            }
        }
        Self {
            function: fn_bindings,
            class: cls_bindings,
        }
    }

    fn bind_parameters(&mut self, info: &TemplateInfo, arg_bindings: &[Option<BoundClass<'tu>>]) {
        for (arg_idx, src) in info.param_sources.iter().enumerate() {
            let Some(src) = *src else { continue };
            let Some(bound) = arg_bindings.get(arg_idx).and_then(|b| b.as_ref()) else {
                continue;
            };
            match src {
                ParamTypeSource::FnTp(i)
                    if i < self.function.len() && self.function[i].is_none() =>
                {
                    self.function[i] = Some(bound.clone());
                }
                ParamTypeSource::ClsTp(i) if i < self.class.len() && self.class[i].is_none() => {
                    self.class[i] = Some(bound.clone());
                }
                _ => {}
            }
        }
    }

    fn get(&self, source: ParamTypeSource) -> Option<&BoundClass<'tu>> {
        match source {
            ParamTypeSource::FnTp(i) => self.function.get(i)?.as_ref(),
            ParamTypeSource::ClsTp(i) => self.class.get(i)?.as_ref(),
        }
    }

    fn key(&self, arg_bindings: &[Option<BoundClass>], info: &TemplateInfo) -> String {
        let mut parts = Vec::new();
        for (i, b) in self.function.iter().enumerate() {
            let val = b.as_ref().map_or("_", |x| x.usr.as_str());
            let cv = if b.as_ref().is_some_and(|x| x.constant) {
                ":const"
            } else {
                ""
            };
            parts.push(format!("f{i}={val}{cv}"));
        }
        for (i, b) in self.class.iter().enumerate() {
            let val = b.as_ref().map_or("_", |x| x.usr.as_str());
            let cv = if b.as_ref().is_some_and(|x| x.constant) {
                ":const"
            } else {
                ""
            };
            parts.push(format!("c{i}={val}{cv}"));
        }
        if parts.is_empty() || info.member_calls.iter().any(|m| m.source.is_none()) {
            for (i, b) in arg_bindings.iter().enumerate() {
                let val = b.as_ref().map_or("_", |x| x.usr.as_str());
                parts.push(format!("a{i}={val}"));
            }
        }
        parts.join(",")
    }
}

fn argument_bindings<'tu>(c: &Entity<'tu>, r_spec: Entity<'tu>) -> Vec<Option<BoundClass<'tu>>> {
    let spec_args = r_spec.get_arguments().unwrap_or_default();
    let call_args = c.get_arguments().unwrap_or_default();
    let arg_len = spec_args.len().max(call_args.len());
    (0..arg_len)
        .map(|i| {
            spec_args
                .get(i)
                .and_then(|a| a.get_type())
                .and_then(bound_class_of)
                .or_else(|| {
                    call_args
                        .get(i)
                        .and_then(|a| a.get_type())
                        .and_then(bound_class_of)
                })
        })
        .collect()
}

impl<'tu> Walker<'_, 'tu> {
    /// Inspects a specialized template call `c` (`r_spec` before `origin`, `r` after `origin`)
    /// to resolve type-parameter receiver method calls (and chained template forwarding) for this
    /// caller's concrete receiver bindings.
    pub(super) fn resolve_template_specialization(
        &mut self,
        c: &Entity<'tu>,
        r_spec: Entity<'tu>,
        r: Entity<'tu>,
        callee_usr: &str,
        at: At,
        out: &mut Vec<TemplateBinding>,
    ) {
        let r_def = r.get_definition().unwrap_or(r);
        if !has_body(&r_def) {
            return;
        }
        let info = self.template_info(r_def, callee_usr);
        if info.member_calls.is_empty() && info.forwards.is_empty() {
            return;
        }
        let mut bindings = Bindings::specialized(r_spec, &info);
        // 3. Fallback: concrete parameter types on `r_spec` and actual call argument types on `c`.
        let arg_bindings = argument_bindings(c, r_spec);
        bindings.bind_parameters(&info, &arg_bindings);
        let binding_key = bindings.key(&arg_bindings, &info);
        let targets = self.resolve_member_calls(&info, &bindings, &arg_bindings);
        let mut search = ForwardSearch {
            steps: Vec::new(),
            visited: HashSet::from([(callee_usr.to_string(), binding_key.clone())]),
        };
        self.resolve_forwards(callee_usr, &binding_key, &info, &bindings, 0, &mut search);
        out.push(TemplateBinding {
            callee_usr: callee_usr.to_string(),
            binding_key,
            targets,
            steps: search.steps,
            at,
        });
    }

    fn resolve_forwards(
        &mut self,
        from_usr: &str,
        from_key: &str,
        info: &TemplateInfo<'tu>,
        bindings: &Bindings<'tu>,
        depth: usize,
        search: &mut ForwardSearch,
    ) {
        if depth >= 6 {
            return;
        }
        for fwd in &info.forwards {
            let callee_def = fwd.callee.get_definition().unwrap_or(fwd.callee);
            if !has_body(&callee_def) {
                continue;
            }
            let next_info = self.template_info(callee_def, &fwd.callee_usr);
            if next_info.member_calls.is_empty() && next_info.forwards.is_empty() {
                continue;
            }
            let mut next_arg_bindings: Vec<Option<BoundClass<'tu>>> =
                vec![None; fwd.arg_sources.len()];
            let mut next_fn_bindings: Vec<Option<BoundClass<'tu>>> =
                vec![None; next_info.fn_tp_count];
            let next_cls_bindings: Vec<Option<BoundClass<'tu>>> =
                vec![None; next_info.cls_tp_count];
            for (arg_idx, src) in fwd.arg_sources.iter().enumerate() {
                let bound = src.and_then(|s| bindings.get(s)).cloned();
                if let Some(b) = bound {
                    next_arg_bindings[arg_idx] = Some(b.clone());
                    if let Some(Some(ParamTypeSource::FnTp(ti))) =
                        next_info.param_sources.get(arg_idx)
                        && *ti < next_fn_bindings.len()
                        && next_fn_bindings[*ti].is_none()
                    {
                        next_fn_bindings[*ti] = Some(b);
                    }
                }
            }
            let next_bindings = Bindings {
                function: next_fn_bindings,
                class: next_cls_bindings,
            };
            let next_key = next_bindings.key(&next_arg_bindings, &next_info);
            let targets = self.resolve_member_calls(&next_info, &next_bindings, &next_arg_bindings);
            search.steps.push(TemplateStep {
                from_usr: from_usr.to_string(),
                from_key: from_key.to_string(),
                to_usr: fwd.callee_usr.clone(),
                to_key: next_key.clone(),
                targets,
            });
            if search
                .visited
                .insert((fwd.callee_usr.clone(), next_key.clone()))
            {
                self.resolve_forwards(
                    &fwd.callee_usr,
                    &next_key,
                    &next_info,
                    &next_bindings,
                    depth + 1,
                    search,
                );
            }
        }
    }

    fn resolve_member_calls(
        &mut self,
        info: &TemplateInfo<'tu>,
        bindings: &Bindings<'tu>,
        arg_bindings: &[Option<BoundClass<'tu>>],
    ) -> Vec<TemplateTarget> {
        let mut out = Vec::new();
        for tmc in &info.member_calls {
            let bound = tmc.source.and_then(|s| bindings.get(s)).or_else(|| {
                tmc.arg_idx
                    .and_then(|i| arg_bindings.get(i).and_then(|b| b.as_ref()))
            });
            let Some(bound) = bound else { continue };
            if !self.in_repo(&bound.class) {
                continue;
            }
            let mut list = members(bound.class, &tmc.method, Some(tmc.nargs), 0);
            if tmc.static_only {
                list.retain(|k| k.is_static_method());
            }
            let constant = tmc.constant || bound.constant;
            if constant && list.iter().any(|k| k.is_const_method()) {
                list.retain(|k| k.is_const_method());
            }
            for m in list {
                let dynamic = m.is_virtual_method() && tmc.by_ref_or_ptr;
                let m = origin(m);
                if is_function(m.get_kind())
                    && self.in_repo(&m)
                    && let Some(u) = m.get_usr()
                {
                    let target = TemplateTarget { usr: u.0, dynamic };
                    if !out.contains(&target) {
                        out.push(target);
                    }
                }
            }
        }
        out.sort();
        out.dedup();
        out
    }
}

fn bound_class_of<'tu>(t: clang::Type<'tu>) -> Option<BoundClass<'tu>> {
    let class = class_of(t)?;
    let def = class.get_definition().unwrap_or(class);
    let usr = origin(def).get_usr()?.0;
    Some(BoundClass {
        class: def,
        usr,
        constant: is_const_object(t),
    })
}
