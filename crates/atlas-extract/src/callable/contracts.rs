use super::*;

const SPAWN_CRATES: [&str; 7] = [
    "tokio",
    "std",
    "async-std",
    "smol",
    "rayon",
    "rayon-core",
    "actix-rt",
];
const SPAWN_NAMES: [&str; 4] = ["spawn", "spawn_blocking", "spawn_local", "spawn_fifo"];

pub(super) fn call_arg_to_param(method: bool, callee_has_self: bool, arg_idx: usize) -> usize {
    if method && callee_has_self {
        arg_idx + 1
    } else {
        arg_idx
    }
}

pub(super) fn is_direct_spawn_symbol(raw: &str, sym: &Symbol, arg_idx: Option<usize>) -> bool {
    if !SPAWN_CRATES.contains(&sym.package.as_str()) {
        return false;
    }
    let Some(name) = sym.method() else {
        return false;
    };
    if sym.package == "std" && raw.contains("thread/") && name == "spawn_scoped" {
        return arg_idx.is_none_or(|i| i == 1);
    }
    if SPAWN_NAMES.contains(&name) && !raw.contains("process/") {
        return true;
    }
    matches!(sym.package.as_str(), "rayon" | "rayon-core")
        && name == "join"
        && arg_idx.is_none_or(|i| i <= 1)
}

pub(super) fn is_direct_spawn_call(ctx: &Ctx<'_>, doc: usize, at: Pos) -> bool {
    let Some(raw) = ctx.symbol_at(doc, at) else {
        return false;
    };
    let Some(sym) = Symbol::parse(raw) else {
        return false;
    };
    is_direct_spawn_symbol(raw, &sym, None)
}

/// External / std symbols that NEVER execute a callable passed as an argument (value sinks,
/// opaque hints, identity/wrapper constructors, container insertions).
fn is_non_executing_symbol(raw: &str, sym: &Symbol) -> bool {
    let pkg = sym.package.as_str();
    let method = sym.method().unwrap_or("");
    if matches!(pkg, "core" | "std" | "alloc") {
        if matches!(
            method,
            "black_box"
                | "identity"
                | "drop"
                | "forget"
                | "size_of_val"
                | "align_of_val"
                | "type_name_of_val"
                | "addr_of"
                | "addr_of_mut"
                | "fn_addr_eq"
                | "transmute"
                | "transmute_copy"
                | "replace"
                | "swap"
                | "take"
                | "write"
                | "eq"
        ) {
            return true;
        }
        if matches!(method, "new" | "new_unchecked" | "pin" | "leak")
            && [
                "Box",
                "Arc",
                "Rc",
                "Pin",
                "ManuallyDrop",
                "MaybeUninit",
                "NonNull",
                "UnsafeCell",
                "Cell",
                "RefCell",
                "Mutex",
                "RwLock",
            ]
            .iter()
            .any(|t| raw.contains(t))
        {
            return true;
        }
        if raw.contains("AssertUnwindSafe")
            || raw.ends_with("Option#Some#")
            || raw.ends_with("Result#Ok#")
            || raw.ends_with("Result#Err#")
        {
            return true;
        }
    }
    false
}

/// Whether `call_at` is a transparent passthrough / wrapper call whose `returned_arg` flows into
/// its return value (e.g. `black_box(x)`, `Box::new(x)`, `Some(x)`, `AssertUnwindSafe(x)`, or a
/// workspace passthrough function `fn id<F>(f: F) -> F { f }`).
pub(super) fn passthrough_call_arg(
    ctx: &Ctx<'_>,
    doc: usize,
    syn: &Syntax,
    at: Pos,
    passthrough_params: &impl Fn(usize) -> Option<usize>,
) -> Option<usize> {
    if let Some(raw) = ctx.symbol_at(doc, at) {
        if let Some(callee) = ctx.resolve(raw, doc, at) {
            return passthrough_params(callee);
        }
        return wrapper_argument(raw, syn, at);
    }
    // Fallback when SCIP has no symbol for a std wrapper in a synthetic test.
    let call = call_at(syn, at)?;
    let qual = call.qual.as_ref().map(|q| q.name.as_str());
    match (qual, call.name.as_str()) {
        (Some("Arc" | "Rc"), "clone") => Some(0),
        (_, "black_box" | "identity" | "Some" | "Ok" | "AssertUnwindSafe") => Some(0),
        (
            Some(
                "Box" | "Arc" | "Rc" | "Pin" | "ManuallyDrop" | "Cell" | "RefCell" | "Mutex"
                | "RwLock",
            ),
            "new" | "pin" | "leak",
        ) => Some(0),
        _ => None,
    }
}

fn wrapper_argument(raw: &str, syn: &Syntax, at: Pos) -> Option<usize> {
    if let Some(sym) = Symbol::parse(raw) {
        let pkg = sym.package.as_str();
        let method = sym.method().unwrap_or("");
        if matches!(pkg, "core" | "std" | "alloc") {
            if method == "clone"
                && call_at(syn, at)
                    .and_then(|c| c.qual.as_ref())
                    .is_some_and(|q| matches!(q.name.as_str(), "Arc" | "Rc"))
            {
                return Some(0);
            }
            if matches!(method, "black_box" | "identity") {
                return Some(0);
            }
            if matches!(method, "new" | "new_unchecked" | "pin" | "leak")
                && [
                    "Box",
                    "Arc",
                    "Rc",
                    "Pin",
                    "ManuallyDrop",
                    "Cell",
                    "RefCell",
                    "Mutex",
                    "RwLock",
                ]
                .iter()
                .any(|t| raw.contains(t))
            {
                return Some(0);
            }
            if raw.contains("AssertUnwindSafe")
                || raw.ends_with("Option#Some#")
                || raw.ends_with("Result#Ok#")
            {
                return Some(0);
            }
        }
    }
    None
}

pub(super) fn is_passthrough_method(name: &str) -> bool {
    matches!(
        name,
        "clone"
            | "as_ref"
            | "as_mut"
            | "deref"
            | "deref_mut"
            | "as_deref"
            | "as_deref_mut"
            | "unwrap"
            | "expect"
            | "lock"
            | "read"
            | "write"
            | "borrow"
            | "borrow_mut"
            | "into_inner"
            | "get_mut"
            | "take"
            | "cloned"
            | "copied"
            | "ok"
            | "iter"
            | "into_iter"
            | "iter_mut"
    )
}

/// Known standard-library / common ecosystem APIs that execute their callable argument at
/// `arg_idx`. Used both alongside SCIP signature checks and when synthetic unit tests omit std
/// SCIP signatures.
pub(super) fn is_known_exec_api_name(name: &str, method: bool, arg_idx: usize) -> bool {
    if method {
        return method_executes_arg(name, arg_idx);
    }
    match name {
        "spawn" | "spawn_blocking" | "spawn_local" | "spawn_fifo" | "scope" | "scope_fifo"
        | "in_place_scope" | "catch_unwind" | "set_hook" | "update_hook" | "from_fn"
        | "repeat_with" | "poll_fn" | "block_on" => arg_idx == 0,
        "successors" => arg_idx == 1,
        "join" | "try_join" => arg_idx <= 1,
        _ => false,
    }
}

fn method_executes_arg(name: &str, arg_idx: usize) -> bool {
    match name {
        // Arg 0 is the callback
        "any"
        | "all"
        | "find"
        | "find_map"
        | "try_find"
        | "position"
        | "rposition"
        | "map"
        | "map_err"
        | "map_while"
        | "filter"
        | "filter_map"
        | "flat_map"
        | "for_each"
        | "try_for_each"
        | "reduce"
        | "try_reduce"
        | "inspect"
        | "inspect_err"
        | "take_while"
        | "skip_while"
        | "partition"
        | "partition_in_place"
        | "max_by"
        | "max_by_key"
        | "min_by"
        | "min_by_key"
        | "is_sorted_by"
        | "is_sorted_by_key"
        | "dedup_by"
        | "dedup_by_key"
        | "and_then"
        | "or_else"
        | "unwrap_or_else"
        | "ok_or_else"
        | "is_some_and"
        | "is_none_or"
        | "is_ok_and"
        | "is_err_and"
        | "get_or_insert_with"
        | "then"
        | "then_with"
        | "retain"
        | "retain_mut"
        | "sort_by"
        | "sort_by_key"
        | "sort_by_cached_key"
        | "sort_unstable_by"
        | "sort_unstable_by_key"
        | "binary_search_by"
        | "partition_point"
        | "chunk_by"
        | "chunk_by_mut"
        | "split"
        | "split_mut"
        | "rsplit"
        | "rsplit_mut"
        | "split_inclusive"
        | "split_inclusive_mut"
        | "trim_matches"
        | "trim_start_matches"
        | "trim_end_matches"
        | "matches"
        | "rmatches"
        | "match_indices"
        | "rmatch_indices"
        | "extract_if"
        | "drain_filter"
        | "fill_with"
        | "or_insert_with"
        | "or_insert_with_key"
        | "and_modify"
        | "call_once"
        | "call_once_force"
        | "get_or_init"
        | "get_or_try_init"
        | "with"
        | "try_with"
        | "with_borrow"
        | "with_borrow_mut"
        | "update"
        | "spawn"
        | "spawn_blocking"
        | "spawn_local"
        | "block_on"
        | "configure" => arg_idx == 0,
        "spawn_scoped" => arg_idx == 1,
        // Arg 1 is the callback
        "fold"
        | "try_fold"
        | "rfold"
        | "try_rfold"
        | "scan"
        | "map_or"
        | "map_or_default"
        | "zip_with"
        | "cmp_by"
        | "partial_cmp_by"
        | "eq_by"
        | "select_nth_unstable_by"
        | "select_nth_unstable_by_key"
        | "binary_search_by_key"
        | "splitn"
        | "rsplitn"
        | "resize_with" => arg_idx == 1,
        // Both args 0 and 1 are callbacks
        "map_or_else" => arg_idx <= 1,
        _ => false,
    }
}

/// Callback positions at dependency boundaries with no signature in the workspace index.
/// The crate and descriptor identify the API even when unrelated functions share its name.
pub(super) fn dependency_callback(package: &str, raw: &str, arg: usize) -> bool {
    let descriptor = raw.splitn(5, ' ').nth(4);
    matches!(
        (package, descriptor, arg),
        (
            "actix-web",
            Some(
                "app/impl#[`App<T>`]configure()."
                    | "scope/impl#[`Scope<T>`]configure()."
                    | "server/impl#[`HttpServer<F, I, S, B>`]new()."
            ),
            0
        ) | (
            "cpal",
            Some("traits/DeviceTrait#build_input_stream()."),
            1 | 2
        ) | (
            "ratatui-core",
            Some("terminal/render/impl#[`Terminal<B>`]draw()."),
            0
        ) | (
            "rodio",
            Some("stream/impl#[`DeviceSinkBuilder<E>`]with_error_callback()."),
            0
        ) | (
            "windows",
            Some("Win32/UI/WindowsAndMessaging/EnumWindows()."),
            0
        )
    )
}

fn is_core_iterator_symbol(sym: &Symbol) -> bool {
    sym.package == "core"
        && (sym.owner_type() == Some("Iterator")
            || sym.impl_of().is_some_and(|(_, tr)| tr == Some("Iterator")))
}

fn is_lazy_iterator_adapter_name(name: &str) -> bool {
    matches!(
        name,
        "map"
            | "map_while"
            | "filter"
            | "filter_map"
            | "flat_map"
            | "inspect"
            | "take_while"
            | "skip_while"
            | "scan"
    )
}

fn is_passthrough_iterator_adapter_name(name: &str) -> bool {
    is_lazy_iterator_adapter_name(name)
        || matches!(
            name,
            "enumerate"
                | "peekable"
                | "skip"
                | "take"
                | "step_by"
                | "chain"
                | "zip"
                | "rev"
                | "cloned"
                | "copied"
                | "fuse"
                | "cycle"
                | "flatten"
                | "by_ref"
        )
}

/// Collects `core::iter::Iterator` lazy adapter calls whose result chain is proven discarded
/// (`expr;`, `let _ = expr;`, or `let x = expr;` where `x` is never referenced afterwards).
pub(super) fn discarded_lazy_calls(ctx: &Ctx<'_>, doc: usize, syn: &Syntax) -> HashSet<Pos> {
    if syn.callable.discarded_method_roots.is_empty() {
        return HashSet::new();
    }
    let referenced_locals: HashSet<&str> = ctx.ix.documents[doc]
        .local_occ
        .iter()
        .filter_map(|(_, sym, is_def)| (!is_def).then_some(&**sym))
        .collect();
    let mut out = HashSet::new();
    for &(root_at, bind_ident) in &syn.callable.discarded_method_roots {
        let discarded = match bind_ident {
            None => true,
            Some(id_pos) => {
                local_sym_at(ctx, doc, id_pos).is_some_and(|sym| !referenced_locals.contains(sym))
            }
        };
        if !discarded {
            continue;
        }
        let mut cur_at = Some(root_at);
        while let Some(at) = cur_at {
            let Some(sym) = ctx.symbol_at(doc, at).and_then(Symbol::parse) else {
                break;
            };
            let Some(name) = sym.method() else {
                break;
            };
            if !is_core_iterator_symbol(&sym) || !is_passthrough_iterator_adapter_name(name) {
                break;
            }
            if is_lazy_iterator_adapter_name(name) {
                out.insert(at);
            }
            cur_at = match call_at(syn, at).and_then(|c| c.recv.as_ref()) {
                Some(crate::syntax::Shape::MethodCall(_, _, prev_at)) => Some(*prev_at),
                _ => None,
            };
        }
    }
    out
}

pub(super) enum ArgExec {
    None,
    Confirmed { spawn: bool },
    Inferred(String),
}

/// Returns `"callback <package>::<method>"` when `raw` is a non-workspace, non-std function or
/// method symbol that is not known to be non-executing.
pub(super) fn external_inferred_callback_via(raw: &str, members: &HashSet<&str>) -> Option<String> {
    let package = package_of(raw)?;
    if members.contains(package) || matches!(package, "core" | "std" | "alloc") {
        return None;
    }
    let sym = Symbol::parse(raw)?;
    if is_non_executing_symbol(raw, &sym) {
        return None;
    }
    let method = sym.method()?;
    Some(format!("callback {}::{method}", sym.package))
}

/// Checks whether an external (non-workspace) call at `(doc, at)` executes argument `arg_idx`.
/// When `inferred_members` is `Some`, non-std external calls outside `inferred_members` that match
/// no confirmed rule return [`ArgExec::Inferred`].
fn external_call_executes_arg(
    d: DocRef<'_>,
    at: Pos,
    method: bool,
    arg_idx: usize,
    discarded_lazy: &HashSet<Pos>,
    inferred_members: Option<&HashSet<&str>>,
) -> ArgExec {
    let DocRef { ctx, doc, syn } = d;
    if let Some(raw) = ctx.symbol_at(doc, at) {
        if let Some(exec) = symbol_arg_execution(raw, method, arg_idx, discarded_lazy.contains(&at))
        {
            return exec;
        }
        if let Some(sig) = ctx.ix.symbols.get(raw).and_then(|info| info.sig.as_deref())
            && sig_param_is_callable(sig, method, arg_idx)
        {
            return ArgExec::Confirmed { spawn: false };
        }
        if let Some(members) = inferred_members
            && let Some(via) = external_inferred_callback_via(raw, members)
        {
            return ArgExec::Inferred(via);
        }
        return ArgExec::None;
    }
    // No SCIP symbol at call head (e.g. synthetic test without std symbol entries): fall back to
    // known std executing method/function names, while respecting non-executing wrappers.
    let Some(call) = call_at(syn, at) else {
        return ArgExec::None;
    };
    if matches!(
        call.name.as_str(),
        "black_box" | "identity" | "drop" | "forget" | "Some" | "Ok" | "Err" | "AssertUnwindSafe"
    ) {
        return ArgExec::None;
    }
    if SPAWN_NAMES.contains(&call.name.as_str()) {
        return ArgExec::Confirmed { spawn: true };
    }
    if is_known_exec_api_name(&call.name, method, arg_idx) {
        return ArgExec::Confirmed { spawn: false };
    }
    ArgExec::None
}

fn symbol_arg_execution(
    raw: &str,
    method: bool,
    arg_idx: usize,
    discarded: bool,
) -> Option<ArgExec> {
    let sym = Symbol::parse(raw)?;
    if is_non_executing_symbol(raw, &sym) {
        return Some(ArgExec::None);
    }
    if is_direct_spawn_symbol(raw, &sym, Some(arg_idx)) {
        return Some(ArgExec::Confirmed { spawn: true });
    }
    if dependency_callback(sym.package.as_str(), raw, arg_idx) {
        return Some(ArgExec::Confirmed { spawn: false });
    }
    if matches!(
        sym.package.as_str(),
        "core"
            | "std"
            | "alloc"
            | "tokio"
            | "rayon"
            | "rayon-core"
            | "futures"
            | "futures-util"
            | "itertools"
    ) && let Some(name) = sym.method()
        && is_known_exec_api_name(name, method, arg_idx)
    {
        if method
            && is_core_iterator_symbol(&sym)
            && is_lazy_iterator_adapter_name(name)
            && discarded
        {
            return Some(ArgExec::None);
        }
        return Some(ArgExec::Confirmed { spawn: false });
    }
    None
}

/// Checks whether a macro call site `(doc, callee_at)` executes any callable argument.
pub(super) fn macro_callee_executes(
    ctx: &Ctx<'_>,
    doc: usize,
    callee_at: Pos,
    impls: &crate::TraitImpls<'_>,
    ws: &WorkspaceParamSummary<'_>,
) -> (bool, bool) {
    let Some(raw) = ctx.symbol_at(doc, callee_at) else {
        return (false, false);
    };
    if let Some(callee) = ctx.resolve(raw, doc, callee_at) {
        let exec = ws.exec_params.get(&callee).is_some_and(|s| !s.is_empty());
        return (exec, false);
    }
    if ctx.ix.is_trait_method(raw)
        && let Some(sym) = Symbol::parse(raw)
        && let Some(key) = trait_key(raw, &sym)
    {
        if ws
            .trait_exec_params
            .get(&key)
            .is_some_and(|s| !s.is_empty())
        {
            return (true, false);
        }
        if let Some(list) = impls.get(&key)
            && list
                .iter()
                .any(|imp| ws.exec_params.get(imp).is_some_and(|s| !s.is_empty()))
        {
            return (true, false);
        }
    }
    external_macro_executes(ctx, raw)
}

fn external_macro_executes(ctx: &Ctx<'_>, raw: &str) -> (bool, bool) {
    if let Some(sym) = Symbol::parse(raw) {
        if is_non_executing_symbol(raw, &sym) {
            return (false, false);
        }
        if is_direct_spawn_symbol(raw, &sym, None) {
            return (true, true);
        }
        if let Some(name) = sym.method() {
            // Check arg 0 or arg 1 for known std executing combinators inside macros.
            if (is_known_exec_api_name(name, true, 0)
                || is_known_exec_api_name(name, true, 1)
                || is_known_exec_api_name(name, false, 0))
                && matches!(
                    sym.package.as_str(),
                    "core"
                        | "std"
                        | "alloc"
                        | "tokio"
                        | "rayon"
                        | "futures"
                        | "futures-util"
                        | "itertools"
                )
            {
                return (true, false);
            }
        }
    }
    if let Some(sig) = ctx.ix.symbols.get(raw).and_then(|i| i.sig.as_deref()) {
        for idx in 0..4 {
            if sig_param_is_callable(sig, true, idx) || sig_param_is_callable(sig, false, idx) {
                return (true, false);
            }
        }
    }
    (false, false)
}

/// Checks whether a call `ca` at `(doc, ca.at)` executes argument `arg_idx`.
pub(super) fn call_executes_arg(
    d: DocRef<'_>,
    found: &adapters::Found,
    ws: &WorkspaceParamSummary<'_>,
    discarded_lazy: &HashSet<Pos>,
    ca: &CallArgs,
    arg_idx: usize,
    inferred_members: Option<&HashSet<&str>>,
) -> ArgExec {
    let DocRef { ctx, doc, syn } = d;
    // 1. Spawn range already established by adapters (direct spawn or spawn wrapper).
    if let Some(call) = call_at(syn, ca.at)
        && let Some(arg_range) = call.args.get(arg_idx)
        && found.spawn[doc]
            .iter()
            .any(|sr| sr.start <= arg_range.start && arg_range.end <= sr.end)
    {
        return ArgExec::Confirmed { spawn: true };
    }

    if let Some(raw) = ctx.symbol_at(doc, ca.at) {
        // 2. Workspace function call.
        if let Some(callee) = ctx.resolve(raw, doc, ca.at) {
            let p_idx = call_arg_to_param(ca.method, ws.has_self[callee], arg_idx);
            let exec = ws
                .exec_params
                .get(&callee)
                .is_some_and(|ps| ps.contains(&p_idx));
            if exec {
                return ArgExec::Confirmed { spawn: false };
            }
            // Fall through only if `raw` is a workspace trait method (defaulted trait method
            // whose overriding impls may execute the parameter).
            if !ctx.ix.is_trait_method(raw) {
                return ArgExec::None;
            }
        }
        // 3. Workspace trait method call.
        if ctx.ix.is_trait_method(raw)
            && let Some(sym) = Symbol::parse(raw)
            && let Some(key) = trait_key(raw, &sym)
        {
            if let Some(ps) = ws.trait_exec_params.get(&key) {
                let p_idx = call_arg_to_param(ca.method, true, arg_idx);
                if ps.contains(&p_idx) || (!ca.method && ps.contains(&arg_idx)) {
                    return ArgExec::Confirmed { spawn: false };
                }
            }
            if let Some(sig) = ctx.ix.symbols.get(raw).and_then(|i| i.sig.as_deref())
                && sig_param_is_callable(sig, ca.method, arg_idx)
            {
                return ArgExec::Confirmed { spawn: false };
            }
            return ArgExec::None;
        }
    }

    // 4. External / std call.
    external_call_executes_arg(
        d,
        ca.at,
        ca.method,
        arg_idx,
        discarded_lazy,
        inferred_members,
    )
}
