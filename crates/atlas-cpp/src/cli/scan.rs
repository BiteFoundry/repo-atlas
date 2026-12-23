use super::comparisons::{
    args_of, called, int_value, is_noreturn, literal, member_of, name_of, op_of, pos, receiver,
    start_of, unwrap,
};
use super::{
    AppPass, AppRet, AppRoot, Cli11, Facts, FnCalls, FnRef, Lookup, Node, Pick, Scan, Step, Stmt,
    StmtKind, WordCall,
};
use crate::parse::{At, first_child, is_function as is_fn, origin};
use crate::tables::{self, Use};
use clang::{Entity, EntityKind, EntityVisitResult, Type, TypeKind};
use std::collections::{HashMap, HashSet};

/// The type of a `CLI::App &` or `CLI::App *` variable or parameter.
fn app_ref_type(t: &str) -> bool {
    let bare = t.trim_start_matches("const ").trim();
    bare.starts_with("CLI::App") && (bare.ends_with('*') || bare.ends_with('&'))
}

fn is_app_ref(e: &Entity) -> bool {
    e.get_type()
        .and_then(library_type)
        .is_some_and(|t| app_ref_type(&t))
}

/// `t` as written, unless it is told without printing it that it is none of `CLI::App`,
/// `cxxopts::Options` and [`app_ref_type`]: a number, a pointer or reference to one, or a type
/// that is no pointer or reference and whose declaration has another name.
fn library_type(t: Type) -> Option<String> {
    use TypeKind::{Elaborated, Enum, LValueReference, Pointer, RValueReference, Record, Typedef};
    let mut base = t;
    while matches!(base.get_kind(), Pointer | LValueReference | RValueReference)
        && let Some(pointee) = base.get_pointee_type()
    {
        base = pointee;
    }
    let other = base.is_integer()
        || matches!(base.get_kind(), TypeKind::Float | TypeKind::Double)
        || (matches!(t.get_kind(), Record | Enum | Typedef | Elaborated)
            && (t.get_declaration())
                .is_some_and(|d| !matches!(d.get_name().as_deref(), Some("App" | "Options"))));
    (!other).then(|| t.get_display_name())
}

/// The nodes [`Scan::node`] does more with than walk their children.
fn acts(k: EntityKind) -> bool {
    matches!(
        k,
        EntityKind::CompoundStmt
            | EntityKind::IfStmt
            | EntityKind::SwitchStmt
            | EntityKind::CaseStmt
            | EntityKind::DefaultStmt
            | EntityKind::ForStmt
            | EntityKind::WhileStmt
            | EntityKind::DoStmt
            | EntityKind::ForRangeStmt
            | EntityKind::VarDecl
            | EntityKind::DeclRefExpr
            | EntityKind::ReturnStmt
            | EntityKind::BinaryOperator
            | EntityKind::CallExpr
    )
}

/// The CLI shapes in the function `e` (a definition, with its body), known by `func`. `tables`:
/// the table of each array variable (canonical) the unit's functions have named so far.
pub(crate) fn scan<'tu>(
    (e, body): (Entity<'tu>, Entity<'tu>),
    func: FnRef,
    file_of: &mut dyn FnMut(&Entity) -> Option<String>,
    tables: &mut HashMap<Entity<'tu>, Option<tables::Table>>,
) -> Facts {
    // not a function `try` block
    if body.get_kind() != EntityKind::CompoundStmt {
        return Facts::default();
    }
    let params = e.get_arguments().unwrap_or_default();
    let main = e.get_name().as_deref() == Some("main")
        && e.get_kind() == EntityKind::FunctionDecl
        && !e.get_semantic_parent().is_some_and(|p| {
            matches!(
                p.get_kind(),
                EntityKind::Namespace | EntityKind::ClassDecl | EntityKind::StructDecl
            )
        })
        && params.len() >= 2;
    let mut s = Scan {
        func,
        params,
        main,
        file_of,
        out: Facts::default(),
        locals: HashMap::new(),
        long_opts: HashMap::new(),
        case: None,
        loops: Vec::new(),
        branch: None,
        guarded: false,
        block: start_of(&body),
        tables,
        row_sources: HashMap::new(),
        returned_tables: HashSet::new(),
        program: None,
        positional: Vec::new(),
        nodes: Vec::new(),
        apps: HashMap::new(),
        made: HashMap::new(),
        argv_ctx: Vec::new(),
    };
    // a parameter that gets a CLI11 app or subcommand (`void add_x(CLI::App &app)`)
    for i in 0..s.params.len() {
        let p = s.params[i];
        if is_app_ref(&p) {
            let n = s.nodes.len();
            s.nodes.push(Node {
                parent: None,
                name: None,
                desc: None,
                picks: Vec::new(),
                root: Some(AppRoot::Param(u32::try_from(i).unwrap_or(u32::MAX))),
                ret: None,
            });
            s.apps.insert(p, n);
        }
    }
    s.node(body);
    s.out
        .lookups
        .retain(|l| !l.external || s.returned_tables.contains(&l.table));
    s.finish_cli11();
    if !s.out.branches.is_empty() {
        let calls = s.repo_calls(body);
        s.out.fn_calls.push(FnCalls {
            func: s.func.clone(),
            calls,
        });
    }
    s.out
}

impl<'tu> Scan<'_, 'tu> {
    pub(super) fn in_repo(&mut self, e: &Entity) -> bool {
        (self.file_of)(e).is_some()
    }

    /// The repository functions called under `e`, in order.
    fn repo_calls(&mut self, e: Entity<'tu>) -> Vec<(At, String)> {
        let mut found = Vec::new();
        if e.get_kind() == EntityKind::CallExpr {
            found.push(e);
        }
        e.visit_children(|c, _| {
            if c.get_kind() == EntityKind::CallExpr {
                found.push(c);
            }
            clang::EntityVisitResult::Recurse
        });
        let mut out = Vec::new();
        for c in found {
            let Some(r) = c.get_reference() else { continue };
            if !is_fn(r.get_kind()) || r.is_copy_constructor() || r.is_move_constructor() {
                continue;
            }
            let r = origin(r);
            // a function that does not return ends the branch like `exit`; it is not its work
            if !self.in_repo(&r) || is_noreturn(&r) {
                continue;
            }
            if let Some(u) = r.get_usr() {
                out.push((pos(&c), u.0));
            }
        }
        out
    }

    fn stmt_of(&mut self, s: Entity<'tu>) -> Option<Stmt> {
        let kind = match s.get_kind() {
            EntityKind::NullStmt => return None,
            EntityKind::ReturnStmt => StmtKind::Value,
            EntityKind::DeclStmt => StmtKind::Let,
            EntityKind::IfStmt
            | EntityKind::ForStmt
            | EntityKind::WhileStmt
            | EntityKind::DoStmt
            | EntityKind::ForRangeStmt
            | EntityKind::SwitchStmt
            | EntityKind::CompoundStmt
            | EntityKind::TryStmt => StmtKind::Other,
            _ => StmtKind::Dropped,
        };
        let mut calls: Vec<String> = Vec::new();
        for (_, u) in self.repo_calls(s) {
            if !calls.contains(&u) {
                calls.push(u);
            }
        }
        let mut returns = kind == StmtKind::Value;
        let mut uses = Vec::new();
        s.visit_children(|c, _| {
            match c.get_kind() {
                EntityKind::ReturnStmt => returns = true,
                EntityKind::DeclRefExpr => {
                    if let Some(n) = c.get_name()
                        && !uses.contains(&n)
                    {
                        uses.push(n);
                    }
                }
                _ => {}
            }
            clang::EntityVisitResult::Recurse
        });
        let binds = if kind == StmtKind::Let {
            s.get_children()
                .iter()
                .filter(|c| c.get_kind() == EntityKind::VarDecl)
                .filter_map(|c| c.get_name())
                .collect()
        } else {
            Vec::new()
        };
        Some(Stmt {
            kind,
            calls,
            returns,
            uses,
            binds,
        })
    }

    pub(super) fn body_of(&mut self, s: Entity<'tu>) -> Vec<Stmt> {
        let list = if s.get_kind() == EntityKind::CompoundStmt {
            s.get_children()
        } else {
            vec![s]
        };
        list.into_iter().filter_map(|x| self.stmt_of(x)).collect()
    }

    /// Every node under `e`, in one libclang walk down to those that [`acts`] names.
    fn children(&mut self, e: Entity<'tu>) {
        e.visit_children(|c, _| {
            if acts(c.get_kind()) {
                self.node(c);
                EntityVisitResult::Continue
            } else {
                EntityVisitResult::Recurse
            }
        });
    }

    pub(super) fn node(&mut self, e: Entity<'tu>) {
        match e.get_kind() {
            EntityKind::CompoundStmt => {
                let saved = self.block;
                self.block = start_of(&e);
                self.children(e);
                self.block = saved;
            }
            EntityKind::IfStmt => self.if_stmt(e, None),
            EntityKind::SwitchStmt => {
                let saved = self.case.take();
                self.children(e);
                self.case = saved;
            }
            EntityKind::CaseStmt => {
                let k = e.get_children();
                self.case = k.first().and_then(|v| self.case_option(v));
                for c in k.into_iter().skip(1) {
                    self.node(c);
                }
            }
            EntityKind::DefaultStmt => {
                self.case = None;
                self.children(e);
            }
            EntityKind::ForStmt
            | EntityKind::WhileStmt
            | EntityKind::DoStmt
            | EntityKind::ForRangeStmt => {
                self.loops.push(Vec::new());
                self.children(e);
                self.loops.pop();
            }
            EntityKind::VarDecl => self.var(e),
            EntityKind::DeclRefExpr => self.reference(e),
            EntityKind::ReturnStmt => self.return_stmt(e),
            kind => self.expression(e, kind),
        }
    }

    fn expression(&mut self, e: Entity<'tu>, kind: EntityKind) {
        match kind {
            EntityKind::BinaryOperator => {
                let k = e.get_children();
                if k.len() == 2 {
                    self.assignment(k[0], k[1], &e);
                }
                for c in k {
                    self.node(c);
                }
            }
            EntityKind::CallExpr => {
                self.call(e);
                self.children(e);
            }
            _ => self.children(e),
        }
    }

    fn return_stmt(&mut self, e: Entity<'tu>) {
        if let Some(src) = first_child(&e).and_then(|x| self.row_source(x))
            && src.get_kind() == EntityKind::VarDecl
            && let Some(usr) = src.get_canonical_entity().get_usr()
        {
            self.returned_tables.insert(usr.0);
        }
        self.app_return(e);
        self.children(e);
    }

    /// `case 't':` as the option `-t`; a number as the long option with that value.
    fn case_option(&self, v: &Entity) -> Option<String> {
        let n = int_value(&tables::strip(*v)).or_else(|| int_value(v))?;
        if (33..=126).contains(&n) {
            return Some(format!("-{}", n as u8 as char));
        }
        self.long_opts.get(&n).map(|l| format!("--{l}"))
    }

    fn var(&mut self, e: Entity<'tu>) {
        let ty = e.get_type().and_then(library_type).unwrap_or_default();
        let kids = e.get_children();
        let init = kids.iter().copied().rfind(|c| {
            c.get_kind() != EntityKind::TypeRef && c.get_kind() != EntityKind::NamespaceRef
        });
        if let Some(src) = init.and_then(|i| self.row_source(i)) {
            self.row_sources.insert(e, src);
        }
        let bare = ty.trim_start_matches("const ").trim();
        if bare == "CLI::App" {
            let mut strings = Vec::new();
            e.visit_children(|c, _| {
                if let Some(s) = tables::string_value(&c) {
                    strings.push(s);
                }
                clang::EntityVisitResult::Recurse
            });
            self.apps.insert(e, self.nodes.len());
            self.nodes.push(Node {
                parent: None,
                name: strings.get(1).cloned(),
                desc: strings.first().cloned(),
                picks: Vec::new(),
                root: Some(AppRoot::Program(strings.get(1).cloned())),
                ret: None,
            });
        } else if bare == "cxxopts::Options" {
            let mut first = None;
            e.visit_children(|c, _| {
                if first.is_none() {
                    first = tables::string_value(&c);
                }
                clang::EntityVisitResult::Recurse
            });
            self.program = first;
        } else if app_ref_type(bare) {
            if let Some(i) = init
                && let Some(n) = self.app_node(i)
            {
                self.apps.insert(e, n);
            }
        } else if let Some(i) = init
            && let Some(w) = self.local_word(i)
        {
            self.locals.insert(e, w);
        }
        for c in kids {
            self.node(c);
        }
    }

    fn reference(&mut self, e: Entity<'tu>) {
        let Some(r) = e.get_reference() else { return };
        if r.get_kind() != EntityKind::VarDecl {
            return;
        }
        // An arithmetic or enum variable is neither a table nor a record array.
        if r.get_type().is_some_and(|t| {
            use clang::TypeKind::{Double, Enum, Float, LongDouble};
            let t = t.get_canonical_type();
            t.is_integer() || matches!(t.get_kind(), Float | Double | LongDouble | Enum)
        }) {
            return;
        }
        let canon = r.get_canonical_entity();
        let table =
            (self.tables.entry(canon)).or_insert_with(|| tables::table_of(r, &mut *self.file_of));
        let usr = match table {
            Some(t) => {
                if !self.out.tables.iter().any(|x| x.usr == t.usr) {
                    self.out.tables.push(t.clone());
                }
                t.usr.clone()
            }
            None => {
                if !(tables::record_array(r) && r.get_definition().is_none() && self.in_repo(&r)) {
                    return;
                }
                let Some(u) = canon.get_usr() else { return };
                u.0
            }
        };
        let iterates = !self.loops.is_empty();
        if let Some(l) = self.loops.last_mut()
            && !l.contains(&usr)
        {
            l.push(usr.clone());
        }
        let u = Use {
            table: usr,
            func: self.func.clone(),
            iterates,
        };
        if !self.out.uses.contains(&u) {
            self.out.uses.push(u);
        }
    }

    /// Peel address-taking, subscripts and pointer offsets to find the array or parameter.
    fn base(mut e: Entity<'tu>) -> Option<Entity<'tu>> {
        loop {
            e = tables::strip(e);
            match e.get_kind() {
                EntityKind::UnaryOperator | EntityKind::ArraySubscriptExpr => (),
                EntityKind::BinaryOperator if matches!(op_of(&e).as_deref(), Some("+" | "-")) => (),
                _ => return e.get_reference(),
            }
            e = *e.get_children().first()?;
        }
    }

    pub(super) fn row_source(&self, e: Entity<'tu>) -> Option<Entity<'tu>> {
        let r = Self::base(e)?;
        self.row_sources
            .get(&r)
            .copied()
            .or_else(|| (is_fn(r.get_kind()) || tables::record_array(r)).then_some(r))
    }

    /// A handler invoked on the result of a lookup with the command arguments.
    fn dispatch_lookup(&self, call: Entity<'tu>) -> Option<String> {
        use clang::TypeKind::{CharS, CharU, Int};
        let args = args_of(&call);
        let [count, words, ..] = args.as_slice() else {
            return None;
        };
        let param_type = |e| {
            Self::base(e)
                .filter(|r| r.get_kind() == EntityKind::ParmDecl)?
                .get_type()
                .map(|t| t.get_canonical_type())
        };
        let words = param_type(*words)?;
        let word = words
            .get_pointee_type()
            .or_else(|| words.get_element_type())?;
        if param_type(*count)?.get_kind() != Int
            || !matches!(word.get_pointee_type()?.get_kind(), CharS | CharU)
        {
            return None;
        }
        self.row_source(receiver(&call)?)?.get_usr().map(|u| u.0)
    }

    fn call(&mut self, e: Entity<'tu>) {
        let Some(r) = e.get_reference() else { return };
        if r.get_kind() == EntityKind::FieldDecl {
            if let Some(lookup) = self.dispatch_lookup(e) {
                self.out.dispatches.push((self.func.clone(), lookup));
            }
            return;
        }
        let n = name_of(&r);
        if matches!(n.as_str(), "getopt_long" | "getopt_long_only") {
            self.long_options(&e);
            return;
        }
        if member_of(&r, "CLI", "App") {
            match n.as_str() {
                "add_subcommand" => {
                    self.app_node(e);
                }
                "callback" => self.callback(e),
                _ => {}
            }
            return;
        }
        if n == "operator=" {
            let k = e.get_children();
            if let (Some(a), Some(b)) = (k.first(), k.last())
                && k.len() >= 2
            {
                self.assignment(*a, *b, &e);
            }
        }
        if matches!(
            n.as_str(),
            "find" | "at" | "count" | "contains" | "operator[]"
        ) {
            self.map_lookup(e, &n);
        }
        if n == "parse_positional" && member_of(&r, "cxxopts", "Options") {
            e.visit_children(|c, _| {
                if let Some(s) = tables::string_value(&c) {
                    self.positional.push(s);
                }
                clang::EntityVisitResult::Recurse
            });
            return;
        }
        self.pass_arguments(e, r);
    }

    fn pass_arguments(&mut self, e: Entity<'tu>, r: Entity<'tu>) {
        if !is_fn(r.get_kind()) {
            return;
        }
        let r = origin(r);
        if !self.in_repo(&r) {
            return;
        }
        let Some(callee) = r.get_usr().map(|u| u.0) else {
            return;
        };
        for (i, a) in args_of(&e).into_iter().enumerate() {
            if let Some(n) = self.app_node(a)
                && let Some((root, path)) = self.chain(n)
            {
                let p = AppPass {
                    func: self.func.clone(),
                    callee: callee.clone(),
                    arg: u32::try_from(i).unwrap_or(u32::MAX),
                    root,
                    path,
                };
                if !self.out.app_passes.contains(&p) {
                    self.out.app_passes.push(p);
                }
                continue;
            }
            if let Some(w) = self.word_of(a) {
                if self.out.owners.is_empty() {
                    self.out.owners.push(self.func.clone());
                }
                self.out.calls.push(WordCall {
                    func: 0,
                    callee: callee.clone(),
                    arg: u32::try_from(i).unwrap_or(u32::MAX),
                    word: w,
                    branch: self.branch,
                });
            }
        }
    }

    /// `struct option` values to long names, from getopt_long's fourth argument.
    fn long_options(&mut self, call: &Entity<'tu>) {
        let Some(a) = args_of(call).get(3).copied() else {
            return;
        };
        let a = tables::strip(a);
        let Some(var) = a.get_reference() else { return };
        let def = var.get_definition().unwrap_or(var);
        let Some(init) = def
            .get_children()
            .into_iter()
            .find(|c| c.get_kind() == EntityKind::InitListExpr)
        else {
            return;
        };
        for el in init.get_children() {
            let k = el.get_children();
            if k.len() < 4 {
                continue;
            }
            let (Some(name), Some(v)) = (literal(&k[0]), int_value(&tables::strip(k[3]))) else {
                continue;
            };
            self.long_opts.entry(v).or_insert(name);
        }
    }

    /// The CLI11 subcommand an expression names: an app variable, a `CLI::App *` variable, an
    /// `add_subcommand` call (made into a node the first time).
    fn app_node(&mut self, e: Entity<'tu>) -> Option<usize> {
        let mut e = tables::strip(e);
        for _ in 0..4 {
            if e.get_kind() == EntityKind::UnaryOperator {
                e = tables::strip(e.get_children().into_iter().next()?);
            }
        }
        match e.get_kind() {
            EntityKind::DeclRefExpr => self.apps.get(&e.get_reference()?).copied(),
            EntityKind::CallExpr => {
                let r = e.get_reference()?;
                if !member_of(&r, "CLI", "App") {
                    return self.app_from_call(e, r);
                }
                match name_of(&r).as_str() {
                    "add_subcommand" => {
                        let at = pos(&e);
                        if let Some(&n) = self.made.get(&at) {
                            return Some(n);
                        }
                        let parent = self.app_node(receiver(&e)?)?;
                        let a = args_of(&e);
                        let name = a.first().and_then(literal);
                        let desc = a.get(1).and_then(literal);
                        let n = self.nodes.len();
                        self.nodes.push(Node {
                            parent: Some(parent),
                            name,
                            desc,
                            picks: Vec::new(),
                            root: None,
                            ret: None,
                        });
                        self.made.insert(at, n);
                        Some(n)
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// A repository function that returns a subcommand of the app it is given
    /// (`CLI::App *add_remote(CLI::App *app)`): a node below the one given, whose path is what
    /// that function returns.
    fn app_from_call(&mut self, e: Entity<'tu>, r: Entity<'tu>) -> Option<usize> {
        let at = pos(&e);
        if let Some(&n) = self.made.get(&at) {
            return Some(n);
        }
        let returns_app = r
            .get_result_type()
            .is_some_and(|t| app_ref_type(&t.get_display_name()));
        if !returns_app || !is_fn(r.get_kind()) {
            return None;
        }
        let r = origin(r);
        if !self.in_repo(&r) {
            return None;
        }
        let usr = r.get_usr()?.0;
        let (i, parent) = args_of(&e)
            .into_iter()
            .enumerate()
            .find_map(|(i, a)| self.app_node(a).map(|n| (i, n)))?;
        let n = self.nodes.len();
        self.nodes.push(Node {
            parent: Some(parent),
            name: None,
            desc: None,
            picks: Vec::new(),
            root: None,
            ret: Some((usr, u32::try_from(i).unwrap_or(u32::MAX))),
        });
        self.made.insert(at, n);
        Some(n)
    }

    /// A node's root and its path below it.
    fn chain(&self, n: usize) -> Option<(AppRoot, Vec<Step>)> {
        let mut path = Vec::new();
        let mut at = Some(n);
        for _ in 0..64 {
            let x = &self.nodes[at?];
            if let Some(r) = &x.root {
                path.reverse();
                return Some((r.clone(), path));
            }
            match &x.ret {
                Some((callee, arg)) => path.push(Step::Ret {
                    callee: callee.clone(),
                    arg: *arg,
                }),
                None => path.push(Step::Name(x.name.clone().unwrap_or_default())),
            }
            at = x.parent;
        }
        None
    }

    /// `return sub;` of a subcommand below a parameter.
    fn app_return(&mut self, e: Entity<'tu>) {
        if !self
            .nodes
            .iter()
            .any(|n| matches!(n.root, Some(AppRoot::Param(_))))
        {
            return;
        }
        let Some(v) = e.get_children().into_iter().next() else {
            return;
        };
        let Some(n) = self.app_node(v) else { return };
        if let Some((AppRoot::Param(param), path)) = self.chain(n) {
            let r = AppRet {
                func: self.func.clone(),
                param,
                path,
            };
            if !self.out.app_rets.contains(&r) {
                self.out.app_rets.push(r);
            }
        }
    }

    /// `w = argv[1];` (C) or `w = argv[1]` on a `std::string` (`operator=`): a local variable
    /// declared before gets a word.
    fn assignment(&mut self, lhs: Entity<'tu>, rhs: Entity<'tu>, at: &Entity<'tu>) {
        let l = tables::strip(lhs);
        if l.get_kind() != EntityKind::DeclRefExpr {
            return;
        }
        let Some(var) = l.get_reference() else { return };
        if var.get_kind() != EntityKind::VarDecl
            || !var
                .get_semantic_parent()
                .is_some_and(|p| is_fn(p.get_kind()))
        {
            return;
        }
        if at.get_kind() == EntityKind::CallExpr || op_of(at).as_deref() == Some("=") {
            if let Some(src) = self.row_source(rhs) {
                self.row_sources.insert(var, src);
            } else {
                self.row_sources.remove(&var);
            }
            if let Some(w) = self.local_word(rhs) {
                self.locals.insert(var, w);
            }
        }
    }

    /// `t.find(w)`, `t.at(w)`, `t.count(w)`, `t.contains(w)`, `t[w]` on a table variable
    /// (`std::map` of functions): the word looked up in the table.
    fn map_lookup(&mut self, e: Entity<'tu>, n: &str) {
        let k = e.get_children();
        let (obj, key) = if n == "operator[]" {
            match (k.first(), k.last()) {
                (Some(a), Some(b)) if k.len() >= 3 => (Some(*a), Some(*b)),
                _ => (None, None),
            }
        } else {
            (receiver(&e), args_of(&e).into_iter().next())
        };
        let (Some(obj), Some(key)) = (obj, key) else {
            return;
        };
        let obj = unwrap(obj);
        if obj.get_kind() != EntityKind::DeclRefExpr {
            return;
        }
        let Some(usr) = obj
            .get_reference()
            .filter(|r| r.get_kind() == EntityKind::VarDecl)
            .and_then(|r| r.get_usr())
            .map(|u| u.0)
        else {
            return;
        };
        self.reference(obj);
        if !self.out.tables.iter().any(|t| t.usr == usr) {
            return;
        }
        let Some(w) = self.word_of(key) else { return };
        let l = Lookup {
            external: false,
            func: self.func.clone(),
            table: usr,
            word: w,
            at: pos(&e),
            guarded: self.guarded,
        };
        if !self.out.lookups.contains(&l) {
            self.out.lookups.push(l);
        }
    }

    fn callback(&mut self, e: Entity<'tu>) {
        let Some(n) = receiver(&e).and_then(|r| self.app_node(r)) else {
            return;
        };
        let Some(arg) = args_of(&e).into_iter().next() else {
            return;
        };
        let mut lambda = None;
        let mut func = None;
        arg.visit_children(|c, _| match c.get_kind() {
            EntityKind::LambdaExpr => {
                lambda = Some(c);
                clang::EntityVisitResult::Break
            }
            EntityKind::DeclRefExpr => {
                if let Some(r) = c.get_reference()
                    && is_fn(r.get_kind())
                {
                    func = r.get_usr().map(|u| u.0);
                    return clang::EntityVisitResult::Break;
                }
                clang::EntityVisitResult::Recurse
            }
            _ => clang::EntityVisitResult::Recurse,
        });
        let body = lambda
            .and_then(|l| {
                l.get_children()
                    .into_iter()
                    .find(|c| c.get_kind() == EntityKind::CompoundStmt)
            })
            .map(|b| self.body_of(b))
            .unwrap_or_default();
        self.nodes[n].picks.push(Pick {
            handler: func,
            body,
            ends: true,
            at: pos(&e),
        });
    }

    /// An `if` after parsing that asks whether a subcommand ran: `*sub`, `sub->parsed()`,
    /// `app.got_subcommand("name")`.
    pub(super) fn cli11_pick(&mut self, cond: Entity<'tu>) -> Option<usize> {
        let c = tables::strip(cond);
        let r = called(&c)?;
        if !member_of(&r, "CLI", "App") {
            return None;
        }
        match name_of(&r).as_str() {
            "operator bool" => {
                let inner = receiver(&c).or_else(|| c.get_children().into_iter().next())?;
                self.app_node(inner)
            }
            "parsed" => self.app_node(receiver(&c)?),
            "got_subcommand" => {
                let parent = self.app_node(receiver(&c)?)?;
                let name = args_of(&c).first().and_then(literal)?;
                self.nodes
                    .iter()
                    .position(|x| x.parent == Some(parent) && x.name.as_deref() == Some(&name))
            }
            _ => None,
        }
    }

    fn finish_cli11(&mut self) {
        let has_children: HashSet<usize> = self.nodes.iter().filter_map(|n| n.parent).collect();
        for (i, n) in self.nodes.iter().enumerate() {
            if has_children.contains(&i) || n.root.is_some() || n.picks.is_empty() {
                continue;
            }
            let Some((root, path)) = self.chain(i) else {
                continue;
            };
            for p in &n.picks {
                self.out.cli11.push(Cli11 {
                    func: self.func.clone(),
                    root: root.clone(),
                    path: path.clone(),
                    desc: n.desc.clone(),
                    handler: p.handler.clone(),
                    body: p.body.clone(),
                    ends: p.ends,
                    at: p.at,
                });
            }
        }
    }
}
