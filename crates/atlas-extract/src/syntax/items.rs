use super::*;
use syn::visit;

fn module_path(m: &syn::ItemMod) -> Option<String> {
    m.attrs
        .iter()
        .find(|a| attr_is(a, "path"))
        .and_then(|a| match &a.meta {
            syn::Meta::NameValue(nv) => match &nv.value {
                syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Str(s),
                    ..
                }) => Some(s.value()),
                _ => None,
            },
            _ => None,
        })
}

impl Walker<'_> {
    fn collect_reexports(&mut self, tree: &syn::UseTree, inline_mods: &[String]) {
        match tree {
            syn::UseTree::Path(p) => self.collect_reexports(&p.tree, inline_mods),
            syn::UseTree::Group(g) => {
                for item in &g.items {
                    self.collect_reexports(item, inline_mods);
                }
            }
            syn::UseTree::Name(n) => {
                let name = n.ident.to_string();
                if name != "self" && name != "_" {
                    self.out.reexports.push(Reexport {
                        name,
                        target_at: self.pos(n.ident.span().start()),
                        inline_mods: inline_mods.to_vec(),
                    });
                }
            }
            syn::UseTree::Rename(r) => {
                let name = r.rename.to_string();
                if name != "_" && r.ident != "self" {
                    self.out.reexports.push(Reexport {
                        name,
                        target_at: self.pos(r.ident.span().start()),
                        inline_mods: inline_mods.to_vec(),
                    });
                }
            }
            syn::UseTree::Glob(_) => {}
        }
    }

    pub(super) fn walk_item_mod(&mut self, m: &syn::ItemMod) {
        let mod_cfgs = cfg::from_syn_attrs(&m.attrs);
        let path = module_path(m);
        let cfg_test = m.attrs.iter().any(|a| {
            attr_is(a, "cfg")
                && a.meta
                    .to_token_stream()
                    .to_string()
                    .split_whitespace()
                    .collect::<String>()
                    == "cfg(test)"
        });
        let gate = self.module_gate.max(if cfg_test {
            ModuleGate::Test
        } else if m.attrs.iter().any(|a| attr_is(a, "cfg")) {
            ModuleGate::Conditional
        } else {
            ModuleGate::Always
        });
        if m.content.is_none() {
            if cfg_test && self.inline_mods == 0 {
                self.out.test_mods.push((m.ident.to_string(), path.clone()));
            }
            let mut combined = self.inline_cfg_stack.clone();
            combined.extend(mod_cfgs);
            self.out.out_of_line_mods.push(OutOfLineMod {
                name: m.ident.to_string(),
                path,
                inline_parents: self.inline_mod_stack.clone(),
                cfgs: combined,
                reach_gate: self.blocks.is_empty().then_some(gate),
            });
            return;
        }
        let range = self.range(m.span());
        for expr in &mod_cfgs {
            self.out.cfg_scopes.push((range, expr.clone()));
        }
        let added = mod_cfgs.len();
        self.inline_cfg_stack.extend(mod_cfgs);
        self.inline_mod_stack.push((m.ident.to_string(), path));
        self.inline_mods += 1;
        let parent_gate = std::mem::replace(&mut self.module_gate, gate);
        visit::visit_item_mod(self, m);
        self.module_gate = parent_gate;
        self.inline_mods -= 1;
        self.inline_mod_stack.pop();
        self.inline_cfg_stack
            .truncate(self.inline_cfg_stack.len() - added);
    }

    pub(super) fn walk_item_enum(&mut self, e: &syn::ItemEnum) {
        let range = self.range(e.span());
        for expr in cfg::from_syn_attrs(&e.attrs) {
            self.out.cfg_scopes.push((range, expr));
        }
        self.generic_owner(e.span(), &e.generics);
        let sub = e
            .attrs
            .iter()
            .any(|a| attr_is(a, "derive") && (has_flag(a, "Subcommand") || has_flag(a, "Parser")));
        if sub {
            self.clap_variants(e);
        }
        visit::visit_item_enum(self, e);
    }

    pub(super) fn walk_item_use(&mut self, u: &syn::ItemUse) {
        let r = self.range(u.span());
        self.out.use_ranges.push(r);
        use_names(&u.tree, &mut Vec::new(), &mut self.out.uses);
        if !matches!(u.vis, syn::Visibility::Inherited) && self.blocks.is_empty() {
            let inline_mods: Vec<String> = self
                .inline_mod_stack
                .iter()
                .map(|(name, _)| name.clone())
                .collect();
            self.collect_reexports(&u.tree, &inline_mods);
        }
        visit::visit_item_use(self, u);
    }

    pub(super) fn walk_item_fn(&mut self, f: &syn::ItemFn) {
        let range = self.range(f.span());
        let cfgs = cfg::from_syn_attrs(&f.attrs);
        if !cfgs.is_empty() && self.blocks.is_empty() && self.self_types.is_empty() {
            let mut path: String = self
                .inline_mod_stack
                .iter()
                .map(|(name, _)| format!("{name}/"))
                .collect();
            path.push_str(&f.sig.ident.to_string());
            let at = self.pos(f.sig.ident.span().start());
            self.out
                .cfg_functions
                .entry(path)
                .or_default()
                .push((at, range));
        }
        self.out
            .cfg_scopes
            .extend(cfgs.into_iter().map(|expr| (range, expr)));
        self.generic_owner(f.span(), &f.sig.generics);
        self.fn_sig(&f.sig, Some(&f.block));
        self.signature(&f.sig.ident, &f.sig);
        self.fn_item(&f.sig.ident, f.span());
        self.exports(&f.attrs, &f.sig.ident, None);
        self.attr_route(&f.attrs, &f.sig.ident);
        let closures = std::mem::take(&mut self.closures);
        let vars = std::mem::take(&mut self.builder_vars);
        let names = std::mem::take(&mut self.local_names);
        self.record_block_tail(&f.block);
        visit::visit_item_fn(self, f);
        self.closures = closures;
        self.builder_vars = vars;
        self.local_names = names;
    }

    pub(super) fn walk_item_impl(&mut self, i: &syn::ItemImpl) {
        let range = self.range(i.span());
        for expr in cfg::from_syn_attrs(&i.attrs) {
            self.out.cfg_scopes.push((range, expr));
        }
        self.wasm_exports(i);
        let range = self.range(i.span());
        self.out.impl_blocks.push(range);
        self.generic_owner(i.span(), &i.generics);
        let trait_segment = i
            .trait_
            .as_ref()
            .and_then(|(_, path, _)| path.segments.last());
        let trait_ = trait_segment.map(|l| (l.ident.to_string(), self.pos(l.ident.span().start())));
        let self_ty = self.ty(&i.self_ty);
        let trait_args = trait_segment
            .map(|l| self.type_args(&l.arguments))
            .unwrap_or_default();
        self.out.impls.push(ImplInfo {
            range,
            impl_at: self.pos(i.impl_token.span().start()),
            self_ty,
            trait_,
            trait_spelling: trait_segment.map(|l| l.to_token_stream().to_string()),
            trait_args,
        });
        let self_type = match &*i.self_ty {
            syn::Type::Path(tp) => tp
                .path
                .segments
                .last()
                .map(|s| s.ident.to_string())
                .unwrap_or_default(),
            _ => String::new(),
        };
        if let Some((_, path, _)) = &i.trait_
            && let Some(last) = path.segments.last()
        {
            let methods = i
                .items
                .iter()
                .filter_map(|item| match item {
                    syn::ImplItem::Fn(f) => Some((
                        self.pos(f.sig.ident.span().start()),
                        f.sig.ident.to_string(),
                        self.range(f.sig.span()),
                    )),
                    _ => None,
                })
                .collect();
            self.out.trait_impls.push(TraitImpl {
                trait_at: self.pos(last.ident.span().start()),
                range,
                methods,
            });
        }
        self.self_types.push(self_type);
        visit::visit_item_impl(self, i);
        self.self_types.pop();
    }

    pub(super) fn walk_impl_item_fn(&mut self, f: &syn::ImplItemFn) {
        let range = self.range(f.span());
        for expr in cfg::from_syn_attrs(&f.attrs) {
            self.out.cfg_scopes.push((range, expr));
        }
        self.generic_owner(f.span(), &f.sig.generics);
        self.fn_sig(&f.sig, Some(&f.block));
        self.signature(&f.sig.ident, &f.sig);
        self.fn_item(&f.sig.ident, f.span());
        let closures = std::mem::take(&mut self.closures);
        let vars = std::mem::take(&mut self.builder_vars);
        let names = std::mem::take(&mut self.local_names);
        self.record_block_tail(&f.block);
        visit::visit_impl_item_fn(self, f);
        self.local_names = names;
        self.closures = closures;
        self.builder_vars = vars;
    }

    pub(super) fn walk_trait_item_fn(&mut self, f: &syn::TraitItemFn) {
        let range = self.range(f.span());
        for expr in cfg::from_syn_attrs(&f.attrs) {
            self.out.cfg_scopes.push((range, expr));
        }
        self.generic_owner(f.span(), &f.sig.generics);
        self.fn_sig(&f.sig, f.default.as_ref());
        self.signature(&f.sig.ident, &f.sig);
        let closures = std::mem::take(&mut self.closures);
        let names = std::mem::take(&mut self.local_names);
        if let Some(block) = &f.default {
            self.record_block_tail(block);
        }
        visit::visit_trait_item_fn(self, f);
        self.closures = closures;
        self.local_names = names;
    }

    pub(super) fn walk_item_struct(&mut self, s: &syn::ItemStruct) {
        let range = self.range(s.span());
        for expr in cfg::from_syn_attrs(&s.attrs) {
            self.out.cfg_scopes.push((range, expr));
        }
        self.generic_owner(s.span(), &s.generics);
        let type_params = s
            .generics
            .type_params()
            .map(|p| p.ident.to_string())
            .collect();
        let fields = s.fields.iter().map(|f| self.ty(&f.ty)).collect();
        self.out.type_items.push(TypeItem {
            at: self.pos(s.ident.span().start()),
            kind: TypeItemKind::Struct,
            type_params,
            fields,
            field_ats: s
                .fields
                .iter()
                .map(|f| {
                    self.pos(
                        f.ident
                            .as_ref()
                            .map_or_else(|| f.span(), |i| i.span())
                            .start(),
                    )
                })
                .collect(),
            alias_target: None,
        });
        self.clap_struct(s);
        visit::visit_item_struct(self, s);
    }

    pub(super) fn walk_item_union(&mut self, s: &syn::ItemUnion) {
        let range = self.range(s.span());
        for expr in cfg::from_syn_attrs(&s.attrs) {
            self.out.cfg_scopes.push((range, expr));
        }
        self.generic_owner(s.span(), &s.generics);
        visit::visit_item_union(self, s);
    }

    pub(super) fn walk_item_trait(&mut self, t: &syn::ItemTrait) {
        let range = self.range(t.span());
        for expr in cfg::from_syn_attrs(&t.attrs) {
            self.out.cfg_scopes.push((range, expr));
        }
        self.generic_owner(t.span(), &t.generics);
        visit::visit_item_trait(self, t);
    }

    pub(super) fn walk_item_type(&mut self, t: &syn::ItemType) {
        let range = self.range(t.span());
        for expr in cfg::from_syn_attrs(&t.attrs) {
            self.out.cfg_scopes.push((range, expr));
        }
        self.generic_owner(t.span(), &t.generics);
        let type_params = t
            .generics
            .type_params()
            .map(|p| p.ident.to_string())
            .collect();
        let alias_target = Some(self.ty(&t.ty));
        self.out.type_items.push(TypeItem {
            at: self.pos(t.ident.span().start()),
            kind: TypeItemKind::Alias,
            type_params,
            fields: Vec::new(),
            field_ats: Vec::new(),
            alias_target,
        });
        visit::visit_item_type(self, t);
    }

    pub(super) fn walk_item_const(&mut self, c: &syn::ItemConst) {
        let range = self.range(c.span());
        for expr in cfg::from_syn_attrs(&c.attrs) {
            self.out.cfg_scopes.push((range, expr));
        }
        self.out.consts.push(ConstItem {
            at: self.pos(c.ident.span().start()),
            init: self.range(c.expr.span()),
            range: self.range(c.span()),
            is_static: false,
            scope: self.blocks.last().copied(),
        });
        visit::visit_item_const(self, c);
    }

    pub(super) fn walk_item_static(&mut self, s: &syn::ItemStatic) {
        let range = self.range(s.span());
        for expr in cfg::from_syn_attrs(&s.attrs) {
            self.out.cfg_scopes.push((range, expr));
        }
        self.out.consts.push(ConstItem {
            at: self.pos(s.ident.span().start()),
            init: self.range(s.expr.span()),
            range: self.range(s.span()),
            is_static: true,
            scope: self.blocks.last().copied(),
        });
        visit::visit_item_static(self, s);
    }

    pub(super) fn walk_impl_item_const(&mut self, c: &syn::ImplItemConst) {
        self.out.consts.push(ConstItem {
            at: self.pos(c.ident.span().start()),
            init: self.range(c.expr.span()),
            range: self.range(c.span()),
            is_static: false,
            scope: None,
        });
        visit::visit_impl_item_const(self, c);
    }

    pub(super) fn walk_trait_item_const(&mut self, c: &syn::TraitItemConst) {
        if let Some((_, expr)) = &c.default {
            self.out.consts.push(ConstItem {
                at: self.pos(c.ident.span().start()),
                init: self.range(expr.span()),
                range: self.range(c.span()),
                is_static: false,
                scope: None,
            });
        }
        visit::visit_trait_item_const(self, c);
    }

    fn clap_variants(&mut self, e: &syn::ItemEnum) {
        let rename_all = e
            .attrs
            .iter()
            .filter(|a| clap_attr(a))
            .find_map(|a| attr_value(a, "rename_all"));
        if e.attrs
            .iter()
            .any(|a| attr_is(a, "derive") && has_flag(a, "Parser"))
        {
            self.out.clap_types.push(ClapType {
                name: e.ident.to_string(),
                parser: true,
                is_enum: true,
                cmd_name: e
                    .attrs
                    .iter()
                    .filter(|a| clap_attr(a))
                    .find_map(|a| attr_value(a, "name")),
                about: e
                    .attrs
                    .iter()
                    .filter(|a| clap_attr(a))
                    .find_map(|a| attr_value(a, "about"))
                    .map(|a| one_line(&a)),
                subs: Vec::new(),
                flats: Vec::new(),
            });
        }
        for v in &e.variants {
            // `#[command(external_subcommand)]` takes any name the others do not
            let external = v.attrs.iter().any(|a| {
                (attr_is(a, "command") || attr_is(a, "clap")) && has_flag(a, "external_subcommand")
            });
            if external {
                continue;
            }
            let rename = v
                .attrs
                .iter()
                .filter(|a| attr_is(a, "command") || attr_is(a, "clap"))
                .find_map(|a| attr_value(a, "name"));
            let flatten = v
                .attrs
                .iter()
                .any(|a| (attr_is(a, "command") || attr_is(a, "clap")) && has_flag(a, "flatten"));
            self.clap_fields(
                &e.ident,
                &v.fields,
                matches!(&v.fields, syn::Fields::Unnamed(f) if f.unnamed.len() == 1),
            );
            let holds = match &v.fields {
                syn::Fields::Unnamed(f) if f.unnamed.len() == 1 => {
                    held_type(&f.unnamed[0].ty).into_iter().collect()
                }
                syn::Fields::Named(f) => f
                    .named
                    .iter()
                    .filter(|f| {
                        f.attrs.iter().any(|a| {
                            clap_attr(a) && (has_flag(a, "subcommand") || has_flag(a, "flatten"))
                        })
                    })
                    .filter_map(|f| held_type(&f.ty))
                    .collect(),
                _ => Vec::new(),
            };
            self.out.variants.push(Variant {
                enum_name: e.ident.to_string(),
                ident: v.ident.to_string(),
                name: rename
                    .unwrap_or_else(|| renamed(&v.ident.to_string(), rename_all.as_deref())),
                doc: doc_of(&v.attrs),
                flatten,
                holds,
            });
        }
    }

    fn wasm_exports(&mut self, i: &syn::ItemImpl) {
        if i.attrs.iter().any(|a| attr_is(a, "wasm_bindgen"))
            && let syn::Type::Path(tp) = &*i.self_ty
            && let Some(ty) = tp.path.segments.last().map(|s| s.ident.to_string())
        {
            for item in &i.items {
                if let syn::ImplItem::Fn(f) = item
                    && matches!(f.vis, syn::Visibility::Public(_))
                {
                    self.exports(&f.attrs, &f.sig.ident, Some(&ty));
                }
            }
        }
    }

    fn clap_struct(&mut self, s: &syn::ItemStruct) {
        let derives = |flag: &str| {
            s.attrs
                .iter()
                .any(|a| attr_is(a, "derive") && has_flag(a, flag))
        };
        let (parser, args) = (derives("Parser"), derives("Args"));
        if parser || args {
            self.clap_fields(&s.ident, &s.fields, false);
            let marked = |flag: &str| -> Vec<String> {
                s.fields
                    .iter()
                    .filter(|f| f.attrs.iter().any(|a| clap_attr(a) && has_flag(a, flag)))
                    .filter_map(|f| held_type(&f.ty))
                    .collect()
            };
            self.out.clap_types.push(ClapType {
                name: s.ident.to_string(),
                parser,
                is_enum: false,
                cmd_name: s
                    .attrs
                    .iter()
                    .filter(|a| clap_attr(a))
                    .find_map(|a| attr_value(a, "name")),
                about: s
                    .attrs
                    .iter()
                    .filter(|a| clap_attr(a))
                    .find_map(|a| attr_value(a, "about"))
                    .map(|a| one_line(&a)),
                subs: marked("subcommand"),
                flats: marked("flatten"),
            });
        }
    }
}
