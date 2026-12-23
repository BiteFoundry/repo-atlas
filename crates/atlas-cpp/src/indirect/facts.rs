use super::*;

/// The function a fact belongs to: the merge key of its definition (USR, file, start line).
pub type Owner = crate::cli::FnRef;

/// What an expression can hold.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Val {
    /// a repository function; `def` is where it is defined (file, start line) when the unit has it
    Fn {
        usr: String,
        def: Option<(String, u32)>,
        #[serde(default)]
        dynamic: bool,
    },
    /// a slot: `v:{usr}` a variable or a field, `p:{function usr}#{index}` a parameter,
    /// `r:{function usr}` a return value
    Slot(String),
    /// A callable field accessed through a named record or record parameter.
    Member { object: String, field: String },
    /// the value a call of a repository function returns (and its overrides' when dynamic)
    Ret { usr: String, dynamic: bool },
    /// Explicit null pointer literal (`NULL`, `nullptr`, `0`) for a callable slot.
    Null,
    /// A lambda whose body calls no repository function: a call of it has no edge to draw.
    Leaf,
}

/// Values that go into a slot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Flow {
    #[serde(default)]
    pub local: bool,
    /// A local assigned `field ? field : fallback`.
    #[serde(default)]
    pub(crate) field_default: bool,
    pub to: String,
    pub from: Vec<Val>,
    /// the array variable whose initializer this is: its functions are a table
    pub table: Option<String>,
    /// a virtual method's parameter (USR, index): its overrides' parameter too
    pub virt: Option<(String, usize)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum SiteKind {
    /// a call through a value: `dyn`
    Dyn,
    /// a thread start: `spawn`
    Spawn,
    /// a function handed to a function outside the repository: `call`
    Call,
}

/// A place in a body where a value is called or started.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
/// Index into [`Facts::owners`].
pub struct Site {
    pub owner: u32,
    pub at: At,
    pub kind: SiteKind,
    pub from: Vec<Val>,
    /// a lambda a thread starts: the calls in its body (taken from the function's calls)
    pub moved: Vec<Call>,
    #[serde(default)]
    pub(super) in_lambda: bool,
    /// a lambda a thread starts
    pub lambda: bool,
    #[serde(default)]
    pub(super) constructor: Option<String>,
    /// the lambda's own loop waits on a sleep
    pub inline_timer: bool,
    /// the container whose element is called (`via` rule 2)
    pub elem: Option<String>,
    /// the slot called (`via` rule 3)
    pub name: Option<String>,
    /// a `std::function` or bind object, not a function pointer
    pub callback: bool,
    /// A function pointer call's arguments by position, for the parameters of what it calls.
    #[serde(default)]
    pub(super) args: Vec<(usize, Vec<Val>)>,
    /// the call as written, for the report
    pub what: String,
}

/// A call of a repository function, for the callers of a queue's functions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CallFact {
    /// Index into [`Facts::owners`].
    pub owner: u32,
    pub usr: String,
    pub dynamic: bool,
    /// every argument is a parameter of the caller
    pub fwd: bool,
    /// Callable and record arguments, paired at this particular call.
    #[serde(default)]
    pub(super) actuals: Vec<(usize, Option<String>, Vec<Val>)>,
    #[serde(default)]
    pub(super) in_lambda: bool,
    /// the object's slot, for a method
    pub obj: Option<String>,
    /// the first template argument of the object's class (`BlockingQueue<Job>` → `Job`)
    pub obj_t: Option<String>,
}

/// A queue a function puts into or takes from, with the element type when it is not a template
/// parameter.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct QueueUse {
    pub q: String,
    pub t: Option<String>,
    /// every value put is a parameter of the function
    pub params: bool,
}

/// A condition variable a function wakes or waits on; `own` when it is a field of `this`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Cv {
    pub key: String,
    pub own: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Queues {
    pub push: Vec<QueueUse>,
    pub pop: Vec<QueueUse>,
    pub notify: Vec<Cv>,
    pub wait: Vec<Cv>,
    /// returns an element it took (or writes it through a parameter)
    pub returns: bool,
}

/// What one translation unit says about indirect edges.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Facts {
    pub flows: Vec<Flow>,
    #[serde(default)]
    pub(super) constructors: Vec<(String, String, Vec<String>)>, // constructor, record, forwarded-to methods
    #[serde(default)]
    pub(super) launchers: crate::sorted_vec::SortedVec<String>,
    #[serde(default)]
    pub(super) open_functions: crate::sorted_vec::SortedVec<String>,
    /// Whole-record writes, including calls with mutable arguments if their body is unavailable.
    #[serde(default)]
    pub(super) record_writes: Vec<(Owner, String, Option<String>)>,
    #[serde(default)]
    pub(super) stores: Vec<(Owner, String, String, Vec<Val>)>,
    #[serde(default)]
    pub(crate) table_defs: Vec<crate::tables::Table>,
    #[serde(default)]
    pub(crate) owners: Vec<Owner>,
    pub sites: Vec<Site>,
    pub calls: Vec<CallFact>,
    pub queues: Vec<(Owner, Queues)>,
    /// functions whose own loop waits on a sleep, with the period in milliseconds when literal
    pub timers: Vec<(Owner, Option<u64>)>,
    /// `file:line name` where a function is handed to `atexit` and the like (kept outside)
    pub outside: Vec<String>,
}

impl CallFact {
    pub(crate) fn same_fields(&self, o: &Self) -> bool {
        self.usr == o.usr
            && self.dynamic == o.dynamic
            && self.fwd == o.fwd
            && self.actuals == o.actuals
            && self.in_lambda == o.in_lambda
            && self.obj == o.obj
            && self.obj_t == o.obj_t
    }
}

impl Facts {
    pub(crate) fn owner(&self, id: u32) -> &Owner {
        &self.owners[id as usize]
    }

    pub(crate) fn shrink(&mut self) {
        self.owners.shrink_to_fit();
        self.flows.shrink_to_fit();
        self.constructors.shrink_to_fit();
        self.record_writes.shrink_to_fit();
        self.stores.shrink_to_fit();
        self.table_defs.shrink_to_fit();
        self.sites.shrink_to_fit();
        self.calls.shrink_to_fit();
        self.queues.shrink_to_fit();
        self.timers.shrink_to_fit();
        self.outside.shrink_to_fit();
    }
}

/// Numbers for the build report.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    /// calls through a function pointer, a table, a callback
    pub sites: usize,
    pub sites_with_targets: usize,
    /// thread starts
    pub spawns: usize,
    /// functions handed to a function outside the repository
    pub library_calls: usize,
    /// queues with a sender and a receiver
    pub channels: usize,
    pub timers: usize,
    /// call and thread sites with no repository function to reach, and functions handed to
    /// `atexit` and the like
    pub unresolved: usize,
    /// `file:line what` of those (the first 200)
    pub unresolved_at: Vec<String>,
    /// threads started with a lambda whose own loop waits on a sleep: no function to start from
    pub inline_timers: Vec<String>,
}

pub(super) const KEPT: usize = 200;

// ---------------------------------------------------------------------------------------------
// collecting, in the worker

/// Standard function objects: calling one calls what it holds.
pub(super) const FN_OBJECTS: [&str; 11] = [
    "function",
    "move_only_function",
    "copyable_function",
    "function_ref",
    "_Bind",
    "_Binder",
    "_Bind_result",
    "__bind",
    "packaged_task",
    "reference_wrapper",
    "_Mem_fn",
];
/// Standard containers and wrappers: one slot with what they hold.
pub(super) const CONTAINERS: [&str; 21] = [
    "vector",
    "deque",
    "list",
    "forward_list",
    "queue",
    "priority_queue",
    "stack",
    "map",
    "multimap",
    "unordered_map",
    "unordered_multimap",
    "set",
    "multiset",
    "unordered_set",
    "array",
    "pair",
    "tuple",
    "optional",
    "span",
    "initializer_list",
    "atomic",
];
/// Methods that put into a container.
pub(super) const PUSH: [&str; 12] = [
    "push_back",
    "emplace_back",
    "push",
    "emplace",
    "insert",
    "push_front",
    "emplace_front",
    "emplace_hint",
    "try_emplace",
    "insert_or_assign",
    "assign",
    "push_range",
];
/// Methods that read or take an element.
pub(super) const ELEM: [&str; 10] = [
    "front",
    "back",
    "top",
    "at",
    "operator[]",
    "operator*",
    "operator->",
    "value",
    "get",
    "find",
];
pub(super) const POP: [&str; 7] = ["front", "back", "top", "pop", "pop_front", "pop_back", "at"];
/// Standard functions that pass a value on: the value is their first argument.
pub(super) const PASS: [&str; 9] = [
    "move",
    "forward",
    "ref",
    "cref",
    "bind",
    "bind_front",
    "bind_back",
    "mem_fn",
    "as_const",
];
/// Functions outside that keep a function to call it later, outside the repository's flow.
pub(super) const KEEP_OUTSIDE: [&str; 6] = [
    "atexit",
    "at_quick_exit",
    "pthread_atfork",
    "set_terminate",
    "set_new_handler",
    "set_unexpected",
];
/// Functions outside that take a function but are not library callbacks of C2-1: signal handlers
/// (C2-2) and the functions handled here.
pub(super) const NOT_CALLBACK: [&str; 6] = [
    "signal",
    "sigaction",
    "sigset",
    "bsd_signal",
    "pthread_create",
    "async",
];

pub(crate) fn collect_children(children: &[Entity], scope: &Scope, defs: &mut [Def]) -> Facts {
    let mut c = Collect {
        scope,
        files: HashMap::new(),
        owner_ids: atlas_model::fx::FxHashMap::default(),
        out: Facts::default(),
        fs: None,
    };
    c.decls(children);
    // the calls of spawned lambdas are spawn edges, not call edges
    if !c.out.sites.iter().any(|s| s.lambda) {
        return c.out;
    }
    let mut by_key: HashMap<(&str, &str, u32), usize> = HashMap::new();
    for (i, d) in defs.iter().enumerate() {
        by_key.insert((d.usr.as_str(), d.file.as_str(), d.start.line), i);
    }
    let by_key: HashMap<(String, String, u32), usize> = by_key
        .into_iter()
        .map(|((u, f, l), i)| ((u.to_string(), f.to_string(), l), i))
        .collect();
    for s in c.out.sites.iter_mut().filter(|s| s.lambda) {
        let ats: HashSet<At> = s.moved.iter().map(|m| m.at).collect();
        s.moved.clear();
        let owner = &c.out.owners[s.owner as usize];
        let key = (owner.usr.clone(), owner.file.clone(), owner.line);
        if let Some(&i) = by_key.get(&key) {
            if s.constructor.is_some() {
                // The launcher may be defined in another TU. Keep ordinary calls until merge.
                s.moved.extend(
                    defs[i]
                        .calls
                        .iter()
                        .filter(|c| ats.contains(&c.at))
                        .cloned(),
                );
                continue;
            }
            let calls = std::mem::take(&mut defs[i].calls);
            for call in calls {
                if ats.contains(&call.at) {
                    s.moved.push(call);
                } else {
                    defs[i].calls.push(call);
                }
            }
        }
    }
    c.out
}

/// The state of the function being read.
pub(super) struct Fs {
    pub(super) owner: Owner,
    pub(super) usr: String,
    pub(super) locals: HashSet<String>,
    pub(super) aliases: HashMap<String, Option<String>>,
    /// local variable → the container it is an element of (range `for`, `x = c.front()`)
    pub(super) elem_of: HashMap<String, String>,
    /// local pointer → the queue it points into (`slot = &pool->ring[i]`)
    pub(super) ptr_of: HashMap<String, (String, Option<String>)>,
    /// locals holding an element taken from a queue
    pub(super) taken: HashSet<String>,
    /// iterators into a container of functions (`auto it = m.find(k)`): they read its slot
    pub(super) iter_slots: HashSet<String>,
    /// local structs whose fields are set: true while every value set is a parameter
    pub(super) built: HashMap<String, bool>,
    pub(super) q: Queues,
    pub(super) lambda: u32,
    /// a `for`, `while` or `do` loop outside lambdas: what `timer_in` looks for
    pub(super) has_loop: bool,
}

impl Fs {
    pub(super) fn new(owner: Owner, usr: String) -> Self {
        Self {
            owner,
            usr,
            locals: HashSet::new(),
            aliases: HashMap::new(),
            elem_of: HashMap::new(),
            ptr_of: HashMap::new(),
            taken: HashSet::new(),
            iter_slots: HashSet::new(),
            built: HashMap::new(),
            q: Queues::default(),
            lambda: 0,
            has_loop: false,
        }
    }
}

pub(super) struct Collect<'a> {
    pub(super) scope: &'a Scope,
    pub(super) files: HashMap<(u64, u64, u64), Option<String>>,
    pub(super) owner_ids: atlas_model::fx::FxHashMap<Owner, u32>,
    pub(super) out: Facts,
    pub(super) fs: Option<Fs>,
}

impl Collect<'_> {
    pub(super) fn intern_owner(&mut self, owner: Owner) -> u32 {
        if self.out.owners.last() == Some(&owner) {
            return (self.out.owners.len() - 1) as u32;
        }
        if let Some(&id) = self.owner_ids.get(&owner) {
            return id;
        }
        let id = u32::try_from(self.out.owners.len()).expect("fewer than 2^32 owners");
        self.owner_ids.insert(owner.clone(), id);
        self.out.owners.push(owner);
        id
    }
}

pub(super) fn is_container(k: EntityKind) -> bool {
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
    )
}

/// Through implicit conversions, parentheses and casts.
pub(super) fn is_null_literal(e: Entity) -> bool {
    let s = strip(e);
    s.get_kind() == EntityKind::NullPtrLiteralExpr
        || (s.get_kind() == EntityKind::IntegerLiteral
            && matches!(
                s.evaluate(),
                Some(
                    clang::EvaluationResult::SignedInteger(0)
                        | clang::EvaluationResult::UnsignedInteger(0)
                )
            ))
}

pub(crate) fn strip(mut e: Entity) -> Entity {
    for _ in 0..32 {
        match e.get_kind() {
            EntityKind::UnexposedExpr
            | EntityKind::ParenExpr
            | EntityKind::CStyleCastExpr
            | EntityKind::StaticCastExpr
            | EntityKind::ReinterpretCastExpr
            | EntityKind::ConstCastExpr
            | EntityKind::FunctionalCastExpr => {
                let mut sole = None;
                let mut more = false;
                e.visit_children(|c, _| {
                    if is_expr(&c) {
                        if sole.is_some() {
                            more = true;
                            return EntityVisitResult::Break;
                        }
                        sole = Some(c);
                    }
                    EntityVisitResult::Continue
                });
                if !more && let Some(c) = sole {
                    e = c;
                } else {
                    return e;
                }
            }
            _ => return e,
        }
    }
    e
}

/// libclang exposes C11/GNU atomic builtins as unexposed expressions. Tokenizing the
/// original range also finds the builtin in a function-like macro's replacement text.
pub(super) fn exchange_operand(e: Entity) -> Option<Entity> {
    let exchange = |n: &str| {
        matches!(
            n,
            "_InterlockedExchangePointer"
                | "InterlockedExchangePointer"
                | "__atomic_exchange_n"
                | "atomic_exchange"
                | "atomic_exchange_explicit"
                | "__c11_atomic_exchange"
        )
    };
    match e.get_kind() {
        EntityKind::CallExpr if e.get_reference()?.get_name().is_some_and(|n| exchange(&n)) => {
            e.get_arguments()?.first().copied()
        }
        EntityKind::UnexposedExpr
            if e.get_children().len() >= 2
                && (tokens(&e).first().is_some_and(|n| exchange(n))
                    || e.get_range()?
                        .tokenize()
                        .first()
                        .is_some_and(|t| exchange(&t.get_spelling()))) =>
        {
            e.get_children().first().copied()
        }
        _ => None,
    }
}

pub(super) fn exchanged_array<'tu>(r: Entity<'tu>, args: &[Entity<'tu>]) -> Option<Entity<'tu>> {
    let array = |arg| {
        let e = strip(arg);
        let place = if e.get_kind() == EntityKind::UnaryOperator {
            e.get_children().into_iter().find(is_expr).map(strip)
        } else {
            Some(e)
        };
        place.is_some_and(|e| e.get_kind() == EntityKind::ArraySubscriptExpr)
    };
    if !args.iter().copied().any(array) {
        return None;
    }
    let def = r.get_definition()?;
    let body = def
        .get_children()
        .into_iter()
        .find(|e| e.get_kind() == EntityKind::CompoundStmt)?;
    let stmts = body.get_children();
    let [ret] = stmts.as_slice() else { return None };
    if ret.get_kind() != EntityKind::ReturnStmt {
        return None;
    }
    let storage = strip(exchange_operand(strip(*ret.get_children().first()?))?);
    let param = storage.get_reference()?;
    let i = def.get_arguments()?.iter().position(|p| *p == param)?;
    args.get(i).copied().filter(|arg| array(*arg))
}

pub(super) fn thread_entry_arg(name: &str) -> Option<usize> {
    match name {
        "pthread_create" | "_beginthreadex" | "CreateThread" => Some(2),
        "thrd_create" => Some(1),
        _ => None,
    }
}

/// Follow the first constructor argument through local bindings (e.g. bind → function → Init).
/// Only the merged TUs can tell which of these methods actually starts a thread.
pub(super) fn thread_constructor(ctor: Entity) -> Option<(String, String, Vec<String>)> {
    let record = ctor.get_semantic_parent()?;
    let param = ctor
        .get_children()
        .into_iter()
        .find(|e| e.get_kind() == EntityKind::ParmDecl)?;
    if !fnish(param.get_type()?, 0) {
        return None;
    }
    let mut bound = HashSet::from([param]);
    let mut stored = ctor
        .get_children()
        .windows(2)
        .any(|pair| pair[0].get_kind() == EntityKind::MemberRef && reads_bound(pair[1], &bound));
    let mut methods = Vec::new();
    ctor.visit_children(|e, _| {
        match e.get_kind() {
            EntityKind::LambdaExpr => return EntityVisitResult::Continue,
            EntityKind::VarDecl if reads_bound(e, &bound) => {
                bound.insert(e);
            }
            EntityKind::BinaryOperator
                if binop(&e).as_deref() == Some("=")
                    && let [lhs, rhs] = e.get_children().as_slice()
                    && strip(*lhs).get_kind() == EntityKind::MemberRefExpr
                    && reads_bound(*rhs, &bound) =>
            {
                stored = true;
            }
            EntityKind::CallExpr if let Some(r) = e.get_reference() => {
                let primitive = r.get_name().as_deref().and_then(thread_entry_arg).is_some();
                if (primitive || r.get_semantic_parent() == Some(record))
                    && (stored
                        || e.get_arguments()
                            .is_some_and(|args| args.into_iter().any(|a| reads_bound(a, &bound))))
                {
                    methods.push(usr_of(&if primitive { ctor } else { origin(r) }));
                }
            }
            _ => {}
        }
        EntityVisitResult::Recurse
    });
    (!methods.is_empty()).then(|| (usr_of(&ctor), usr_of(&origin(record)), methods))
}

fn reads_bound<'tu>(e: Entity<'tu>, bound: &HashSet<Entity<'tu>>) -> bool {
    e.get_reference().is_some_and(|r| bound.contains(&r))
        || e.visit_children(|child, _| {
            if child.get_reference().is_some_and(|r| bound.contains(&r)) {
                EntityVisitResult::Break
            } else {
                EntityVisitResult::Recurse
            }
        })
}

pub(super) fn is_expr(e: &Entity) -> bool {
    !matches!(
        e.get_kind(),
        EntityKind::TypeRef
            | EntityKind::TemplateRef
            | EntityKind::NamespaceRef
            | EntityKind::ParmDecl
            | EntityKind::OverloadedDeclRef
    )
}

/// The outermost named namespace is `std` (inline and `__` namespaces skipped): the entity's name.
pub(crate) fn std_name(e: &Entity) -> Option<String> {
    // innermost first; only the outer ones are asked their names
    let mut spaces = Vec::new();
    let mut p = e.get_semantic_parent();
    while let Some(x) = p {
        match x.get_kind() {
            EntityKind::TranslationUnit => break,
            EntityKind::Namespace => spaces.push(x),
            _ => {}
        }
        p = x.get_semantic_parent();
    }
    let top = spaces.iter().rev().find_map(Entity::get_name);
    (top.as_deref() == Some("std"))
        .then(|| e.get_name())
        .flatten()
}

/// The class declaration of a type, through references, pointers and typedefs.
pub(crate) fn record_of<'tu>(t: Type<'tu>) -> Option<Entity<'tu>> {
    let mut t = t.get_canonical_type();
    for _ in 0..4 {
        match t.get_kind() {
            TypeKind::LValueReference | TypeKind::RValueReference | TypeKind::Pointer => {
                t = t.get_pointee_type()?.get_canonical_type();
            }
            _ => break,
        }
    }
    t.get_declaration()
}

/// The standard class a type is (`vector`, `function`, `thread`), through references.
pub(crate) fn std_class(t: Type) -> Option<String> {
    std_record(record_of(t)?)
}

/// The standard class a class declaration is ([`std_class`]).
pub(crate) fn std_record(d: Entity) -> Option<String> {
    std_name(&origin(d)).or_else(|| std_name(&d))
}

/// A standard smart pointer, which points to one object.
pub(super) fn smart(t: Type) -> bool {
    matches!(std_class(t).as_deref(), Some("unique_ptr" | "shared_ptr"))
}

/// The `std::atomic` a method is called on, under the conversion to the base class that declares
/// it (MSVC's `_Atomic_storage`).
pub(super) fn atomic(obj: Entity) -> Option<Entity> {
    let a = strip(obj);
    (a.get_type().and_then(std_class).as_deref() == Some("atomic")).then_some(a)
}

/// Whether a value of this type can hold a function.
pub(super) fn fnish(t: Type, depth: u8) -> bool {
    if depth > 4 {
        return false;
    }
    let t = t.get_canonical_type();
    match t.get_kind() {
        TypeKind::FunctionPrototype | TypeKind::FunctionNoPrototype => true,
        TypeKind::Pointer
        | TypeKind::LValueReference
        | TypeKind::RValueReference
        | TypeKind::BlockPointer
        | TypeKind::MemberPointer => t.get_pointee_type().is_some_and(|p| {
            matches!(
                p.get_canonical_type().get_kind(),
                TypeKind::FunctionPrototype | TypeKind::FunctionNoPrototype
            ) || fnish(p, depth + 1)
        }),
        TypeKind::ConstantArray
        | TypeKind::IncompleteArray
        | TypeKind::VariableArray
        | TypeKind::DependentSizedArray => {
            t.get_element_type().is_some_and(|e| fnish(e, depth + 1))
        }
        TypeKind::Record | TypeKind::Elaborated => {
            let Some(d) = t.get_declaration() else {
                return false;
            };
            match std_name(&d) {
                Some(n) if FN_OBJECTS.contains(&n.as_str()) => true,
                Some(n) if CONTAINERS.contains(&n.as_str()) => t
                    .get_template_argument_types()
                    .unwrap_or_default()
                    .into_iter()
                    .flatten()
                    .any(|a| fnish(a, depth + 1)),
                _ => false,
            }
        }
        TypeKind::Dependent | TypeKind::Unexposed | TypeKind::Auto => true,
        _ => false,
    }
}

pub(super) fn is_void_ptr(t: Type) -> bool {
    let t = t.get_canonical_type();
    t.get_kind() == TypeKind::Pointer
        && t.get_pointee_type()
            .is_some_and(|p| p.get_canonical_type().get_kind() == TypeKind::Void)
}

/// A slot that can carry a function: a callable one, or a `void *` payload cast back to call.
pub(super) fn carries(t: Type) -> bool {
    fnish(t, 0) || is_void_ptr(t)
}

/// A type's name without qualifiers, namespaces and template arguments (`task_t`, `string`).
pub(super) fn short_type(t: Type) -> Option<String> {
    let mut s = t.get_display_name();
    for p in [
        "const ",
        "volatile ",
        "struct ",
        "class ",
        "union ",
        "enum ",
    ] {
        while let Some(r) = s.strip_prefix(p) {
            s = r.to_string();
        }
    }
    let s = s
        .trim_end_matches(['*', '&', ' '])
        .trim_end_matches(" const");
    let mut depth = 0;
    let mut plain = String::new();
    for ch in s.chars() {
        match ch {
            '<' => depth += 1,
            '>' => depth -= 1,
            _ if depth == 0 => plain.push(ch),
            _ => {}
        }
    }
    let last = plain.rsplit("::").next().unwrap_or("").trim().to_string();
    (!last.is_empty() && !last.contains(' ') && !last.contains('(')).then_some(last)
}

/// The element type of a queue's type, when it is not a template parameter.
pub(super) fn element_type(t: Type) -> Option<String> {
    let c = t.get_canonical_type();
    let elem = match c.get_kind() {
        TypeKind::ConstantArray | TypeKind::IncompleteArray | TypeKind::VariableArray => {
            // the written element type keeps its typedef name (`task_t`)
            t.get_element_type()
        }
        TypeKind::Pointer => t.get_pointee_type(),
        _ => t
            .get_template_argument_types()
            .or_else(|| c.get_template_argument_types())
            .and_then(|a| a.into_iter().next().flatten()),
    }?;
    if matches!(
        elem.get_canonical_type().get_kind(),
        TypeKind::Unexposed | TypeKind::Dependent
    ) {
        return None;
    }
    short_type(elem)
}

/// The first template argument of an object's class (`BlockingQueue<Job>&` → `Job`).
pub(super) fn object_arg(t: Type) -> Option<String> {
    let mut t = t;
    for _ in 0..3 {
        match t.get_kind() {
            TypeKind::LValueReference | TypeKind::RValueReference | TypeKind::Pointer => {
                t = t.get_pointee_type()?;
            }
            _ => break,
        }
    }
    let a = t
        .get_template_argument_types()
        .or_else(|| t.get_canonical_type().get_template_argument_types())?;
    let first = a.into_iter().next().flatten()?;
    short_type(first)
}
