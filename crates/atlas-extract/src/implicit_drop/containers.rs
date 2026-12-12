use super::*;

/// Returns true if `path` names `std::vec::Vec`, `alloc::vec::Vec`, or `Vec`.
fn is_std_vec_base_path(path: &str) -> bool {
    let base = mir_turbofish(path).0;
    matches!(base, "Vec" | "std::vec::Vec" | "alloc::vec::Vec")
}

/// Parses a `Vec<Elem>` (or `Vec<Elem, Alloc>`) MIR type string, returning `Elem`.
pub(super) fn parse_vec_elem_type(raw: &str) -> Option<&str> {
    let (base, args) = parse_mir_type_base_and_args(raw)?;
    let is_vec = matches!(
        base.segments
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .as_slice(),
        ["Vec"] | ["std", "vec", "Vec"] | ["alloc", "vec", "Vec"]
    );
    if !is_vec {
        return None;
    }
    let type_args: Vec<&str> = args.into_iter().filter(|a| !a.starts_with('\'')).collect();
    if type_args.is_empty() || type_args.len() > 2 {
        return None;
    }
    Some(type_args[0])
}

/// Parses a `&mut std::vec::Vec<Elem>` MIR local type, returning `Elem`.
pub(super) fn parse_mut_ref_vec_elem(raw: &str) -> Option<&str> {
    let rest = raw.trim().strip_prefix("&mut ")?.trim();
    parse_vec_elem_type(rest)
}

/// Classifies a MIR call returning a `Vec<T>`:
/// - `Some(true)` if MIR proves the constructed `Vec` has at least one live element (`N > 0`)
/// - `Some(false)` if MIR proves the constructed `Vec` is empty (`N == 0`, `new`, `with_capacity`, `default`)
/// - `None` for any other call (treated conservatively as not proven live).
pub(super) fn classify_vec_ctor_call(
    call: &MirCall,
    locals: &HashMap<u32, String>,
) -> Option<bool> {
    let callee = call.callee;
    // 1. `vec![a, b, ...]` in Rust 1.99+: `std::boxed::box_assume_init_into_vec_unsafe::<T, N>(...)`.
    if matches!(
        call.base,
        "std::boxed::box_assume_init_into_vec_unsafe"
            | "alloc::boxed::box_assume_init_into_vec_unsafe"
            | "box_assume_init_into_vec_unsafe"
    ) {
        let count = call
            .generics
            .as_ref()
            .and_then(|t| t.last())
            .and_then(|n| parse_mir_const_usize(n))?;
        return Some(count > 0);
    }

    // 2. `vec![elem; N]`: `std::vec::from_elem::<T>(val, const N_usize)`.
    if matches!(
        call.base,
        "std::vec::from_elem" | "alloc::vec::from_elem" | "from_elem"
    ) {
        let count = call.args.get(1).and_then(|a| parse_mir_const_usize(a))?;
        return Some(count > 0);
    }

    // 3. `Vec::new` / `Vec::with_capacity` / `new_in` / `with_capacity_in`.
    if let Some((ty_part, method)) = split_last_mir_segment(callee)
        && is_std_vec_base_path(ty_part)
        && matches!(
            method,
            "new" | "with_capacity" | "new_in" | "with_capacity_in"
        )
    {
        return Some(false);
    }

    classify_vec_conversion(callee).or_else(|| classify_slice_into_vec(call, locals))
}

fn classify_vec_conversion(callee: &str) -> Option<bool> {
    // 4. `<Vec<T> as From<[T; N]>>::from(...)` and `<Vec<T> as Default>::default()`.
    if let Some((qself_part, method)) = split_last_mir_segment(callee)
        && let Some(inner) = qself_part
            .strip_prefix('<')
            .and_then(|r| r.strip_suffix('>'))
        && let Some((self_ty, trait_ty)) = inner.split_once(" as ")
        && parse_vec_elem_type(self_ty.trim()).is_some()
    {
        if method == "default"
            && matches!(
                trait_ty.trim(),
                "Default" | "std::default::Default" | "core::default::Default"
            )
        {
            return Some(false);
        }
        if method == "from"
            && let Some((tr_base, tr_args)) = parse_mir_type_base_and_args(trait_ty.trim())
            && matches!(
                tr_base
                    .segments
                    .iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>()
                    .as_slice(),
                ["From"] | ["std", "convert", "From"] | ["core", "convert", "From"]
            )
            && let Some(arr_ty) = tr_args.first()
            && let Some(n) = parse_mir_array_len(arr_ty)
        {
            return Some(n > 0);
        }
    }

    None
}

fn classify_slice_into_vec(call: &MirCall, locals: &HashMap<u32, String>) -> Option<bool> {
    let callee = call.callee;
    // 5. `std::slice::<impl [T]>::into_vec(box_arr)` when input local is `Box<[T; N]>`.
    if callee.ends_with("::into_vec")
        && callee.contains("slice::")
        && let Some(arg0) = call.args.first()
        && let Some(arg_id) = parse_copy_or_move_local(arg0)
        && let Some(arg_ty) = locals.get(&arg_id)
        && let Some((box_base, box_args)) = parse_mir_type_base_and_args(arg_ty)
        && matches!(
            box_base
                .segments
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .as_slice(),
            ["Box"] | ["std", "boxed", "Box"] | ["alloc", "boxed", "Box"]
        )
        && let Some(arr_ty) = box_args.first()
        && let Some(n) = parse_mir_array_len(arr_ty)
    {
        return Some(n > 0);
    }

    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum VecMutOp {
    /// Appends or inserts a live element into the `Vec` on normal return.
    Insert,
    /// Capacity-only operation that preserves whether live elements exist.
    Preserve,
    /// Removes elements or runs an unknown `&mut Vec` mutator; conservatively clears proven liveness.
    ClearOrUnknown,
}

pub(super) fn classify_vec_mut_callee(callee: &str) -> VecMutOp {
    if let Some((ty_part, method)) = split_last_mir_segment(callee)
        && is_std_vec_base_path(ty_part)
    {
        return match method {
            "push" | "push_within_capacity" | "insert" => VecMutOp::Insert,
            "reserve" | "reserve_exact" | "try_reserve" | "try_reserve_exact" | "shrink_to_fit"
            | "shrink_to" => VecMutOp::Preserve,
            _ => VecMutOp::ClearOrUnknown,
        };
    }
    VecMutOp::ClearOrUnknown
}

/// Returns true for infallible `Vec` methods that never allocate, never invoke `Drop`, and never
/// panic, so unoptimized MIR's conservative `unwind:` cleanup edge cannot actually fire.
pub(super) fn is_infallible_vec_method(callee: &str) -> bool {
    split_last_mir_segment(callee).is_some_and(|(ty_part, method)| {
        is_std_vec_base_path(ty_part) && matches!(method, "pop" | "len" | "is_empty" | "capacity")
    })
}

fn is_std_option_base_path(path: &str) -> bool {
    let base = mir_turbofish(path).0;
    matches!(
        base,
        "Option" | "std::option::Option" | "core::option::Option"
    )
}

fn is_std_result_base_path(path: &str) -> bool {
    let base = mir_turbofish(path).0;
    matches!(
        base,
        "Result" | "std::result::Result" | "core::result::Result"
    )
}

#[derive(Debug, Clone)]
pub(super) enum EnumWrapKind {
    Option(String),
    Result(String, String),
}

pub(super) fn parse_enum_wrap_type(raw: &str) -> Option<EnumWrapKind> {
    let (base, args) = parse_mir_type_base_and_args(raw)?;
    let segs: Vec<&str> = base.segments.iter().map(String::as_str).collect();
    let type_args: Vec<&str> = args
        .into_iter()
        .filter(|a| !a.starts_with('\'') && parse_mir_const_usize(a).is_none())
        .collect();
    match segs.as_slice() {
        ["Option"] | ["std" | "core", "option", "Option"] if type_args.len() == 1 => {
            Some(EnumWrapKind::Option(type_args[0].to_string()))
        }
        ["Result"] | ["std" | "core", "result", "Result"] if type_args.len() == 2 => Some(
            EnumWrapKind::Result(type_args[0].to_string(), type_args[1].to_string()),
        ),
        _ => None,
    }
}

pub(super) fn parse_mut_ref_enum_wrap(raw: &str) -> Option<EnumWrapKind> {
    let rest = raw.trim().strip_prefix("&mut ")?.trim();
    parse_enum_wrap_type(rest)
}

/// Bit 2 of `DropFlowState::enum_wraps`: marks an `Option`/`Result` local whose variant is
/// unknown (e.g. returned from a callee or extracted from a tuple) rather than provably `None`.
pub(super) const ENUM_UNKNOWN: u8 = 1 << 2;

/// Classifies an `Option`/`Result` variant constructor RHS into a known 2-bit liveness mask:
/// `Some(1)` = `Some`/`Ok`, `Some(2)` = `Err`, `Some(0)` = `None`, `None` = unrecognized.
pub(super) fn classify_enum_variant_ctor(rhs: &str, is_result: bool) -> Option<u8> {
    let s = rhs.trim();
    let s = s.strip_prefix("const ").unwrap_or(s).trim();
    let path = if let Some((open, close)) = find_param_parens(s) {
        if !s[close + 1..].trim().is_empty() {
            return None;
        }
        s[..open].trim()
    } else {
        s
    };
    let (ty_part, variant) = split_last_mir_segment(path)?;
    if !is_result && is_std_option_base_path(ty_part) {
        match variant {
            "Some" => Some(1),
            "None" => Some(0),
            _ => None,
        }
    } else if is_result && is_std_result_base_path(ty_part) {
        match variant {
            "Ok" => Some(1),
            "Err" => Some(2),
            _ => None,
        }
    } else {
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OptionMutOp {
    Take,
    Replace,
    InsertLive,
    ClearOrUnknown,
}

pub(super) fn classify_option_mut_callee(callee: &str) -> OptionMutOp {
    if let Some((ty_part, method)) = split_last_mir_segment(callee)
        && is_std_option_base_path(ty_part)
    {
        return match method {
            "take" => OptionMutOp::Take,
            "replace" => OptionMutOp::Replace,
            "insert" | "get_or_insert" => OptionMutOp::InsertLive,
            _ => OptionMutOp::ClearOrUnknown,
        };
    }
    OptionMutOp::ClearOrUnknown
}

pub(super) fn is_infallible_option_method(callee: &str) -> bool {
    split_last_mir_segment(callee).is_some_and(|(ty_part, method)| {
        is_std_option_base_path(ty_part)
            && matches!(method, "take" | "is_some" | "is_none" | "as_ref" | "as_mut")
    })
}
