//! CPython registrations, pybind11 bindings, C exports and embedded Python calls.
use crate::parse::file_cache::FileCache;
use crate::parse::{
    BridgeHints, Scope, Tu, is_container, is_function, member_base, origin, visit_decls,
};
use crate::tables::{string_value, strip, table_of};
use atlas_model::fx::FxHashMap;
use atlas_model::schema::Function;
use clang::{
    Entity, EntityKind as K, EntityVisitResult as Visit, Linkage, Type, TypeKind, Visibility,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Facts {
    pub cpython_methods: Vec<RawPyMethod>,
    pub pybind_defs: Vec<RawPybindDef>,
    pub c_exports: Vec<RawCExport>,
    pub embeds: Vec<RawPyEmbed>,
    #[serde(default)]
    pub extern_methods: Vec<RawExternMethods>,
    #[serde(default)]
    pub module_passes: Vec<RawModulePass>,
}

impl Facts {
    pub fn is_empty(&self) -> bool {
        self.cpython_methods.is_empty()
            && self.pybind_defs.is_empty()
            && self.c_exports.is_empty()
            && self.embeds.is_empty()
            && self.extern_methods.is_empty()
            && self.module_passes.is_empty()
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
    /// made on the module parameter of this helper (`void bind_sub(py::module_& m)`), whose
    /// modules are the ones `pybind11_init_*` functions pass down to it; `module` is empty
    #[serde(default)]
    pub helper: Option<String>,
}

/// A method table another unit defines (`extern PyMethodDef ext_methods[];`), by its USR.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RawExternMethods {
    pub module: String,
    pub class_name: Option<String>,
    pub table_usr: String,
}

/// `bind_sub(m)`: `caller` passes its module to `callee`; `module` is the name when `caller` is
/// `pybind11_init_<name>`, empty in a helper.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RawModulePass {
    pub module: String,
    pub caller: String,
    pub callee: String,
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

/// `hints`: what the walk of the calls saw in the bodies of `children`'s functions.
pub(crate) fn collect<'tu>(
    children: &[Entity<'tu>],
    scope: &Scope,
    hints: &mut BridgeHints<'tu>,
) -> Facts {
    let mut reader = Reader {
        scope,
        hints,
        module_classes: FxHashMap::default(),
        files: FileCache::default(),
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
    hints: &'scope mut BridgeHints<'tu>,
    /// a class a parameter points to → whether it is `pybind11::module_`
    module_classes: FxHashMap<Entity<'tu>, bool>,
    files: FileCache,
    facts: Facts,
    modules: Vec<Entity<'tu>>,
    types: Vec<Entity<'tu>>,
}

impl<'tu> Reader<'_, 'tu> {
    fn cpython_decl(&mut self, var: Entity<'tu>) {
        let ty = (var.get_type()).filter(|ty| cpython_type(*ty, &mut self.hints.types));
        match ty.map(|ty| ty.get_display_name()).as_deref() {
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
        self.files.shown(self.scope, &e)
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
        } else if var.get_definition().is_none()
            && let Some(usr) = var.get_usr()
        {
            self.facts.extern_methods.push(RawExternMethods {
                module: module.to_owned(),
                class_name: class.map(str::to_owned),
                table_usr: usr.0,
            });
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
        // the module: `pybind11_init_<name>`'s first parameter, or a helper's module parameter
        let params = e.get_arguments().unwrap_or_default();
        let module = match name.strip_prefix("pybind11_init_") {
            Some(name) => params.first().map(|p| (name.to_owned(), *p)),
            None => params
                .iter()
                .find(|p| self.is_module(**p))
                .map(|p| (String::new(), *p)),
        };
        if module.is_none() && !self.hints.may_have(&e, BridgeHints::PY) {
            return;
        }
        e.visit_children(|call, _| {
            if call.get_kind() == K::VarDecl {
                self.cpython_decl(call);
            } else if call.get_kind() == K::CallExpr {
                if let Some((name, param)) = &module {
                    if let Some(mut binding) = self.pybind_def(name, *param, call) {
                        binding.helper = name.is_empty().then(|| usr.0.clone());
                        self.facts.pybind_defs.push(binding);
                    }
                    if let Some(callee) = module_passed(call, *param) {
                        self.facts.module_passes.push(RawModulePass {
                            module: name.clone(),
                            caller: usr.0.clone(),
                            callee,
                        });
                    }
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

    /// A `pybind11::module_&` parameter.
    fn is_module(&mut self, param: Entity<'tu>) -> bool {
        let class = (param.get_type())
            .and_then(|t| t.get_pointee_type())
            .and_then(|t| t.get_canonical_type().get_declaration());
        class.is_some_and(|d| {
            *(self.module_classes.entry(d))
                .or_insert_with(|| d.get_name().as_deref() == Some("module_") && in_pybind11(d))
        })
    }

    fn site(&mut self, e: Entity) -> Option<(String, u32)> {
        let line = e.get_location()?.get_expansion_location().line;
        Some((self.file_of(e)?, line))
    }

    fn pybind_def(&mut self, module: &str, param: Entity, call: Entity) -> Option<RawPybindDef> {
        let callee = def_ref(call)?;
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
            helper: None,
        })
    }
}

/// Whether a variable of type `ty` can be one [`Reader::cpython_decl`] takes: by the name of the
/// type's declaration, kept in `named`. The type as written is printed only then.
pub(crate) fn cpython_type<'tu>(ty: Type<'tu>, named: &mut FxHashMap<Entity<'tu>, bool>) -> bool {
    use TypeKind::{Double, Float, LValueReference, Pointer, RValueReference};
    let other = [Float, Double, Pointer, LValueReference, RValueReference];
    if ty.is_integer() || other.contains(&ty.get_kind()) {
        return false;
    }
    ty.get_declaration().is_none_or(|d| {
        *named.entry(d).or_insert_with(|| {
            matches!(
                d.get_name().as_deref(),
                Some("PyModuleDef" | "PyTypeObject" | "_typeobject")
            )
        })
    })
}

/// Whether a call of `callee` can be one [`embedded_call`] takes.
pub(crate) fn embeds(callee: Entity) -> bool {
    match callee.get_name().as_deref() {
        Some("PyObject_CallObject" | "PyObject_CallNoArgs" | "PyObject_Call") => true,
        Some("operator()") => in_pybind11(callee),
        _ => false,
    }
}

/// The USR of the function `call` gives the module parameter `param` (`bind_sub(m)`).
fn module_passed(call: Entity, param: Entity) -> Option<String> {
    let callee = origin(call.get_reference()?);
    if !is_function(callee.get_kind()) || in_pybind11(callee) {
        return None;
    }
    call.get_arguments()?
        .into_iter()
        .any(|a| strip(a).get_reference() == Some(param))
        .then(|| callee.get_usr().map(|u| u.0))
        .flatten()
}

/// `def` or `def_static`.
fn def_ref(expr: Entity) -> Option<Entity> {
    named_ref(expr, "def").or_else(|| named_ref(expr, "def_static"))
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

fn target_usr(mut expr: Entity) -> Option<String> {
    // `py::overload_cast<int>(&f)`: the function given to its call operator
    if named_ref(expr, "operator()").is_some_and(in_pybind11) {
        expr = strip(*expr.get_arguments()?.last()?);
    }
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
    while let Some(def) = def_ref(expr) {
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
    if class_scope(*args.first()?)? != param {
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

fn class_scope(expr: Entity<'_>) -> Option<Entity<'_>> {
    let mut module = strip(expr);
    // pybind11 takes the class's scope as a handle, copied from the module.
    if let Some(copy) = module.get_reference()
        && copy.get_kind() == K::Constructor
        && pybind_member(copy, "handle")
    {
        module = strip(*module.get_arguments()?.first()?);
    }
    module.get_reference()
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
    let (import, attr) = match name.as_str() {
        "PyObject_CallObject" | "PyObject_CallNoArgs" | "PyObject_Call" => cpython_attr(call)?,
        "operator()" if in_pybind11(callee) => pybind_attr(call)?,
        _ => return None,
    };
    Some((
        string_value(&strip(*import.get_arguments()?.first()?))?,
        string_value(&strip(attr))?,
    ))
}

fn cpython_attr(call: Entity<'_>) -> Option<(Entity<'_>, Entity<'_>)> {
    let attr = initialized_expr(*call.get_arguments()?.first()?);
    named_ref(attr, "PyObject_GetAttrString")?;
    let args = attr.get_arguments()?;
    let import = initialized_expr(*args.first()?);
    named_ref(import, "PyImport_ImportModule")?;
    Some((import, *args.get(1)?))
}

fn pybind_attr(call: Entity<'_>) -> Option<(Entity<'_>, Entity<'_>)> {
    let attr = strip(*call.get_arguments()?.first()?);
    if !in_pybind11(named_ref(attr, "attr")?) {
        return None;
    }
    let import = receiver(attr)?;
    if !pybind_member(named_ref(import, "import")?, "module_") {
        return None;
    }
    Some((import, *attr.get_arguments()?.first()?))
}

// the modules each helper is given, from `pybind11_init_*` down the helpers it calls
fn helper_modules(tus: &[Tu]) -> HashMap<&str, BTreeSet<&str>> {
    let passes: Vec<&RawModulePass> = tus.iter().flat_map(|tu| &tu.py.module_passes).collect();
    let mut given = HashMap::<&str, BTreeSet<&str>>::new();
    let mut work: Vec<(&str, &str)> = passes
        .iter()
        .filter(|p| !p.module.is_empty())
        .map(|p| (p.callee.as_str(), p.module.as_str()))
        .collect();
    while let Some((f, module)) = work.pop() {
        if given.entry(f).or_default().insert(module) {
            work.extend(
                passes
                    .iter()
                    .filter(|p| p.module.is_empty() && p.caller == f)
                    .map(|p| (p.callee.as_str(), module)),
            );
        }
    }
    given
}

fn bind_pybind(
    bindings: &mut Vec<PyBinding>,
    defs: &[RawPybindDef],
    given: &HashMap<&str, BTreeSet<&str>>,
    find: &impl Fn(&str, Option<&str>) -> Option<String>,
) {
    for reg in defs {
        let mut ids: Vec<_> = reg
            .target_usrs
            .iter()
            .filter_map(|usr| find(usr, Some(&reg.file)))
            .collect();
        ids.sort_unstable();
        ids.dedup();
        if ids.is_empty() {
            continue;
        }
        let modules: Vec<&str> = match &reg.helper {
            None => vec![reg.module.as_str()],
            Some(h) => given
                .get(h.as_str())
                .into_iter()
                .flatten()
                .copied()
                .collect(),
        };
        for module in modules {
            bindings.push(PyBinding {
                module: module.to_owned(),
                class_name: reg.class_name.clone(),
                py_name: reg.py_name.clone(),
                target_ids: ids.clone(),
                via: "pybind11".into(),
                reg: format!("{}:{}", reg.file, reg.line),
            });
        }
    }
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
    // method tables by variable USR, for the units that name one another unit defines
    let mut tables = HashMap::new();
    for t in tus.iter().flat_map(|tu| &tu.indirect.table_defs) {
        tables.entry(t.usr.as_str()).or_insert(t);
    }
    let given = helper_modules(tus);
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
        let externs: Vec<RawPyMethod> = tu
            .py
            .extern_methods
            .iter()
            .filter_map(|r| Some((r, *tables.get(r.table_usr.as_str())?)))
            .flat_map(|(r, t)| {
                t.entries.iter().map(move |e| RawPyMethod {
                    module: r.module.clone(),
                    class_name: r.class_name.clone(),
                    py_name: e.name.clone(),
                    handler_usr: e.func.clone(),
                    file: e.file.clone().unwrap_or_else(|| t.file.clone()),
                    line: e.at.line,
                })
            })
            .collect();
        for reg in tu.py.cpython_methods.iter().chain(&externs) {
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
        bind_pybind(&mut out.bindings, &tu.py.pybind_defs, &given, &find);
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
