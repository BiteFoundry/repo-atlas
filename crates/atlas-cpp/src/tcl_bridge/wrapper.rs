use super::reader::{
    Reader, case_index, constant_name, expression_tokens, glob, handler_ref, initializer,
    literal_arg, literal_arg_stripped, member_base, operand, qualified_name, string_table, var_ref,
};
use super::{
    Facts, RawAppVar, RawEval, RawMessage, RawReg, RawSubcmd, RawSwig, RawWrapper, RawWrapperCall,
};
use crate::parse::{Tu, is_container, is_function, origin};
use crate::tables::{self, strip};
use clang::{Entity, EntityKind as K, EntityVisitResult as Visit};
use std::collections::{BTreeMap, BTreeSet, HashMap};

impl Reader<'_> {
    pub(super) fn function(&mut self, function: Entity) {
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
                k if (is_container(k) || is_function(k)) && e.is_declaration() => {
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
            ) => self.create_command(call),
            Some("Tcl_GetIndexFromObj") => self.index_from_obj(call),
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
            _ => self.other_call(call, name.as_deref()),
        }
    }

    fn create_command(&mut self, call: Entity<'tu>) {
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

    fn index_from_obj(&mut self, call: Entity<'tu>) {
        if let Some(args) = call.get_arguments()
            && let [_, _, table, _, _, index] = args.as_slice()
            && strip(*index).get_kind() == K::UnaryOperator
            && let Some(index) = operand(*index).and_then(var_ref)
            && let Some(names) = var_ref(*table).and_then(string_table)
        {
            self.indices.insert(index.get_canonical_entity(), names);
        }
    }

    fn other_call(&mut self, call: Entity<'tu>, name: Option<&str>) {
        let target = if let Some(targets) = &mut self.swig_calls {
            let Some(target) = self.reader.target(call) else {
                return;
            };
            // SWIG's conversions (`SWIG_AsVal_int`, `SWIG_From_int`) are not the wrapped
            // function; Tcl's own (`Tcl_GetIntFromObj`) are never targets
            if !name.is_some_and(|n| n.starts_with("SWIG_")) {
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
            facts.configured_registration(*name, args.get(r.handler_arg), &caller_usr, &file, line);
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
        let mut handlers = Vec::new();
        let track_params = !self.params.is_empty();
        let stripped: Vec<_> = args.iter().map(|&arg| strip(arg)).collect();
        for (i, &arg) in stripped.iter().enumerate() {
            if track_params {
                let param = self.param_stripped(arg);
                forwarded += usize::from(param.is_some());
                params.push(param);
            }
            // what [`handler_ref`] reads a function from
            if matches!(
                arg.get_kind(),
                K::UnaryOperator | K::DeclRefExpr | K::MemberRefExpr
            ) && let Some(handler) = handler_ref(args[i])
            {
                handlers.push((i, handler));
            }
        }
        let forward = forwarded >= 2;
        // a literal is evaluated only beside a handler, and a handler counts only beside one
        let mut literals = Vec::new();
        if !handlers.is_empty() {
            let texts = stripped.iter().map(|&arg| literal_arg_stripped(arg));
            literals.extend((0..).zip(texts).filter_map(|(i, lit)| Some((i, lit?))));
            if literals.is_empty() {
                handlers.clear();
            }
        }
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
        for stmt in statements {
            let stmt = case_labels(stmt, names, &mut labels);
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

fn case_labels<'tu, 'a>(
    mut stmt: Entity<'tu>,
    names: &'a [Option<String>],
    labels: &mut Vec<&'a str>,
) -> Entity<'tu> {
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
    stmt
}

impl Facts {
    fn configured_registration(
        &mut self,
        name: Entity<'_>,
        handler: Option<&Entity<'_>>,
        caller_usr: &str,
        file: &str,
        line: u32,
    ) {
        match literal_arg(name) {
            Some(name) => {
                if let Some(handler_usr) = handler.and_then(|h| handler_ref(*h)) {
                    self.registrations.push(RawReg {
                        tcl_name: name.trim_start_matches("::").to_owned(),
                        handler_usr,
                        registrar_usr: Some(caller_usr.to_owned()),
                        file: file.to_owned(),
                        line,
                    });
                }
            }
            None => self.non_literal_registrations += 1,
        }
    }
}

/// Propagate each new signature through the callers that forward its two arguments.
pub(super) fn wrapper_signatures(tus: &[Tu]) -> HashMap<&str, BTreeSet<(usize, usize)>> {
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

pub(super) fn expand(
    calls: &[RawWrapperCall],
    signatures: &HashMap<&str, BTreeSet<(usize, usize)>>,
) -> Vec<RawReg> {
    let mut expanded = Vec::new();
    for call in calls {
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
    expanded
}
