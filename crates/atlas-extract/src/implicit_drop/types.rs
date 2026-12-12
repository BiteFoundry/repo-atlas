use super::*;

/// Parsed concrete owned type path from a MIR type string (top-level generics stripped).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MirTypePath {
    pub(crate) segments: Vec<String>,
}

pub(super) fn is_primitive(ty: &str) -> bool {
    matches!(
        ty,
        "bool"
            | "char"
            | "str"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "u128"
            | "usize"
            | "i8"
            | "i16"
            | "i32"
            | "i64"
            | "i128"
            | "isize"
            | "f32"
            | "f64"
    )
}

/// Parses a MIR type string into its concrete owned path and optional top-level generic arguments
/// (rejecting references, pointers, tuples, arrays/slices, `dyn`, `impl`, `fn`, closures,
/// primitives, and `!`).
pub(crate) fn parse_mir_type_base_and_args(raw: &str) -> Option<(MirTypePath, Vec<&str>)> {
    let s = raw.trim();
    if s.is_empty()
        || s == "!"
        || s.starts_with(['&', '*', '(', '[', '{', '<'])
        || ["dyn ", "impl ", "fn(", "unsafe ", "extern ", "for<"]
            .iter()
            .any(|p| s.starts_with(p))
    {
        return None;
    }
    let (base, args) = type_arguments(s)?;
    let mut segments = Vec::new();
    for seg in base.split("::") {
        let seg = seg.trim();
        let seg = seg.strip_prefix("r#").unwrap_or(seg);
        if seg.is_empty()
            || !seg.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            || seg.starts_with(|c: char| c.is_ascii_digit())
        {
            return None;
        }
        segments.push(seg.to_string());
    }
    if segments.is_empty() {
        return None;
    }
    if segments.len() == 1 && is_primitive(&segments[0]) {
        return None;
    }
    Some((MirTypePath { segments }, args))
}

fn type_arguments(s: &str) -> Option<(&str, Vec<&str>)> {
    // Parse optional trailing `<...>` generic arguments at the top level.
    if let Some(open) = s.find('<') {
        // Verify matching `>` reaches the very end of `s`.
        let bytes = s.as_bytes();
        let mut depth: i32 = 0;
        let mut end = None;
        let mut i = open;
        while i < bytes.len() {
            if bytes[i] == b'-' && bytes.get(i + 1) == Some(&b'>') {
                i += 2;
                continue;
            }
            match bytes[i] {
                b'<' => depth += 1,
                b'>' => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(i);
                        break;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        let close = end?;
        if !s[close + 1..].trim().is_empty() {
            return None;
        }
        let args = split_top_level_commas(&s[open + 1..close]);
        Some((s[..open].trim(), args))
    } else {
        Some((s, Vec::new()))
    }
}

/// Parses a MIR type string into a concrete owned path (rejecting references, pointers, tuples,
/// arrays/slices, `dyn`, `impl`, `fn`, closures, primitives, and `!`).
#[cfg(test)]
pub(super) fn parse_concrete_mir_type(raw: &str) -> Option<MirTypePath> {
    parse_mir_type_base_and_args(raw).map(|(p, _)| p)
}

/// Whether `symbol` is `core::ops::drop::Drop` or `std::ops::drop::Drop` (never a workspace trait).
pub(super) fn is_std_drop_trait(symbol: &str, members: &HashSet<&str>) -> bool {
    let Some(sym) = Symbol::parse(symbol) else {
        return false;
    };
    if members.contains(sym.package.as_str()) {
        return false;
    }
    matches!(sym.package.as_str(), "core" | "std")
        && sym.descriptors.last() == Some(&Desc::Type("Drop".into()))
}

/// First non-lifetime, non-const-usize generic argument from a parsed MIR type argument list.
pub(super) fn first_mir_type_arg<'a>(args: &[&'a str]) -> Option<&'a str> {
    args.iter()
        .copied()
        .find(|a| !a.starts_with('\'') && parse_mir_const_usize(a).is_none())
}

/// Whether `segments` names a std/core/alloc wrapper that unconditionally drops its first type arg.
pub(super) fn is_always_owning_std_mir_path(segments: &[String]) -> bool {
    let segs: Vec<&str> = segments.iter().map(String::as_str).collect();
    matches!(
        segs.as_slice(),
        ["std" | "alloc", "boxed", "Box"]
            | ["std" | "core", "pin", "Pin"]
            | ["std" | "core", "cell", "RefCell" | "Cell"]
            | ["std", "sync", "Mutex" | "RwLock"]
            | ["std", "sync", "poison", "mutex", "Mutex"]
            | ["std", "sync", "poison", "rwlock", "RwLock"]
    )
}

/// Whether SCIP `symbol` is an external std/core/alloc always-owning wrapper (never a workspace type).
pub(super) fn is_always_owning_std_scip_symbol(symbol: &str, members: &HashSet<String>) -> bool {
    let Some(sym) = Symbol::parse(symbol) else {
        return false;
    };
    if members.contains(sym.package.as_str()) {
        return false;
    }
    let (Some(Desc::Namespace(ns)), Some(Desc::Type(ty))) =
        (sym.descriptors.first(), sym.descriptors.last())
    else {
        return false;
    };
    matches!(
        (sym.package.as_str(), ns.as_str(), ty.as_str()),
        ("alloc" | "std", "boxed", "Box")
            | ("core" | "std", "pin", "Pin")
            | ("core" | "std", "cell", "RefCell" | "Cell")
            | ("std", "sync", "Mutex" | "RwLock")
    )
}
