//! Indirect edges (C2-1, docs/result-cpp2/C2-1-design.md): calls through function pointers,
//! tables, callbacks, `std::function` and `std::bind` (`dyn`, inferred), threads started with
//! `std::thread`, `std::jthread`, `std::async` and `pthread_create` (`spawn`), queues a condition
//! variable guards (`chan`), and functions handed to a function outside the repository (`call`).
//!
//! A worker collects [`Facts`] from each translation unit (`collect_children`); [`resolve`] joins
//! them over the merged functions. Synchronous callback calls follow the supplying call and named
//! record instance. Calls on unknown receivers use the field's pooled values. Arrays and
//! containers share a slot with their elements.
use crate::parse::{At, Call, Def, Scope, at_of, is_function, origin};
use atlas_model::schema::{Command, EdgeKind};
use clang::source::{Location, SourceLocation};
use clang::{Entity, EntityKind, EntityVisitResult, Type, TypeKind};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;

/// The function a fact belongs to: the merge key of its definition (USR, file, start line).
pub type Owner = crate::cli::FnRef;

/// What an expression can hold.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Val {
    /// a repository function; `def` is where it is defined (file, start line) when the unit has it
    Fn {
        usr: String,
        def: Option<(String, u32)>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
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
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) field_default: bool,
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
pub struct Site {
    pub owner: Owner,
    pub at: At,
    pub kind: SiteKind,
    pub from: Vec<Val>,
    /// a lambda a thread starts: the calls in its body (taken from the function's calls)
    pub moved: Vec<Call>,
    #[serde(default)]
    in_lambda: bool,
    /// a lambda a thread starts
    pub lambda: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    constructor: Option<String>,
    /// the lambda's own loop waits on a sleep
    pub inline_timer: bool,
    /// the container whose element is called (`via` rule 2)
    pub elem: Option<String>,
    /// the slot called (`via` rule 3)
    pub name: Option<String>,
    /// a `std::function` or bind object, not a function pointer
    pub callback: bool,
    /// A function pointer call's arguments by position, for the parameters of what it calls.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    args: Vec<(usize, Vec<Val>)>,
    /// the call as written, for the report
    pub what: String,
}

/// A call of a repository function, for the callers of a queue's functions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CallFact {
    pub owner: Owner,
    pub usr: String,
    pub dynamic: bool,
    /// every argument is a parameter of the caller
    pub fwd: bool,
    /// Callable and record arguments, paired at this particular call.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    actuals: Vec<(usize, Option<String>, Vec<Val>)>,
    #[serde(default)]
    in_lambda: bool,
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
    constructors: Vec<(String, String, Vec<String>)>, // constructor, record, forwarded-to methods
    #[serde(default)]
    launchers: BTreeSet<String>,
    #[serde(default)]
    open_functions: BTreeSet<String>,
    /// Whole-record writes, including calls with mutable arguments if their body is unavailable.
    #[serde(default)]
    record_writes: Vec<(Owner, String, Option<String>)>,
    #[serde(default)]
    stores: Vec<(Owner, String, String, Vec<Val>)>,
    #[serde(default)]
    pub(crate) table_defs: Vec<crate::tables::Table>,
    pub sites: Vec<Site>,
    pub calls: Vec<CallFact>,
    pub queues: Vec<(Owner, Queues)>,
    /// functions whose own loop waits on a sleep, with the period in milliseconds when literal
    pub timers: Vec<(Owner, Option<u64>)>,
    /// `file:line name` where a function is handed to `atexit` and the like (kept outside)
    pub outside: Vec<String>,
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

const KEPT: usize = 200;

// ---------------------------------------------------------------------------------------------
// collecting, in the worker

/// Standard function objects: calling one calls what it holds.
const FN_OBJECTS: [&str; 11] = [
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
const CONTAINERS: [&str; 21] = [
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
const PUSH: [&str; 12] = [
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
const ELEM: [&str; 10] = [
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
const POP: [&str; 7] = ["front", "back", "top", "pop", "pop_front", "pop_back", "at"];
/// Standard functions that pass a value on: the value is their first argument.
const PASS: [&str; 9] = [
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
const KEEP_OUTSIDE: [&str; 6] = [
    "atexit",
    "at_quick_exit",
    "pthread_atfork",
    "set_terminate",
    "set_new_handler",
    "set_unexpected",
];
/// Functions outside that take a function but are not library callbacks of C2-1: signal handlers
/// (C2-2) and the functions handled here.
const NOT_CALLBACK: [&str; 6] = [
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
        out: Facts::default(),
        fs: None,
    };
    c.decls(children);
    // the calls of spawned lambdas are spawn edges, not call edges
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
        let key = (s.owner.usr.clone(), s.owner.file.clone(), s.owner.line);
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
struct Fs {
    owner: Owner,
    usr: String,
    locals: HashSet<String>,
    aliases: HashMap<String, Option<String>>,
    /// local variable → the container it is an element of (range `for`, `x = c.front()`)
    elem_of: HashMap<String, String>,
    /// local pointer → the queue it points into (`slot = &pool->ring[i]`)
    ptr_of: HashMap<String, (String, Option<String>)>,
    /// locals holding an element taken from a queue
    taken: HashSet<String>,
    /// iterators into a container of functions (`auto it = m.find(k)`): they read its slot
    iter_slots: HashSet<String>,
    /// local structs whose fields are set: true while every value set is a parameter
    built: HashMap<String, bool>,
    q: Queues,
    lambda: u32,
    /// a `for`, `while` or `do` loop outside lambdas: what `timer_in` looks for
    has_loop: bool,
}

struct Collect<'a> {
    scope: &'a Scope,
    files: HashMap<(u64, u64, u64), Option<String>>,
    out: Facts,
    fs: Option<Fs>,
}

fn is_container(k: EntityKind) -> bool {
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
fn is_null_literal(e: Entity) -> bool {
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
fn exchange_operand(e: Entity) -> Option<Entity> {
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

fn exchanged_array<'tu>(r: Entity<'tu>, args: &[Entity<'tu>]) -> Option<Entity<'tu>> {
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

fn thread_entry_arg(name: &str) -> Option<usize> {
    match name {
        "pthread_create" | "_beginthreadex" | "CreateThread" => Some(2),
        "thrd_create" => Some(1),
        _ => None,
    }
}

/// Follow the first constructor argument through local bindings (e.g. bind → function → Init).
/// Only the merged TUs can tell which of these methods actually starts a thread.
fn thread_constructor(ctor: Entity) -> Option<(String, String, Vec<String>)> {
    let record = ctor.get_semantic_parent()?;
    let param = ctor
        .get_children()
        .into_iter()
        .find(|e| e.get_kind() == EntityKind::ParmDecl)?;
    if !fnish(param.get_type()?, 0) {
        return None;
    }
    let mut bound = HashSet::from([param]);
    let reads = |e: Entity, bound: &HashSet<_>| {
        e.get_reference().is_some_and(|r| bound.contains(&r))
            || e.visit_children(|child, _| {
                if child.get_reference().is_some_and(|r| bound.contains(&r)) {
                    EntityVisitResult::Break
                } else {
                    EntityVisitResult::Recurse
                }
            })
    };
    let mut stored = ctor
        .get_children()
        .windows(2)
        .any(|pair| pair[0].get_kind() == EntityKind::MemberRef && reads(pair[1], &bound));
    let mut methods = Vec::new();
    ctor.visit_children(|e, _| {
        match e.get_kind() {
            EntityKind::LambdaExpr => return EntityVisitResult::Continue,
            EntityKind::VarDecl if reads(e, &bound) => {
                bound.insert(e);
            }
            EntityKind::BinaryOperator
                if binop(&e).as_deref() == Some("=")
                    && let [lhs, rhs] = e.get_children().as_slice()
                    && strip(*lhs).get_kind() == EntityKind::MemberRefExpr
                    && reads(*rhs, &bound) =>
            {
                stored = true;
            }
            EntityKind::CallExpr if let Some(r) = e.get_reference() => {
                let primitive = r.get_name().as_deref().and_then(thread_entry_arg).is_some();
                if (primitive || r.get_semantic_parent() == Some(record))
                    && (stored
                        || e.get_arguments()
                            .is_some_and(|args| args.into_iter().any(|a| reads(a, &bound))))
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

fn is_expr(e: &Entity) -> bool {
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
    let mut p = e.get_semantic_parent();
    let mut top = None;
    while let Some(x) = p {
        match x.get_kind() {
            EntityKind::TranslationUnit => break,
            EntityKind::Namespace => {
                if let Some(n) = x.get_name() {
                    top = Some(n);
                }
            }
            _ => {}
        }
        p = x.get_semantic_parent();
    }
    (top.as_deref() == Some("std"))
        .then(|| e.get_name())
        .flatten()
}

/// The class declaration of a type, through references, pointers and typedefs.
fn record_of<'tu>(t: Type<'tu>) -> Option<Entity<'tu>> {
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
    let d = record_of(t)?;
    std_name(&origin(d)).or_else(|| std_name(&d))
}

/// A standard smart pointer, which points to one object.
fn smart(t: Type) -> bool {
    matches!(std_class(t).as_deref(), Some("unique_ptr" | "shared_ptr"))
}

/// The `std::atomic` a method is called on, under the conversion to the base class that declares
/// it (MSVC's `_Atomic_storage`).
fn atomic(obj: Entity) -> Option<Entity> {
    let a = strip(obj);
    (a.get_type().and_then(std_class).as_deref() == Some("atomic")).then_some(a)
}

/// Whether a value of this type can hold a function.
fn fnish(t: Type, depth: u8) -> bool {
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

fn is_void_ptr(t: Type) -> bool {
    let t = t.get_canonical_type();
    t.get_kind() == TypeKind::Pointer
        && t.get_pointee_type()
            .is_some_and(|p| p.get_canonical_type().get_kind() == TypeKind::Void)
}

/// A slot that can carry a function: a callable one, or a `void *` payload cast back to call.
fn carries(t: Type) -> bool {
    fnish(t, 0) || is_void_ptr(t)
}

/// A type's name without qualifiers, namespaces and template arguments (`task_t`, `string`).
fn short_type(t: Type) -> Option<String> {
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
fn element_type(t: Type) -> Option<String> {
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
fn object_arg(t: Type) -> Option<String> {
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

/// The tokens of an expression as written in the file. The range is rebuilt from file offsets:
/// clang lexes a range of macro locations from the macro's definition onward (thousands of
/// tokens for each expression that uses a macro in lz4).
pub(crate) fn tokens(e: &Entity) -> Vec<String> {
    let Some(r) = e.get_range() else {
        return Vec::new();
    };
    let (a, b) = (
        r.get_start().get_file_location(),
        r.get_end().get_file_location(),
    );
    match a.file {
        Some(f) if a.file == b.file && a.offset <= b.offset => {
            // Rebuilding a location in a header is slow (a scan of the unit's locations). When
            // lexing starts at the file location and stops at its end, the range reads the same.
            let s = r.get_start();
            let plain = clang::source::SourceRange::new(s, s)
                .tokenize()
                .first()
                .is_some_and(|t| t.get_location().get_file_location() == a);
            if plain {
                let toks = r.tokenize();
                let n = toks.len();
                let end = |i: usize| toks[i].get_range().get_end().get_file_location().offset;
                if n > 0 && end(n - 1) >= b.offset && (n == 1 || end(n - 2) < b.offset) {
                    return toks.iter().map(|t| t.get_spelling()).collect();
                }
            }
            clang::source::SourceRange::new(
                f.get_offset_location(a.offset),
                f.get_offset_location(b.offset),
            )
            .tokenize()
            .iter()
            .map(|t| t.get_spelling())
            .collect()
        }
        _ => Vec::new(),
    }
}

thread_local! {
    static FILE_BYTES: RefCell<HashMap<PathBuf, Option<Vec<u8>>>> = RefCell::default();
}

// A worker reuses its parser across units. In-process builds can edit the same files between jobs.
impl Drop for crate::parse::Parser {
    fn drop(&mut self) {
        FILE_BYTES.with_borrow_mut(HashMap::clear);
    }
}

/// Operators longer than one character, longest first; the two unary ones are last.
const OPS: &[&str] = &[
    "<<=", ">>=", "<=>", "->*", "==", "!=", "<=", ">=", "&&", "||", "+=", "-=", "*=", "/=", "%=",
    "&=", "|=", "^=", "<<", ">>", ".*", "++", "--",
];

/// `f` on the bytes of the file at `path`, read once per parser.
pub(crate) fn with_file<T>(path: PathBuf, f: impl FnOnce(&[u8]) -> Option<T>) -> Option<T> {
    FILE_BYTES.with_borrow_mut(|files| {
        let bytes = files
            .entry(path)
            .or_insert_with_key(|p| std::fs::read(p).ok());
        f(bytes.as_ref()?)
    })
}

fn operator(gap: &[u8]) -> Option<String> {
    // C splices physical lines before recognizing comments and operators.
    let joined;
    let mut gap = if gap.contains(&b'\\') {
        joined = gap
            .split_inclusive(|&c| c == b'\n')
            .flat_map(|line| {
                line.strip_suffix(b"\\\r\n")
                    .or_else(|| line.strip_suffix(b"\\\n"))
                    .unwrap_or(line)
            })
            .copied()
            .collect::<Vec<_>>();
        &joined
    } else {
        gap
    };
    loop {
        gap = gap.trim_ascii_start();
        if let Some(rest) = gap.strip_prefix(b")") {
            gap = rest;
        } else if let Some(rest) = gap.strip_prefix(b"//") {
            gap = &rest[rest.iter().position(|&c| c == b'\n' || c == b'\r')?..];
        } else if let Some(rest) = gap.strip_prefix(b"/*") {
            gap = &rest[rest.windows(2).position(|s| s == b"*/")? + 2..];
        } else {
            break;
        }
    }
    // Longest match first. Word tokens include C++ alternatives and macro names.
    let first = *gap.first()?;
    let len = if first.is_ascii_punctuation() && first != b'_' {
        OPS.iter()
            .find(|op| gap.starts_with(op.as_bytes()))
            .map_or(1, |op| op.len())
    } else {
        gap.iter()
            .take_while(|c| c.is_ascii_alphanumeric() || **c == b'_')
            .count()
    };
    (len > 0).then(|| String::from_utf8(gap[..len].to_vec()).unwrap())
}

/// The binary operator joining the operands, including inside a macro definition.
pub(crate) fn binop(e: &Entity) -> Option<String> {
    binop_kids(e, &e.get_children())
}

/// The operator that starts the bytes from `a` to `b` of one file.
fn operator_between(a: Location, b: Location) -> Option<String> {
    if a.file != b.file || a.offset >= b.offset {
        return None;
    }
    with_file(a.file?.get_path(), |bytes| {
        operator(bytes.get(a.offset as usize..b.offset as usize)?)
    })
}

/// Operator of a binary expression using already-fetched `kids`.
/// Tries file-location gap, then spelling-location gap; handles `lhs <op> MACRO` where only
/// `rhs` is spelled in another file by checking the operator immediately after `lhs`.
pub(crate) fn binop_kids(e: &Entity, kids: &[Entity]) -> Option<String> {
    let lhs = kids.first()?;
    let rhs = kids.get(1)?;
    let (lr, rr) = (lhs.get_range()?, rhs.get_range()?);
    let a = lr.get_end().get_file_location();
    let b = rr.get_start().get_file_location();
    if let Some(op) = operator_between(a, b) {
        return Some(op);
    }
    let sa = lr.get_start().get_spelling_location();
    let sb = rr.get_start().get_spelling_location();
    if sa.file == sb.file
        && sa.offset < sb.offset
        && let Some(op) = with_file(sa.file?.get_path(), |bytes| {
            let text = bytes
                .get(sa.offset as usize..sb.offset as usize)?
                .trim_ascii_end();
            let long = OPS.iter().find(|op| text.ends_with(op.as_bytes()));
            match long {
                Some(op) if !["++", "--"].contains(op) => Some(op.to_string()),
                _ => text
                    .last()
                    .filter(|c| b"=+-*/%&|^<>,".contains(c))
                    .map(|&c| char::from(c).to_string()),
            }
        })
    {
        return Some(op);
    }
    if sa.file == sb.file {
        if lr.get_start().get_file_location() != b {
            if a.offset > b.offset {
                return tokens(e).into_iter().nth(tokens(lhs).len());
            }
            return None;
        }
        // File tokens spell the invocation. The original cursor range starts in the definition.
        use clang::token::TokenKind::{Identifier, Keyword, Literal};
        let mut at = e.get_range()?.get_start();
        let mut body = std::iter::from_fn(|| {
            let t = token_at(at)?;
            at = t.get_range().get_end();
            Some(t)
        })
        .peekable();
        body.next_if(|t| t.get_spelling() == "::");
        let first = body.next()?;
        if first.get_spelling() == "(" {
            let mut depth = 1;
            while depth > 0 {
                match body.next()?.get_spelling().as_str() {
                    "(" => depth += 1,
                    ")" => depth -= 1,
                    "#" | ";" | "{" | "}" => return None,
                    _ => {}
                }
            }
        } else if matches!(first.get_kind(), Identifier | Keyword | Literal) {
            while body.next_if(|t| t.get_spelling() == "::").is_some() {
                body.next().filter(|t| t.get_kind() == Identifier)?;
            }
        } else {
            return None;
        }
        let op = body.next()?.get_spelling();
        return (OPS[..OPS.len() - 2].contains(&op.as_str())
            || (op.len() == 1 && "=+-*/%&|^<>,".contains(&op)))
        .then_some(op);
    }
    // `lhs` and `rhs` live in different files (e.g. `p == NULL` inside a macro): read the
    // operator token immediately after `lhs` if it is a binary operator (not `,` or `)`).
    let se = lr.get_end().get_spelling_location();
    with_file(se.file?.get_path(), |bytes| {
        let tail = bytes.get(se.offset as usize..)?;
        let op = operator(&tail[..tail.len().min(64)])?;
        (!matches!(op.as_str(), "," | ")" | ";" | "}" | "]")).then_some(op)
    })
}

/// Operator of a `UnaryOperator` using already-fetched `kids`.
pub(crate) fn unop_kids(e: &Entity, kids: &[Entity]) -> Option<String> {
    let (r, o) = (e.get_range()?, kids.first()?.get_range()?);
    let at = SourceLocation::get_file_location;
    operator_between(at(&r.get_start()), at(&o.get_start()))
        .or_else(|| operator_between(at(&o.get_end()), at(&r.get_end())))
        .or_else(|| {
            let sp = SourceLocation::get_spelling_location;
            operator_between(sp(&r.get_start()), sp(&o.get_start()))
                .or_else(|| {
                    if at(&r.get_start()) != at(&o.get_start()) {
                        return None;
                    }
                    token_at(r.get_start()).map(|t| t.get_spelling())
                })
                .filter(|op| ["++", "--", "&", "*", "!", "~", "+", "-"].contains(&op.as_str()))
        })
}

/// Lex one definition token without extending the range to the macro call.
fn token_at(at: SourceLocation) -> Option<clang::token::Token> {
    clang::source::SourceRange::new(at, at).tokenize().pop()
}

/// The byte spans of the template arguments written after a template's name (`<int, B, &B::f>`),
/// by position.
fn template_args(name: &Entity) -> Option<Vec<(u32, u32)>> {
    let end = name.get_range()?.get_end().get_file_location();
    let path = end.file?.get_path();
    FILE_BYTES.with_borrow_mut(|files| {
        let bytes = files
            .entry(path)
            .or_insert_with_key(|p| std::fs::read(p).ok())
            .as_ref()?;
        let mut i = end.offset as usize;
        while bytes.get(i)?.is_ascii_whitespace() {
            i += 1;
        }
        if bytes[i] != b'<' {
            return None;
        }
        let (mut spans, mut start, mut angle, mut paren) = (Vec::new(), i + 1, 0, 0);
        for (j, &c) in bytes.iter().enumerate().skip(i + 1) {
            match c {
                b'(' | b'[' | b'{' => paren += 1,
                b')' | b']' | b'}' => paren -= 1,
                b'<' if paren == 0 => angle += 1,
                b'>' | b',' if paren == 0 && angle == 0 => {
                    spans.push((start as u32, j as u32));
                    if c == b'>' {
                        return Some(spans);
                    }
                    start = j + 1;
                }
                b'>' if paren == 0 => angle -= 1,
                _ => {}
            }
        }
        None
    })
}

/// The name a call is written with: the function, or what a dependent call names.
fn callee_name(c: &Entity) -> Option<String> {
    if let Some(n) = c.get_reference().and_then(|r| r.get_name()) {
        return Some(n);
    }
    let first = *c.get_children().first()?;
    let s = strip(first);
    s.get_name()
        .or_else(|| s.get_reference().and_then(|r| r.get_name()))
        .or_else(|| {
            s.get_children()
                .into_iter()
                .find(|k| k.get_kind() == EntityKind::OverloadedDeclRef)
                .and_then(|k| k.get_name())
        })
        .or_else(|| dependent_member(c).map(|(n, _, _)| n))
}

/// The called expression as written (`(*fp)`, `h.on_event`), for the report.
fn written(c: &Entity) -> String {
    let mut s = String::new();
    let all = tokens(c);
    let n = c
        .get_children()
        .first()
        .filter(|_| {
            c.get_reference()
                .is_none_or(|r| r.get_kind() != EntityKind::Constructor)
        })
        .map(|f| tokens(f).len())
        .filter(|&n| n > 0 && all.get(n).map(String::as_str) == Some("("))
        .unwrap_or_else(|| all.iter().take_while(|t| *t != "(").count());
    for w in all.iter().take(n.min(8)) {
        let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
        if word(s.chars().last()) && word(w.chars().next()) {
            s.push(' ');
        }
        s.push_str(w);
    }
    s
}

/// A field's name with its class (`Handler::on_event`).
fn field_name(f: &Entity) -> String {
    let n = f.get_name().unwrap_or_default();
    let rec = f
        .get_semantic_parent()
        .map(|p| {
            p.get_name()
                .filter(|n| !n.is_empty())
                .or_else(|| p.get_type().and_then(|t| short_type(t)))
                .unwrap_or_default()
        })
        .unwrap_or_default();
    if rec.is_empty() || rec.contains('(') {
        n
    } else {
        format!("{rec}::{n}")
    }
}

/// The call is written `callee(args)`: its first child is the called expression (not an operand
/// of an operator a template leaves unresolved, `a && b`).
fn called_with_parens(c: &Entity) -> bool {
    let Some(first) = c.get_children().into_iter().next() else {
        return false;
    };
    let n = tokens(&first).len();
    n > 0 && tokens(c).get(n).map(String::as_str) == Some("(")
}

/// A type whose value is called as a function: a function pointer or reference, a member
/// function pointer, a standard function object (not a template parameter's object).
fn callable(t: Type) -> bool {
    let c = t.get_canonical_type();
    match c.get_kind() {
        TypeKind::Pointer
        | TypeKind::LValueReference
        | TypeKind::RValueReference
        | TypeKind::MemberPointer => c.get_pointee_type().is_some_and(|p| {
            matches!(
                p.get_canonical_type().get_kind(),
                TypeKind::FunctionPrototype | TypeKind::FunctionNoPrototype
            ) || (c.get_kind() != TypeKind::MemberPointer && callable(p))
        }),
        TypeKind::FunctionPrototype | TypeKind::FunctionNoPrototype => true,
        TypeKind::Record | TypeKind::Elaborated => {
            std_class(t).is_some_and(|n| FN_OBJECTS.contains(&n.as_str()))
        }
        _ => false,
    }
}

/// A standard function object (`std::function`, a bind result): calling it calls what it holds.
fn fn_object(e: Entity) -> bool {
    e.get_type()
        .and_then(std_class)
        .is_some_and(|n| FN_OBJECTS.contains(&n.as_str()))
}

/// The parts of a call: the method's object (when it has one) and the arguments.
pub(crate) fn call_parts<'tu>(c: &Entity<'tu>) -> (Option<Entity<'tu>>, Vec<Entity<'tu>>) {
    let kids = c.get_children();
    let args = c.get_arguments().unwrap_or_default();
    let r = c.get_reference();
    // `obj.method(…)`: the member expression names the method (an operator's first operand can be
    // a field: `done_ = f`)
    if let Some(first) = kids.first()
        && first.get_kind() == EntityKind::MemberRefExpr
        && first.get_reference().is_none_or(|m| {
            is_function(m.get_kind()) || m.get_kind() == EntityKind::OverloadedDeclRef
        })
    {
        let obj = first.get_children().into_iter().find(is_expr);
        return (obj, args);
    }
    // an operator written as one (`a = b`, `f(x)`, `v[i]`): the object is the first argument
    if let Some(r) = r
        && r.get_kind() == EntityKind::Method
        && r.get_name().is_some_and(|n| n.starts_with("operator"))
        && !args.is_empty()
    {
        return (Some(args[0]), args[1..].to_vec());
    }
    (None, args)
}

/// The elements of a pair or tuple made in place: `{a, b}`, `std::pair(a, b)`, `std::make_tuple(a, b)`.
fn elements(e: Entity) -> Option<Vec<Entity>> {
    let c = strip(e);
    let r = c
        .get_reference()
        .filter(|_| c.get_kind() == EntityKind::CallExpr)?;
    let made = if r.get_kind() == EntityKind::Constructor {
        let class = r.get_semantic_parent()?;
        std_name(&origin(class)).filter(|_| !r.is_copy_constructor() && !r.is_move_constructor())
    } else {
        std_name(&r).and_then(|n| n.strip_prefix("make_").map(str::to_string))
    };
    matches!(made.as_deref(), Some("pair" | "tuple"))
        .then(|| c.get_arguments())
        .flatten()
}

/// The name of a dependent member call (`items_.push_back(x)` in a template) and its object.
fn dependent_member<'tu>(c: &Entity<'tu>) -> Option<(String, Entity<'tu>, Vec<Entity<'tu>>)> {
    let kids = c.get_children();
    let first = kids.first()?;
    if first.get_kind() != EntityKind::MemberRefExpr
        || first.get_reference().is_some_and(|m| {
            !is_function(m.get_kind()) && m.get_kind() != EntityKind::OverloadedDeclRef
        })
    {
        return None;
    }
    let obj = first.get_children().into_iter().find(is_expr)?;
    let name = first
        .get_name()
        .or_else(|| first.get_reference().and_then(|r| r.get_name()))
        .or_else(|| tokens(first).last().cloned())?;
    Some((name, obj, kids[1..].to_vec()))
}

/// A call to a named function, taken apart once for the steps of `Collect::call`.
struct NamedCall<'tu> {
    c: Entity<'tu>,
    /// the called function, and the declaration it comes from (a template's)
    r: Entity<'tu>,
    o: Entity<'tu>,
    kind: EntityKind,
    name: String,
    obj: Option<Entity<'tu>>,
    args: Vec<Entity<'tu>>,
    at: At,
}

impl Collect<'_> {
    fn file_of(&mut self, e: &Entity) -> Option<String> {
        self.file_ref(e).map(str::to_owned)
    }

    /// The repository-relative file an entity is written in (its expansion location). A repository
    /// file counts even when an `-isystem` path reaches it (CMake gives test targets the repository
    /// root that way).
    fn file_ref(&mut self, e: &Entity) -> Option<&str> {
        let file = e.get_location()?.get_expansion_location().file?;
        self.files
            .entry(file.get_id())
            .or_insert_with(|| self.scope.relative(&file.get_path()))
            .as_deref()
    }

    fn in_repo(&mut self, e: &Entity) -> bool {
        self.file_ref(e).is_some()
    }

    fn decls(&mut self, children: &[Entity]) {
        for &e in children {
            let k = e.get_kind();
            match e.get_location() {
                Some(l) if l.is_in_system_header() && !self.in_repo(&e) => continue,
                None => continue,
                _ => {}
            }
            if is_function(k) {
                self.function(e);
            } else if k == EntityKind::FieldDecl {
                if !self.in_repo(&e) {
                    continue;
                }
                let kids = e.get_children();
                self.nttp(&kids);
                // a default member initializer: `std::function<void()> cb = f;`
                if e.get_type().is_some_and(|t| fnish(t, 0))
                    && let Some(init) = kids.into_iter().rev().find(is_expr)
                {
                    self.fs = None;
                    let from = self.eval(init);
                    self.flow(format!("v:{}", usr_of(&e)), from, None, None);
                }
            } else if matches!(k, EntityKind::TypeAliasDecl | EntityKind::TypedefDecl) {
                if self.in_repo(&e) {
                    self.nttp(&e.get_children());
                }
            } else if k == EntityKind::VarDecl {
                if self.in_repo(&e) {
                    self.fs = None;
                    if e.is_definition()
                        && e.get_linkage() == Some(clang::Linkage::External)
                        && crate::tables::record_array(e)
                        && let Some(t) = crate::tables::table_of(e, &mut |x| self.file_of(x))
                    {
                        self.out.table_defs.push(t);
                    }
                    self.var(e, None);
                }
            } else if is_container(k) {
                let open = matches!(
                    k,
                    EntityKind::Namespace | EntityKind::LinkageSpec | EntityKind::UnexposedDecl
                );
                if open || self.in_repo(&e) {
                    self.decls(&e.get_children());
                }
            }
        }
    }

    fn function(&mut self, e: Entity) {
        let Some(file) = self.file_of(&e) else { return };
        if e.get_kind() == EntityKind::FunctionDecl
            && self.scope.is_public(&file)
            && e.get_linkage() == Some(clang::Linkage::External)
        {
            self.out.open_functions.insert(usr_of(&e));
        }
        if !e.is_definition() || e.is_defaulted() {
            return;
        }
        if !e
            .get_children()
            .iter()
            .any(|c| matches!(c.get_kind(), EntityKind::CompoundStmt | EntityKind::TryStmt))
        {
            return;
        }
        let (Some(usr), Some(range)) = (e.get_usr(), e.get_range()) else {
            return;
        };
        let line = range.get_start().get_expansion_location().line;
        let owner = Owner {
            usr: usr.0.clone(),
            file,
            line,
        };
        if (e.get_kind() == EntityKind::Constructor
            || e.get_template_kind() == Some(EntityKind::Constructor))
            && let Some(summary) = thread_constructor(e)
        {
            self.out.constructors.push(summary);
        }
        self.fs = Some(Fs {
            owner: owner.clone(),
            usr: origin(e).get_usr().map_or(usr.0, |u| u.0),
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
        });
        // a constructor's member initializers: `field(value)`
        let kids = e.get_children();
        for (i, k) in kids.iter().enumerate() {
            if k.get_kind() == EntityKind::MemberRef
                && let Some(f) = k.get_reference()
                && f.get_kind() == EntityKind::FieldDecl
                && let Some(init) = kids.get(i + 1)
                && self.in_repo(&f)
                && f.get_type().is_some_and(carries)
            {
                let from = self.eval(*init);
                self.flow(format!("v:{}", usr_of(&f)), from, None, None);
            }
        }
        for k in &kids {
            self.walk(*k);
        }
        if self.fs.as_ref().is_some_and(|fs| fs.has_loop)
            && let Some(period) = self.timer_in(e, false)
        {
            self.out.timers.push((owner.clone(), period));
        }
        let fs = self.fs.take().expect("function state");
        let mut q = fs.q;
        if q != Queues::default() {
            dedup(&mut q.push);
            dedup(&mut q.pop);
            dedup(&mut q.notify);
            dedup(&mut q.wait);
            self.out.queues.push((owner, q));
        }
    }

    fn flow(
        &mut self,
        to: String,
        from: Vec<Val>,
        table: Option<String>,
        virt: Option<(String, usize)>,
    ) {
        let local = self.fs.as_ref().is_some_and(|fs| fs.locals.contains(&to));
        if local || !from.is_empty() || to.contains("|v:") {
            self.out.flows.push(Flow {
                local,
                field_default: false,
                to,
                from,
                table,
                virt,
            });
        }
    }

    fn write_value(&mut self, to: String, from: Vec<Val>, rhs: Entity) {
        let rhs = strip(rhs);
        let field_default = rhs.get_kind() == EntityKind::ConditionalOperator
            && self.fs.as_ref().is_some_and(|fs| fs.locals.contains(&to))
            && matches!(rhs.get_children().as_slice(), [test, yes, _]
                if strip(*test).get_kind() == EntityKind::MemberRefExpr
                    && strip(*yes).get_kind() == EntityKind::MemberRefExpr && self.eval(*test) == self.eval(*yes));
        self.flow(to, from, None, None);
        if field_default {
            self.out.flows.last_mut().unwrap().field_default = true;
        }
    }

    /// A variable's initializer into its slot; arrays and aggregates by element and field.
    fn var(&mut self, v: Entity, init: Option<Entity>) {
        let Some(t) = v.get_type() else { return };
        let key = format!("v:{}", usr_of(&v));
        if let Some(fs) = self.fs.as_mut()
            && callable(t)
            && !matches!(
                v.get_storage_class(),
                Some(clang::StorageClass::Static | clang::StorageClass::Extern)
            )
        {
            fs.locals.insert(key.clone());
        }
        let kids = v.get_children();
        self.nttp(&kids);
        let init = init.or_else(|| kids.into_iter().rev().find(is_expr));
        let Some(init) = init else { return };
        let init = strip(init);
        self.record_alias(v, init);
        // locals that are an element of a container or point into a queue
        if self.fs.as_ref().is_some_and(|f| f.lambda == 0) {
            if let Some(x) = self.elem_container(init) {
                self.fs.as_mut().unwrap().elem_of.insert(key.clone(), x);
            }
            if self.is_take(init) {
                self.fs.as_mut().unwrap().taken.insert(key.clone());
            }
            // `&q[i]`, `q + i`
            let into = match init.get_kind() {
                EntityKind::UnaryOperator => init
                    .get_children()
                    .first()
                    .map(|c| strip(*c))
                    .filter(|sub| sub.get_kind() == EntityKind::ArraySubscriptExpr)
                    .and_then(|sub| sub.get_children().first().copied()),
                EntityKind::BinaryOperator if binop(&init).as_deref() == Some("+") => {
                    init.get_children().first().copied()
                }
                _ => None,
            };
            if let Some(base) = into
                && let Some(qt) = self.queue_of(base)
            {
                self.fs.as_mut().unwrap().ptr_of.insert(key.clone(), qt);
            }
        }
        let array = matches!(
            t.get_canonical_type().get_kind(),
            TypeKind::ConstantArray | TypeKind::IncompleteArray | TypeKind::VariableArray
        );
        let table = array.then(|| v.get_name()).flatten();
        if init.get_kind() == EntityKind::InitListExpr {
            self.init_list(&key, t, init, table.as_deref(), 0);
        } else if carries(t) {
            let mut from = self.eval(init);
            if from.is_empty() && fnish(t, 0) && is_null_literal(init) {
                from.push(Val::Null);
            }
            self.write_value(key, from, init);
        } else if self.fs.is_some()
            && let Some(d) = record_of(t)
            && !self.in_repo(&d)
            && std_name(&d).is_some()
            && init.get_kind() == EntityKind::CallExpr
            && init
                .get_reference()
                .is_some_and(|m| m.get_kind() == EntityKind::Method && !self.in_repo(&m))
        {
            // `auto it = m.find(k)` on a container of functions: the iterator reads its slot
            let from = self.eval(init);
            if !from.is_empty() {
                self.fs.as_mut().unwrap().iter_slots.insert(key.clone());
                self.flow(key, from, None, None);
            }
        }
        // A smart pointer made fresh (`std::make_unique<R>()`) holds no unknown object.
        if init.get_kind() != EntityKind::InitListExpr
            && t.get_canonical_type().get_kind() == TypeKind::Record
            && self.fresh(init).is_none()
            && let Some(fs) = &self.fs
        {
            self.out
                .record_writes
                .push((fs.owner.clone(), format!("v:{}", usr_of(&v)), None));
        }
        self.walk(init);
    }

    /// A repository class template's arguments for its non-type parameters, as written
    /// (`ManagedPtr<W, Owner, &Owner::Release>`): a member function into `nttp_pmf:`, a function
    /// into `nttp_fn:`.
    fn nttp(&mut self, kids: &[Entity]) {
        for name in kids
            .iter()
            .filter(|k| k.get_kind() == EntityKind::TemplateRef)
        {
            let Some(tpl) = name
                .get_reference()
                .map(|t| t.get_definition().unwrap_or(t))
            else {
                continue;
            };
            if tpl.get_kind() != EntityKind::ClassTemplate || !self.in_repo(&tpl) {
                continue;
            }
            let params: Vec<Entity> = tpl
                .get_children()
                .into_iter()
                .filter(|p| {
                    matches!(
                        p.get_kind(),
                        EntityKind::TemplateTypeParameter
                            | EntityKind::NonTypeTemplateParameter
                            | EntityKind::TemplateTemplateParameter
                    )
                })
                .collect();
            if !params
                .iter()
                .any(|p| p.get_kind() == EntityKind::NonTypeTemplateParameter)
            {
                continue;
            }
            let Some(spans) = template_args(name) else {
                continue;
            };
            let file = name
                .get_range()
                .map(|r| r.get_end().get_file_location().file);
            for k in kids.iter().copied().filter(is_expr) {
                let Some(r) = k.get_range() else { continue };
                let (a, b) = (
                    r.get_start().get_file_location(),
                    r.get_end().get_file_location(),
                );
                let Some(p) = spans
                    .iter()
                    .position(|&(s, e)| s <= a.offset && b.offset <= e)
                    .filter(|_| Some(a.file) == file)
                    .and_then(|i| params.get(i))
                    .filter(|p| p.get_kind() == EntityKind::NonTypeTemplateParameter)
                else {
                    continue;
                };
                let mut f = strip(k);
                if f.get_kind() == EntityKind::UnaryOperator
                    && let Some(x) = f.get_children().into_iter().find(is_expr)
                {
                    f = strip(x);
                }
                let Some(f) = f.get_reference().filter(|f| is_function(f.get_kind())) else {
                    continue;
                };
                let pmf = f.get_kind() == EntityKind::Method && !f.is_static_method();
                let slot = if pmf { "nttp_pmf" } else { "nttp_fn" };
                let dynamic = pmf && f.is_virtual_method();
                let Some(v) = self.fn_val(f, dynamic) else {
                    continue;
                };
                self.flow(format!("{slot}:{}", usr_of(p)), vec![v], None, None);
            }
        }
    }

    /// An initializer list into the slot `key` of type `t`: an array's elements into it, an
    /// aggregate's by field.
    fn init_list(&mut self, key: &str, t: Type, list: Entity, table: Option<&str>, depth: u8) {
        if depth > 6 {
            return;
        }
        let c = t.get_canonical_type();
        let kids: Vec<Entity> = list.get_children().into_iter().filter(is_expr).collect();
        match c.get_kind() {
            TypeKind::ConstantArray | TypeKind::IncompleteArray | TypeKind::VariableArray => {
                let Some(et) = c.get_element_type() else {
                    return;
                };
                for k in kids {
                    let k = strip(k);
                    if k.get_kind() == EntityKind::InitListExpr {
                        self.init_list(key, et, k, table, depth + 1);
                    } else if fnish(et, 0) {
                        let from = self.eval(k);
                        self.flow(key.to_string(), from, table.map(str::to_string), None);
                    }
                }
            }
            TypeKind::Record => {
                let Some(d) = c.get_declaration() else { return };
                if !self.in_repo(&d) {
                    // a standard container or wrapper: what it holds
                    if fnish(t, 0) {
                        let mut from = Vec::new();
                        for k in kids {
                            from.extend(self.eval(k));
                        }
                        self.flow(key.to_string(), from, table.map(str::to_string), None);
                    }
                    return;
                }
                let members = d.get_definition().unwrap_or(d).get_children();
                if members.iter().any(|x| {
                    x.get_kind() == EntityKind::Constructor
                        || x.get_template_kind() == Some(EntityKind::Constructor)
                }) {
                    // Brace-initializing a class with constructors (e.g. `Defer d{[&] { … }};`
                    // inside a function template) calls a constructor, not aggregate fields.
                    if let Some(ctor) = members.iter().copied().find(|x| {
                        x.get_kind() == EntityKind::Constructor
                            && !x.is_copy_constructor()
                            && !x.is_move_constructor()
                            && x.get_arguments().is_some_and(|p| p.len() == kids.len())
                    }) {
                        let call = NamedCall {
                            c: list,
                            r: ctor,
                            o: origin(ctor),
                            kind: EntityKind::Constructor,
                            name: ctor.get_name().unwrap_or_default(),
                            obj: None,
                            args: kids,
                            at: at_of(&list),
                        };
                        self.repo_call(&call, self.fs.as_ref().map(|f| f.owner.clone()));
                    }
                    return;
                }
                let fields: Vec<Entity> = members
                    .into_iter()
                    .filter(|f| f.get_kind() == EntityKind::FieldDecl)
                    .collect();
                for (i, k) in kids.into_iter().enumerate() {
                    // `.name = value` in C
                    let toks = tokens(&k);
                    let field = if toks.first().map(String::as_str) == Some(".") {
                        toks.get(1)
                            .and_then(|n| fields.iter().find(|f| f.get_name().as_ref() == Some(n)))
                    } else {
                        fields.get(i)
                    };
                    let Some(f) = field.copied() else { continue };
                    let Some(ft) = f.get_type() else { continue };
                    let fkey = format!("v:{}", usr_of(&f));
                    let k = strip(k);
                    let k = if k.get_kind() == EntityKind::UnexposedExpr {
                        // a designated initializer: its value is the last child
                        k.get_children()
                            .into_iter()
                            .rev()
                            .find(is_expr)
                            .map_or(k, strip)
                    } else {
                        k
                    };
                    if k.get_kind() == EntityKind::InitListExpr {
                        let nested = if ft.get_canonical_type().get_kind() == TypeKind::Record {
                            format!("{key}|{}", usr_of(&f))
                        } else {
                            fkey
                        };
                        self.init_list(&nested, ft, k, table, depth + 1);
                    } else if fnish(ft, 0) {
                        let from = if is_null_literal(k) {
                            vec![Val::Null]
                        } else {
                            self.eval(k)
                        };
                        if table.is_none() {
                            self.flow(format!("{key}|{fkey}"), from.clone(), None, None);
                        }
                        self.flow(fkey, from, table.map(str::to_string), None);
                    }
                }
            }
            _ => {
                if fnish(t, 0) {
                    let mut from = Vec::new();
                    for k in kids {
                        from.extend(self.eval(k));
                    }
                    self.flow(key.to_string(), from, table.map(str::to_string), None);
                }
            }
        }
    }

    /// What an expression's value can be.
    fn eval(&mut self, e: Entity) -> Vec<Val> {
        let mut out = Vec::new();
        self.eval_into(e, &mut out, 0);
        out.sort_by_key(|v| format!("{v:?}"));
        out.dedup();
        out
    }

    fn eval_into(&mut self, e: Entity, out: &mut Vec<Val>, depth: u8) {
        if depth > 16 {
            return;
        }
        let e = strip(e);
        match e.get_kind() {
            EntityKind::DeclRefExpr | EntityKind::MemberRefExpr => {
                let Some(r) = e.get_reference() else {
                    if let Some(b) = e.get_children().into_iter().find(is_expr) {
                        self.eval_into(b, out, depth + 1);
                    }
                    return;
                };
                match r.get_kind() {
                    // a virtual method's address calls the override of the object it is called on
                    k if is_function(k) => {
                        let virt = k == EntityKind::Method && r.is_virtual_method();
                        if let Some(v) = self.fn_val(r, virt) {
                            out.push(v);
                        }
                    }
                    // a structured binding is an unexposed declaration
                    EntityKind::VarDecl | EntityKind::UnexposedDecl => {
                        let key = format!("v:{}", usr_of(&r));
                        if r.get_type().is_some_and(carries)
                            || self
                                .fs
                                .as_ref()
                                .is_some_and(|fs| fs.iter_slots.contains(&key))
                        {
                            out.push(Val::Slot(key));
                        } else if let Some(init) = r.get_children().into_iter().rev().find(is_expr)
                            && strip(init).get_kind() == EntityKind::LambdaExpr
                        {
                            // `auto f = [..] { .. };`: a closure type holds only its own lambda
                            self.eval_into(init, out, depth + 1);
                        }
                    }
                    EntityKind::ParmDecl => {
                        if r.get_type().is_some_and(carries)
                            && let Some(k) = param_key(&r)
                        {
                            out.push(Val::Slot(k));
                        }
                    }
                    // `template <auto Fn>` called as `Fn(a)`: the functions written as its argument
                    EntityKind::NonTypeTemplateParameter => {
                        out.push(Val::Slot(format!("nttp_fn:{}", usr_of(&r))));
                    }
                    EntityKind::FieldDecl => {
                        if self.in_repo(&r) {
                            if r.get_type().is_some_and(carries) {
                                let field = format!("v:{}", usr_of(&r));
                                out.push(match self.field_object(e) {
                                    Some(object) => Val::Member { object, field },
                                    None => Val::Slot(field),
                                });
                            }
                        } else if let Some(b) = e.get_children().into_iter().find(is_expr) {
                            // `it->second`, `p.first`: what the object holds
                            self.eval_into(b, out, depth + 1);
                        }
                    }
                    _ => {}
                }
            }
            EntityKind::UnaryOperator | EntityKind::ArraySubscriptExpr => {
                if let Some(c) = e.get_children().into_iter().find(is_expr) {
                    self.eval_into(c, out, depth + 1);
                }
            }
            EntityKind::ConditionalOperator => {
                for c in e.get_children().into_iter().skip(1) {
                    if is_null_literal(c) {
                        out.push(Val::Null);
                    } else {
                        self.eval_into(c, out, depth + 1);
                    }
                }
            }
            EntityKind::InitListExpr => {
                for c in e.get_children() {
                    self.eval_into(c, out, depth + 1);
                }
            }
            EntityKind::BinaryOperator => {
                let op = binop(&e);
                let kids = e.get_children();
                match op.as_deref() {
                    Some(".*" | "->*") => {
                        if let Some(r) = kids.get(1) {
                            // `(owner->*Fn)(p)` with `template <auto Fn>`: the member functions written
                            let nttp = strip(*r)
                                .get_reference()
                                .filter(|p| p.get_kind() == EntityKind::NonTypeTemplateParameter);
                            match nttp {
                                Some(p) => out.push(Val::Slot(format!("nttp_pmf:{}", usr_of(&p)))),
                                None => self.eval_into(*r, out, depth + 1),
                            }
                        }
                    }
                    Some("=") | Some(",") => {
                        if let Some(r) = kids.get(1) {
                            self.eval_into(*r, out, depth + 1);
                        }
                    }
                    _ => {}
                }
            }
            EntityKind::UnexposedExpr => {
                if let Some(storage) = exchange_operand(e) {
                    self.eval_into(storage, out, depth + 1);
                }
            }
            EntityKind::CallExpr => self.eval_call(e, out, depth),
            // A lambda stands for the repository functions its body calls (as in the call graph,
            // not copies and moves) and for what the values it calls hold.
            EntityKind::LambdaExpr => {
                let (before, mut unknown) = (out.len(), false);
                e.visit_children(|x, _| {
                    match x.get_kind() {
                        EntityKind::LambdaExpr => return EntityVisitResult::Continue,
                        EntityKind::CallExpr => {}
                        _ => return EntityVisitResult::Recurse,
                    }
                    let first = x.get_children().into_iter().next();
                    let object = call_parts(&x).0.filter(|o| fn_object(strip(*o)));
                    let callee = match x.get_reference() {
                        // `sf()`: what the standard function object holds
                        Some(r)
                            if object.is_some()
                                && r.get_name().as_deref() == Some("operator()") =>
                        {
                            object
                        }
                        Some(r) if is_function(r.get_kind()) => {
                            if !r.is_copy_constructor()
                                && !r.is_move_constructor()
                                && let Some(v) = self.fn_val(r, x.is_dynamic_call())
                            {
                                out.push(v);
                            }
                            None
                        }
                        // `cb()` on a variable, a parameter or a field
                        Some(r) => first.filter(|_| {
                            matches!(
                                r.get_kind(),
                                EntityKind::VarDecl | EntityKind::ParmDecl | EntityKind::FieldDecl
                            )
                        }),
                        // `(b.*pm)()`, `(*fp)()`, `tbl[i]()`; a dependent member call names no value
                        None => {
                            let dependent = dependent_member(&x).is_some();
                            unknown |= dependent;
                            first.filter(|_| !dependent)
                        }
                    };
                    if let Some(callee) = callee {
                        let n = out.len();
                        self.eval_into(callee, out, depth + 1);
                        unknown |= out.len() == n;
                    }
                    EntityVisitResult::Recurse
                });
                // Only calls clang names: a dependent call may still reach the repository.
                if out.len() == before && !unknown {
                    out.push(Val::Leaf);
                }
            }
            _ => {}
        }
    }

    fn eval_call(&mut self, c: Entity, out: &mut Vec<Val>, depth: u8) {
        let Some(r) = c.get_reference() else {
            // a dependent call: `std::move(x)`, `items_.front()` in a template
            let kids = c.get_children();
            if callee_name(&c).is_some_and(|n| PASS.contains(&n.as_str()))
                && let Some(a) = kids.get(1)
            {
                self.eval_into(*a, out, depth + 1);
                return;
            }
            if let Some((name, obj, _)) = dependent_member(&c)
                && ELEM.contains(&name.as_str())
            {
                self.eval_into(obj, out, depth + 1);
            }
            return;
        };
        let (obj, args) = call_parts(&c);
        let name = r.get_name().unwrap_or_default();
        if let Some(storage) = exchange_operand(c) {
            let operand = strip(storage);
            if let Some(p) = operand
                .get_reference()
                .filter(|p| p.get_kind() == EntityKind::ParmDecl)
                && let Some(slot) = param_key(&p)
            {
                // InterlockedExchangePointer erases the callback's type to void *.
                out.push(Val::Slot(slot));
            } else {
                self.eval_into(storage, out, depth + 1);
            }
            return;
        }
        if !is_function(r.get_kind()) {
            return;
        }
        let o = origin(r);
        if self.in_repo(&o) {
            if r.get_kind() == EntityKind::Constructor {
                return;
            }
            // An inline exchange wrapper returns the old value of this actual array slot.
            // Pooling its return across calls would mix independent callback registries.
            if let Some(storage) = exchanged_array(r, &args) {
                self.eval_into(storage, out, depth + 1);
                return;
            }
            if let Some(u) = o.get_usr() {
                out.push(Val::Ret {
                    usr: u.0,
                    dynamic: c.is_dynamic_call(),
                });
            }
            return;
        }
        if r.get_kind() == EntityKind::Constructor {
            // `std::function<…>(f)`, a copy, a container from a list: what it is made of
            if r.is_copy_constructor() || r.is_move_constructor() {
                if let Some(a) = args.first() {
                    self.eval_into(*a, out, depth + 1);
                }
                return;
            }
            let class = r.get_semantic_parent();
            let std = class
                .as_ref()
                .and_then(|p| std_name(&origin(*p)).or_else(|| std_name(p)));
            if std
                .as_deref()
                .is_some_and(|n| FN_OBJECTS.contains(&n) || CONTAINERS.contains(&n))
            {
                for a in &args {
                    self.eval_into(*a, out, depth + 1);
                }
            }
            return;
        }
        if std_name(&o).is_some() && PASS.contains(&name.as_str()) {
            if let Some(a) = args.first() {
                self.eval_into(*a, out, depth + 1);
            }
            return;
        }
        // `a.load()`, `a.exchange(f)` on a `std::atomic`: the value it holds (the old one)
        if r.get_kind() == EntityKind::Method
            && matches!(name.as_str(), "load" | "exchange")
            && let Some(a) = obj.and_then(atomic)
        {
            self.eval_into(a, out, depth + 1);
            return;
        }
        if r.get_kind() == EntityKind::Method
            && ELEM.contains(&name.as_str())
            && let Some(obj) = obj
        {
            self.eval_into(obj, out, depth + 1);
        }
    }

    fn fn_val(&mut self, r: Entity, dynamic: bool) -> Option<Val> {
        let o = origin(r);
        if !self.in_repo(&o) {
            return None;
        }
        let usr = o.get_usr()?.0;
        let def = o.get_definition().and_then(|d| {
            let file = self.file_of(&d)?;
            let line = d.get_range()?.get_start().get_expansion_location().line;
            Some((file, line))
        });
        Some(Val::Fn { usr, def, dynamic })
    }

    /// The slots a store into `e` reaches.
    fn lhs(&mut self, e: Entity) -> Vec<String> {
        let e = strip(e);
        match e.get_kind() {
            EntityKind::DeclRefExpr | EntityKind::MemberRefExpr => {
                let Some(r) = e.get_reference() else {
                    return Vec::new();
                };
                let fits = r.get_type().is_some_and(carries);
                match r.get_kind() {
                    EntityKind::VarDecl if fits => vec![format!("v:{}", usr_of(&r))],
                    EntityKind::ParmDecl if fits => param_key(&r).into_iter().collect(),
                    EntityKind::FieldDecl if fits && self.in_repo(&r) => {
                        vec![format!("v:{}", usr_of(&r))]
                    }
                    _ => Vec::new(),
                }
            }
            EntityKind::ArraySubscriptExpr | EntityKind::UnaryOperator => e
                .get_children()
                .into_iter()
                .find(is_expr)
                .map(|c| self.lhs(c))
                .unwrap_or_default(),
            EntityKind::CallExpr => {
                let (obj, _) = call_parts(&e);
                let elem = e
                    .get_reference()
                    .and_then(|r| r.get_name())
                    .is_some_and(|n| ELEM.contains(&n.as_str()));
                match obj {
                    Some(o) if elem => self.lhs(o),
                    _ => Vec::new(),
                }
            }
            _ => Vec::new(),
        }
    }

    fn record_alias(&mut self, var: Entity, rhs: Entity) {
        let Some(t) = var
            .get_type()
            .filter(|_| var.get_kind() == EntityKind::VarDecl)
        else {
            return;
        };
        let record = match t.get_canonical_type().get_kind() {
            TypeKind::Pointer | TypeKind::LValueReference => record_of(t),
            _ if smart(t) => t
                .get_canonical_type()
                .get_template_argument_types()
                .and_then(|a| a.into_iter().next().flatten())
                .and_then(record_of),
            _ => None,
        };
        let Some(record) = record else { return };
        // A new heap object is this variable's own; a second one in the same variable is another.
        let fresh = if self.in_repo(&record) {
            self.fresh(rhs)
        } else {
            None
        };
        let usr = usr_of(&var);
        let object = match fresh {
            Some(_) => Some(format!("v:{usr}")),
            None => self.object(rhs),
        };
        let Some(fs) = &mut self.fs else { return };
        let alias = fs
            .aliases
            .entry(usr)
            .and_modify(|old| {
                if fresh.is_some() || *old != object {
                    *old = None;
                }
            })
            .or_insert(object)
            .clone();
        // `new R{f}`, `std::make_unique<R>(f)`: an aggregate's fields, for this object too
        let record = record.get_definition().unwrap_or(record);
        let members = record.get_children();
        if let Some(inits) = fresh
            && !members
                .iter()
                .any(|m| m.get_kind() == EntityKind::Constructor)
        {
            let fields = members
                .into_iter()
                .filter(|f| f.get_kind() == EntityKind::FieldDecl);
            for (f, a) in fields.zip(inits) {
                if f.get_type().is_some_and(|t| fnish(t, 0)) {
                    let field = format!("v:{}", usr_of(&f));
                    let from = if is_null_literal(a) {
                        vec![Val::Null]
                    } else {
                        self.eval(a)
                    };
                    if let Some(o) = &alias {
                        self.flow(format!("{o}|{field}"), from.clone(), None, None);
                    }
                    self.flow(field, from, None, None);
                }
            }
        }
    }

    /// A new heap object: `new R{…}`, `malloc`, `calloc`, `std::make_unique<R>(…)`,
    /// `std::make_shared<R>(…)`, or a smart pointer made from one. The values written for its fields.
    fn fresh<'tu>(&mut self, e: Entity<'tu>) -> Option<Vec<Entity<'tu>>> {
        let e = strip(e);
        if e.get_kind() == EntityKind::NewExpr {
            let list = e
                .get_children()
                .into_iter()
                .find(|k| k.get_kind() == EntityKind::InitListExpr);
            return Some(list.map_or_else(Vec::new, |l| {
                l.get_children().into_iter().filter(is_expr).collect()
            }));
        }
        let r = e
            .get_reference()
            .filter(|_| e.get_kind() == EntityKind::CallExpr)?;
        if self.in_repo(&r) {
            return None;
        }
        if r.get_kind() == EntityKind::Constructor {
            return (!r.is_copy_constructor() && !r.is_move_constructor())
                .then(|| self.fresh(*e.get_arguments()?.first()?))
                .flatten();
        }
        match r.get_name()?.as_str() {
            "make_unique" | "make_shared" => e.get_arguments(),
            "malloc" | "calloc" => Some(Vec::new()),
            _ => None,
        }
    }

    fn field_object(&self, e: Entity) -> Option<String> {
        self.object(e.get_children().into_iter().find(is_expr)?)
    }

    fn object(&self, e: Entity) -> Option<String> {
        let e = strip(e);
        if e.get_kind() == EntityKind::UnaryOperator {
            return self.field_object(e);
        }
        // `u->fp`, `u.get()` on a standard smart pointer: the object it points to
        if e.get_kind() == EntityKind::CallExpr
            && e.get_reference()
                .and_then(|r| r.get_name())
                .is_some_and(|n| n == "operator->" || n == "get")
            && let (Some(obj), _) = call_parts(&e)
            && obj.get_type().is_some_and(smart)
        {
            return self.object(obj);
        }
        let r = e.get_reference()?;
        let t = r.get_type()?.get_canonical_type();
        let usr = usr_of(&r);
        match r.get_kind() {
            EntityKind::ParmDecl if record_of(t).is_some() => param_key(&r),
            EntityKind::VarDecl if t.get_kind() == TypeKind::Record && !smart(t) => {
                Some(format!("v:{usr}"))
            }
            EntityKind::VarDecl => self.fs.as_ref()?.aliases.get(&usr)?.clone(),
            EntityKind::FieldDecl if t.get_kind() == TypeKind::Record => {
                match self.field_object(e) {
                    Some(base) => Some(format!("{base}|{usr}")),
                    None => Some(format!("f:{usr}")),
                }
            }
            _ => None,
        }
    }

    /// The slot an object expression names, and whether it is a field of `this`.
    fn place(&mut self, e: Entity) -> Option<(String, bool)> {
        let e = strip(e);
        match e.get_kind() {
            EntityKind::UnaryOperator => self.place(e.get_children().into_iter().find(is_expr)?),
            EntityKind::DeclRefExpr => {
                let r = e.get_reference()?;
                match r.get_kind() {
                    EntityKind::VarDecl => Some((format!("v:{}", usr_of(&r)), false)),
                    EntityKind::ParmDecl => Some((param_key(&r)?, false)),
                    _ => None,
                }
            }
            EntityKind::MemberRefExpr => {
                let r = e.get_reference()?;
                if r.get_kind() != EntityKind::FieldDecl {
                    return None;
                }
                let own = match e.get_children().into_iter().find(is_expr) {
                    None => true,
                    Some(b) => strip(b).get_kind() == EntityKind::ThisExpr,
                };
                Some((format!("v:{}", usr_of(&r)), own))
            }
            _ => None,
        }
    }

    /// Slot name for `via` rule 3.
    fn name_of(&mut self, e: Entity) -> Option<String> {
        let e = strip(e);
        match e.get_kind() {
            EntityKind::DeclRefExpr | EntityKind::MemberRefExpr => {
                let r = e.get_reference()?;
                match r.get_kind() {
                    EntityKind::VarDecl | EntityKind::ParmDecl | EntityKind::UnexposedDecl => {
                        r.get_name()
                    }
                    EntityKind::FieldDecl => Some(field_name(&r)),
                    _ => None,
                }
            }
            EntityKind::UnaryOperator => self.name_of(e.get_children().into_iter().find(is_expr)?),
            EntityKind::BinaryOperator => self.name_of(*e.get_children().get(1)?),
            _ => None,
        }
    }

    /// The container a value is named after: a variable, a field, a function returning it.
    fn container_name(&mut self, e: Entity) -> Option<String> {
        let e = strip(e);
        match e.get_kind() {
            EntityKind::DeclRefExpr | EntityKind::MemberRefExpr => {
                let r = e.get_reference()?;
                match r.get_kind() {
                    EntityKind::VarDecl | EntityKind::ParmDecl => r.get_name(),
                    EntityKind::FieldDecl => Some(field_name(&r)),
                    _ => None,
                }
            }
            EntityKind::CallExpr => {
                let r = e.get_reference()?;
                let o = origin(r);
                (is_function(r.get_kind()) && self.in_repo(&o))
                    .then(|| o.get_name())
                    .flatten()
            }
            _ => None,
        }
    }

    /// The container whose element an expression reads (`via` rule 2).
    fn elem_container(&mut self, e: Entity) -> Option<String> {
        let e = strip(e);
        match e.get_kind() {
            EntityKind::ArraySubscriptExpr => self.container_name(*e.get_children().first()?),
            EntityKind::CallExpr => {
                let r = e.get_reference()?;
                let name = r.get_name()?;
                if self.in_repo(&origin(r)) || !ELEM.contains(&name.as_str()) {
                    return None;
                }
                let (obj, _) = call_parts(&e);
                let obj = obj?;
                self.container_name(obj)
                    .or_else(|| self.elem_container(obj))
            }
            EntityKind::DeclRefExpr => {
                let r = e.get_reference()?;
                let key = format!("v:{}", usr_of(&r));
                self.fs.as_ref()?.elem_of.get(&key).cloned()
            }
            EntityKind::MemberRefExpr => {
                self.elem_container(e.get_children().into_iter().find(is_expr)?)
            }
            EntityKind::UnaryOperator => {
                self.elem_container(e.get_children().into_iter().find(is_expr)?)
            }
            EntityKind::BinaryOperator => self.elem_container(*e.get_children().get(1)?),
            _ => None,
        }
    }

    /// Whether an expression takes an element from a queue; the take is kept as a pop.
    fn is_take(&mut self, e: Entity) -> bool {
        let e = strip(e);
        let taken = match e.get_kind() {
            EntityKind::ArraySubscriptExpr => e
                .get_children()
                .first()
                .copied()
                .and_then(|b| self.queue_of(b)),
            EntityKind::CallExpr => {
                let Some(name) = callee_name(&e) else {
                    return false;
                };
                if PASS.contains(&name.as_str()) {
                    // `std::move(q.front())`
                    let last = e.get_children().into_iter().rev().find(is_expr);
                    return last.is_some_and(|a| a != e && self.is_take(a));
                }
                let name = dependent_member(&e).map_or(name, |(n, _, _)| n);
                if !POP.contains(&name.as_str()) && name != "operator[]" {
                    return false;
                }
                let obj = call_parts(&e)
                    .0
                    .or_else(|| dependent_member(&e).map(|(_, o, _)| o));
                obj.and_then(|o| self.queue_of(o))
            }
            EntityKind::MemberRefExpr => {
                return e
                    .get_children()
                    .into_iter()
                    .find(is_expr)
                    .is_some_and(|b| self.is_take(b));
            }
            _ => None,
        };
        let Some((q, t)) = taken else { return false };
        if let Some(fs) = self.fs.as_mut() {
            fs.q.pop.push(QueueUse {
                q,
                t,
                params: false,
            });
        }
        true
    }

    /// A queue: a container or array field or a global variable, with its element type.
    fn queue_of(&mut self, e: Entity) -> Option<(String, Option<String>)> {
        let e = strip(e);
        let r = e.get_reference()?;
        let global = match r.get_kind() {
            EntityKind::FieldDecl => true,
            EntityKind::VarDecl => r
                .get_semantic_parent()
                .is_none_or(|p| !is_function(p.get_kind())),
            _ => false,
        };
        if !global || !self.in_repo(&r) {
            return None;
        }
        let t = r.get_type()?;
        let c = t.get_canonical_type();
        let queue = match c.get_kind() {
            TypeKind::ConstantArray | TypeKind::IncompleteArray | TypeKind::Pointer => true,
            _ => {
                std_class(t).is_some_and(|n| CONTAINERS.contains(&n.as_str()))
                    || t.get_display_name().starts_with("std::")
            }
        };
        queue.then(|| (format!("v:{}", usr_of(&r)), element_type(t)))
    }

    /// Whether every expression is a parameter of the function being read.
    fn all_params(&self, es: &[Entity]) -> bool {
        !es.is_empty()
            && es.iter().all(|a| {
                let mut a = strip(*a);
                // through `std::move`
                for _ in 0..3 {
                    if a.get_kind() == EntityKind::CallExpr {
                        let kids = a.get_children();
                        let pass = callee_name(&a).is_some_and(|n| PASS.contains(&n.as_str()));
                        if pass && let Some(x) = kids.last() {
                            a = strip(*x);
                            continue;
                        }
                    }
                    break;
                }
                a.get_kind() == EntityKind::ThisExpr
                    || a.get_reference().is_some_and(|r| {
                        r.get_kind() == EntityKind::ParmDecl
                            || r.get_kind() == EntityKind::VarDecl
                                && self.fs.as_ref().is_some_and(|fs| {
                                    fs.built.get(&format!("v:{}", usr_of(&r))) == Some(&true)
                                })
                    })
            })
    }

    fn walk(&mut self, e: Entity) {
        let kids = match e.get_kind() {
            EntityKind::LambdaExpr => {
                if let Some(fs) = self.fs.as_mut() {
                    fs.lambda += 1;
                }
                for c in e.get_children() {
                    self.walk(c);
                }
                if let Some(fs) = self.fs.as_mut() {
                    fs.lambda -= 1;
                }
                return;
            }
            EntityKind::VarDecl => {
                self.var(e, None);
                return;
            }
            EntityKind::DeclStmt => {
                for v in e.get_children() {
                    if v.get_kind() == EntityKind::VarDecl {
                        self.var(v, None);
                    } else {
                        self.walk(v);
                    }
                }
                return;
            }
            // `auto [a, b] = f();`: element k of the pair or tuple into binding k
            EntityKind::UnexposedDecl => {
                let kids = e.get_children();
                if let Some((init, binds)) = kids.split_last()
                    && !binds.is_empty()
                    && binds
                        .iter()
                        .all(|b| b.get_kind() == EntityKind::UnexposedDecl)
                {
                    let items = elements(*init);
                    let whole = self.eval(*init);
                    for (k, b) in binds.iter().enumerate() {
                        if !b.get_type().is_some_and(carries) {
                            continue;
                        }
                        let from = match &items {
                            Some(items) => items.get(k).map_or_else(Vec::new, |x| self.eval(*x)),
                            None => whole
                                .iter()
                                .map(|v| match v {
                                    Val::Ret { usr, .. } => Val::Slot(format!("r:{usr}#{k}")),
                                    v => v.clone(),
                                })
                                .collect(),
                        };
                        self.flow(format!("v:{}", usr_of(b)), from, None, None);
                    }
                }
                Some(kids)
            }
            EntityKind::ForRangeStmt => {
                let kids = e.get_children();
                if let (Some(v), Some(range)) = (kids.first(), kids.get(1))
                    && v.get_kind() == EntityKind::VarDecl
                {
                    let key = format!("v:{}", usr_of(v));
                    if v.get_type().is_some_and(|t| fnish(t, 0)) {
                        let from = self.eval(*range);
                        self.flow(key.clone(), from, None, None);
                    }
                    if let Some(x) = self.container_name(*range)
                        && let Some(fs) = self.fs.as_mut()
                    {
                        fs.elem_of.insert(key, x);
                    }
                    for c in &kids[1..] {
                        self.walk(*c);
                    }
                    return;
                }
                Some(kids)
            }
            EntityKind::ReturnStmt => {
                let kids = e.get_children();
                if let Some(v) = kids.iter().copied().find(is_expr)
                    && let Some(fs) = self.fs.as_ref()
                    && fs.lambda == 0
                {
                    let key = format!("r:{}", fs.usr);
                    // a pair or tuple returned: each element in its own slot too, for bindings
                    for (k, item) in elements(v).into_iter().flatten().enumerate() {
                        let from = self.eval(item);
                        self.flow(format!("{key}#{k}"), from, None, None);
                    }
                    let from = self.eval(v);
                    self.flow(key, from, None, None);
                    let s = strip(v);
                    let taken = s.get_reference().is_some_and(|r| {
                        self.fs
                            .as_ref()
                            .is_some_and(|fs| fs.taken.contains(&format!("v:{}", usr_of(&r))))
                    }) || self.is_take(s);
                    if taken && let Some(fs) = self.fs.as_mut() {
                        fs.q.returns = true;
                    }
                }
                Some(kids)
            }
            EntityKind::BinaryOperator if binop(&e).as_deref() == Some("=") => {
                let kids = e.get_children();
                if let (Some(l), Some(r)) = (kids.first(), kids.get(1)) {
                    self.assign(*l, *r);
                }
                Some(kids)
            }
            EntityKind::DeclRefExpr => {
                if let Some(r) = e
                    .get_reference()
                    .filter(|r| r.get_kind() == EntityKind::FunctionDecl)
                    && self.in_repo(&r)
                {
                    self.out.open_functions.insert(usr_of(&r));
                }
                None
            }
            EntityKind::TypeAliasDecl | EntityKind::TypedefDecl | EntityKind::ParmDecl => {
                let kids = e.get_children();
                self.nttp(&kids);
                Some(kids)
            }
            EntityKind::CallExpr => {
                self.call(e);
                let kids = e.get_children();
                self.nttp(&kids);
                if let Some(first) = kids.first().copied().map(strip)
                    && first.get_kind() == EntityKind::DeclRefExpr
                    && first
                        .get_reference()
                        .is_some_and(|r| r.get_kind() == EntityKind::FunctionDecl)
                    && first.get_reference() == e.get_reference()
                {
                    for arg in &kids[1..] {
                        self.walk(*arg);
                    }
                    return;
                }
                Some(kids)
            }
            EntityKind::ForStmt | EntityKind::WhileStmt | EntityKind::DoStmt => {
                if let Some(fs) = self.fs.as_mut()
                    && fs.lambda == 0
                {
                    fs.has_loop = true;
                }
                None
            }
            _ => None,
        };
        // the children fetched above, or a visit that allocates none
        match kids {
            Some(kids) => {
                for c in kids {
                    self.walk(c);
                }
            }
            None => {
                e.visit_children(|c, _| {
                    self.walk(c);
                    EntityVisitResult::Continue
                });
            }
        }
    }

    fn assign(&mut self, l: Entity, r: Entity) {
        let lhs = strip(l);
        if lhs.get_kind() == EntityKind::DeclRefExpr
            && let Some(var) = lhs.get_reference()
        {
            self.record_alias(var, r);
        }
        if lhs
            .get_type()
            .is_some_and(|t| t.get_canonical_type().get_kind() == TypeKind::Record)
            && let Some(obj) = self.object(lhs)
            && let Some(fs) = &self.fs
        {
            self.out.record_writes.push((fs.owner.clone(), obj, None));
        }
        let to = self.lhs(l);
        if !to.is_empty() {
            let mut from = self.eval(r);
            if from.is_empty() && r.get_type().is_some_and(|t| fnish(t, 0)) && is_null_literal(r) {
                from.push(Val::Null);
            }
            for k in to {
                if lhs.get_kind() == EntityKind::MemberRefExpr
                    && let Some(fs) = &self.fs
                    && let Some(obj) = self.field_object(lhs)
                {
                    self.out
                        .stores
                        .push((fs.owner.clone(), obj, k.clone(), from.clone()));
                }
                self.write_value(k, from.clone(), r);
            }
        }
        if self.fs.is_none() {
            return;
        }
        // a store into a queue: `q[i] = x`, `slot->fn = x` with `slot = &q[i]`
        let l = strip(l);
        let target = match l.get_kind() {
            EntityKind::ArraySubscriptExpr => l
                .get_children()
                .first()
                .copied()
                .and_then(|b| self.queue_of(b)),
            EntityKind::MemberRefExpr => {
                let base = l.get_children().into_iter().find(is_expr).map(strip);
                base.and_then(|b| {
                    if b.get_kind() == EntityKind::ArraySubscriptExpr {
                        return b
                            .get_children()
                            .first()
                            .copied()
                            .and_then(|x| self.queue_of(x));
                    }
                    let r = b.get_reference()?;
                    let key = format!("v:{}", usr_of(&r));
                    self.fs.as_ref()?.ptr_of.get(&key).cloned()
                })
            }
            _ => None,
        };
        if let Some((q, t)) = target {
            let params = self.all_params(&[r]);
            self.push_use(q, t, params);
        }
        // `job.fn = fn` on a local struct
        if l.get_kind() == EntityKind::MemberRefExpr
            && let Some(b) = l.get_children().into_iter().find(is_expr).map(strip)
            && b.get_kind() == EntityKind::DeclRefExpr
            && let Some(v) = b.get_reference()
            && v.get_kind() == EntityKind::VarDecl
            && v.get_semantic_parent()
                .is_some_and(|p| is_function(p.get_kind()))
        {
            let params = self.all_params(&[r]);
            if let Some(fs) = self.fs.as_mut() {
                let e = fs.built.entry(format!("v:{}", usr_of(&v))).or_insert(true);
                *e &= params;
            }
        }
        // an element written through a parameter: `*out = q.front()`
        if l.get_kind() == EntityKind::UnaryOperator
            && self.is_take(r)
            && let Some(fs) = self.fs.as_mut()
        {
            fs.q.returns = true;
        }
    }

    fn push_use(&mut self, q: String, t: Option<String>, params: bool) {
        let Some(fs) = self.fs.as_mut() else { return };
        // one function putting both parameters and other values does not only pass them on
        if let Some(u) = fs.q.push.iter_mut().find(|u| u.q == q) {
            u.params &= params;
            return;
        }
        fs.q.push.push(QueueUse { q, t, params });
    }

    /// A call: its flows wherever it is; its sites, queue uses and call facts in a function.
    fn call(&mut self, c: Entity) {
        let owner = self.fs.as_ref().map(|f| f.owner.clone());
        let at = at_of(&c);
        let r = c.get_reference();
        // a value a call returns, a subscript reads or a choice gives, called: `get_fn()(x)`,
        // `v[i]()`, `(ok ? f : g)()`, `(obj.fp)()`; the inner call is a call of its own
        let first = c.get_children().into_iter().next();
        if let Some(first) = first
            && let callee = strip(first)
            && match callee.get_kind() {
                EntityKind::CallExpr | EntityKind::ConditionalOperator => true,
                EntityKind::MemberRefExpr => callee
                    .get_reference()
                    .is_some_and(|f| f.get_kind() == EntityKind::FieldDecl),
                _ => false,
            }
            && [first, callee]
                .iter()
                .any(|x| x.get_type().is_some_and(callable))
            && r.is_none_or(|r| {
                r.get_kind() != EntityKind::Constructor
                    && r.get_name().as_deref() != Some("operator()")
            })
            && called_with_parens(&c)
        {
            if let Some(owner) = owner {
                self.site(owner, at, SiteKind::Dyn, first, false, &c);
            }
            return;
        }
        let (obj, args) = call_parts(&c);
        let Some(r) = r else {
            if let Some(owner) = owner {
                self.dependent_call(c, owner, at);
            }
            return;
        };
        let kind = r.get_kind();
        let name = r.get_name().unwrap_or_default();
        // a call through a function pointer variable, field or parameter
        if (matches!(
            kind,
            EntityKind::VarDecl | EntityKind::ParmDecl | EntityKind::FieldDecl
        ) && r.get_type().is_some_and(callable)
            || kind == EntityKind::NonTypeTemplateParameter)
            && called_with_parens(&c)
        {
            let callee = c.get_children().into_iter().next();
            if let (Some(callee), Some(owner)) = (callee, owner) {
                self.site(owner, at, SiteKind::Dyn, callee, false, &c);
            }
            return;
        }
        if !is_function(kind) {
            return;
        }
        let o = origin(r);
        let inside = self.in_repo(&o);
        // `free(p)` releases the object; it does not change what its fields hold
        if kind == EntityKind::FunctionDecl
            && name != "free"
            && let Some(owner) = &owner
            && r.get_definition().is_none()
        {
            for (arg, param) in args.iter().zip(r.get_arguments().unwrap_or_default()) {
                if param
                    .get_type()
                    .and_then(|t| t.get_canonical_type().get_pointee_type())
                    .is_some_and(|t| !t.is_const_qualified())
                    && let Some(object) = self.object(*arg)
                {
                    self.out
                        .record_writes
                        .push((owner.clone(), object, Some(usr_of(&o))));
                }
            }
        }
        // a standard function object called: `f(x)`, `later()`
        if !inside && name == "operator()" && kind == EntityKind::Method {
            if let (Some(obj), Some(owner)) = (obj, owner)
                && strip(obj)
                    .get_type()
                    .and_then(std_class)
                    .is_some_and(|class| FN_OBJECTS.contains(&class.as_str()))
            {
                self.site(owner, at, SiteKind::Dyn, obj, true, &c);
            }
            return;
        }
        let k = NamedCall {
            c,
            r,
            o,
            kind,
            name,
            obj,
            args,
            at,
        };
        if let Some(ref owner) = owner
            && let Some(index) = thread_entry_arg(&k.name)
            && let Some(arg) = k.args.get(index)
            && k.kind == EntityKind::FunctionDecl
            && (!inside || k.o.get_definition().is_none())
        {
            if self.fs.as_ref().is_some_and(|fs| fs.lambda == 0) {
                self.out.launchers.insert(owner.usr.clone());
            }
            // the payload is the worker's argument
            let payload = k.args.get(index + 1..index + 2).unwrap_or_default();
            self.spawn(owner.clone(), *arg, payload, SiteKind::Spawn, &c, None);
            return;
        }
        if inside {
            if k.kind == EntityKind::Constructor
                && !r.is_move_constructor()
                && !r.is_copy_constructor()
            {
                self.possible_spawn(owner.as_ref(), &k.args, &c, k.o);
            }
            self.repo_call(&k, owner);
        } else {
            self.outside_call(&k, owner);
        }
    }

    fn possible_spawn(&mut self, owner: Option<&Owner>, args: &[Entity], c: &Entity, ctor: Entity) {
        if let (Some(owner), Some(&arg)) = (owner, args.first())
            && (strip(arg).get_kind() == EntityKind::LambdaExpr
                || arg.get_type().is_some_and(|t| fnish(t, 0)))
        {
            self.spawn(
                owner.clone(),
                arg,
                &[],
                SiteKind::Spawn,
                c,
                Some(usr_of(&ctor)),
            );
        }
    }

    /// A call to a repository function: its arguments flow into the parameters; in a function,
    /// a call fact.
    fn repo_call(&mut self, k: &NamedCall, owner: Option<Owner>) {
        let (c, r) = (&k.c, &k.r);
        if k.kind == EntityKind::Method
            && k.name == "operator()"
            && r.get_semantic_parent()
                .is_some_and(|p| p.get_name().is_none())
        {
            return;
        }
        let usr = k.o.get_usr().map(|u| u.0).unwrap_or_default();
        let dynamic = c.is_dynamic_call();
        let mut actuals = Vec::new();
        for (i, a) in k.args.iter().enumerate() {
            let mut from = self.eval(*a);
            if from.is_empty() && a.get_type().is_some_and(|t| fnish(t, 0)) && is_null_literal(*a) {
                from.push(Val::Null);
            }
            let object = self.object(*a);
            if object.is_some() || !from.is_empty() {
                actuals.push((i, object, from.clone()));
            }
            // a parameter slot is never local nor a field, so `flow` keeps only a value
            if !from.is_empty() {
                self.flow(
                    format!("p:{usr}#{i}"),
                    from,
                    None,
                    dynamic.then(|| (usr.clone(), i)),
                );
            }
        }
        let Some(owner) = owner else {
            self.out.open_functions.insert(usr);
            return;
        };
        let fwd = self.all_params(&k.args);
        let objp = k.obj.and_then(|x| self.place(x)).map(|p| p.0);
        let obj_t = k.obj.and_then(|x| x.get_type()).and_then(object_arg);
        self.out.calls.push(CallFact {
            owner,
            usr,
            dynamic,
            fwd,
            actuals,
            in_lambda: self.fs.as_ref().is_some_and(|fs| fs.lambda > 0),
            obj: objp,
            obj_t,
        });
    }

    /// A call to a function outside the repository: a thread's constructor, a standard
    /// object's method (assignment, condition variable, container), or a free function.
    fn outside_call(&mut self, k: &NamedCall, owner: Option<Owner>) {
        let (c, r, name) = (&k.c, &k.r, k.name.as_str());
        let kind = k.kind;
        let class = r.get_semantic_parent().map(origin);
        let std_class_name = class.as_ref().and_then(std_name);
        if kind == EntityKind::Constructor {
            let Some(owner) = owner else { return };
            if matches!(std_class_name.as_deref(), Some("thread" | "jthread"))
                && !r.is_copy_constructor()
                && !r.is_move_constructor()
                && let Some(a) = k.args.first()
            {
                self.spawn(owner, *a, &k.args[1..], SiteKind::Spawn, c, None);
            }
            return;
        }
        if kind == EntityKind::Method || kind == EntityKind::FunctionTemplate && k.obj.is_some() {
            if name == "operator=" {
                if let (Some(l), Some(v)) = (k.obj, k.args.first()) {
                    self.assign(l, *v);
                }
                return;
            }
            let Some(obj) = k.obj else { return };
            if let Some(a) = atomic(obj) {
                // `a.store(f)`, `a.exchange(f)`; a compare-exchange stores `desired` or, failing,
                // loads the value into `expected`
                let stores = match (name, k.args.as_slice()) {
                    ("store" | "exchange", [v, ..]) => vec![(a, *v)],
                    (
                        "compare_exchange_weak" | "compare_exchange_strong",
                        [expected, desired, ..],
                    ) => {
                        vec![(a, *desired), (*expected, a)]
                    }
                    _ => Vec::new(),
                };
                for (to, from) in stores {
                    let from = self.eval(from);
                    for t in self.lhs(to) {
                        self.flow(t, from.clone(), None, None);
                    }
                }
                return;
            }
            let ot = obj.get_type();
            let oclass = ot.and_then(std_class);
            if matches!(
                oclass.as_deref(),
                Some("condition_variable" | "condition_variable_any")
            ) {
                self.cv_op(name, obj);
                return;
            }
            if oclass.as_deref().is_some_and(|n| CONTAINERS.contains(&n)) {
                self.container_op(owner, name, obj, &k.args, c);
            }
            // a function handed to an outside library's object (CLI11 `callback(f)`, httplib
            // `Get(path, f)`) is kept there: no edge, and not counted, since the CLI and HTTP
            // adapters (C2-3, C2-4) make such functions commands
            return;
        }
        let Some(owner) = owner else { return };
        self.outside_free_call(k, owner);
    }

    /// A free function outside the repository called in a function: pthread and C11 condition
    /// variables and threads, `std::async`, and functions handed to an outside function.
    fn outside_free_call(&mut self, k: &NamedCall, owner: Owner) {
        let (c, at, name, args) = (&k.c, k.at, k.name.as_str(), &k.args);
        match name {
            "pthread_cond_signal" | "pthread_cond_broadcast" | "cnd_signal" | "cnd_broadcast" => {
                if let Some(a) = args.first()
                    && let Some((key, own)) = self.place(*a)
                    && let Some(fs) = self.fs.as_mut()
                {
                    fs.q.notify.push(Cv { key, own });
                }
                return;
            }
            "pthread_cond_wait" | "pthread_cond_timedwait" | "cnd_wait" | "cnd_timedwait" => {
                if let Some(a) = args.first()
                    && let Some((key, own)) = self.place(*a)
                    && let Some(fs) = self.fs.as_mut()
                {
                    fs.q.wait.push(Cv { key, own });
                }
                return;
            }
            _ => {}
        }
        if std_name(&k.o).as_deref() == Some("make_unique")
            && let Some(record) = c
                .get_type()
                .and_then(|t| t.get_template_argument_types())
                .and_then(|args| args.into_iter().next().flatten())
                .and_then(record_of)
            && self.in_repo(&record)
        {
            self.possible_spawn(Some(&owner), args, c, origin(record));
        }
        // `std::make_shared<T>(a, f)` constructs T: the arguments go into T's constructor
        let made = std_name(&k.o).filter(|n| {
            matches!(
                n.as_str(),
                "make_shared" | "make_unique" | "allocate_shared"
            )
        });
        if let Some(made) = made
            && let Some(record) = c
                .get_type()
                .and_then(|t| t.get_template_argument_types())
                .and_then(|t| t.into_iter().next().flatten())
                .and_then(record_of)
            && self.in_repo(&record)
        {
            // `allocate_shared` takes the allocator first
            let args = &args[usize::from(made == "allocate_shared")..];
            let record = origin(record);
            let ctor = record
                .get_definition()
                .unwrap_or(record)
                .get_children()
                .into_iter()
                .find(|x| {
                    x.get_kind() == EntityKind::Constructor
                        && !x.is_copy_constructor()
                        && !x.is_move_constructor()
                        && x.get_arguments().is_some_and(|p| p.len() == args.len())
                });
            if let Some(ctor) = ctor {
                let call = NamedCall {
                    c: *c,
                    r: ctor,
                    o: origin(ctor),
                    kind: EntityKind::Constructor,
                    name: ctor.get_name().unwrap_or_default(),
                    obj: None,
                    args: args.to_vec(),
                    at,
                };
                self.repo_call(&call, Some(owner));
                return;
            }
        }
        if std_name(&k.o).as_deref() == Some("async") {
            // `std::async(policy, f, …)`: only `deferred` runs on this thread, at `get()`
            let mut rest = args.as_slice();
            let mut deferred = false;
            if let Some(p) = rest.first()
                && p.get_type()
                    .is_some_and(|t| t.get_display_name().contains("launch"))
            {
                let toks = tokens(p);
                deferred =
                    toks.iter().any(|t| t == "deferred") && !toks.iter().any(|t| t == "async");
                rest = &rest[1..];
            }
            if let Some(a) = rest.first() {
                let kind = if deferred {
                    SiteKind::Call
                } else {
                    SiteKind::Spawn
                };
                self.spawn(owner, *a, &rest[1..], kind, c, None);
            }
            return;
        }
        let std = std_name(&k.o);
        // passing a value on, comparing, swapping, pairing or finding it calls nothing
        if std.as_deref().is_some_and(|n| {
            PASS.contains(&n)
                || matches!(
                    n,
                    "swap"
                        | "exchange"
                        | "addressof"
                        | "make_pair"
                        | "make_tuple"
                        | "make_shared"
                        | "make_unique"
                        | "allocate_shared"
                        | "forward_as_tuple"
                        | "tie"
                        | "find"
                        | "count"
                )
        }) || name.starts_with("operator")
            || NOT_CALLBACK.contains(&name)
        {
            return;
        }
        // a function handed to a function outside: called there, before it returns. The argument
        // a known function calls takes any callable value (a variable, a field, a return value).
        let last = args.len().saturating_sub(1);
        let called = match (std.as_deref(), name) {
            (Some("invoke" | "invoke_r"), _) => Some(0..=0),
            (Some("lower_bound" | "upper_bound" | "equal_range" | "binary_search"), _) => {
                Some(3..=3)
            }
            (
                Some(
                    "sort" | "stable_sort" | "partial_sort" | "nth_element" | "min_element"
                    | "max_element" | "minmax_element" | "for_each" | "count_if" | "find_if"
                    | "find_if_not" | "all_of" | "any_of" | "none_of" | "remove_if"
                    | "remove_copy_if" | "copy_if" | "partition" | "stable_partition" | "unique"
                    | "transform",
                ),
                _,
            ) => Some(last..=last),
            (None, "qsort" | "qsort_s") => Some(3..=3),
            (None, "qsort_r") => Some(3..=4),
            (None, "bsearch") => Some(4..=4),
            _ => None,
        };
        let mut fns = Vec::new();
        for (i, a) in args.iter().enumerate() {
            let at = called.as_ref().map(|c| c.contains(&i));
            if at == Some(false) {
                continue;
            }
            let any = at == Some(true) && a.get_type().is_some_and(callable);
            fns.extend(self.eval(*a).into_iter().filter(|v| {
                matches!(v, Val::Fn { .. })
                    || any && matches!(v, Val::Slot(_) | Val::Member { .. } | Val::Ret { .. })
            }));
        }
        if fns.is_empty() {
            return;
        }
        if KEEP_OUTSIDE.contains(&name) {
            let line = format!("{}:{} {}", owner.file, at.line, written(c));
            self.out.outside.push(line);
            return;
        }
        self.out.sites.push(Site {
            owner,
            at,
            kind: SiteKind::Call,
            from: fns,
            in_lambda: self.fs.as_ref().is_some_and(|fs| fs.lambda > 0),
            moved: Vec::new(),
            constructor: None,
            lambda: false,
            inline_timer: false,
            elem: None,
            name: called.is_none().then(|| name.to_string()),
            callback: called.is_none(),
            args: Vec::new(),
            what: written(c),
        });
    }

    /// A call clang cannot name: through `(*fp)`, `(obj.*pm)`, `table[i]`, or a dependent call.
    fn dependent_call(&mut self, c: Entity, owner: Owner, at: At) {
        let kids = c.get_children();
        let Some(first) = kids.first().copied() else {
            return;
        };
        let callee = strip(first);
        let indirect = called_with_parens(&c)
            && match callee.get_kind() {
                EntityKind::ArraySubscriptExpr => true,
                EntityKind::UnaryOperator => {
                    tokens(&callee).first().map(String::as_str) == Some("*")
                }
                EntityKind::BinaryOperator => {
                    matches!(binop(&callee).as_deref(), Some(".*" | "->*"))
                }
                // `((fn_t)payload)(…)`: a `void *` slot cast to a function pointer
                EntityKind::DeclRefExpr | EntityKind::MemberRefExpr => {
                    callee.get_reference().is_some_and(|r| {
                        let t = r.get_type();
                        matches!(r.get_kind(), EntityKind::VarDecl | EntityKind::ParmDecl)
                            && t.is_some_and(callable)
                            || t.is_some_and(is_void_ptr)
                    })
                }
                _ => false,
            };
        if indirect {
            self.site(owner, at, SiteKind::Dyn, first, false, &c);
            return;
        }
        // a dependent member call in a template: `items_.push_back(x)`, `cv_.wait(lock)`
        if let Some((name, obj, args)) = dependent_member(&c) {
            let ot = obj.get_type();
            let oclass = ot.and_then(std_class).or_else(|| {
                ot.map(|t| t.get_display_name()).and_then(|d| {
                    d.strip_prefix("std::")
                        .map(|s| s.split('<').next().unwrap_or("").to_string())
                })
            });
            if matches!(
                oclass.as_deref(),
                Some("condition_variable" | "condition_variable_any")
            ) {
                self.cv_op(&name, obj);
            } else if oclass.as_deref().is_some_and(|n| CONTAINERS.contains(&n)) {
                self.container_op(Some(owner), &name, obj, &args, &c);
            }
        }
    }

    fn cv_op(&mut self, name: &str, obj: Entity) {
        let Some((key, own)) = self.place(obj) else {
            return;
        };
        let Some(fs) = self.fs.as_mut() else { return };
        match name {
            "notify_one" | "notify_all" => fs.q.notify.push(Cv { key, own }),
            "wait" | "wait_for" | "wait_until" => fs.q.wait.push(Cv { key, own }),
            _ => {}
        }
    }

    /// A standard container's method: a store, a queue's put or take, a thread started in it.
    fn container_op(
        &mut self,
        owner: Option<Owner>,
        name: &str,
        obj: Entity,
        args: &[Entity],
        c: &Entity,
    ) {
        if PUSH.contains(&name) {
            let ot = obj.get_type();
            let elem = ot
                .and_then(|t| {
                    let t = record_of(t)?.get_type()?;
                    t.get_template_argument_types()
                })
                .and_then(|a| a.into_iter().next().flatten());
            let to = self.lhs(obj);
            if !to.is_empty() {
                let mut from = Vec::new();
                for a in args {
                    from.extend(self.eval(*a));
                }
                for k in to {
                    self.flow(k, from.clone(), None, None);
                }
            }
            // a container of threads: `pool.emplace_back(f)`
            if name.starts_with("emplace")
                && elem
                    .and_then(std_class)
                    .is_some_and(|n| n == "thread" || n == "jthread")
                && let Some(a) = args.first()
            {
                if let Some(owner) = owner {
                    self.spawn(owner, *a, &args[1..], SiteKind::Spawn, c, None);
                }
                return;
            }
            // an element of a repository class: `{name, fn}` by field, `emplace(a, b)` into its
            // constructor's parameters or, without one, its fields
            if let Some(et) = elem
                && let Some(d) = et.get_canonical_type().get_declaration()
                && self.in_repo(&d)
            {
                for a in args {
                    let a = strip(*a);
                    if a.get_kind() == EntityKind::InitListExpr {
                        self.init_list("", et, a, None, 0);
                    }
                }
                if name == "emplace_back" {
                    self.possible_spawn(owner.as_ref(), args, c, origin(d));
                }
                if name.starts_with("emplace") {
                    let ctor = d.get_children().into_iter().find(|k| {
                        k.get_kind() == EntityKind::Constructor
                            && k.get_arguments().is_some_and(|p| p.len() == args.len())
                    });
                    if let Some(ctor) = ctor
                        && let Some(u) = ctor.get_usr()
                    {
                        for (i, a) in args.iter().enumerate() {
                            let from = self.eval(*a);
                            self.flow(format!("p:{}#{i}", u.0), from, None, None);
                        }
                    } else {
                        let fields: Vec<Entity> = d
                            .get_children()
                            .into_iter()
                            .filter(|f| f.get_kind() == EntityKind::FieldDecl)
                            .collect();
                        for (a, f) in args.iter().zip(fields) {
                            if f.get_type().is_some_and(|t| fnish(t, 0)) {
                                let from = self.eval(*a);
                                self.flow(format!("v:{}", usr_of(&f)), from, None, None);
                            }
                        }
                    }
                }
            }
            if let Some((q, t)) = self.queue_of(obj) {
                let params = self.all_params(args);
                self.push_use(q, t, params);
            }
            return;
        }
        let _ = owner;
        if POP.contains(&name)
            && let Some((q, t)) = self.queue_of(obj)
            && let Some(fs) = self.fs.as_mut()
        {
            fs.q.pop.push(QueueUse {
                q,
                t,
                params: false,
            });
        }
    }

    fn site(
        &mut self,
        owner: Owner,
        at: At,
        kind: SiteKind,
        callee: Entity,
        callback: bool,
        c: &Entity,
    ) {
        let from = self.eval(callee);
        let elem = self.elem_container(callee);
        let name = self.name_of(callee);
        let callback = callback
            || strip(callee)
                .get_type()
                .and_then(std_class)
                .is_some_and(|n| FN_OBJECTS.contains(&n.as_str()));
        // A function object can be a lambda or a bind, whose parameters are not these positions.
        let mut args = Vec::new();
        let actuals = c.get_arguments().filter(|_| !callback).unwrap_or_default();
        for (i, a) in actuals.into_iter().enumerate() {
            let vals = self.eval(a);
            if !vals.is_empty() {
                args.push((i, vals));
            }
        }
        self.out.sites.push(Site {
            owner,
            at,
            kind,
            from,
            in_lambda: self.fs.as_ref().is_some_and(|fs| fs.lambda > 0),
            moved: Vec::new(),
            constructor: None,
            lambda: false,
            inline_timer: false,
            elem,
            name,
            callback,
            args,
            what: written(c),
        });
    }

    /// A thread start of `arg`, which the thread calls with `args`.
    fn spawn(
        &mut self,
        owner: Owner,
        arg: Entity,
        args: &[Entity],
        kind: SiteKind,
        c: &Entity,
        constructor: Option<String>,
    ) {
        let at = at_of(c);
        let a = strip(arg);
        if a.get_kind() == EntityKind::LambdaExpr {
            let mut moved = Vec::new();
            a.visit_children(|x, _| {
                if x.get_kind() == EntityKind::CallExpr {
                    moved.push(Call {
                        usr: String::new(),
                        dynamic: false,
                        inferred: false,
                        at: at_of(&x),
                        recv_slot: None,
                        pending: Vec::new(),
                        macro_name: None,
                        loop_depth: 0,
                    });
                }
                EntityVisitResult::Recurse
            });
            let inline_timer = self.timer_in(a, true).is_some();
            self.out.sites.push(Site {
                owner,
                at,
                kind,
                from: Vec::new(),
                in_lambda: false,
                moved,
                constructor,
                lambda: true,
                inline_timer,
                elem: None,
                name: None,
                callback: false,
                args: Vec::new(),
                what: written(c),
            });
            return;
        }
        let from = self.eval(a);
        // A method's arguments come after its object; a `std::jthread` passes a worker that takes
        // one its stop token first. A function object's parameters are not these positions.
        let method = a
            .get_type()
            .is_some_and(|t| t.get_canonical_type().get_kind() == TypeKind::MemberPointer);
        let entry = match a.get_kind() {
            EntityKind::UnaryOperator => a.get_children().into_iter().find(is_expr).map(strip),
            _ => Some(a),
        };
        let token = c.get_type().and_then(std_class).as_deref() == Some("jthread")
            && entry
                .and_then(|e| e.get_reference()?.get_arguments()?.first()?.get_type())
                .and_then(std_class)
                .as_deref()
                == Some("stop_token");
        let mut passed = Vec::new();
        if !fn_object(a) {
            for (i, x) in args.iter().skip(usize::from(method)).enumerate() {
                let vals = self.eval(*x);
                if !vals.is_empty() {
                    passed.push((i + usize::from(token), vals));
                }
            }
        }
        self.out.sites.push(Site {
            owner,
            at,
            kind,
            from,
            in_lambda: self.fs.as_ref().is_some_and(|fs| fs.lambda > 0),
            moved: Vec::new(),
            constructor,
            lambda: false,
            inline_timer: false,
            elem: None,
            name: None,
            callback: false,
            args: passed,
            what: written(c),
        });
    }

    /// The period of a loop in `e`'s own body that waits on a sleep (not inside a lambda, not a
    /// backing-off sleep, not a loop that also waits on a condition variable): `Some(None)` when
    /// the period is not a literal.
    fn timer_in(&mut self, e: Entity, lambda: bool) -> Option<Option<u64>> {
        let mut loops = Vec::new();
        let mut stack: Vec<Entity> = e.get_children();
        while let Some(x) = stack.pop() {
            match x.get_kind() {
                EntityKind::LambdaExpr => {}
                EntityKind::ForStmt | EntityKind::WhileStmt | EntityKind::DoStmt => {
                    loops.push(x);
                    stack.extend(x.get_children());
                }
                _ => stack.extend(x.get_children()),
            }
        }
        let _ = lambda;
        loops.sort_by_key(at_of);
        for l in loops {
            let mut sleep: Option<Entity> = None;
            let mut waits = false;
            l.visit_children(|x, _| {
                if x.get_kind() == EntityKind::LambdaExpr {
                    return EntityVisitResult::Continue;
                }
                if x.get_kind() == EntityKind::CallExpr {
                    let r = x.get_reference();
                    let name = r.and_then(|r| r.get_name()).unwrap_or_default();
                    let in_std = r.is_some_and(|r| std_name(&r).is_some());
                    let parent_this_thread = r
                        .and_then(|r| r.get_semantic_parent())
                        .and_then(|p| p.get_name())
                        .is_some_and(|n| n == "this_thread");
                    let free_sleep = matches!(name.as_str(), "sleep" | "usleep" | "nanosleep")
                        && !in_std
                        && r.is_some_and(|r| {
                            r.get_location().is_some_and(|l| l.is_in_system_header())
                        });
                    if ((parent_this_thread
                        && matches!(name.as_str(), "sleep_for" | "sleep_until"))
                        || free_sleep)
                        && sleep.is_none()
                    {
                        sleep = Some(x);
                    }
                    if matches!(
                        name.as_str(),
                        "wait"
                            | "wait_for"
                            | "wait_until"
                            | "pthread_cond_wait"
                            | "pthread_cond_timedwait"
                    ) {
                        waits = true;
                    }
                    if r.is_none()
                        && dependent_member(&x).is_some_and(|(n, _, _)| n.starts_with("wait"))
                    {
                        waits = true;
                    }
                }
                EntityVisitResult::Recurse
            });
            let Some(s) = sleep else { continue };
            if waits {
                continue;
            }
            let args = s.get_arguments().unwrap_or_default();
            let arg_toks = args.first().map(tokens).unwrap_or_default();
            // a sleep whose duration the loop assigns again backs off: `sleep_for(d)`,
            // `sleep_for(milliseconds(delay))`
            let var = match arg_toks.as_slice() {
                [v] => Some(v),
                [.., open, v, close] if open == "(" && close == ")" => Some(v),
                _ => None,
            };
            if let Some(v) = var
                && v.starts_with(|c: char| c.is_ascii_lowercase() || c == '_')
            {
                let lt = tokens(&l);
                let backoff = lt.windows(2).any(|w| {
                    &w[0] == v && matches!(w[1].as_str(), "=" | "+=" | "-=" | "*=" | "/=" | "<<=")
                });
                if backoff {
                    continue;
                }
            }
            let name = s
                .get_reference()
                .and_then(|r| r.get_name())
                .unwrap_or_default();
            return Some(period_ms(&name, &arg_toks));
        }
        None
    }
}

/// The period of `sleep_for(d)`, `sleep(n)`, `usleep(n)` in milliseconds, when written with
/// literals.
fn period_ms(func: &str, toks: &[String]) -> Option<u64> {
    let int = |s: &str| {
        s.trim_end_matches(['u', 'U', 'l', 'L'])
            .replace('\'', "")
            .parse::<u64>()
            .ok()
    };
    match func {
        "sleep" => toks
            .first()
            .and_then(|t| int(t))
            .filter(|_| toks.len() == 1)
            .map(|s| s * 1000),
        "usleep" => toks
            .first()
            .and_then(|t| int(t))
            .filter(|us| toks.len() == 1 && us.is_multiple_of(1000))
            .map(|us| us / 1000),
        "sleep_for" => {
            let unit = |u: &str, n: u64| -> Option<u64> {
                match u {
                    "hours" | "h" => Some(n * 3_600_000),
                    "minutes" | "min" => Some(n * 60_000),
                    "seconds" | "s" => Some(n * 1000),
                    "milliseconds" | "ms" => Some(n),
                    "microseconds" | "us" => n.is_multiple_of(1000).then_some(n / 1000),
                    "nanoseconds" | "ns" => n.is_multiple_of(1_000_000).then_some(n / 1_000_000),
                    _ => None,
                }
            };
            // `std::chrono::milliseconds(100)`
            if toks.len() >= 4 && toks[toks.len() - 3] == "(" && toks[toks.len() - 1] == ")" {
                let n = int(&toks[toks.len() - 2])?;
                return unit(&toks[toks.len() - 4], n);
            }
            // `100ms`
            if toks.len() == 1 {
                let t = &toks[0];
                let i = t.find(|c: char| !c.is_ascii_digit() && c != '\'')?;
                let n = int(&t[..i])?;
                return unit(&t[i..], n);
            }
            None
        }
        _ => None,
    }
}

/// Like the Rust extractor's timer labels.
fn period_label(ms: u64) -> String {
    if !ms.is_multiple_of(1_000) {
        return format!("{ms}ms");
    }
    let s = ms / 1_000;
    for (unit, name) in [(86_400, "일"), (3_600, "시간"), (60, "분")] {
        if s >= unit && s.is_multiple_of(unit) {
            return format!("{}{name}", s / unit);
        }
    }
    format!("{s}초")
}

fn usr_of(e: &Entity) -> String {
    e.get_usr().map(|u| u.0).unwrap_or_default()
}

/// A parameter's slot: its function's USR and position (a declaration's and a definition's
/// parameters are the same slot).
fn param_key(p: &Entity) -> Option<String> {
    let f = p.get_semantic_parent()?;
    // a function template has no arguments to list: its parameters are its children
    let params = f.get_arguments().unwrap_or_else(|| {
        f.get_children()
            .into_iter()
            .filter(|k| k.get_kind() == EntityKind::ParmDecl)
            .collect()
    });
    let i = params.iter().position(|a| a == p)?;
    let usr = origin(f).get_usr()?.0;
    Some(format!("p:{usr}#{i}"))
}

fn dedup<T: Ord>(v: &mut Vec<T>) {
    v.sort();
    v.dedup();
}

// ---------------------------------------------------------------------------------------------
// resolving, over the merged functions

/// The merged functions, as `assemble` has them.
pub struct Graph<'a> {
    /// per function: USR, file, start line, target
    pub defs: Vec<(&'a str, &'a str, u32, usize)>,
    /// per function: unit indices that define it
    pub def_units: Vec<&'a [usize]>,
    /// per unit: its target
    pub unit_targets: &'a [Option<usize>],
    /// per target: the targets it links (CMake)
    pub linked: &'a [BTreeSet<usize>],
    /// virtual method → the methods it overrides directly
    pub bases: &'a HashMap<String, Vec<String>>,
    /// per unit: whether it belongs to tests (excluded from production resolution)
    pub test_units: &'a [bool],
}

/// An edge to add, after the direct ones.
pub struct Found {
    pub from: usize,
    pub to: usize,
    pub kind: EdgeKind,
    pub via: Option<String>,
    pub inferred: bool,
    pub at: Option<At>,
}

/// A spawned function whose loop waits on a sleep: an internal trigger command.
pub struct Timer {
    pub root: usize,
    pub period: Option<u64>,
    /// `file:line` of the thread start
    pub reg: String,
}

pub struct Resolved {
    pub edges: Vec<Found>,
    /// every unit's sites through every unit's values, with tests: tests' entries (C-1)
    pub test_edges: Vec<Found>,
    pub timers: Vec<Timer>,
    /// count of indirect call sites with zero resolved targets per merged function index
    pub unresolved_by_owner: HashMap<usize, u32>,
    pub report: Report,
}

struct Index<'a> {
    g: &'a Graph<'a>,
    exact: HashMap<(&'a str, &'a str, u32), Vec<usize>>,
    by_file: HashMap<(&'a str, &'a str), Vec<usize>>,
    by_usr: HashMap<&'a str, Vec<usize>>,
    overriders: HashMap<&'a str, Vec<&'a str>>,
    /// per unit: this pass reads its facts and resolves its sites
    reads: Vec<bool>,
}

impl<'a> Index<'a> {
    fn new(g: &'a Graph<'a>, reads: Vec<bool>) -> Self {
        let mut exact: HashMap<(&str, &str, u32), Vec<usize>> = HashMap::new();
        let mut by_file: HashMap<(&str, &str), Vec<usize>> = HashMap::new();
        let mut by_usr: HashMap<&str, Vec<usize>> = HashMap::new();
        for (i, &(u, f, l, _)) in g.defs.iter().enumerate() {
            exact.entry((u, f, l)).or_default().push(i);
            by_file.entry((u, f)).or_default().push(i);
            by_usr.entry(u).or_default().push(i);
        }
        let mut overriders: HashMap<&str, Vec<&str>> = HashMap::new();
        for (m, list) in g.bases {
            for b in list {
                overriders.entry(b.as_str()).or_default().push(m.as_str());
            }
        }
        for v in overriders.values_mut() {
            v.sort_unstable();
            v.dedup();
        }
        Self {
            g,
            exact,
            by_file,
            by_usr,
            overriders,
            reads,
        }
    }

    /// The units this pass reads, with their indices.
    fn units<'t>(
        &self,
        tus: &'t [crate::parse::Tu],
    ) -> impl Iterator<Item = (usize, &'t crate::parse::Tu)> {
        tus.iter().enumerate().filter(|&(u, _)| self.reads[u])
    }

    fn select(&self, list: &[usize], unit: usize) -> Option<usize> {
        if let [one] = list {
            return Some(*one);
        }
        let target = self.g.unit_targets.get(unit).copied().flatten();
        list.iter()
            .copied()
            .find(|&i| self.g.def_units.get(i).is_some_and(|u| u.contains(&unit)))
            .or_else(|| target.and_then(|t| list.iter().copied().find(|&i| self.g.defs[i].3 == t)))
            .or_else(|| list.first().copied())
    }

    fn owner(&self, o: &Owner, unit: usize) -> Option<usize> {
        let list = self.exact.get(&(o.usr.as_str(), o.file.as_str(), o.line))?;
        self.select(list, unit)
    }

    /// `assemble`'s pick, using the definitions' units when available.
    fn pick(&self, usr: &str, from: Option<usize>, unit: usize) -> Option<usize> {
        let defs = &self.g.defs;
        let near = crate::Near {
            file: from.map(|f| defs[f].1),
            unit: Some(unit),
            target: self.g.unit_targets.get(unit).copied().flatten(),
        };
        let (file, owners) = (|i: usize| defs[i].1, |i: usize| vec![defs[i].3]);
        let units = |i: usize| self.g.def_units.get(i).copied().unwrap_or(&[]);
        let list = self.by_usr.get(usr)?;
        crate::pick_definition(list, &near, self.g.linked, file, units, owners)
    }

    /// A function value's definition, and its overrides when the value dispatches (a virtual
    /// method's address) or has none (a pure virtual method).
    fn function(
        &self,
        usr: &str,
        def: &Option<(String, u32)>,
        dynamic: bool,
        from: Option<usize>,
        unit: usize,
    ) -> Vec<usize> {
        let defined = def.as_ref().and_then(|(f, l)| {
            self.exact
                .get(&(usr, f.as_str(), *l))
                .and_then(|list| self.select(list, unit))
                .or_else(|| {
                    self.by_file
                        .get(&(usr, f.as_str()))
                        .and_then(|list| self.select(list, unit))
                })
        });
        let mut out: Vec<usize> = defined
            .or_else(|| self.pick(usr, from, unit))
            .into_iter()
            .collect();
        if dynamic || !self.by_usr.contains_key(usr) {
            out.extend(
                self.overrides(usr)
                    .into_iter()
                    .filter_map(|o| self.pick(o, from, unit)),
            );
        }
        out
    }

    fn overrides(&self, usr: &str) -> Vec<&'a str> {
        let mut out: Vec<&'a str> = Vec::new();
        if !self.overriders.contains_key(usr) {
            return out;
        }
        let mut stack: Vec<&str> = vec![usr];
        let mut seen: HashSet<&str> = HashSet::from([usr]);
        while let Some(u) = stack.pop() {
            for &o in self.overriders.get(u).into_iter().flatten() {
                if seen.insert(o) {
                    out.push(o);
                    stack.push(o);
                }
            }
        }
        out.sort_unstable();
        out
    }

    /// A call's targets: the function and, when dynamic, its overrides.
    fn targets(&self, usr: &str, dynamic: bool, from: Option<usize>, unit: usize) -> Vec<usize> {
        let mut out: Vec<usize> = self.pick(usr, from, unit).into_iter().collect();
        if dynamic {
            out.extend(
                self.overrides(usr)
                    .into_iter()
                    .filter_map(|o| self.pick(o, from, unit)),
            );
        }
        out
    }
}

type Held = BTreeSet<(usize, Option<String>)>;

/// What a value reaches: (function, table, called directly).
type Reach = (usize, Option<String>, bool);

/// Slots' flows: the functions put in each slot (with their table) and the slots each slot
/// flows into.
fn flows(
    tus: &[crate::parse::Tu],
    ix: &Index,
) -> (HashMap<String, Held>, HashMap<String, Vec<String>>) {
    let mut held: HashMap<String, Held> = HashMap::new();
    let mut next: HashMap<String, Vec<String>> = HashMap::new();
    // 17-2: a header's flows come again from every unit that reads it. What a slot or a return
    // value adds to `next` does not depend on the unit, so a flow seen before adds it no more; a
    // function still resolves in its own unit
    type FlowKey<'t> = (
        &'t str,
        &'t [Val],
        Option<&'t str>,
        Option<(&'t str, usize)>,
    );
    let mut seen_flows: HashSet<FlowKey> = HashSet::new();
    for (unit, tu) in ix.units(tus) {
        for f in &tu.indirect.flows {
            let first = seen_flows.insert((
                f.to.as_str(),
                f.from.as_slice(),
                f.table.as_deref(),
                f.virt.as_ref().map(|(u, i)| (u.as_str(), *i)),
            ));
            if !first && !f.from.iter().any(|v| matches!(v, Val::Fn { .. })) {
                continue;
            }
            let mut to = vec![f.to.clone()];
            if let Some((u, i)) = &f.virt {
                to.extend(ix.overrides(u).into_iter().map(|o| format!("p:{o}#{i}")));
            }
            for v in &f.from {
                match v {
                    Val::Fn { usr, def, dynamic } => {
                        for i in ix.function(usr, def, *dynamic, None, unit) {
                            for t in &to {
                                match held.get_mut(t.as_str()) {
                                    Some(h) => {
                                        h.insert((i, f.table.clone()));
                                    }
                                    None => {
                                        held.insert(t.clone(), Held::from([(i, f.table.clone())]));
                                    }
                                }
                            }
                        }
                    }
                    _ if !first => {}
                    _ => {
                        for k in sources(ix, v) {
                            for t in &to {
                                next.entry(k.clone()).or_default().push(t.clone());
                            }
                        }
                    }
                }
            }
        }
    }
    for v in next.values_mut() {
        v.sort();
        v.dedup();
    }
    (held, next)
}

/// The pseudo slot leaf lambdas flow from.
const LEAF: &str = "leaf:";

/// The slots a value reads: a slot, a pooled field, a return value (and its overrides').
fn sources(ix: &Index, v: &Val) -> Vec<String> {
    match v {
        Val::Slot(k) | Val::Member { field: k, .. } => vec![k.clone()],
        Val::Ret { usr, dynamic } => {
            let mut ks = vec![format!("r:{usr}")];
            if *dynamic {
                ks.extend(ix.overrides(usr).into_iter().map(|o| format!("r:{o}")));
            }
            ks
        }
        Val::Leaf => vec![LEAF.to_string()],
        Val::Fn { .. } | Val::Null => Vec::new(),
    }
}

/// Slots flow into slots, from the slots in `work`, to a fixed point.
fn fixpoint(
    held: &mut HashMap<String, Held>,
    next: &HashMap<String, Vec<String>>,
    mut work: Vec<String>,
) {
    work.sort();
    while let Some(k) = work.pop() {
        let Some(src) = held.get(&k).cloned() else {
            continue;
        };
        for t in next.get(&k).into_iter().flatten() {
            let dst = held.entry(t.clone()).or_default();
            let before = dst.len();
            dst.extend(src.iter().cloned());
            if dst.len() > before {
                work.push(t.clone());
            }
        }
    }
}

/// The functions value `v` holds, in function `from` of unit `unit`.
fn held_of(
    ix: &Index,
    held: &HashMap<String, Held>,
    v: &Val,
    from: usize,
    unit: usize,
) -> Vec<Reach> {
    match v {
        Val::Fn { usr, def, dynamic } => ix
            .function(usr, def, *dynamic, Some(from), unit)
            .into_iter()
            .map(|i| (i, None, true))
            .collect(),
        _ => sources(ix, v)
            .iter()
            .flat_map(|k| held.get(k).into_iter().flatten())
            .map(|(i, t)| (*i, t.clone(), false))
            .collect(),
    }
}

/// A function pointer call's arguments go into the parameters of the functions it reaches; what
/// they reach in turn can widen other calls, to a fixed point.
fn bind_args(
    tus: &[crate::parse::Tu],
    ix: &Index,
    held: &mut HashMap<String, Held>,
    next: &mut HashMap<String, Vec<String>>,
) {
    let ctors = thread_ctors(tus);
    loop {
        let mut work = Vec::new();
        for (unit, tu) in ix.units(tus) {
            let sites = tu.indirect.sites.iter();
            for s in sites.filter(|s| !s.args.is_empty() && !rejected(s, &ctors)) {
                let Some(from) = ix.owner(&s.owner, unit) else {
                    continue;
                };
                let called: BTreeSet<usize> = s
                    .from
                    .iter()
                    .flat_map(|v| held_of(ix, held, v, from, unit))
                    .map(|r| r.0)
                    .collect();
                for (t, (i, vals)) in called
                    .into_iter()
                    .flat_map(|t| s.args.iter().map(move |a| (t, a)))
                {
                    let to = format!("p:{}#{i}", ix.g.defs[t].0);
                    for v in vals {
                        if let Val::Fn { usr, def, dynamic } = v {
                            for f in ix.function(usr, def, *dynamic, Some(from), unit) {
                                if held.entry(to.clone()).or_default().insert((f, None)) {
                                    work.push(to.clone());
                                }
                            }
                        }
                        for k in sources(ix, v) {
                            let n = next.entry(k.clone()).or_default();
                            if !n.contains(&to) {
                                n.push(to.clone());
                                work.push(k);
                            }
                        }
                    }
                }
            }
        }
        if work.is_empty() {
            return;
        }
        fixpoint(held, next, work);
    }
}

/// Constructors (and their records) whose methods start a thread.
fn thread_ctors(tus: &[crate::parse::Tu]) -> HashSet<&str> {
    let launchers: HashSet<_> = tus.iter().flat_map(|t| &t.indirect.launchers).collect();
    tus.iter()
        .flat_map(|t| &t.indirect.constructors)
        .filter(|(_, _, methods)| methods.iter().any(|m| launchers.contains(m)))
        .flat_map(|(ctor, record, _)| [ctor.as_str(), record.as_str()])
        .collect()
}

/// A constructor's site whose constructor starts no thread: no spawn.
fn rejected(s: &Site, thread_ctors: &HashSet<&str>) -> bool {
    s.constructor
        .as_deref()
        .is_some_and(|c| !thread_ctors.contains(c))
}

/// Resolve a setter's receiver and callback against the same call, including forwarding wrappers.
#[derive(Default)]
struct Bindings<'a> {
    incoming: HashMap<usize, Vec<(usize, usize, &'a CallFact)>>,
    aliases: HashMap<&'a str, Option<&'a Flow>>,
    open: HashSet<&'a str>,
    opaque: HashSet<String>,
    nullable: HashSet<String>,
    /// Local callable → `Some(may be null)` while every value written to it is a function or null.
    locals: HashMap<&'a str, Option<bool>>,
    /// Field → `Some(parameters)` while every value written to it is one parameter.
    fed: HashMap<&'a str, Option<Vec<&'a str>>>,
}

fn formal(slot: &str) -> Option<usize> {
    slot.strip_prefix("p:")?.rsplit_once('#')?.1.parse().ok()
}

type Bound = (usize, usize, Option<String>, Option<Val>);

impl<'a> Bindings<'a> {
    fn new(tus: &'a [crate::parse::Tu], ix: &Index, held: &mut HashMap<String, Held>) -> Self {
        let mut b = Self::default();
        for (unit, tu) in ix.units(tus) {
            b.open
                .extend(tu.indirect.open_functions.iter().map(String::as_str));
            b.open.extend(
                tu.tests_api
                    .decls
                    .iter()
                    .filter(|d| matches!(d.vis.as_deref(), Some("default" | "dllexport")))
                    .map(|d| d.usr.as_str()),
            );
            for flow in &tu.indirect.flows {
                if flow.to.contains("@FI@") {
                    let fed = b.fed.entry(&flow.to).or_insert(Some(Vec::new()));
                    match (fed.as_mut(), flow.from.as_slice()) {
                        (Some(params), [Val::Slot(p)]) if p.starts_with("p:") => params.push(p),
                        _ => *fed = None,
                    }
                }
                if let Some((obj, field)) = flow.to.rsplit_once('|')
                    && field.starts_with("v:")
                {
                    // Aggregate initializers and setter calls contribute to the same embedded field.
                    let key = Self::field_key(obj, field);
                    if key != flow.to
                        && let Some(targets) = held.get(&flow.to).cloned()
                    {
                        held.entry(key.clone()).or_default().extend(targets);
                    }
                    for v in flow
                        .from
                        .iter()
                        .map(Some)
                        .chain(flow.from.is_empty().then_some(None))
                    {
                        b.note_store(&key, v);
                    }
                }
                if !flow.local {
                    continue;
                }
                let known = !flow.from.is_empty()
                    && flow
                        .from
                        .iter()
                        .all(|v| matches!(v, Val::Fn { .. } | Val::Null));
                let local = b.locals.entry(&flow.to).or_insert(Some(false));
                *local = local
                    .filter(|_| known)
                    .map(|null| null || flow.from.contains(&Val::Null));
                let alias = b.aliases.entry(&flow.to).or_insert(Some(flow));
                if alias
                    .is_some_and(|f| f.from != flow.from || f.field_default != flow.field_default)
                {
                    *alias = None;
                }
            }
            for call in &tu.indirect.calls {
                let Some(caller) = ix.owner(&call.owner, unit) else {
                    continue;
                };
                for target in ix.targets(&call.usr, call.dynamic, Some(caller), unit) {
                    b.incoming
                        .entry(target)
                        .or_default()
                        .push((caller, unit, call));
                }
            }
        }
        // A header's function writes the same object in every unit; what it reaches is the same.
        let mut written = HashSet::new();
        for (unit, tu) in ix.units(tus) {
            for (owner, obj, callee) in &tu.indirect.record_writes {
                if callee
                    .as_ref()
                    .is_some_and(|u| ix.by_usr.contains_key(u.as_str()))
                {
                    continue;
                }
                if let Some(f) = ix.owner(owner, unit)
                    && written.insert((f, obj.as_str()))
                {
                    for (_, _, obj, _) in b.expand(f, unit, Some(obj), None) {
                        if let Some(obj) = obj {
                            b.opaque.insert(Self::field_key(&obj, ""));
                        }
                    }
                }
            }
            for (owner, object, field, vals) in &tu.indirect.stores {
                let Some(f) = ix.owner(owner, unit) else {
                    continue;
                };
                for val in vals.iter().map(Some).chain(vals.is_empty().then_some(None)) {
                    for (caller, u, obj, v) in b.expand(f, unit, Some(object), val) {
                        let Some(obj) = obj else { continue };
                        let key = Self::field_key(&obj, field);
                        b.note_store(&key, v.as_ref());
                        if let Some(v) = v {
                            let targets = held_of(ix, held, &v, caller, u);
                            if !targets.is_empty() || matches!(v, Val::Null) {
                                let items: Vec<_> =
                                    targets.into_iter().map(|(i, t, _)| (i, t)).collect();
                                if let Some((_, last)) = obj.rsplit_once('|') {
                                    held.entry(format!("f:{last}|{field}"))
                                        .or_default()
                                        .extend(items.iter().cloned());
                                }
                                held.entry(format!("{obj}|{field}"))
                                    .or_default()
                                    .extend(items);
                            }
                        }
                    }
                }
            }
        }
        b
    }

    fn origin<'v>(&'v self, mut v: &'v Val) -> &'v Val {
        let mut seen = HashSet::new();
        while let Val::Slot(k) = v
            && let Some(Some(flow)) = self.aliases.get(k.as_str())
            && let [next] = flow.from.as_slice()
            && seen.insert(k)
        {
            v = next;
        }
        v
    }

    fn expand(
        &self,
        f: usize,
        unit: usize,
        object: Option<&str>,
        value: Option<&Val>,
    ) -> Vec<Bound> {
        let mut work = vec![(f, unit, object.map(str::to_owned), value.cloned())];
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        while let Some((f, u, object, value)) = work.pop() {
            let value = value.as_ref().map(|v| self.origin(v).clone());
            if !seen.insert((f, u, object.clone(), value.clone())) {
                continue;
            }
            let obj = object.as_deref().unwrap_or_default();
            let (root, path) = obj.split_once('|').unwrap_or((obj, ""));
            let receiver = formal(root);
            let callback = match &value {
                Some(Val::Slot(k)) => formal(k),
                _ => None,
            };
            let incoming = self
                .incoming
                .get(&f)
                .filter(|_| receiver.is_some() || callback.is_some());
            let Some(calls) = incoming else {
                out.push((f, u, object, value));
                continue;
            };
            for &(caller, unit, call) in calls {
                let arg = |i| call.actuals.iter().find(|a| a.0 == i);
                let obj = match receiver {
                    None => object.clone(),
                    Some(i) => match arg(i).and_then(|a| a.1.clone()) {
                        Some(obj) if path.is_empty() => Some(obj),
                        Some(obj) => Some(format!("{obj}|{path}")),
                        None if !path.is_empty() => {
                            let last = path.rsplit_once('|').map_or(path, |(_, last)| last);
                            Some(format!("f:{last}"))
                        }
                        None => None,
                    },
                };
                let next = if call.in_lambda { &mut out } else { &mut work };
                if let Some(i) = callback {
                    let actuals = arg(i).map_or(&[][..], |a| a.2.as_slice());
                    if actuals.is_empty() {
                        next.push((caller, unit, obj.clone(), None));
                    }
                    for actual in actuals {
                        next.push((caller, unit, obj.clone(), Some(actual.clone())));
                    }
                } else {
                    next.push((caller, unit, obj, value.clone()));
                }
            }
        }
        out
    }

    fn note_store(&mut self, key: &str, v: Option<&Val>) {
        match v {
            Some(Val::Fn { .. }) => {}
            Some(Val::Null) => {
                self.nullable.insert(key.to_owned());
            }
            // A local holding only functions or null: its functions are already held.
            Some(Val::Slot(k)) if let Some(&Some(null)) = self.locals.get(k.as_str()) => {
                if null {
                    self.nullable.insert(key.to_owned());
                }
            }
            _ => {
                self.opaque.insert(key.to_owned());
            }
        }
    }

    fn field_key(obj: &str, field: &str) -> String {
        match obj.rsplit_once('|') {
            Some((_, last)) => format!("f:{last}|{field}"),
            None => format!("{obj}|{field}"),
        }
    }

    /// Narrow a direct C field invocation only if every call supplies a known receiver, up through
    /// callers that pass their own parameter on.
    /// Keep the edges at the invocation, including its explicit default when a store was null.
    fn field_dispatch(
        &self,
        ix: &Index,
        held: &HashMap<String, Held>,
        f: usize,
        u: usize,
        v: &Val,
    ) -> Option<Vec<Reach>> {
        let (member, fallback) = match v {
            Val::Slot(k)
                if let Some(Some(flow)) = self.aliases.get(k.as_str())
                    && flow.field_default =>
            {
                let vals = &flow.from;
                let member = vals.iter().find(|v| matches!(v, Val::Member { .. }))?;
                let default = vals.iter().find(|v| matches!(v, Val::Fn { .. }))?;
                if vals.len() != 2 {
                    return None;
                }
                (member, Some(default))
            }
            _ => (self.origin(v), None),
        };
        let Val::Member { object, field } = member else {
            return None;
        };
        let i = formal(object)?;
        let usr = ix.g.defs[f].0;
        if self.open.contains(usr) {
            return Some(held_of(ix, held, v, f, u));
        }
        let narrow = || {
            let mut reach = Vec::new();
            let mut work = vec![(f, i)];
            let mut visited = HashSet::from([(f, i)]);
            while let Some((g, j)) = work.pop() {
                for &(caller, _, call) in self.incoming.get(&g)? {
                    let obj = call.actuals.iter().find(|a| a.0 == j)?.1.as_deref()?;
                    // A caller passing its own parameter on: the record comes from its callers.
                    let usr = ix.g.defs[caller].0;
                    if let Some(k) = formal(obj).filter(|_| obj.starts_with(&format!("p:{usr}#"))) {
                        if self.open.contains(usr) {
                            return None;
                        }
                        if visited.insert((caller, k)) {
                            work.push((caller, k));
                        }
                        continue;
                    }
                    let key = Self::field_key(obj, field);
                    if self.opaque.contains(&key) || self.opaque.contains(&Self::field_key(obj, ""))
                    {
                        return None;
                    }
                    let targets = held.get(&key)?;
                    reach.extend(targets.iter().map(|(i, t)| (*i, t.clone(), false)));
                    if self.nullable.contains(&key)
                        && let Some(default) = fallback
                    {
                        reach.extend(held_of(ix, held, default, f, u));
                    }
                }
            }
            Some(reach)
        };
        Some(narrow().unwrap_or_else(|| held_of(ix, held, v, f, u)))
    }

    /// A destructor calling its own field that only its constructors set, each from a parameter
    /// (a scope guard, `Defer d([&] { … })`): those parameters.
    fn guarded(&self, ix: &Index, f: usize, v: &Val) -> Option<Vec<&'a str>> {
        let Val::Slot(field) = v else { return None };
        let (class, name) = ix.g.defs[f].0.split_once("@F@~")?;
        let name = name.split('#').next()?;
        let ctor = format!("p:{class}@F@{name}");
        if !field
            .strip_prefix("v:")?
            .strip_prefix(class)?
            .starts_with("@FI@")
        {
            return None;
        }
        let mut params = self.fed.get(field.as_str())?.clone()?;
        dedup(&mut params);
        params
            .iter()
            .all(|p| {
                p.strip_prefix(&ctor)
                    .is_some_and(|r| r.starts_with(['#', '<']))
            })
            .then_some(params)
    }

    fn attributed(
        &self,
        ix: &Index,
        held: &HashMap<String, Held>,
        f: usize,
        u: usize,
        v: &Val,
    ) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        // A scope guard's destructor runs what each constructor call passed: start from the
        // constructors' parameters. Without a caller the targets stay at the destructor.
        let guarded = self.guarded(ix, f, v);
        let starts: Vec<(usize, Val)> = match &guarded {
            Some(params) => params
                .iter()
                .filter_map(|p| Some((p.strip_prefix("p:")?.rsplit_once('#')?.0, p)))
                .flat_map(|(ctor, p)| {
                    let defs = ix.by_usr.get(ctor).into_iter().flatten();
                    defs.map(|&c| (c, Val::Slot(p.to_string())))
                })
                .collect(),
            None => vec![(f, v.clone())],
        };
        let expanded = starts.iter().flat_map(|(start, v)| {
            self.expand(*start, u, None, Some(v))
                .into_iter()
                .map(move |(caller, unit, obj, v)| {
                    (if caller == *start { f } else { caller }, unit, obj, v)
                })
        });
        for (caller, unit, _, v) in expanded {
            let Some(v) = v else { continue };
            let mut resolved = false;
            let mut unknown = BTreeSet::new();
            if let Val::Member { object, field } = &v {
                for (consumer, _, obj, _) in self.expand(caller, unit, Some(object), None) {
                    // A record that holds an unknown value or went to an outside function may
                    // hold any of the field's functions (as in `field_dispatch`): pooled ones.
                    if obj.as_deref().is_some_and(|obj| {
                        self.opaque.contains(&Self::field_key(obj, field))
                            || self.opaque.contains(&Self::field_key(obj, ""))
                    }) {
                        unknown.insert(consumer);
                        continue;
                    }
                    let targets = obj.as_deref().and_then(|obj| {
                        held.get(&format!("{obj}|{field}")).or_else(|| {
                            obj.rsplit_once('|')
                                .and_then(|(_, last)| held.get(&format!("f:{last}|{field}")))
                        })
                    });
                    if let Some(targets) = targets {
                        resolved = true;
                        out.extend(targets.iter().map(|(t, _)| (consumer, *t)));
                    } else {
                        unknown.insert(consumer);
                    }
                }
            }
            // Keep an unbound worker's edge at the worker. In a mixed set of callers,
            // limit pooled targets to the callers whose receiver is unknown.
            if !resolved {
                unknown = BTreeSet::from([caller]);
            }
            for source in unknown {
                out.extend(
                    held_of(ix, held, &v, caller, unit)
                        .into_iter()
                        .map(|r| (source, r.0)),
                );
            }
        }
        // what no constructor call is known to pass stays at the destructor
        if guarded.is_some() {
            let passed: HashSet<usize> = out.iter().map(|p| p.1).collect();
            let pooled = held_of(ix, held, v, f, u).into_iter().map(|r| r.0);
            out.extend(pooled.filter(|t| !passed.contains(t)).map(|t| (f, t)));
        }
        out
    }
}

/// The edges and timers of the sites, each once, in function and source order; the sites that
/// reach nothing are counted and listed.
fn site_edges(
    tus: &[crate::parse::Tu],
    ix: &Index,
    held: &mut HashMap<String, Held>,
    leafy: &HashSet<String>,
    report: &mut Report,
    attribute_spawns: bool,
) -> (Vec<Found>, Vec<Timer>, Vec<String>, HashMap<usize, u32>) {
    let thread_ctors = thread_ctors(tus);
    let bindings = Bindings::new(tus, ix, held);
    let mut sites: Vec<(usize, usize, &Site)> = Vec::new();
    let mut seen = HashSet::new();
    for (unit, tu) in ix.units(tus) {
        for s in &tu.indirect.sites {
            if rejected(s, &thread_ctors) {
                continue;
            }
            let Some(from) = ix.owner(&s.owner, unit) else {
                continue;
            };
            if seen.insert((from, s.at, s.kind)) {
                sites.push((from, unit, s));
            }
        }
    }
    sites.sort_by_key(|(from, _, s)| (*from, s.at, s.kind));
    let mut timers_of: HashMap<usize, Option<u64>> = HashMap::new();
    for (unit, tu) in ix.units(tus) {
        for (o, p) in &tu.indirect.timers {
            if let Some(i) = ix.owner(o, unit) {
                timers_of.insert(i, *p);
            }
        }
    }
    let mut edges = Vec::new();
    let mut timers: Vec<Timer> = Vec::new();
    let mut unresolved_at = Vec::new();
    let mut unresolved_by_owner: HashMap<usize, u32> = HashMap::new();
    for (from, unit, s) in &sites {
        let mut reach: Vec<Reach> = Vec::new();
        let field = match s.from.as_slice() {
            [v] if tus[*unit].c && s.kind == SiteKind::Dyn => {
                bindings.field_dispatch(ix, held, *from, *unit, v)
            }
            _ => None,
        };
        let field_dispatch = field.is_some();
        if let Some(targets) = field {
            reach = targets;
        } else {
            for v in &s.from {
                reach.extend(held_of(ix, held, v, *from, *unit));
            }
        }
        for c in &s.moved {
            for t in ix.targets(&c.usr, c.dynamic, Some(*from), *unit) {
                reach.push((t, None, !c.inferred));
            }
        }
        reach.sort();
        reach.dedup_by(|a, b| a.0 == b.0 && a.1 == b.1);
        match s.kind {
            SiteKind::Dyn => report.sites += 1,
            SiteKind::Spawn => report.spawns += 1,
            SiteKind::Call => report.library_calls += 1,
        }
        if s.inline_timer {
            report
                .inline_timers
                .push(format!("TIMER {}:{}", s.owner.file, s.at.line));
        }
        let targets: Vec<usize> = {
            let mut t: Vec<usize> = reach.iter().map(|r| r.0).filter(|t| t != from).collect();
            t.sort_unstable();
            t.dedup();
            t
        };
        if targets.is_empty() {
            let leaf = !s.from.is_empty()
                && s.from.iter().all(|v| match v {
                    Val::Slot(k) | Val::Member { field: k, .. } => leafy.contains(k),
                    v => *v == Val::Leaf,
                });
            if s.kind != SiteKind::Call && !(s.lambda && s.moved.is_empty()) && !leaf {
                report.unresolved += 1;
                *unresolved_by_owner.entry(*from).or_insert(0) += 1;
                unresolved_at.push(format!("{}:{} {}", s.owner.file, s.at.line, s.what));
            }
            continue;
        }
        if s.kind == SiteKind::Dyn {
            report.sites_with_targets += 1;
        }
        let via = match s.kind {
            SiteKind::Dyn => via(s, &reach),
            SiteKind::Call if s.callback => Some(format!(
                "callback:{}",
                s.name.as_deref().unwrap_or("external")
            )),
            _ => None,
        };
        let mut pairs = Vec::new();
        // the tests' pass also gives a thread start to whoever handed in the function: a test's
        // callback run by production's thread starter is reached from the test, not from production
        if (s.kind == SiteKind::Dyn || (attribute_spawns && s.kind == SiteKind::Spawn))
            && !s.in_lambda
            && !field_dispatch
        {
            for v in &s.from {
                pairs.extend(bindings.attributed(ix, held, *from, *unit, v));
            }
        }
        if pairs.is_empty() {
            pairs.extend(targets.into_iter().map(|t| (*from, t)));
        }
        dedup(&mut pairs);
        for (source, t) in pairs.into_iter().filter(|(src, t)| src != t) {
            let direct = reach.iter().filter(|r| r.0 == t).all(|r| r.2);
            let (kind, inferred) = match s.kind {
                SiteKind::Dyn => (EdgeKind::Dyn, true),
                SiteKind::Spawn => (EdgeKind::Spawn, !direct),
                SiteKind::Call => (EdgeKind::Call, s.callback),
            };
            edges.push(Found {
                from: source,
                to: t,
                kind,
                via: via.clone(),
                inferred,
                // the site's place, for an edge that starts in the function the site is in
                at: (source == *from).then_some(s.at),
            });
            if s.kind == SiteKind::Spawn
                && let Some(p) = timers_of.get(&t)
                && !timers.iter().any(|x| x.root == t)
            {
                timers.push(Timer {
                    root: t,
                    period: *p,
                    reg: format!("{}:{}", s.owner.file, s.at.line),
                });
            }
        }
    }
    (edges, timers, unresolved_at, unresolved_by_owner)
}

pub fn resolve(tus: &[crate::parse::Tu], g: &Graph) -> Resolved {
    // production's sites through production's values (C-1)
    let prod: Vec<bool> = (0..tus.len())
        .map(|u| !g.test_units.get(u).copied().unwrap_or(false))
        .collect();
    let tests = prod.contains(&false);
    let mut r = pass(tus, &Index::new(g, prod), false);
    if tests {
        r.test_edges = pass(tus, &Index::new(g, vec![true; tus.len()]), true).edges;
    }
    r
}

fn pass(tus: &[crate::parse::Tu], ix: &Index, attribute_spawns: bool) -> Resolved {
    let mut laps = crate::Laps::new("indirect");
    let mut report = Report::default();

    // 1. slots: functions go in, slots flow into slots, to a fixed point
    let (mut held, mut next) = flows(tus, ix);
    laps.lap("flows");
    let work = held.keys().cloned().collect();
    fixpoint(&mut held, &next, work);
    bind_args(tus, ix, &mut held, &mut next);
    // the slots a leaf lambda reaches: a call through them has nothing to draw
    let (mut leafy, mut work) = (HashSet::new(), vec![LEAF.to_string()]);
    while let Some(k) = work.pop() {
        for t in next.get(&k).into_iter().flatten() {
            if leafy.insert(t.clone()) {
                work.push(t.clone());
            }
        }
    }

    laps.lap("fixpoint");
    // 2. sites, each once, in function and source order
    let (mut edges, timers, mut unresolved_at, unresolved_by_owner) =
        site_edges(tus, ix, &mut held, &leafy, &mut report, attribute_spawns);
    // 17-2: a set beside the list, which keeps its order
    let mut listed: HashSet<String> = unresolved_at.iter().cloned().collect();
    for (_, tu) in ix.units(tus) {
        for o in &tu.indirect.outside {
            if !listed.contains(o) {
                listed.insert(o.clone());
                report.unresolved += 1;
                unresolved_at.push(o.clone());
            }
        }
    }
    report.timers = timers.len();

    laps.lap("sites");
    // 3. channels
    let (chan, channels) = channels(tus, ix);
    laps.lap("channels");
    report.channels = channels;
    edges.extend(chan);
    report.unresolved_at = unresolved_at.into_iter().take(KEPT).collect();
    report.inline_timers.sort();
    report.inline_timers.dedup();
    Resolved {
        edges,
        test_edges: Vec::new(),
        timers,
        unresolved_by_owner,
        report,
    }
}

/// `via` of a call through a value: a table, a container's element, the slot.
fn via(s: &Site, reach: &[(usize, Option<String>, bool)]) -> Option<String> {
    let tables: BTreeSet<&Option<String>> = reach.iter().map(|r| &r.1).collect();
    if tables.len() == 1
        && let Some(Some(t)) = tables.into_iter().next()
    {
        return Some(format!("{t} 표"));
    }
    if let Some(x) = &s.elem {
        return Some(format!("{x} 콜백"));
    }
    let n = s.name.as_ref()?;
    Some(if s.callback {
        format!("{n} 콜백")
    } else {
        format!("{n} 함수 포인터")
    })
}

/// Per function: its queue uses, merged over units.
fn queue_uses(tus: &[crate::parse::Tu], ix: &Index) -> HashMap<usize, Queues> {
    let mut q: HashMap<usize, Queues> = HashMap::new();
    for (unit, tu) in ix.units(tus) {
        for (o, u) in &tu.indirect.queues {
            let Some(i) = ix.owner(o, unit) else { continue };
            let e = q.entry(i).or_default();
            e.push.extend(u.push.iter().cloned());
            e.pop.extend(u.pop.iter().cloned());
            e.notify.extend(u.notify.iter().cloned());
            e.wait.extend(u.wait.iter().cloned());
            e.returns |= u.returns;
        }
    }
    for u in q.values_mut() {
        dedup(&mut u.push);
        dedup(&mut u.pop);
        dedup(&mut u.notify);
        dedup(&mut u.wait);
    }
    q
}

/// The callers of a function and their call facts.
type Callers<'t> = HashMap<usize, Vec<(usize, &'t CallFact)>>;

/// Callers: (caller, call fact) per callee, each sorted by caller and object type.
fn callers<'t>(tus: &'t [crate::parse::Tu], ix: &Index) -> Callers<'t> {
    let mut callers: Callers = HashMap::new();
    // 17-2: (callee, caller, fwd, obj_t) already there; looking each up in the callee's list was
    // quadratic for a function called from many places
    let mut kept: HashSet<(usize, usize, bool, Option<&str>)> = HashSet::new();
    // a call fact seen before in a unit of the same target reaches the same functions, all kept
    type FactKey<'t> = (
        &'t Owner,
        &'t str,
        [bool; 2],
        [Option<&'t str>; 2],
        Option<usize>,
    );
    let mut seen: HashSet<FactKey> = HashSet::new();
    for (unit, tu) in ix.units(tus) {
        let target = ix.g.unit_targets.get(unit).copied().flatten();
        for c in &tu.indirect.calls {
            if !seen.insert((
                &c.owner,
                c.usr.as_str(),
                [c.dynamic, c.fwd],
                [c.obj.as_deref(), c.obj_t.as_deref()],
                target,
            )) {
                continue;
            }
            let Some(from) = ix.owner(&c.owner, unit) else {
                continue;
            };
            for t in ix.targets(&c.usr, c.dynamic, Some(from), unit) {
                if kept.insert((t, from, c.fwd, c.obj_t.as_deref())) {
                    callers.entry(t).or_default().push((from, c));
                }
            }
        }
    }
    for v in callers.values_mut() {
        v.sort_by(|a, b| (a.0, &a.1.obj_t).cmp(&(b.0, &b.1.obj_t)));
    }
    callers
}

/// The functions a queue use in `start` is lifted to: up through callers that pass the element
/// on (`more`), at most `levels` calls up, each with the element type known there.
fn lift(
    callers: &Callers,
    start: usize,
    t: Option<String>,
    more: bool,
    levels: usize,
) -> Vec<(usize, Option<String>)> {
    let mut out = Vec::new();
    let mut frontier = vec![(start, t, more)];
    // a function that forwards to itself through an override (`EnvWrapper::Schedule`) is
    // lifted once
    let mut seen: HashSet<usize> = HashSet::from([start]);
    for _ in 0..levels {
        let mut nextf = Vec::new();
        for (f, t, more) in frontier {
            let up: Vec<&(usize, &CallFact)> = callers
                .get(&f)
                .filter(|_| more)
                .into_iter()
                .flatten()
                .filter(|(c, _)| *c != f)
                .collect();
            if up.is_empty() {
                out.push((f, t));
                continue;
            }
            for (c, fact) in up {
                if !seen.insert(*c) && fact.fwd {
                    continue;
                }
                let t2 = t.clone().or_else(|| fact.obj_t.clone());
                nextf.push((*c, t2, fact.fwd));
            }
        }
        frontier = nextf;
        if frontier.is_empty() {
            break;
        }
    }
    out.extend(frontier.into_iter().map(|(f, t, _)| (f, t)));
    out.sort();
    out.dedup();
    out
}

/// The condition variables each function wakes and waits on, its own and through methods that
/// only wake or wait on their object's own one.
fn wakes_and_waits(
    q: &HashMap<usize, Queues>,
    callers: &Callers,
) -> [HashMap<usize, BTreeSet<String>>; 2] {
    // condition variable wrappers: methods that only wake or wait on their own one
    let wrapper = |i: usize, wait: bool| -> bool {
        q.get(&i).is_some_and(|u| {
            let ops = if wait { &u.wait } else { &u.notify };
            !ops.is_empty() && ops.iter().all(|c| c.own) && u.push.is_empty() && u.pop.is_empty()
        })
    };
    let mut wakes: HashMap<usize, BTreeSet<String>> = HashMap::new();
    let mut waits: HashMap<usize, BTreeSet<String>> = HashMap::new();
    for (i, u) in q {
        wakes
            .entry(*i)
            .or_default()
            .extend(u.notify.iter().map(|c| c.key.clone()));
        waits
            .entry(*i)
            .or_default()
            .extend(u.wait.iter().map(|c| c.key.clone()));
    }
    for (callee, list) in callers {
        let (n, w) = (wrapper(*callee, false), wrapper(*callee, true));
        if !n && !w {
            continue;
        }
        for (from, c) in list {
            let Some(obj) = &c.obj else { continue };
            if n {
                wakes.entry(*from).or_default().insert(obj.clone());
            }
            if w {
                waits.entry(*from).or_default().insert(obj.clone());
            }
        }
    }
    [wakes, waits]
}

/// Sender → receiver edges of queues a condition variable guards, and how many queues have both.
fn channels(tus: &[crate::parse::Tu], ix: &Index) -> (Vec<Found>, usize) {
    let mut q = queue_uses(tus, ix);
    let callers = callers(tus, ix);
    // pop wrappers: functions that take an element and return it, without waiting
    let mut takes: HashMap<usize, Vec<QueueUse>> = HashMap::new();
    for (callee, list) in &callers {
        let Some(u) = q.get(callee) else { continue };
        if u.pop.is_empty() || !u.returns || !u.wait.is_empty() {
            continue;
        }
        for (from, _) in list {
            takes
                .entry(*from)
                .or_default()
                .extend(u.pop.iter().cloned());
        }
    }
    for (i, pops) in takes {
        let e = q.entry(i).or_default();
        e.pop.extend(pops);
        dedup(&mut e.pop);
    }
    let [wakes, waits] = wakes_and_waits(&q, &callers);
    // senders and receivers by (queue, condition variable)
    type Key = (String, String);
    let mut send: HashMap<Key, Vec<(usize, Option<String>)>> = HashMap::new();
    let mut recv: HashMap<Key, Vec<(usize, Option<String>)>> = HashMap::new();
    let mut keys: Vec<usize> = q.keys().copied().collect();
    keys.sort_unstable();
    for i in keys {
        let u = &q[&i];
        for p in &u.push {
            for c in wakes.get(&i).into_iter().flatten() {
                for s in lift(&callers, i, p.t.clone(), p.params, 3) {
                    send.entry((p.q.clone(), c.clone())).or_default().push(s);
                }
            }
        }
        for p in &u.pop {
            for c in waits.get(&i).into_iter().flatten() {
                for r in lift(&callers, i, p.t.clone(), u.returns, 1) {
                    recv.entry((p.q.clone(), c.clone())).or_default().push(r);
                }
            }
        }
    }
    let mut out = Vec::new();
    let mut found: BTreeSet<(String, String, String)> = BTreeSet::new();
    let mut pairs: BTreeSet<(usize, usize, String)> = BTreeSet::new();
    for (k, ss) in &send {
        let Some(rs) = recv.get(k) else { continue };
        for (s, st) in ss {
            for (r, rt) in rs {
                if s == r {
                    continue;
                }
                let t = match (st, rt) {
                    (Some(a), Some(b)) if a != b => continue,
                    (Some(a), _) | (None, Some(a)) => a.clone(),
                    (None, None) => continue,
                };
                found.insert((k.0.clone(), k.1.clone(), t.clone()));
                pairs.insert((*s, *r, t));
            }
        }
    }
    for (s, r, t) in pairs {
        out.push(Found {
            from: s,
            to: r,
            kind: EdgeKind::Chan,
            via: Some(format!("{t} 채널 ⇢")),
            inferred: true,
            at: None,
        });
    }
    (out, found.len())
}

/// The internal trigger commands of spawned periodic functions (Rust's `TIMER`).
/// `summary` gives a function's summary by its index; `graph` whether it stays in the graph (test
/// code leaves it, C2-2).
pub fn commands(
    timers: &[Timer],
    ids: &[String],
    names: &[String],
    summary: &dyn Fn(usize) -> Option<String>,
    graph: &dyn Fn(usize) -> bool,
) -> Vec<Command> {
    timers
        .iter()
        .filter(|t| graph(t.root))
        .map(|t| {
            let i = t.root;
            Command {
                id: format!("TIMER {}", ids[i]),
                group: "내부 트리거".into(),
                verb: "TIMER".into(),
                label: match t.period {
                    Some(ms) => format!("{} ({})", names[i], period_label(ms)),
                    None => names[i].clone(),
                },
                root: ids[i].clone(),
                desc: summary(i),
                reg: Some(t.reg.clone()),
            }
        })
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn operators_between_operands() {
        for op in "= == != <= >= && || <<= >>= += -= *= /= %= &= |= ^= << >> <=> ->* .* + - * / % < > & | ^ , and".split_whitespace() {
            assert_eq!(operator(op.as_bytes()).as_deref(), Some(op));
        }
        assert_eq!(operator(b") = ").as_deref(), Some("="));
        assert_eq!(operator(b" /* = */ == (").as_deref(), Some("=="));
        assert_eq!(operator(b" // =\r\n = ").as_deref(), Some("="));
        assert_eq!(operator(b"// =\\\n =\n =\\\r\n=").as_deref(), Some("=="));
    }

    #[test]
    fn macro_operands_in_reverse_source_order_use_token_fallback() {
        let _guard = crate::lock();
        let clang = clang::Clang::new().unwrap();
        let index = clang::Index::new(&clang, false, false);
        let src = "#define STORE(x) x = b\nvoid f(int a, int b) { STORE(a); }\n";
        let tu = index
            .parser("macro.c")
            .unsaved(&[clang::Unsaved::new("macro.c", src)])
            .parse()
            .unwrap();
        let mut seen = false;
        tu.get_entity().visit_children(|e, _| {
            if e.get_kind() == EntityKind::BinaryOperator {
                let kids = e.get_children();
                let end = kids[0].get_range().unwrap().get_end().get_file_location();
                let start = kids[1].get_range().unwrap().get_start().get_file_location();
                assert!(end.offset > start.offset);
                let spelled = tokens(&e).into_iter().nth(tokens(&kids[0]).len());
                assert!(spelled.is_some());
                assert_eq!(binop(&e), spelled);
                seen = true;
            }
            EntityVisitResult::Recurse
        });
        assert!(seen);
    }

    #[test]
    fn header_tokens_with_macros_at_either_end() {
        let _guard = crate::lock();
        let clang = clang::Clang::new().unwrap();
        let index = clang::Index::new(&clang, false, false);
        let header = "#define ONE 1\n#define ID(x) x\n#define B ID(b)\n\
                      static inline int g(int a, int b) {\n\
                      int p = a + b;\n\
                      int q = ONE + a;\n\
                      int r = a + ONE;\n\
                      int s = a + B;\n\
                      return p + q + r + s;\n\
                      }\n";
        let dir = std::env::temp_dir().join(format!("atlas-cpp-h-tokens-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("h.h"), header).unwrap();
        std::fs::write(dir.join("main.c"), "#include \"h.h\"\n").unwrap();
        let tu = index.parser(dir.join("main.c")).parse().unwrap();
        let mut seen = Vec::new();
        tu.get_entity().visit_children(|e, _| {
            if e.get_kind() == EntityKind::BinaryOperator {
                seen.push(tokens(&e).join(" "));
            }
            EntityVisitResult::Recurse
        });
        drop(tu);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(
            seen,
            [
                "a + b",
                "ONE + a",
                "a + ONE",
                "a + B",
                "p + q + r + s",
                "p + q + r",
                "p + q",
            ]
        );
    }

    /// Parses and resolves a one-file repository with real libclang.
    pub(crate) fn resolved_graph(name: &str, source: &str) -> (crate::parse::Tu, Resolved) {
        crate::libclang_available().expect("libclang");
        let dir = std::env::temp_dir().join(format!("atlas-cpp-ind-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.cpp"), source).unwrap();
        let root = std::fs::canonicalize(&dir).unwrap();
        let file = root.join("a.cpp");
        let scope = Scope {
            root: root.clone(),
            clang_resource_dir: crate::parse::detect_resource_dir(),
            ..Scope::default()
        };
        let unit = crate::parse::Unit {
            args: vec![
                "clang++".into(),
                "-std=c++20".into(),
                "-c".into(),
                file.display().to_string(),
            ],
            file,
            dir: root,
            outputs: Vec::new(),
        };
        let tu = {
            let _guard = crate::lock();
            crate::parse::Parser::new().unwrap().parse(&unit, &scope)
        };
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(tu.error_count, 0, "{:?}", tu.errors);
        let mut tus = vec![tu];
        crate::member_ptr::bind(&mut tus, &[]);
        let defs = &tus[0].defs;
        let r = resolve(
            &tus,
            &Graph {
                defs: defs
                    .iter()
                    .map(|d| (d.usr.as_str(), d.file.as_str(), d.start.line, 0))
                    .collect(),
                def_units: vec![&[0][..]; defs.len()],
                unit_targets: &[Some(0)],
                linked: &[BTreeSet::new()],
                bases: &HashMap::new(),
                test_units: &[],
            },
        );
        (tus.pop().unwrap(), r)
    }

    fn resolved(name: &str, source: &str) -> (crate::parse::Tu, Vec<String>) {
        let (tu, r) = resolved_graph(name, source);
        let defs = &tu.defs;
        let name = |i: usize| {
            [&defs[i].scope[..], std::slice::from_ref(&defs[i].name)]
                .concat()
                .join("::")
        };
        let mut edges: Vec<String> = r
            .edges
            .iter()
            .filter(|e| matches!(e.kind, EdgeKind::Dyn))
            .map(|e| format!("{} -> {}", name(e.from), name(e.to)))
            .collect();
        edges.sort();
        edges.dedup();
        (tu, edges)
    }

    #[test]
    fn macro_body_access_inside_arithmetic() {
        let (tu, _) = resolved(
            "macro-arithmetic",
            r#"
int g1, g4;
#define SET(v) (g1 = (v))
#define ADD(a,b) ((a) + (b))
int f() { return SET(3) + ADD(g4,1) * 2; }
"#,
        );
        let f = tu.defs.iter().find(|d| d.name == "f").unwrap();
        let globals: Vec<_> = f
            .refs
            .iter()
            .filter_map(|r| {
                let n = tu.ref_symbols[r.sym as usize].name.as_str();
                n.starts_with('g').then_some((n, r.access))
            })
            .collect();
        assert_eq!(globals, [("g1", 2), ("g4", 1)]);
    }

    #[test]
    fn logical_and_in_a_macro_body() {
        let _guard = crate::lock();
        let clang = clang::Clang::new().unwrap();
        let index = clang::Index::new(&clang, false, false);
        let src = "#define BOTH(x,y) ((x) && (y))\nint f(int p, int q) { return BOTH(p,q); }\n";
        let tu = index
            .parser("both.c")
            .unsaved(&[clang::Unsaved::new("both.c", src)])
            .parse()
            .unwrap();
        let mut ops = Vec::new();
        tu.get_entity().visit_children(|e, _| {
            if e.get_kind() == EntityKind::BinaryOperator {
                ops.push(binop(&e));
            }
            EntityVisitResult::Recurse
        });
        assert_eq!(ops, [Some("&&".into())]);
    }

    #[test]
    fn iterator_into_a_map_of_functions_reads_its_slot() {
        let (tu, edges) = resolved(
            "iter",
            r#"
#include <cstdint>
#include <map>
#include <unordered_map>
typedef void (*Handler)(void*);
void on_exit(void*) {}
void unrelated(void*) {}
struct Reg {
  std::unordered_map<uint32_t, Handler> handler_map_;
  std::unordered_map<uint32_t, Handler> other_;
  void Set(uint32_t id, Handler h) { handler_map_[id] = h; }
  void Other() { other_[2] = unrelated; }
  Handler Get(uint32_t id) {
    auto iter = handler_map_.find(id);
    if (iter == handler_map_.end()) return nullptr;
    return iter->second;
  }
};
Reg reg;
void setup() { reg.Set(1, on_exit); }
void reclaim(void* p) {
  Handler h = reg.Get(1);
  if (h) h(p);
}
int count(std::map<int, int>& m) {
  auto it = m.find(1);
  return it->second;
}
"#,
        );
        assert_eq!(edges, ["reclaim -> on_exit"]);
        let to = |end: &str| tu.indirect.flows.iter().any(|f| f.to.ends_with(end));
        assert!(to("@iter"));
        assert!(!to("@it"));
    }

    #[test]
    fn atomic_function_pointers() {
        let (_, edges) = resolved(
            "atomic",
            r#"
#include <atomic>
typedef void (*Fn)();
void a() {}
void b() {}
void c() {}
void d() {}
void e() {}
void z() {}
std::atomic<Fn> s, x, w, g;
std::atomic<int> n;
void set_s() { s.store(a); }
void call_s() { Fn f = s.load(); f(); }
void swap_x() { Fn old = x.exchange(b); old(); }
void call_x() { Fn f = x.load(); f(); }
void cas_w() { Fn expected = nullptr; w.compare_exchange_weak(expected, c); }
void call_w() { Fn f = w.load(); f(); }
void set_g() { g.store(e); }
void cas_g() { Fn expected = nullptr; g.compare_exchange_strong(expected, d); expected(); }
void ints() { Fn f = z; n.store(n.load() + n.exchange(2)); f(); }
"#,
        );
        assert_eq!(
            edges,
            [
                "call_s -> a",
                "call_w -> c",
                "call_x -> b",
                "cas_g -> d",
                "cas_g -> e",
                "ints -> z",
                "swap_x -> b",
            ]
        );
    }

    #[test]
    fn fresh_heap_objects_keep_their_own_fields() {
        let (_, edges) = resolved(
            "fresh",
            r#"
#include <cstdlib>
#include <memory>
typedef void (*Fn)();
void f1() {}
void f2() {}
void f3() {}
void f4() {}
void f5() {}
void f6() {}
void f7() {}
void f8() {}
void g1() {}
void g2() {}
struct R { Fn fp; };
struct S { Fn fp; };
void use_new() {
  R* p = new R{f1};
  R* q = new R{f2};
  p->fp();
  delete q;
  delete p;
}
void use_malloc() {
  R* p = (R*)malloc(sizeof(R));
  R* q = (R*)malloc(sizeof(R));
  p->fp = f3;
  q->fp = f4;
  free(q);
  p->fp();
  free(p);
}
void use_make() {
  auto u = std::make_unique<R>(f5);
  auto v = std::make_shared<R>(f6);
  u->fp();
}
void use_get() {
  std::unique_ptr<R> s = std::make_unique<R>();
  auto t = std::make_unique<R>();
  s->fp = f7;
  t->fp = f8;
  s.get()->fp();
}
void reassign() {
  S* p = new S{g1};
  S* q = p;
  p = new S{g2};
  q->fp();
}
"#,
        );
        assert_eq!(
            edges,
            [
                "reassign -> g1",
                "use_get -> f7",
                "use_make -> f5",
                "use_malloc -> f3",
                "use_new -> f1",
            ]
        );
    }

    #[test]
    fn functions_written_as_template_arguments() {
        let (_, edges) = resolved(
            "nttp",
            r#"
#include <memory>
struct B {
  void f(int*) {}
  void g(int*) {}
  void h(int*) {}
};
void free_a(B*, int*) {}
void free_b(B*, int*) {}
template <typename T, typename Owner, void (Owner::*Fn)(T*)>
struct ManagedPtr {
  Owner* owner_;
  T* ptr_;
  void Free() { (owner_->*Fn)(ptr_); }
};
template <typename T, typename Owner, auto Fn>
struct Cleanup {
  Cleanup(Owner* o, T* p) : owner_(o), ptr_(p) {}
  Owner* owner_;
  T* ptr_;
  void Free() { Fn(owner_, ptr_); }
};
using P = ManagedPtr<int, B, &B::f>;
std::unique_ptr<ManagedPtr<int, B, &B::g>> nested;
typedef Cleanup<int, B, free_a> C;
Cleanup<int, B, &free_b> made(nullptr, nullptr);
void take(B* b) { (b->*(&B::h))(nullptr); }
"#,
        );
        assert_eq!(
            edges,
            [
                "Cleanup::Free -> free_a",
                "Cleanup::Free -> free_b",
                "ManagedPtr::Free -> B::f",
                "ManagedPtr::Free -> B::g",
                "take -> B::h",
            ]
        );
    }

    #[test]
    fn periods() {
        let t = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(
            period_ms(
                "sleep_for",
                &t(&["std", "::", "chrono", "::", "milliseconds", "(", "10", ")"])
            ),
            Some(10)
        );
        assert_eq!(period_ms("sleep_for", &t(&["2s"])), Some(2000));
        assert_eq!(period_ms("sleep_for", &t(&["d"])), None);
        assert_eq!(period_ms("sleep", &t(&["5"])), Some(5000));
        assert_eq!(period_ms("usleep", &t(&["250000"])), Some(250));
        assert_eq!(period_label(10), "10ms");
        assert_eq!(period_label(120_000), "2분");
    }
}
