/// Checks whether a Rust function signature (from SCIP `signature_documentation`) declares
/// argument `arg_idx` (excluding `self` when `method == true`) with a callable type (`Fn`,
/// `FnMut`, `FnOnce`, `fn(...)`, or FFI callback proc/handler alias).
pub(crate) fn sig_param_is_callable(sig: &str, method: bool, arg_idx: usize) -> bool {
    let Some(fn_pos) = sig.find("fn ") else {
        return false;
    };
    let after_fn = &sig[fn_pos + 3..];
    let Some(lp) = parameter_list_start(after_fn) else {
        return false;
    };
    let generics_part = &after_fn[..lp];
    let Some(rp_rel) = find_matching_delim(&after_fn[lp..], b'(', b')') else {
        return false;
    };
    let params_str = &after_fn[lp + 1..lp + rp_rel];
    let tail = &after_fn[lp + rp_rel + 1..];

    let mut params = split_top_level(params_str, b',');
    if method && params.first().is_some_and(|p| is_self_param(p.trim())) {
        params.remove(0);
    }
    let Some(param) = params.get(arg_idx) else {
        return false;
    };
    let param = param.trim();
    let ty = match param.split_once(':') {
        Some((_, t)) => t.trim(),
        None => param,
    };
    if ty_contains_callable_syntax(ty) {
        return true;
    }
    has_callable_bound(ty, generics_part, tail)
}

fn parameter_list_start(after_fn: &str) -> Option<usize> {
    // Find parameter list `(...)` skipping any generic list `<...>` on the function name.
    let bytes = after_fn.as_bytes();
    let mut i = 0;
    let mut angle = 0usize;
    let mut lparen = None;
    while i < bytes.len() {
        match bytes[i] {
            b'<' => angle += 1,
            b'>' => angle = angle.saturating_sub(1),
            b'(' if angle == 0 => {
                lparen = Some(i);
                break;
            }
            _ => {}
        }
        i += 1;
    }
    lparen
}

fn has_callable_bound(ty: &str, generics_part: &str, tail: &str) -> bool {
    // Check generic bounds in `<...>` and `where ...` for any type parameter named in `ty`.
    let mut bounds_text = String::new();
    if let Some(lt) = generics_part.find('<')
        && let Some(gt) = generics_part.rfind('>')
        && gt > lt
    {
        bounds_text.push_str(&generics_part[lt + 1..gt]);
    }
    if let Some(wp) = tail.find("where") {
        if !bounds_text.is_empty() {
            bounds_text.push(',');
        }
        bounds_text.push_str(&tail[wp + 5..]);
    }
    if bounds_text.is_empty() {
        return false;
    }
    let idents = type_idents(ty);
    if idents.is_empty() {
        return false;
    }
    for clause in split_top_level(&bounds_text, b',') {
        let clause = clause.trim();
        let Some((lhs, rhs)) = clause.split_once(':') else {
            continue;
        };
        let lhs = lhs.trim();
        if idents.iter().any(|id| id == lhs) && ty_contains_callable_syntax(rhs) {
            return true;
        }
    }
    false
}

fn is_self_param(p: &str) -> bool {
    let p = p.trim();
    p == "self"
        || p == "mut self"
        || p.starts_with("&self")
        || p.starts_with("&mut self")
        || p.starts_with("&'") && p.ends_with(" self")
        || p.starts_with("self:")
        || p.starts_with("mut self:")
}

fn ty_contains_callable_syntax(s: &str) -> bool {
    if contains_word_followed_by(s, "Fn", '(')
        || contains_word_followed_by(s, "FnMut", '(')
        || contains_word_followed_by(s, "FnOnce", '(')
        || contains_word_followed_by(s, "fn", '(')
    {
        return true;
    }
    // FFI / callback type aliases (e.g. Win32 `WNDENUMPROC`, `HOOKPROC`, `CaptionSink`,
    // `UiCommandSink`, `Callback`).
    type_idents(s).iter().any(|id| {
        (id.len() > 4 && id.ends_with("PROC"))
            || (id.len() > 4 && id.ends_with("Sink"))
            || (id.len() > 8 && id.ends_with("Callback"))
    })
}

fn contains_word_followed_by(s: &str, word: &str, ch: char) -> bool {
    let bytes = s.as_bytes();
    let wlen = word.len();
    let mut start = 0;
    while let Some(rel) = s[start..].find(word) {
        let idx = start + rel;
        let before_ok = idx == 0 || !is_ident_byte(bytes[idx - 1]);
        let after_idx = idx + wlen;
        if before_ok {
            let rest = s[after_idx..].trim_start();
            if rest.starts_with(ch) {
                return true;
            }
        }
        start = idx + wlen;
    }
    false
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn type_idents(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
            let start = i;
            i += 1;
            while i < bytes.len() && is_ident_byte(bytes[i]) {
                i += 1;
            }
            let word = &s[start..i];
            if !matches!(
                word,
                "dyn" | "impl" | "mut" | "const" | "for" | "unsafe" | "extern" | "static"
            ) {
                out.push(word.to_string());
            }
        } else {
            i += 1;
        }
    }
    out
}

fn find_matching_delim(s: &str, open: u8, close: u8) -> Option<usize> {
    let mut depth = 0usize;
    for (i, &b) in s.as_bytes().iter().enumerate() {
        if b == open {
            depth += 1;
        } else if b == close {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
}

fn split_top_level(s: &str, sep: u8) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = [0usize; 4];
    let mut start = 0usize;
    let bytes = s.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b == sep && depth == [0; 4] {
            let part = s[start..i].trim();
            if !part.is_empty() {
                out.push(part);
            }
            start = i + 1;
        } else {
            update_depth(&mut depth, b, i > 0 && bytes[i - 1] == b'-');
        }
    }
    let tail = s[start..].trim();
    if !tail.is_empty() {
        out.push(tail);
    }
    out
}

fn update_depth(depth: &mut [usize; 4], b: u8, after_dash: bool) {
    let [paren, angle, bracket, brace] = depth;
    match b {
        b'(' => *paren += 1,
        b')' => *paren = paren.saturating_sub(1),
        b'<' => *angle += 1,
        // Ignore the arrow in a return type.
        b'>' if !after_dash => *angle = angle.saturating_sub(1),
        b'[' => *bracket += 1,
        b']' => *bracket = bracket.saturating_sub(1),
        b'{' => *brace += 1,
        b'}' => *brace = brace.saturating_sub(1),
        _ => {}
    }
}

/// Whether a workspace function's signature returns a boxed/trait-object callback factory (e.g.
/// `-> io::Result<(Self, UiCommandSink)>` or `-> Box<dyn Fn(...)>`).
pub(super) fn sig_returns_callback_factory(sig: &str) -> bool {
    let Some((_, ret)) = sig.split_once("->") else {
        return false;
    };
    let ret = ret.split("where").next().unwrap_or(ret);
    ty_contains_callable_syntax(ret)
}
