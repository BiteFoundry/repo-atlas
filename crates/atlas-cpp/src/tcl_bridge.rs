//! Tcl registrations, subcommand dispatch and outbound scripts from the C/C++ AST.
use crate::parse::{Scope, Tu, is_container, is_function, origin, visit_decls};
use crate::tables::{self, string_value, strip};
use atlas_model::schema::Function;
use clang::{Entity, EntityKind as K, EntityVisitResult as Visit, EvaluationResult, TypeKind};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Facts {
    pub registrations: Vec<RawReg>,
    pub subcommands: Vec<RawSubcmd>,
    pub swig_targets: Vec<RawSwig>,
    pub evals: Vec<RawEval>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub wrappers: Vec<RawWrapper>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub wrapper_calls: Vec<RawWrapperCall>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub app_vars: Vec<RawAppVar>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<RawMessage>,
    /// configured registrations and references whose name is not a literal
    #[serde(default, skip_serializing_if = "is_zero")]
    pub non_literal_registrations: usize,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

impl Facts {
    pub fn is_empty(&self) -> bool {
        self.registrations.is_empty()
            && self.subcommands.is_empty()
            && self.swig_targets.is_empty()
            && self.evals.is_empty()
            && self.wrappers.is_empty()
            && self.wrapper_calls.is_empty()
            && self.app_vars.is_empty()
            && self.messages.is_empty()
            && self.non_literal_registrations == 0
    }

    pub(crate) fn shrink(&mut self) {
        self.registrations.shrink_to_fit();
        self.subcommands.shrink_to_fit();
        for subcommand in &mut self.subcommands {
            subcommand.target_usrs.shrink_to_fit();
        }
        self.swig_targets.shrink_to_fit();
        self.evals.shrink_to_fit();
        self.wrappers.shrink_to_fit();
        self.wrapper_calls.shrink_to_fit();
        for call in &mut self.wrapper_calls {
            call.literals.shrink_to_fit();
            call.handlers.shrink_to_fit();
        }
        self.app_vars.shrink_to_fit();
        self.messages.shrink_to_fit();
    }
}

/// A definition (`is_define`) or a read of an application variable (C8).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RawAppVar {
    pub name: String,
    pub caller_usr: String,
    pub check_handler_usr: Option<String>,
    pub is_define: bool,
    pub file: String,
    pub line: u32,
}

/// An emitted message, by its literal ID or the name of its enum constant (C8).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RawMessage {
    pub id: String,
    pub caller_usr: String,
    pub file: String,
    pub line: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum RawWrapper {
    Direct {
        usr: String,
        name_param: usize,
        handler_param: usize,
    },
    Forward {
        usr: String,
        callee_usr: String,
        params: Vec<Option<usize>>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RawWrapperCall {
    pub callee_usr: String,
    pub registrar_usr: String,
    pub literals: Vec<(usize, String)>,
    pub handlers: Vec<(usize, String)>,
    pub file: String,
    pub line: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RawReg {
    pub tcl_name: String,
    pub handler_usr: String,
    pub registrar_usr: Option<String>,
    pub file: String,
    pub line: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RawSubcmd {
    pub handler_usr: String,
    pub subcmd_name: String,
    pub target_usrs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RawSwig {
    pub wrapper_usr: String,
    pub target_usr: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RawEval {
    pub caller_usr: String,
    pub is_file: bool,
    pub text: String,
    pub file: String,
    pub line: u32,
}

/// Bridge facts whose references use the same IDs as the assembled Atlas.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ResolvedTclBridge {
    pub commands: Vec<TclCommand>,
    pub subcommands: Vec<TclSubcommand>,
    pub evals: Vec<TclEval>,
    pub app_vars: Vec<AppVarSurface>,
    pub messages: Vec<MessageSurface>,
    pub non_literal_registrations: usize,
}

impl ResolvedTclBridge {
    pub fn is_empty(&self) -> bool {
        self.commands.is_empty()
            && self.subcommands.is_empty()
            && self.evals.is_empty()
            && self.app_vars.is_empty()
            && self.messages.is_empty()
            && self.non_literal_registrations == 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct AppVarSurface {
    pub name: String,
    pub caller_id: String,
    pub check_handler_id: Option<String>,
    pub is_define: bool,
    pub reg: String,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct MessageSurface {
    pub id: String,
    pub caller_id: String,
    pub reg: String,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct TclCommand {
    pub tcl_name: String,
    pub handler_id: String,
    pub swig_target_id: Option<String>,
    pub registrar_id: Option<String>,
    pub reg: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TclSubcommand {
    pub tcl_name: String,
    pub subcmd_name: String,
    pub target_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct TclEval {
    pub caller_id: String,
    pub is_file: bool,
    pub text: String,
    pub loc: String,
}

/// Read the AST of the already parsed unit, keeping facts in repository files.
pub(crate) fn collect(children: &[Entity], scope: &Scope) -> Facts {
    let mut reader = Reader {
        scope,
        configured: !scope.command_registrars.is_empty()
            || scope.app_vars.is_some()
            || scope.messages.is_some(),
        files: HashMap::new(),
        facts: Facts::default(),
    };
    visit_decls(children, scope, |e| {
        if is_function(e.get_kind()) && e.is_definition() && reader.file_ref(&e).is_some() {
            reader.function(e);
        }
    });
    reader.facts
}

struct Reader<'a> {
    scope: &'a Scope,
    /// the scope names registrars, app variables or messages (C8)
    configured: bool,
    files: HashMap<PathBuf, Option<String>>,
    facts: Facts,
}

impl Reader<'_> {
    fn file_of(&mut self, e: &Entity) -> Option<String> {
        self.file_ref(e).map(str::to_owned)
    }

    fn file_ref(&mut self, e: &Entity) -> Option<&str> {
        let path = e.get_location()?.get_expansion_location().file?.get_path();
        self.files
            .entry(path)
            .or_insert_with_key(|path| self.scope.shown(path))
            .as_deref()
    }

    fn target(&mut self, e: Entity) -> Option<String> {
        let callee = origin(e.get_reference()?);
        if !is_function(callee.get_kind()) || callee.get_name()?.starts_with("Tcl_") {
            return None;
        }
        self.file_ref(&callee)?;
        Some(callee.get_usr()?.0)
    }

    fn function(&mut self, function: Entity) {
        let Some(usr) = origin(function).get_usr().map(|u| u.0) else {
            return;
        };
        let mut body = Body {
            reader: self,
            usr: &usr,
            params: function.get_arguments().unwrap_or_default(),
            loops: Vec::new(),
            indices: HashMap::new(),
            swig_calls: function
                .get_name()
                .is_some_and(|name| name.starts_with("_wrap_"))
                .then(BTreeSet::new),
        };
        body.walk(function);
        if let Some(targets) = body.swig_calls
            && targets.len() == 1
            && let Some(target_usr) = targets.into_iter().next()
        {
            self.facts.swig_targets.push(RawSwig {
                wrapper_usr: usr,
                target_usr,
            });
        }
    }
}

struct Body<'a, 'scope, 'tu> {
    reader: &'a mut Reader<'scope>,
    usr: &'a str,
    params: Vec<Entity<'tu>>,
    loops: Vec<Entity<'tu>>,
    indices: HashMap<Entity<'tu>, Vec<Option<String>>>,
    swig_calls: Option<BTreeSet<String>>,
}

impl<'tu> Body<'_, '_, 'tu> {
    fn walk(&mut self, parent: Entity<'tu>) {
        parent.visit_children(|e, _| {
            match e.get_kind() {
                K::ForStmt | K::ForRangeStmt | K::WhileStmt | K::DoStmt => {
                    self.loops.push(e);
                    self.walk(e);
                    self.loops.pop();
                    return Visit::Continue;
                }
                K::CallExpr => self.call(e),
                K::SwitchStmt => self.switch(e),
                K::LambdaExpr => return Visit::Continue,
                _ if e.is_declaration()
                    && (is_container(e.get_kind()) || is_function(e.get_kind())) =>
                {
                    return Visit::Continue;
                }
                _ => {}
            }
            Visit::Recurse
        });
    }

    fn call(&mut self, call: Entity<'tu>) {
        // libclang refers a call through `(stubs->f)(...)` to nothing: the member is the callee
        let callee = call
            .get_reference()
            .or_else(|| strip(call.get_child(0)?).get_reference());
        let name = callee.and_then(|r| r.get_name());
        if self.reader.configured
            && let (Some(callee), Some(name)) = (callee, name.as_deref())
        {
            self.configured(call, callee, name);
        }
        match name.as_deref() {
            // Tcl 9's `Tcl_CreateObjCommand2`, also through the stubs table
            // (`tclStubsPtr->tcl_CreateObjCommand2`)
            Some(
                "Tcl_CreateObjCommand"
                | "Tcl_CreateCommand"
                | "Tcl_CreateObjCommand2"
                | "tcl_CreateObjCommand2",
            ) => {
                if let Some(args) = call.get_arguments()
                    && let [_, name, handler, ..] = args.as_slice()
                {
                    if let (Some(name_param), Some(handler_param)) =
                        (self.param(*name), self.param(*handler))
                    {
                        self.reader.facts.wrappers.push(RawWrapper::Direct {
                            usr: self.usr.to_owned(),
                            name_param,
                            handler_param,
                        });
                    } else {
                        self.register(call, *name, *handler);
                    }
                }
            }
            Some("Tcl_GetIndexFromObj") => {
                if let Some(args) = call.get_arguments()
                    && let [_, _, table, _, _, index] = args.as_slice()
                    && strip(*index).get_kind() == K::UnaryOperator
                    && let Some(index) = operand(*index).and_then(var_ref)
                    && let Some(names) = var_ref(*table).and_then(string_table)
                {
                    self.indices.insert(index.get_canonical_entity(), names);
                }
            }
            Some(api @ ("Tcl_Eval" | "Tcl_EvalEx" | "Tcl_GlobalEval" | "Tcl_EvalFile")) => {
                if let Some(text) = call.get_arguments().and_then(|a| literal_arg(*a.get(1)?))
                    && let Some((file, line)) = self.location(call)
                {
                    self.reader.facts.evals.push(RawEval {
                        caller_usr: self.usr.to_owned(),
                        is_file: api == "Tcl_EvalFile",
                        text,
                        file,
                        line,
                    });
                }
            }
            _ => {
                let target = if let Some(targets) = &mut self.swig_calls {
                    let Some(target) = self.reader.target(call) else {
                        return;
                    };
                    // SWIG's conversions (`SWIG_AsVal_int`, `SWIG_From_int`) are not the wrapped
                    // function; Tcl's own (`Tcl_GetIntFromObj`) are never targets
                    if !name.as_deref().is_some_and(|n| n.starts_with("SWIG_")) {
                        targets.insert(target.clone());
                    }
                    Some(target)
                } else {
                    None
                };
                if let Some(args) = call.get_arguments()
                    && args.len() >= 2
                {
                    self.wrapper_call(call, &args, target);
                }
            }
        }
    }

    /// Registrars, app variables and messages named in `atlas.toml` (C8).
    fn configured(&mut self, call: Entity<'tu>, callee: Entity<'tu>, name: &str) {
        let scope = self.reader.scope;
        let mut qualified = None;
        let mut is = |pattern: &String| {
            let full = pattern.contains("::");
            let text = if full {
                qualified
                    .get_or_insert_with(|| qualified_name(callee))
                    .as_str()
            } else {
                name
            };
            glob(pattern.as_bytes(), text.as_bytes())
        };
        let registrar = scope.command_registrars.iter().find(|r| is(&r.function));
        let vars = scope.app_vars.as_ref();
        let define = vars.is_some_and(|v| v.define_fns.iter().any(&mut is));
        let read = !define && vars.is_some_and(|v| v.read_fns.iter().any(&mut is));
        let message = scope
            .messages
            .as_ref()
            .filter(|m| m.emit_fns.iter().any(is));
        if registrar.is_none() && !define && !read && message.is_none() {
            return;
        }
        let args = call.get_arguments().unwrap_or_default();
        let Some((file, line)) = self.location(call) else {
            return;
        };
        let caller_usr = self.usr.to_owned();
        let facts = &mut self.reader.facts;
        if let Some(r) = registrar
            && let Some(name) = args.get(r.name_arg)
        {
            match literal_arg(*name) {
                Some(name) => {
                    if let Some(handler_usr) = args.get(r.handler_arg).and_then(|h| handler_ref(*h))
                    {
                        facts.registrations.push(RawReg {
                            tcl_name: name.trim_start_matches("::").to_owned(),
                            handler_usr,
                            registrar_usr: Some(caller_usr.clone()),
                            file: file.clone(),
                            line,
                        });
                    }
                }
                None => facts.non_literal_registrations += 1,
            }
        }
        if let Some(cfg) = vars.filter(|_| define || read) {
            match args
                .get(cfg.name_arg.unwrap_or(0))
                .and_then(|a| literal_arg(*a))
            {
                Some(name) => facts.app_vars.push(RawAppVar {
                    name,
                    caller_usr: caller_usr.clone(),
                    check_handler_usr: cfg
                        .check_arg
                        .filter(|_| define)
                        .and_then(|i| handler_ref(*args.get(i)?)),
                    is_define: define,
                    file: file.clone(),
                    line,
                }),
                None => facts.non_literal_registrations += 1,
            }
        }
        if let Some(cfg) = message {
            let id = args.get(cfg.id_arg.unwrap_or(0)).and_then(|a| {
                let a = strip(*a);
                literal_arg_stripped(a).or_else(|| constant_name(a))
            });
            match id {
                Some(id) => facts.messages.push(RawMessage {
                    id,
                    caller_usr,
                    file,
                    line,
                }),
                None => facts.non_literal_registrations += 1,
            }
        }
    }

    fn param(&self, arg: Entity<'tu>) -> Option<usize> {
        self.param_stripped(strip(arg))
    }

    fn param_stripped(&self, arg: Entity<'tu>) -> Option<usize> {
        if arg.get_kind() != K::DeclRefExpr {
            return None;
        }
        let decl = arg.get_reference()?;
        self.params.iter().position(|param| *param == decl)
    }

    /// `target` is the callee when already looked up; otherwise it is looked up only when the
    /// call forwards parameters or passes a literal with a handler.
    fn wrapper_call(&mut self, call: Entity<'tu>, args: &[Entity<'tu>], target: Option<String>) {
        let mut params = Vec::new();
        let mut forwarded = 0usize;
        let mut literals = Vec::new();
        let track_params = !self.params.is_empty();
        for (i, &arg) in args.iter().enumerate() {
            let arg = strip(arg);
            if track_params {
                let param = self.param_stripped(arg);
                forwarded += usize::from(param.is_some());
                params.push(param);
            }
            if let Some(lit) = literal_arg_stripped(arg) {
                literals.push((i, lit));
            }
        }
        let forward = forwarded >= 2;
        let handlers: Vec<_> = if literals.is_empty() {
            Vec::new()
        } else {
            args.iter()
                .enumerate()
                .filter_map(|(i, arg)| Some((i, handler_ref(*arg)?)))
                .collect()
        };
        if !forward && handlers.is_empty() {
            return;
        }
        let Some(callee_usr) = target.or_else(|| self.reader.target(call)) else {
            return;
        };
        if forward {
            self.reader.facts.wrappers.push(RawWrapper::Forward {
                usr: self.usr.to_owned(),
                callee_usr: callee_usr.clone(),
                params,
            });
        }
        if !handlers.is_empty()
            && let Some((file, line)) = self.location(call)
        {
            self.reader.facts.wrapper_calls.push(RawWrapperCall {
                callee_usr,
                registrar_usr: self.usr.to_owned(),
                literals,
                handlers,
                file,
                line,
            });
        }
    }

    fn location(&mut self, call: Entity<'tu>) -> Option<(String, u32)> {
        Some((
            self.reader.file_of(&call)?,
            call.get_location()?.get_expansion_location().line,
        ))
    }

    fn register(&mut self, call: Entity<'tu>, name: Entity<'tu>, handler: Entity<'tu>) {
        let Some((file, line)) = self.location(call) else {
            return;
        };
        let make = |name: String, handler_usr| RawReg {
            tcl_name: name.trim_start_matches("::").to_owned(),
            handler_usr,
            registrar_usr: Some(self.usr.to_owned()),
            file: file.clone(),
            line,
        };
        if let Some(name) = literal_arg(name)
            && let Some(handler) = handler_ref(handler)
        {
            self.reader.facts.registrations.push(make(name, handler));
        } else if let Some(table) = self.loop_table(name, handler)
            && let Some(table) = tables::table_of(table, &mut |e| self.reader.file_of(e))
        {
            self.reader
                .facts
                .registrations
                .extend(table.entries.into_iter().map(|e| make(e.name, e.func)));
        }
    }

    /// Both operands must read fields of the same table row in an enclosing loop.
    fn loop_table(&self, name: Entity<'tu>, handler: Entity<'tu>) -> Option<Entity<'tu>> {
        let name = member_base(name)?;
        let handler = member_base(handler)?;
        if self.loops.is_empty() || expression_tokens(name)? != expression_tokens(handler)? {
            return None;
        }
        if name.get_kind() == K::ArraySubscriptExpr {
            return operand(name).and_then(var_ref);
        }
        let row = var_ref(name)?;
        for loop_expr in self
            .loops
            .iter()
            .rev()
            .filter(|e| e.get_kind() == K::ForRangeStmt)
        {
            let children = loop_expr.get_children();
            if let [binding, range, _] = children.as_slice()
                && *binding == row
            {
                return var_ref(*range);
            }
        }
        // Sentinel loops commonly initialize a pointer to the table and advance it.
        initializer(row).and_then(var_ref)
    }

    fn switch(&mut self, switch: Entity<'tu>) {
        if self.indices.is_empty() {
            return;
        }
        let children = switch.get_children();
        let [.., cond, body] = children.as_slice() else {
            return;
        };
        let Some(names) =
            var_ref(*cond).and_then(|idx| self.indices.get(&idx.get_canonical_entity()))
        else {
            return;
        };
        let statements = if body.get_kind() == K::CompoundStmt {
            body.get_children()
        } else {
            vec![*body]
        };
        let mut labels = Vec::new();
        let mut targets = BTreeMap::<_, BTreeSet<_>>::new();
        for mut stmt in statements {
            if matches!(stmt.get_kind(), K::CaseStmt | K::DefaultStmt) {
                labels.clear();
                // Clang nests consecutive labels, then puts later statements beside the case.
                loop {
                    let kids = stmt.get_children();
                    match (stmt.get_kind(), kids.as_slice()) {
                        (K::CaseStmt, [value, next]) => {
                            if let Some(name) = case_index(*value)
                                .and_then(|i| names.get(i))
                                .and_then(Option::as_deref)
                            {
                                labels.push(name);
                            }
                            stmt = *next;
                        }
                        (K::DefaultStmt, [next]) => stmt = *next,
                        _ => break,
                    }
                }
            }
            if !labels.is_empty() {
                let mut add = |e: Entity| {
                    if e.get_kind() == K::CallExpr
                        && let Some(target) = self.reader.target(e)
                    {
                        for &label in &labels {
                            targets.entry(label).or_default().insert(target.clone());
                        }
                    }
                };
                add(stmt);
                if stmt.get_kind() != K::LambdaExpr {
                    stmt.visit_children(|e, _| {
                        if e.get_kind() == K::LambdaExpr {
                            return Visit::Continue;
                        }
                        add(e);
                        Visit::Recurse
                    });
                }
            }
        }
        self.reader
            .facts
            .subcommands
            .extend(targets.into_iter().map(|(name, targets)| RawSubcmd {
                handler_usr: self.usr.to_owned(),
                subcmd_name: name.to_owned(),
                target_usrs: targets.into_iter().collect(),
            }));
    }
}

/// `*` matches any run of characters.
fn glob(pattern: &[u8], text: &[u8]) -> bool {
    match pattern {
        [] => text.is_empty(),
        [b'*', rest @ ..] => (0..=text.len()).any(|i| glob(rest, &text[i..])),
        [c, rest @ ..] => text.first() == Some(c) && glob(rest, &text[1..]),
    }
}

/// The name with its namespaces and classes: `app::Registry::add`.
fn qualified_name(e: Entity) -> String {
    let mut parts = vec![e.get_name().unwrap_or_default()];
    let mut parent = e.get_semantic_parent();
    while let Some(p) = parent {
        if is_container(p.get_kind())
            && let Some(name) = p.get_name()
        {
            parts.push(name);
        }
        parent = p.get_semantic_parent();
    }
    parts.reverse();
    parts.join("::")
}

/// The name of an enum constant or of a constant variable used as a message ID.
fn constant_name(e: Entity) -> Option<String> {
    if e.get_kind() != K::DeclRefExpr {
        return None;
    }
    let decl = e.get_reference()?;
    let constant = match decl.get_kind() {
        K::EnumConstantDecl => true,
        K::VarDecl => decl.get_type()?.is_const_qualified(),
        _ => false,
    };
    constant.then(|| decl.get_name()).flatten()
}

fn operand(e: Entity) -> Option<Entity> {
    strip(e).get_child(0).map(strip)
}

fn var_ref(e: Entity) -> Option<Entity> {
    let e = strip(e);
    if e.get_kind() != K::DeclRefExpr {
        return None;
    }
    let var = e.get_reference()?;
    (var.get_kind() == K::VarDecl).then_some(var)
}

fn initializer(var: Entity) -> Option<Entity> {
    var.get_definition()
        .unwrap_or(var)
        .get_children()
        .into_iter()
        .last()
        .map(strip)
}

fn member_base(e: Entity) -> Option<Entity> {
    let e = strip(e);
    (e.get_kind() == K::MemberRefExpr)
        .then(|| operand(e))
        .flatten()
}

fn expression_tokens(e: Entity) -> Option<Vec<String>> {
    let tokens: Vec<_> = e
        .get_range()?
        .tokenize()
        .iter()
        .map(|t| t.get_spelling())
        .collect();
    (!tokens.is_empty()).then_some(tokens)
}

fn handler_ref(e: Entity) -> Option<String> {
    let mut e = strip(e);
    if e.get_kind() == K::UnaryOperator {
        e = operand(e)?;
    }
    if !matches!(e.get_kind(), K::DeclRefExpr | K::MemberRefExpr) {
        return None;
    }
    let handler = origin(e.get_reference()?);
    is_function(handler.get_kind())
        .then(|| handler.get_usr().map(|u| u.0))
        .flatten()
}

fn literal_arg(e: Entity) -> Option<String> {
    literal_arg_stripped(strip(e))
}

fn literal_arg_stripped(e: Entity) -> Option<String> {
    string_value(&e).or_else(|| {
        let var = var_ref(e)?;
        let pointee = var.get_type()?.get_canonical_type().get_pointee_type()?;
        if !pointee.is_const_qualified() {
            return None;
        }
        string_value(&initializer(var)?)
    })
}

fn string_table(var: Entity) -> Option<Vec<Option<String>>> {
    if !matches!(
        var.get_type()?.get_canonical_type().get_kind(),
        TypeKind::ConstantArray | TypeKind::IncompleteArray
    ) {
        return None;
    }
    let init = initializer(var)?;
    (init.get_kind() == K::InitListExpr).then(|| {
        // Keep the slots of nonliteral entries so the index still matches the C array.
        init.get_children()
            .into_iter()
            .map(|e| string_value(&strip(e)))
            .collect()
    })
}

fn case_index(e: Entity) -> Option<usize> {
    match e.evaluate()? {
        EvaluationResult::UnsignedInteger(n) => n.try_into().ok(),
        EvaluationResult::SignedInteger(n) => n.try_into().ok(),
        _ => None,
    }
}

/// Propagate each new signature through the callers that forward its two arguments.
fn wrapper_signatures(tus: &[Tu]) -> HashMap<&str, BTreeSet<(usize, usize)>> {
    let mut callers = HashMap::<_, Vec<_>>::new();
    let mut pending = Vec::new();
    for wrapper in tus.iter().flat_map(|tu| &tu.tcl.wrappers) {
        match wrapper {
            RawWrapper::Direct {
                usr,
                name_param,
                handler_param,
            } => pending.push((usr.as_str(), *name_param, *handler_param)),
            RawWrapper::Forward {
                usr,
                callee_usr,
                params,
            } => callers
                .entry(callee_usr.as_str())
                .or_default()
                .push((usr.as_str(), params)),
        }
    }
    let mut seen = HashMap::<_, BTreeSet<_>>::new();
    while let Some((usr, name, handler)) = pending.pop() {
        if seen.entry(usr).or_default().insert((name, handler)) {
            for &(caller, args) in callers.get(usr).into_iter().flatten() {
                if let (Some(Some(n)), Some(Some(h))) = (args.get(name), args.get(handler)) {
                    pending.push((caller, *n, *h));
                }
            }
        }
    }
    seen
}

pub(crate) fn resolve<'a>(
    tus: &[Tu],
    functions: &'a [Function],
    unit_target: impl Fn(usize) -> Option<&'a str>,
) -> ResolvedTclBridge {
    if tus.iter().all(|tu| tu.tcl.is_empty()) {
        return ResolvedTclBridge::default();
    }
    let mut by_usr = HashMap::<_, Vec<_>>::new();
    for f in functions {
        if let Some(usr) = f.symbol.as_deref() {
            by_usr.entry(usr).or_default().push(f);
        }
    }
    let find = |usr: &str, target: Option<&str>, file: Option<&str>| -> Option<&Function> {
        by_usr.get(usr)?.iter().copied().min_by_key(|f| {
            (
                target.is_some_and(|t| t != f.krate),
                file.is_some_and(|p| p != f.file),
            )
        })
    };
    let mut wrappers = HashMap::<_, BTreeSet<_>>::new();
    let mut dispatch = HashMap::<_, BTreeMap<_, BTreeSet<_>>>::new();
    for (unit, tu) in tus.iter().enumerate() {
        let target = unit_target(unit);
        for swig in &tu.tcl.swig_targets {
            if let Some(wrapper) = find(&swig.wrapper_usr, target, None)
                && let Some(callee) = find(&swig.target_usr, Some(&wrapper.krate), None)
            {
                wrappers.entry(&wrapper.id).or_default().insert(&callee.id);
            }
        }
        for sub in &tu.tcl.subcommands {
            if let Some(handler) = find(&sub.handler_usr, target, None) {
                dispatch
                    .entry(&handler.id)
                    .or_default()
                    .entry(&sub.subcmd_name)
                    .or_default()
                    .extend(
                        sub.target_usrs
                            .iter()
                            .filter_map(|usr| find(usr, Some(&handler.krate), None).map(|f| &f.id)),
                    );
            }
        }
    }
    let signatures = wrapper_signatures(tus);
    let mut out = ResolvedTclBridge {
        non_literal_registrations: tus.iter().map(|tu| tu.tcl.non_literal_registrations).sum(),
        ..Default::default()
    };
    let mut subcommands = BTreeMap::<_, BTreeSet<_>>::new();
    for (unit, tu) in tus.iter().enumerate() {
        let target = unit_target(unit);
        let mut expanded = Vec::new();
        for call in &tu.tcl.wrapper_calls {
            for (name, handler) in signatures
                .get(call.callee_usr.as_str())
                .into_iter()
                .flatten()
            {
                if let Some((_, literal)) = call.literals.iter().find(|(i, _)| i == name)
                    && let Some((_, handler_usr)) = call.handlers.iter().find(|(i, _)| i == handler)
                {
                    expanded.push(RawReg {
                        tcl_name: literal.trim_start_matches("::").to_owned(),
                        handler_usr: handler_usr.clone(),
                        registrar_usr: Some(call.registrar_usr.clone()),
                        file: call.file.clone(),
                        line: call.line,
                    });
                }
            }
        }
        for reg in tu.tcl.registrations.iter().chain(&expanded) {
            let registrar = reg
                .registrar_usr
                .as_deref()
                .and_then(|usr| find(usr, target, Some(&reg.file)));
            let target = registrar.map(|f| f.krate.as_str()).or(target);
            let Some(handler) = find(&reg.handler_usr, target, Some(&reg.file)) else {
                continue;
            };
            let swig_target_id = wrappers
                .get(&handler.id)
                .filter(|ids| ids.len() == 1)
                .and_then(|ids| ids.first().map(|id| (*id).clone()));
            out.commands.push(TclCommand {
                tcl_name: reg.tcl_name.clone(),
                handler_id: handler.id.clone(),
                swig_target_id,
                registrar_id: registrar.map(|f| f.id.clone()),
                reg: format!("{}:{}", reg.file, reg.line),
            });
            if let Some(cases) = dispatch.get(&handler.id) {
                for (name, ids) in cases {
                    if !ids.is_empty() {
                        subcommands
                            .entry((reg.tcl_name.clone(), *name))
                            .or_default()
                            .extend(ids.iter().copied());
                    }
                }
            }
        }
        for var in &tu.tcl.app_vars {
            if let Some(caller) = find(&var.caller_usr, target, Some(&var.file)) {
                let check = var.check_handler_usr.as_deref();
                out.app_vars.push(AppVarSurface {
                    name: var.name.clone(),
                    caller_id: caller.id.clone(),
                    check_handler_id: check
                        .and_then(|usr| find(usr, Some(&caller.krate), Some(&var.file)))
                        .map(|f| f.id.clone()),
                    is_define: var.is_define,
                    reg: format!("{}:{}", var.file, var.line),
                });
            }
        }
        for msg in &tu.tcl.messages {
            if let Some(caller) = find(&msg.caller_usr, target, Some(&msg.file)) {
                out.messages.push(MessageSurface {
                    id: msg.id.clone(),
                    caller_id: caller.id.clone(),
                    reg: format!("{}:{}", msg.file, msg.line),
                });
            }
        }
        for eval in &tu.tcl.evals {
            if let Some(caller) = find(&eval.caller_usr, target, Some(&eval.file)) {
                out.evals.push(TclEval {
                    caller_id: caller.id.clone(),
                    is_file: eval.is_file,
                    text: eval.text.clone(),
                    loc: format!("{}:{}", eval.file, eval.line),
                });
            }
        }
    }
    out.subcommands = subcommands
        .into_iter()
        .map(|((name, sub), ids)| TclSubcommand {
            tcl_name: name,
            subcmd_name: sub.clone(),
            target_ids: ids.into_iter().cloned().collect(),
        })
        .collect();
    out.commands.sort_unstable();
    out.commands.dedup();
    out.evals.sort_unstable();
    out.evals.dedup();
    out.app_vars.sort_unstable();
    out.app_vars.dedup();
    out.messages.sort_unstable();
    out.messages.dedup();
    out
}
