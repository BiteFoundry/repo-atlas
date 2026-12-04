//! CPython registrations, pybind11 bindings, C exports and embedded Python calls.
use crate::parse::{Scope, Tu, is_container, is_function, member_base, origin, visit_decls};
use crate::tables::{string_value, strip, table_of};
use atlas_model::schema::Function;
use clang::{Entity, EntityKind as K, EntityVisitResult as Visit, Linkage, Type, Visibility};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Facts {
    pub cpython_methods: Vec<RawPyMethod>,
    pub pybind_defs: Vec<RawPybindDef>,
    pub c_exports: Vec<RawCExport>,
    pub embeds: Vec<RawPyEmbed>,
}

impl Facts {
    pub fn is_empty(&self) -> bool {
        self.cpython_methods.is_empty()
            && self.pybind_defs.is_empty()
            && self.c_exports.is_empty()
            && self.embeds.is_empty()
    }

    pub(crate) fn shrink(&mut self) {
        self.cpython_methods.shrink_to_fit();
        for binding in &mut self.pybind_defs {
            binding.target_usrs.shrink_to_fit();
        }
        self.pybind_defs.shrink_to_fit();
        self.c_exports.shrink_to_fit();
        self.embeds.shrink_to_fit();
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RawPyMethod {
    pub module: String,
    pub class_name: Option<String>,
    pub py_name: String,
    pub handler_usr: String,
    pub file: String,
    pub line: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RawPybindDef {
    pub module: String,
    pub class_name: Option<String>,
    pub py_name: String,
    pub target_usrs: Vec<String>,
    pub file: String,
    pub line: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RawCExport {
    pub symbol_name: String,
    pub fn_usr: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RawPyEmbed {
    pub caller_usr: String,
    pub module: String,
    pub attr: String,
    pub file: String,
    pub line: u32,
}

/// Python bridge facts referencing functions by their Atlas IDs.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ResolvedPyBridge {
    pub bindings: Vec<PyBinding>,
    pub c_exports: Vec<CExport>,
    pub embeds: Vec<PyEmbed>,
}

impl ResolvedPyBridge {
    pub fn is_empty(&self) -> bool {
        self.bindings.is_empty() && self.c_exports.is_empty() && self.embeds.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct PyBinding {
    pub module: String,
    pub class_name: Option<String>,
    pub py_name: String,
    pub target_ids: Vec<String>,
    pub via: String,
    pub reg: String,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct CExport {
    pub symbol: String,
    pub target_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct PyEmbed {
    pub caller_id: String,
    pub module: String,
    pub attr: String,
    pub loc: String,
}

pub(crate) fn collect(children: &[Entity], scope: &Scope) -> Facts {
    let mut reader = Reader {
        scope,
        files: HashMap::new(),
        facts: Facts::default(),
        modules: Vec::new(),
        types: Vec::new(),
    };
    visit_decls(children, scope, |e| {
        if is_function(e.get_kind()) && e.is_definition() && reader.file_ref(e).is_some() {
            reader.function(e);
        } else if e.get_kind() == K::VarDecl {
            reader.cpython_decl(e);
        }
    });
    reader.finish()
}

struct Reader<'scope, 'tu> {
    scope: &'scope Scope,
    files: HashMap<PathBuf, Option<String>>,
    facts: Facts,
    modules: Vec<Entity<'tu>>,
    types: Vec<Entity<'tu>>,
}

impl<'tu> Reader<'_, 'tu> {
    fn cpython_decl(&mut self, var: Entity<'tu>) {
        match var.get_type().map(|ty| ty.get_display_name()).as_deref() {
            Some("PyModuleDef" | "struct PyModuleDef") if self.file_ref(var).is_some() => {
                self.modules.push(var)
            }
            Some("PyTypeObject" | "struct _typeobject") if self.file_ref(var).is_some() => {
                self.types.push(var)
            }
            _ => {}
        }
    }

    fn finish(mut self) -> Facts {
        let mut names = Vec::new();
        for module in std::mem::take(&mut self.modules) {
            if let Some((name, methods)) = cpython_fields(module, "m_name", "m_methods") {
                if let Some(methods) = methods {
                    self.methods(&name, None, methods);
                }
                names.push(name);
            }
        }
        names.sort_unstable();
        names.dedup();
        let default_module = match names.as_slice() {
            [name] => name.as_str(),
            _ => "",
        };
        for ty in std::mem::take(&mut self.types) {
            if let Some((name, Some(methods))) = cpython_fields(ty, "tp_name", "tp_methods") {
                let (module, class) = name.rsplit_once('.').unwrap_or((default_module, &name));
                self.methods(module, Some(class), methods);
            }
        }
        self.facts
    }

    fn file_of(&mut self, e: Entity) -> Option<String> {
        self.file_ref(e).map(str::to_owned)
    }

    fn file_ref(&mut self, e: Entity) -> Option<&str> {
        let path = e.get_location()?.get_expansion_location().file?.get_path();
        self.files
            .entry(path)
            .or_insert_with_key(|p| self.scope.shown(&crate::paths::canonical(p)))
            .as_deref()
    }

    fn methods(&mut self, module: &str, class: Option<&str>, methods: Entity) {
        let Some(var) = strip(methods).get_reference() else {
            return;
        };
        if !var
            .get_type()
            .and_then(|ty| ty.get_element_type())
            .and_then(|ty| ty.get_canonical_type().get_declaration())
            .is_some_and(|decl| decl.get_name().as_deref() == Some("PyMethodDef"))
        {
            return;
        }
        if let Some(table) = table_of(var, &mut |e| self.file_of(*e)) {
            self.facts
                .cpython_methods
                .extend(table.entries.into_iter().map(|entry| RawPyMethod {
                    module: module.to_owned(),
                    class_name: class.map(str::to_owned),
                    py_name: entry.name,
                    handler_usr: entry.func,
                    file: entry.file.unwrap_or_else(|| table.file.clone()),
                    line: entry.at.line,
                }));
        }
    }

    fn function(&mut self, e: Entity<'tu>) {
        let Some(usr) = origin(e).get_usr() else {
            return;
        };
        let name = e.get_name().unwrap_or_default();
        if e.get_kind() == K::FunctionDecl
            && e.get_linkage() == Some(Linkage::External)
            && matches!(
                e.get_visibility(),
                Some(Visibility::Default | Visibility::Protected)
            )
            // Clang's C-linkage function USR has no parameter suffix or ABI decoration.
            && usr.0.rsplit_once("@F@").is_some_and(|(_, symbol)| symbol == name)
        {
            self.facts.c_exports.push(RawCExport {
                symbol_name: name.clone(),
                fn_usr: usr.0.clone(),
            });
        }
        let module = name.strip_prefix("pybind11_init_").and_then(|name| {
            e.get_arguments()?
                .first()
                .copied()
                .map(|param| (name, param))
        });
        e.visit_children(|call, _| {
            if call.get_kind() == K::VarDecl {
                self.cpython_decl(call);
            } else if call.get_kind() == K::CallExpr {
                if let Some((name, param)) = module
                    && let Some(binding) = self.pybind_def(name, param, call)
                {
                    self.facts.pybind_defs.push(binding);
                }
                if let Some((module, attr)) = embedded_call(call)
                    && let Some((file, line)) = self.site(call)
                {
                    self.facts.embeds.push(RawPyEmbed {
                        caller_usr: usr.0.clone(),
                        module,
                        attr,
                        file,
                        line,
                    });
                }
            }
            if call.get_kind() == K::LambdaExpr || is_container(call.get_kind()) {
                Visit::Continue
            } else {
                Visit::Recurse
            }
        });
    }

    fn site(&mut self, e: Entity) -> Option<(String, u32)> {
        let line = e.get_location()?.get_expansion_location().line;
        Some((self.file_of(e)?, line))
    }

    fn pybind_def(&mut self, module: &str, param: Entity, call: Entity) -> Option<RawPybindDef> {
        let callee = named_ref(call, "def")?;
        let recv = receiver(call)?;
        let (class, ty) = if pybind_member(callee, "class_") {
            let (name, ty) = bound_class(recv, param)?;
            (Some(name), Some(ty))
        } else if pybind_member(callee, "module_") && recv.get_reference() == Some(param) {
            (None, None)
        } else {
            return None;
        };
        let args = call.get_arguments()?;
        let first = strip(*args.first()?);
        let (name, targets) = if let Some(name) = string_value(&first) {
            let arg = strip(*args.get(1)?);
            let mut targets = Vec::new();
            if arg.get_kind() == K::LambdaExpr {
                arg.visit_children(|e, _| {
                    if e.get_kind() == K::CallExpr {
                        targets.extend(target_usr(e));
                    }
                    Visit::Recurse
                });
            } else {
                targets.extend(target_usr(arg));
            }
            (name, targets)
        } else {
            ("__init__".into(), constructors(ty?, first)?)
        };
        let (file, line) = self.site(call.get_child(0)?)?;
        Some(RawPybindDef {
            module: module.to_owned(),
            class_name: class,
            py_name: name,
            target_usrs: targets,
            file,
            line,
        })
    }
}

fn initializer(var: Entity) -> Option<Entity> {
    let def = var.get_definition().unwrap_or(var);
    (def.get_kind() == K::VarDecl)
        .then(|| def.get_children().last().copied().map(strip))
        .flatten()
}

fn cpython_fields<'tu>(
    var: Entity<'tu>,
    name_field: &str,
    methods_field: &str,
) -> Option<(String, Option<Entity<'tu>>)> {
    let init = initializer(var)?;
    if init.get_kind() != K::InitListExpr {
        return None;
    }
    let record = var.get_type()?.get_canonical_type().get_declaration()?;
    let fields: Vec<_> = record
        .get_definition()
        .unwrap_or(record)
        .get_children()
        .into_iter()
        .filter(|e| e.get_kind() == K::FieldDecl)
        .collect();
    let (mut name, mut methods) = (None, None);
    let mut index = 0;
    for part in init.get_children() {
        // libclang wraps a designated initializer around its field reference and value.
        let (field, value) = if part.get_kind() == K::UnexposedExpr
            && let Some(member) = part.get_child(0).filter(|e| e.get_kind() == K::MemberRef)
            && let Some(field) = member.get_reference()
            && let Some(i) = fields.iter().position(|f| *f == field)
        {
            index = i;
            (Some(field), part.get_children().last().copied()?)
        } else {
            (fields.get(index).copied(), part)
        };
        index += 1;
        match field.and_then(|f| f.get_name()).as_deref() {
            Some(f) if f == name_field => name = string_value(&strip(value)),
            Some(f) if f == methods_field => methods = Some(value),
            _ => {}
        }
    }
    Some((name?, methods))
}

fn target_usr(expr: Entity) -> Option<String> {
    let expr = if expr.get_kind() == K::UnaryOperator {
        strip(expr.get_child(0)?)
    } else {
        expr
    };
    let target = origin(expr.get_reference()?);
    is_function(target.get_kind())
        .then(|| target.get_usr().map(|u| u.0))
        .flatten()
}

fn named_ref<'tu>(expr: Entity<'tu>, name: &str) -> Option<Entity<'tu>> {
    let r = expr.get_reference()?;
    (r.get_name().as_deref() == Some(name)).then_some(r)
}

fn pybind_member(e: Entity, class: &str) -> bool {
    e.get_semantic_parent()
        .is_some_and(|p| p.get_name().as_deref() == Some(class) && in_pybind11(p))
}

fn in_pybind11(mut e: Entity) -> bool {
    while let Some(parent) = e.get_semantic_parent() {
        if parent.get_kind() == K::Namespace && parent.get_name().as_deref() == Some("pybind11") {
            return true;
        }
        e = parent;
    }
    false
}

fn receiver(call: Entity) -> Option<Entity> {
    let member = strip(call.get_child(0)?);
    (member.get_kind() == K::MemberRefExpr)
        .then(|| member_base(&member).map(strip))
        .flatten()
}

fn bound_class<'tu>(mut expr: Entity<'tu>, param: Entity<'tu>) -> Option<(String, Type<'tu>)> {
    while let Some(def) = named_ref(expr, "def") {
        if !pybind_member(def, "class_") {
            return None;
        }
        expr = receiver(expr)?;
    }
    let expr = initialized_expr(expr);
    let ctor = expr.get_reference()?;
    if ctor.get_kind() != K::Constructor || !pybind_member(ctor, "class_") {
        return None;
    }
    let args = expr.get_arguments()?;
    let mut module = strip(*args.first()?);
    // pybind11 takes the class's scope as a handle, copied from the module.
    if let Some(copy) = module.get_reference()
        && copy.get_kind() == K::Constructor
        && pybind_member(copy, "handle")
    {
        module = strip(*module.get_arguments()?.first()?);
    }
    if module.get_reference() != Some(param) {
        return None;
    }
    let name = string_value(&strip(*args.get(1)?))?;
    let ty = expr
        .get_type()?
        .get_canonical_type()
        .get_template_argument_types()?
        .into_iter()
        .next()??;
    Some((name, ty))
}

fn constructors(ty: Type, init: Entity) -> Option<Vec<String>> {
    if !in_pybind11(named_ref(init, "init")?) {
        return None;
    }
    let params: Option<Vec<_>> = init
        .get_type()?
        .get_canonical_type()
        .get_template_argument_types()?
        .into_iter()
        .map(|t| t.map(|t| t.get_canonical_type()))
        .collect();
    let params = params?;
    let decl = ty.get_canonical_type().get_declaration()?;
    let decl = decl.get_definition().unwrap_or(decl);
    Some(
        decl.get_children()
            .into_iter()
            .filter_map(|ctor| {
                if ctor.get_kind() != K::Constructor {
                    return None;
                }
                let args = ctor.get_arguments()?;
                (args
                    .iter()
                    .map(|arg| arg.get_type().map(|ty| ty.get_canonical_type()))
                    .eq(params.iter().copied().map(Some)))
                .then(|| origin(ctor).get_usr().map(|u| u.0))
                .flatten()
            })
            .collect(),
    )
}

fn initialized_expr(e: Entity) -> Entity {
    let e = strip(e);
    if e.get_kind() == K::DeclRefExpr {
        e.get_reference().and_then(initializer).unwrap_or(e)
    } else {
        e
    }
}

fn embedded_call<'tu>(call: Entity<'tu>) -> Option<(String, String)> {
    let callee = call.get_reference()?;
    let name = callee.get_name()?;
    let first_arg = |e: Entity<'tu>| e.get_arguments()?.first().copied();
    let (import, attr) = match name.as_str() {
        "PyObject_CallObject" | "PyObject_CallNoArgs" | "PyObject_Call" => {
            let attr = initialized_expr(first_arg(call)?);
            named_ref(attr, "PyObject_GetAttrString")?;
            let args = attr.get_arguments()?;
            let import = initialized_expr(*args.first()?);
            named_ref(import, "PyImport_ImportModule")?;
            (import, *args.get(1)?)
        }
        "operator()" if in_pybind11(callee) => {
            let attr = strip(first_arg(call)?);
            if !in_pybind11(named_ref(attr, "attr")?) {
                return None;
            }
            let import = receiver(attr)?;
            if !pybind_member(named_ref(import, "import")?, "module_") {
                return None;
            }
            (import, first_arg(attr)?)
        }
        _ => return None,
    };
    Some((
        string_value(&strip(first_arg(import)?))?,
        string_value(&strip(attr))?,
    ))
}

pub(crate) fn resolve<'a>(
    tus: &[Tu],
    functions: &'a [Function],
    unit_target: impl Fn(usize) -> Option<&'a str>,
) -> ResolvedPyBridge {
    let mut out = ResolvedPyBridge::default();
    if tus.iter().all(|tu| tu.py.is_empty()) {
        return out;
    }
    let mut by_usr = HashMap::<_, Vec<_>>::new();
    for f in functions {
        if let Some(usr) = f.symbol.as_deref() {
            by_usr.entry(usr).or_default().push(f);
        }
    }
    for (unit, tu) in tus.iter().enumerate() {
        let target = unit_target(unit);
        let find = |usr: &str, file: Option<&str>| {
            by_usr
                .get(usr)?
                .iter()
                .min_by_key(|f| {
                    (
                        target.is_some_and(|t| t != f.krate),
                        file.is_some_and(|p| p != f.file),
                    )
                })
                .map(|f| f.id.clone())
        };
        for reg in &tu.py.cpython_methods {
            if let Some(id) = find(&reg.handler_usr, Some(&reg.file)) {
                out.bindings.push(PyBinding {
                    module: reg.module.clone(),
                    class_name: reg.class_name.clone(),
                    py_name: reg.py_name.clone(),
                    target_ids: vec![id],
                    via: "cpython".into(),
                    reg: format!("{}:{}", reg.file, reg.line),
                });
            }
        }
        for reg in &tu.py.pybind_defs {
            let mut ids: Vec<_> = reg
                .target_usrs
                .iter()
                .filter_map(|usr| find(usr, Some(&reg.file)))
                .collect();
            ids.sort_unstable();
            ids.dedup();
            if !ids.is_empty() {
                out.bindings.push(PyBinding {
                    module: reg.module.clone(),
                    class_name: reg.class_name.clone(),
                    py_name: reg.py_name.clone(),
                    target_ids: ids,
                    via: "pybind11".into(),
                    reg: format!("{}:{}", reg.file, reg.line),
                });
            }
        }
        for export in &tu.py.c_exports {
            if let Some(target_id) = find(&export.fn_usr, None) {
                out.c_exports.push(CExport {
                    symbol: export.symbol_name.clone(),
                    target_id,
                });
            }
        }
        for embed in &tu.py.embeds {
            if let Some(caller_id) = find(&embed.caller_usr, Some(&embed.file)) {
                out.embeds.push(PyEmbed {
                    caller_id,
                    module: embed.module.clone(),
                    attr: embed.attr.clone(),
                    loc: format!("{}:{}", embed.file, embed.line),
                });
            }
        }
    }
    out.bindings.sort_unstable();
    out.bindings.dedup();
    out.c_exports.sort_unstable();
    out.c_exports.dedup();
    out.embeds.sort_unstable();
    out.embeds.dedup();
    out
}
