use super::*;

/// Returns true if `line` takes the address of `_id` (`&_id`, `&mut _id`, `&raw const _id`, `&raw mut _id`).
pub(super) fn line_takes_addr_of_local(line: &str, out: &mut FxHashSet<u32>) {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'&' {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            // Skip optional `raw`, `const`, `mut` keywords.
            loop {
                let rem = &line[j..];
                if let Some(next) = rem
                    .strip_prefix("raw")
                    .or_else(|| rem.strip_prefix("const"))
                    .or_else(|| rem.strip_prefix("mut"))
                    && next.starts_with(|c: char| c.is_ascii_whitespace())
                {
                    j = line.len() - next.trim_start().len();
                } else {
                    break;
                }
            }
            if bytes.get(j) == Some(&b'_') {
                let start = j + 1;
                let mut end = start;
                while end < bytes.len() && bytes[end].is_ascii_digit() {
                    end += 1;
                }
                if end > start
                    && bytes
                        .get(end)
                        .is_none_or(|b| !b.is_ascii_alphanumeric() && *b != b'_')
                    && let Ok(id) = line[start..end].parse::<u32>()
                {
                    out.insert(id);
                }
            }
        }
        i += 1;
    }
}

/// Parses `copy _N` or `move _N`.
pub(super) fn parse_copy_or_move_local(expr: &str) -> Option<u32> {
    let e = expr.trim();
    let rest = e
        .strip_prefix("copy ")
        .or_else(|| e.strip_prefix("move "))?;
    parse_local_id(rest.trim())
}

/// Parses a MIR `usize` constant operand (`const 1_usize`, `1_usize`, `1`, `const 0`).
pub(super) fn parse_mir_const_usize(s: &str) -> Option<usize> {
    let s = s.trim();
    let s = s.strip_prefix("const ").unwrap_or(s).trim();
    let s = s.strip_suffix("_usize").unwrap_or(s).trim();
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// Parses a MIR array type `[Elem; N]`, returning `(Elem, N)`.
pub(super) fn parse_mir_array_type(s: &str) -> Option<(&str, usize)> {
    let s = s.trim();
    let inner = s.strip_prefix('[')?.strip_suffix(']')?;
    let bytes = inner.as_bytes();
    let mut depth = Nesting::default();
    let mut semi = None;
    for (i, &b) in bytes.iter().enumerate() {
        if b == b';' && depth.at_top() {
            semi = Some(i);
        } else {
            depth.advance(b);
        }
    }
    let sep = semi?;
    let elem = inner[..sep].trim();
    let len = parse_mir_const_usize(&inner[sep + 1..])?;
    (!elem.is_empty()).then_some((elem, len))
}

/// Parses a MIR array type `[Elem; N]`, returning `N`.
pub(super) fn parse_mir_array_len(s: &str) -> Option<usize> {
    parse_mir_array_type(s).map(|(_, len)| len)
}

/// Splits a MIR path into `(prefix_without_method, method_name)` at the last top-level `::`.
pub(crate) fn split_last_mir_segment(path: &str) -> Option<(&str, &str)> {
    let bytes = path.as_bytes();
    let mut depth = Nesting::default();
    let mut last_sep = None;
    let mut i = 0;
    while i + 1 < bytes.len() {
        match bytes[i] {
            b'-' if bytes[i + 1] == b'>' => {
                i += 2;
                continue;
            }
            b':' if bytes[i + 1] == b':' && depth.at_top() => {
                last_sep = Some(i);
                i += 2;
                continue;
            }
            _ => depth.advance(bytes[i]),
        }
        i += 1;
    }
    let sep = last_sep?;
    Some((path[..sep].trim(), path[sep + 2..].trim()))
}

/// Strips a trailing `::<...>` turbofish from a MIR path, returning `(base, turbofish_args)`.
pub(crate) fn strip_mir_turbofish(path: &str) -> (&str, Option<Vec<&str>>) {
    let (base, args) = mir_turbofish(path);
    (base, args.map(split_top_level_commas))
}

pub(super) fn mir_turbofish(path: &str) -> (&str, Option<&str>) {
    let s = path.trim();
    if !s.ends_with('>') {
        return (s, None);
    }
    let bytes = s.as_bytes();
    let mut depth = 0i32;
    let mut open = None;
    let mut i = bytes.len();
    while i > 0 {
        i -= 1;
        if bytes[i] == b'>' && i > 0 && bytes[i - 1] == b'-' {
            i -= 1;
            continue;
        }
        match bytes[i] {
            b'>' => depth += 1,
            b'<' => {
                depth -= 1;
                if depth == 0 {
                    open = Some(i);
                    break;
                }
            }
            _ => {}
        }
    }
    let Some(open) = open else {
        return (s, None);
    };
    let Some(base) = s[..open].strip_suffix("::") else {
        return (s, None);
    };
    (base.trim(), Some(&s[open + 1..s.len() - 1]))
}

/// Parses `&mut _N` into `Some(N)`.
pub(super) fn parse_mut_ref_local(rhs: &str) -> Option<u32> {
    let rest = rhs.trim().strip_prefix("&mut ")?.trim();
    parse_local_id(rest)
}

/// Parses `&mut (*_N)` into `Some(N)`.
pub(super) fn parse_mut_reborrow_local(rhs: &str) -> Option<u32> {
    let rest = rhs.trim().strip_prefix("&mut ")?.trim();
    let inner = rest.strip_prefix('(')?.strip_suffix(')')?.trim();
    let target = inner.strip_prefix('*')?.trim();
    parse_local_id(target)
}

/// Parses `&mut (_N.k: std::vec::Vec<Elem>)` into `Some((N, Elem))`.
pub(super) fn parse_struct_vec_field_mut_ref(rhs: &str) -> Option<(u32, &str)> {
    let rest = rhs.trim().strip_prefix("&mut ")?.trim();
    let inner = rest.strip_prefix('(')?.strip_suffix(')')?.trim();
    let (place, ty_str) = inner.split_once(':')?;
    let (base, field_idx) = place.trim().split_once('.')?;
    let owner = parse_local_id(base.trim())?;
    if field_idx.is_empty() || !field_idx.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let elem = parse_vec_elem_type(ty_str.trim())?;
    Some((owner, elem))
}

/// Parses `move _N` specifically (ownership transfer out of `_N`).
pub(super) fn parse_move_local(expr: &str) -> Option<u32> {
    let rest = expr.trim().strip_prefix("move ")?;
    parse_local_id(rest.trim())
}

/// Extracts local ids moved/copied directly as operands inside a struct or tuple aggregate RHS
/// (e.g. `VecHolder { items: move _2 }` or `(move _2, const 1_u32)`), returning `(local_id, is_move)`.
pub(super) fn extract_aggregate_operand_locals(rhs: &str) -> Vec<(u32, bool)> {
    let s = rhs.trim();
    if s.starts_with('&') || s.starts_with("const ") || s.starts_with("discriminant(") {
        return Vec::new();
    }
    // Only consider struct literals (`Foo { ... }`), tuple structs (`Foo(...)`), or tuples (`(...)`).
    if !((s.contains('{') && s.ends_with('}')) || (s.contains('(') && s.ends_with(')'))) {
        return Vec::new();
    }
    scan_aggregate_operands(s)
}

fn scan_aggregate_operands(s: &str) -> Vec<(u32, bool)> {
    let bytes = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let rem = &bytes[i..];
        if let Some(moved) = operand_mode(rem)
            && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_'))
        {
            let start = i + 6;
            let mut end = start;
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                end += 1;
            }
            if end > start
                && bytes
                    .get(end)
                    .is_none_or(|b| !b.is_ascii_alphanumeric() && *b != b'_' && *b != b'.')
                && let Ok(id) = s[start..end].parse::<u32>()
            {
                out.push((id, moved));
                i = end;
                continue;
            }
        }
        i += 1;
    }
    out
}

fn operand_mode(rem: &[u8]) -> Option<bool> {
    if rem.starts_with(b"move _") {
        Some(true)
    } else if rem.starts_with(b"copy _") {
        Some(false)
    } else {
        None
    }
}
