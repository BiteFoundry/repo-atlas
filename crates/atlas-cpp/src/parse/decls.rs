use super::arguments::class_template_arguments;
use super::dependent::TYPE_DEPTH;
use super::dtors::class_members;
use super::{At, Def, FnKind, Scope, Virtual, Walker, at_of, class_of, function_body};
use clang::{Entity, EntityKind, EntityVisitResult, Linkage};
use std::collections::HashMap;

pub(crate) fn is_function(k: EntityKind) -> bool {
    matches!(
        k,
        EntityKind::FunctionDecl
            | EntityKind::Method
            | EntityKind::Constructor
            | EntityKind::Destructor
            | EntityKind::ConversionFunction
            | EntityKind::FunctionTemplate
    )
}

pub(crate) fn is_container(k: EntityKind) -> bool {
    matches!(
        k,
        EntityKind::Namespace
            | EntityKind::LinkageSpec
            | EntityKind::ClassDecl
            | EntityKind::StructDecl
            | EntityKind::UnionDecl
            | EntityKind::ClassTemplate
            | EntityKind::ClassTemplatePartialSpecialization
            | EntityKind::UnexposedDecl
            // a friend function defined in its class (`friend bool operator==(…) {…}`, C3-2)
            | EntityKind::FriendDecl
    )
}

/// Visit declarations inside nested containers in libclang's traversal order,
/// skipping system-header containers outside `scope`.
pub(crate) fn visit_decls<'tu>(
    children: &[Entity<'tu>],
    scope: &Scope,
    mut visit: impl FnMut(Entity<'tu>),
) {
    let mut system_in_repo: HashMap<(u64, u64, u64), bool> = HashMap::new();
    let mut enter = |e: Entity<'tu>| {
        if is_container(e.get_kind()) {
            match e.get_location() {
                Some(l) if l.is_in_system_header() => {
                    let in_repo = l.get_expansion_location().file.is_some_and(|f| {
                        *system_in_repo
                            .entry(f.get_id())
                            .or_insert_with(|| scope.shown(&f.get_path()).is_some())
                    });
                    if in_repo {
                        EntityVisitResult::Recurse
                    } else {
                        EntityVisitResult::Continue
                    }
                }
                _ => EntityVisitResult::Recurse,
            }
        } else {
            visit(e);
            EntityVisitResult::Continue
        }
    };
    for &e in children {
        if enter(e) == EntityVisitResult::Recurse {
            e.visit_children(|child, _| enter(child));
        }
    }
}

pub(super) fn has_body(e: &Entity) -> bool {
    e.get_children()
        .iter()
        .any(|c| matches!(c.get_kind(), EntityKind::CompoundStmt | EntityKind::TryStmt))
}

/// The entity a use names, mapped to its template: a function template specialization to the
/// template, a member of a class template specialization to the template's member.
pub(crate) fn origin<'tu>(mut e: Entity<'tu>) -> Entity<'tu> {
    for _ in 0..8 {
        match e.get_template() {
            Some(t) if t != e => e = t,
            _ => break,
        }
    }
    e
}

impl<'tu> Walker<'_, 'tu> {
    pub(super) fn walk(mut self, root: Entity<'tu>, decls: &[Entity<'tu>]) -> bool {
        // Base specializations bind typed lambda parameters even without a direct caller.
        let mut functions = Vec::new();
        self.walk_decls(root, decls, &mut functions);
        for f in functions {
            if self.s1.is_some_and(crate::pch_bundle::Walk::tainted) {
                break;
            }
            self.function(f);
        }
        self.tu.poly = self.poly.facts;
        self.tu.ref_symbols = self.refs.symbols;
        self.tu.refs_op_unknown = self.refs.op_unknown;
        self.external_template_cb
    }

    fn walk_decls(
        &mut self,
        parent: Entity<'tu>,
        children: &[Entity<'tu>],
        functions: &mut Vec<Entity<'tu>>,
    ) {
        for &e in children {
            let k = e.get_kind();
            if let Some(w) = self.s1 {
                w.defined(e, self.scope);
            }
            self.collect_cpp_decl(e, k, parent);
            if !is_container(k) && !is_function(k) {
                continue;
            }
            // whole namespaces of system headers are skipped at once
            match e.get_location() {
                Some(l) if l.is_in_system_header() && !self.in_repo(&e) => continue,
                None => continue,
                _ => {}
            }
            if is_function(k) {
                functions.push(e);
                continue;
            }
            // a namespace can be reopened in repository files after a system header's part, so
            // it is entered wherever it is written; a class only in a repository file
            let open = matches!(
                k,
                EntityKind::Namespace | EntityKind::LinkageSpec | EntityKind::UnexposedDecl
            );
            if open || self.in_repo(&e) {
                self.walk_decls(e, &e.get_children(), functions);
            }
        }
    }

    fn collect_cpp_decl(&mut self, e: Entity<'tu>, k: EntityKind, parent: Entity<'tu>) {
        if self.tu.c || !self.in_repo(&e) {
            return;
        }
        if matches!(k, EntityKind::FieldDecl | EntityKind::VarDecl) {
            self.poly.variable(e, parent);
            e.visit_children(|child, _| {
                crate::member_ptr::row(child, &mut self.tu.member_ptr);
                self.collect_tpl_inst(child);
                EntityVisitResult::Recurse
            });
        }
        if matches!(
            k,
            EntityKind::ClassDecl
                | EntityKind::StructDecl
                | EntityKind::ClassTemplate
                | EntityKind::ClassTemplatePartialSpecialization
        ) && e.is_definition()
        {
            self.poly.record(e);
        }
        if k == EntityKind::BaseSpecifier {
            self.collect_base_arguments(e);
        }
        self.collect_tpl_inst(e);
    }

    fn collect_base_arguments(&mut self, e: Entity<'tu>) {
        if let Some(ty) = e.get_type()
            && let Some(primary) = class_of(ty)
                .map(origin)
                .filter(|c| c.get_kind() == EntityKind::ClassTemplate && self.in_repo(c))
        {
            for (param, arg) in
                class_template_arguments(primary.get_definition().unwrap_or(primary), ty)
            {
                if let Some(class) = class_of(arg) {
                    if let Some(w) = self.s1 {
                        w.bound(param);
                    }
                    let classes = self.base_arguments.entry(param).or_default();
                    if !classes.contains(&class) {
                        classes.push(class);
                    }
                }
            }
        }
    }

    fn function(&mut self, e: Entity<'tu>) {
        let Some(file) = self.file_of(&e) else { return };
        if crate::vendored::of(&e, &self.tu.vendored) {
            return;
        }
        if !self.tu.c {
            for p in e
                .get_children()
                .into_iter()
                .filter(|c| c.get_kind() == EntityKind::ParmDecl)
            {
                self.collect_tpl_inst(p);
            }
        }
        if !e.is_definition() && virtual_like(&e) {
            if let Some(w) = self.s1
                && e.is_defaulted()
            {
                w.defaulted(e);
            }
            if !self.tu.c {
                self.poly.declaration(e);
            }
            if let Some(usr) = e.get_usr() {
                let methods = e.get_overridden_methods().unwrap_or_default();
                self.tu.virtuals.push(Virtual {
                    usr: usr.0,
                    overrides: overridden(&e, &methods),
                });
            }
            return;
        }
        if !e.is_definition() || e.is_defaulted() || !has_body(&e) {
            return;
        }
        self.function_definition(e, file);
    }

    fn function_definition(&mut self, e: Entity<'tu>, file: String) {
        let Some(mut def) = self.definition_metadata(e, file) else {
            return;
        };
        self.poly.constructor(e);
        if !self.tu.c {
            self.poly.function(e);
        }
        self.calls(e, &mut def.calls, &mut def.template_bindings);
        def.unresolved_at = std::mem::take(&mut self.unresolved);
        def.external_at = std::mem::take(&mut self.external_at);
        def.external_at.sort();
        def.external_at.dedup();
        def.cond_at = super::conds::settle_guards(std::mem::take(&mut self.cond_at));
        if !self.tu.c {
            self.collect_implicit_dtors(e, &mut def.implicit_dtors, &mut def.dead_dtors);
        }
        let key = crate::cli::FnRef {
            usr: def.usr.clone(),
            file: def.file.clone(),
            line: def.start.line,
        };
        self.collect_cli(e, key);
        self.tu.defs.push(def);
    }

    fn definition_metadata(&mut self, e: Entity<'tu>, file: String) -> Option<Def> {
        let usr = e.get_usr()?;
        let range = e.get_range()?;
        let (s, t) = (
            range.get_start().get_expansion_location(),
            range.get_end().get_expansion_location(),
        );
        let kind = function_kind(&e);
        let name = plain_name(&e.get_name().unwrap_or_default());
        let params = parameter_list(&e, &name);
        let (scope, namespaces, anonymous, in_template) = scope_of(&e);
        let internal = anonymous
            || matches!(
                e.get_linkage(),
                Some(Linkage::Internal | Linkage::UniqueExternal)
            );
        let (access, qualifiers) = method_attributes(&e);
        let decl_site = self.declaration_site(e, &file, s.line);
        let methods = e.get_overridden_methods().unwrap_or_default();
        let override_refs = override_references(&methods);
        let (refs, sem_hash, sem_lines) = self.refs.function(e, s.line, t.line);
        Some(Def {
            usr: usr.0,
            kind,
            template: in_template || e.get_kind() == EntityKind::FunctionTemplate,
            scope,
            namespaces,
            name,
            params,
            file,
            start: At {
                line: s.line,
                col: s.column,
            },
            end: At {
                line: t.line,
                col: t.column,
            },
            body_line: function_body(&e).map(|b| at_of(&b).line).filter(|&l| l > 0),
            internal,
            comment: e.get_comment(),
            overrides: overridden(&e, &methods),
            calls: Vec::new(),
            implicit_dtors: Vec::new(),
            dead_dtors: Vec::new(),
            template_bindings: Vec::new(),
            qualifiers,
            access,
            decl_site,
            override_refs,
            unresolved_at: Vec::new(),
            external_at: Vec::new(),
            cond_at: Vec::new(),
            refs,
            sem_hash: Some(sem_hash),
            sem_lines: Some(sem_lines),
        })
    }

    /// The declaration clang calls canonical (the first one), when it is not this definition.
    fn declaration_site(
        &mut self,
        e: Entity<'tu>,
        file: &str,
        line: u32,
    ) -> Option<(String, u32, u32)> {
        let canon = e.get_canonical_entity();
        (canon != e)
            .then(|| self.file_of(&canon))
            .flatten()
            .map(|f| (f, at_of(&canon)))
            .filter(|(f, at)| (f.as_str(), at.line) != (file, line))
            .map(|(f, at)| (f, at.line, at.col))
    }

    fn collect_cli(&mut self, e: Entity<'tu>, key: crate::cli::FnRef) {
        let libs = self.tu.vendored.clone();
        let mut tables = std::mem::take(&mut self.cli_tables);
        let cli = crate::cli::scan(
            e,
            key,
            &mut |x| self.file_of(x).filter(|_| !crate::vendored::of(x, &libs)),
            &mut tables,
        );
        self.cli_tables = tables;
        self.tu.cli.append(cli);
    }
}

fn function_kind(e: &Entity) -> FnKind {
    match e.get_kind() {
        EntityKind::Method => FnKind::Method,
        EntityKind::Constructor => FnKind::Constructor,
        EntityKind::Destructor => FnKind::Destructor,
        EntityKind::ConversionFunction => FnKind::Conversion,
        EntityKind::FunctionTemplate => match e.get_semantic_parent().map(|p| p.get_kind()) {
            Some(
                EntityKind::ClassDecl
                | EntityKind::StructDecl
                | EntityKind::ClassTemplate
                | EntityKind::ClassTemplatePartialSpecialization
                | EntityKind::UnionDecl,
            ) => FnKind::Method,
            _ => FnKind::Function,
        },
        _ => FnKind::Function,
    }
}

fn parameter_list(e: &Entity, name: &str) -> String {
    let display = e.get_display_name().unwrap_or_default();
    let mut params = display
        .strip_prefix(name)
        .filter(|p| p.starts_with('('))
        .map(str::to_string)
        .unwrap_or_else(|| format!("({})", arg_types(e).join(", ")));
    if e.is_const_method() {
        params.push_str(" const");
    }
    params
}

fn method_attributes(e: &Entity) -> (Option<String>, Vec<String>) {
    let access = e.get_accessibility().map(|a| {
        match a {
            clang::Accessibility::Public => "public",
            clang::Accessibility::Protected => "protected",
            clang::Accessibility::Private => "private",
        }
        .to_string()
    });
    let qualifiers = [
        (e.is_virtual_method(), "virtual"),
        (e.is_pure_virtual_method(), "pure"),
        (
            e.is_static_method() || e.get_storage_class() == Some(clang::StorageClass::Static),
            "static",
        ),
        (e.is_const_method(), "const"),
        (
            e.get_exception_specification() == Some(clang::ExceptionSpecification::BasicNoexcept),
            "noexcept",
        ),
    ]
    .into_iter()
    .filter(|(on, _)| *on)
    .map(|(_, q)| q.to_string())
    .collect();
    (access, qualifiers)
}

/// The methods `methods` (those a method overrides) by USR and qualified name.
fn override_references(methods: &[Entity]) -> Vec<(String, String)> {
    let mut override_refs: Vec<(String, String)> = methods
        .iter()
        .filter_map(|&m| {
            let mut name = scope_of(&m).0;
            name.push(plain_name(&m.get_name()?));
            Some((origin(m).get_usr()?.0, name.join("::")))
        })
        .collect();
    override_refs.sort();
    override_refs.dedup();
    override_refs
}

/// A function's name without the template arguments clang writes on a class template's
/// constructor (`Box<T>` → `Box`); operators keep theirs.
fn plain_name(n: &str) -> String {
    if n.starts_with("operator") || n.starts_with("~operator") {
        return n.to_string();
    }
    match n.find('<') {
        Some(i) if n.ends_with('>') => n[..i].to_string(),
        _ => n.to_string(),
    }
}

fn arg_types(e: &Entity) -> Vec<String> {
    e.get_arguments()
        .unwrap_or_default()
        .iter()
        .map(|a| {
            a.get_type()
                .map(|t| t.get_display_name())
                .unwrap_or_default()
        })
        .collect()
}

/// The USRs of what `e` overrides: `methods`, libclang's list of them, or those this finds.
fn overridden(e: &Entity, methods: &[Entity]) -> Vec<String> {
    let mut out: Vec<String> = methods
        .iter()
        .filter_map(|&m| origin(m).get_usr().map(|u| u.0))
        .collect();
    // A class template's method over a dependent base (`BlockIter<T> : Base<T>`): libclang
    // names nothing it overrides, so the bases' virtual methods of the same slot are looked up.
    if out.is_empty()
        && let Some(class) = e.get_semantic_parent().filter(|p| {
            matches!(
                p.get_kind(),
                EntityKind::ClassTemplate | EntityKind::ClassTemplatePartialSpecialization
            )
        })
        && virtual_like(e)
    {
        template_overrides(e, class, 0, &mut out);
    }
    out
}

/// `virtual`, or `override` / `final` (in a template over a dependent base clang does not know
/// it is virtual).
pub(super) fn virtual_like(e: &Entity) -> bool {
    if e.get_kind() == EntityKind::FunctionDecl {
        return false;
    }
    let marked = |d: Entity| {
        d.get_children().iter().any(|a| {
            matches!(
                a.get_kind(),
                EntityKind::OverrideAttr | EntityKind::FinalAttr
            )
        })
    };
    e.is_virtual_method() || marked(*e) || {
        let canon = e.get_canonical_entity();
        canon != *e && marked(canon)
    }
}

/// The nearest bases' virtual methods with `e`'s name, arity and constness (any virtual
/// destructor for a destructor).
fn template_overrides(e: &Entity, class: Entity, depth: usize, out: &mut Vec<String>) {
    if depth > TYPE_DEPTH {
        return;
    }
    let bases = class_members(class)
        .into_iter()
        .filter(|b| b.get_kind() == EntityKind::BaseSpecifier)
        .filter_map(|b| class_of(b.get_type()?));
    for base in bases {
        let same: Vec<_> = class_members(base)
            .into_iter()
            .filter(|m| {
                m.get_kind() == e.get_kind()
                    && virtual_like(m)
                    && (e.get_kind() == EntityKind::Destructor
                        || m.get_name() == e.get_name()
                            && m.get_arguments().map(|a| a.len())
                                == e.get_arguments().map(|a| a.len())
                            && m.is_const_method() == e.is_const_method())
            })
            .collect();
        if same.is_empty() {
            template_overrides(e, base, depth + 1, out);
        }
        for m in same {
            if let Some(u) = origin(m).get_usr()
                && !out.contains(&u.0)
            {
                out.push(u.0);
            }
        }
    }
}

/// The named namespaces and classes around `e`, outermost first, and how many of them are
/// namespaces; whether one of them is an anonymous namespace; whether one is a class template.
fn scope_of(e: &Entity) -> (Vec<String>, usize, bool, bool) {
    let mut parts = Vec::new();
    let mut namespaces = 0;
    let mut anonymous = false;
    let mut template = false;
    let mut p = e.get_semantic_parent();
    while let Some(x) = p {
        match x.get_kind() {
            EntityKind::TranslationUnit => break,
            EntityKind::Namespace => match x.get_name() {
                Some(n) if !x.is_anonymous() => {
                    parts.push(n);
                    namespaces += 1;
                }
                _ => anonymous = true,
            },
            EntityKind::ClassTemplate | EntityKind::ClassTemplatePartialSpecialization => {
                template = true;
                if let Some(n) = x.get_name() {
                    parts.push(n);
                }
            }
            EntityKind::ClassDecl | EntityKind::StructDecl | EntityKind::UnionDecl => {
                if let Some(n) = x.get_name() {
                    parts.push(n);
                }
            }
            _ => {}
        }
        p = x.get_semantic_parent();
    }
    parts.reverse();
    (parts, namespaces, anonymous, template)
}
