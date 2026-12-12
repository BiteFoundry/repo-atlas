use super::*;

/// Normalizes backslashes to forward slashes and strips leading `./`.
pub(super) fn norm_slash(path: &str) -> String {
    let s = path.replace('\\', "/");
    s.strip_prefix("./").unwrap_or(&s).to_string()
}

/// Whether `text` carries the standard `rustc --emit=mir` header banner.
pub(super) fn is_full_rustc_mir(text: &str) -> bool {
    text.lines()
        .take(5)
        .any(|l| l.contains("This output format is intended for human consumers only"))
}

/// Finds the first `(` at bracket depth 0 (skipping `<...>` and `{...}`) and its matching `)`.
pub(super) fn find_param_parens(s: &str) -> Option<(usize, usize)> {
    let bytes = s.as_bytes();
    let mut angle: i32 = 0;
    let mut brace: i32 = 0;
    let mut paren: i32 = 0;
    let mut open = None;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'-' && bytes.get(i + 1) == Some(&b'>') {
            i += 2;
            continue;
        }
        if open.is_none() {
            if param_start(b, &mut angle, &mut brace) {
                open = Some(i);
                paren = 1;
            }
        } else {
            match b {
                b'(' => paren += 1,
                b')' => {
                    paren -= 1;
                    if paren == 0 {
                        return Some((open?, i));
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    None
}

fn param_start(b: u8, angle: &mut i32, brace: &mut i32) -> bool {
    match b {
        b'<' => *angle += 1,
        b'>' => *angle = (*angle - 1).max(0),
        b'{' => *brace += 1,
        b'}' => *brace = (*brace - 1).max(0),
        b'(' => return *angle == 0 && *brace == 0,
        _ => {}
    }
    false
}

#[derive(Default, PartialEq)]
pub(super) struct Nesting {
    angle: i32,
    paren: i32,
    bracket: i32,
    brace: i32,
}

impl Nesting {
    pub(super) fn advance(&mut self, b: u8) {
        match b {
            b'<' => self.angle += 1,
            b'>' => self.angle = (self.angle - 1).max(0),
            b'(' => self.paren += 1,
            b')' => self.paren = (self.paren - 1).max(0),
            b'[' => self.bracket += 1,
            b']' => self.bracket = (self.bracket - 1).max(0),
            b'{' => self.brace += 1,
            b'}' => self.brace = (self.brace - 1).max(0),
            _ => {}
        }
    }

    pub(super) fn at_top(&self) -> bool {
        *self == Self::default()
    }
}

/// Splits a comma-separated list at nesting depth 0, ignoring `->` arrows.
pub(crate) fn split_top_level_commas(s: &str) -> Vec<&str> {
    let bytes = s.as_bytes();
    let mut out = Vec::new();
    let mut start = 0;
    let mut depth = Nesting::default();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'-' && bytes.get(i + 1) == Some(&b'>') {
            i += 2;
            continue;
        }
        match b {
            b',' if depth.at_top() => {
                let part = s[start..i].trim();
                if !part.is_empty() {
                    out.push(part);
                }
                start = i + 1;
            }
            _ => depth.advance(b),
        }
        i += 1;
    }
    let tail = s[start..].trim();
    if !tail.is_empty() {
        out.push(tail);
    }
    out
}

/// Parses `_123` into `123` when the whole string is a MIR local identifier.
pub(super) fn parse_local_id(s: &str) -> Option<u32> {
    let rest = s.strip_prefix('_')?;
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    rest.parse().ok()
}

/// Parses `<file>:<L1>:<C1>: <L2>:<C2>` from the right so Windows drive colons (`C:/...`) survive.
pub(super) fn parse_impl_span(inner: &str) -> Option<ImplSpan> {
    let (left, right) = inner.rsplit_once(": ")?;
    let (end_line_s, end_col_s) = right.trim().rsplit_once(':')?;
    let end_line: u32 = end_line_s.trim().parse().ok()?;
    let end_col: u32 = end_col_s.trim().parse().ok()?;

    let (file_and_line, start_col_s) = left.trim().rsplit_once(':')?;
    let (file_part, start_line_s) = file_and_line.rsplit_once(':')?;
    let start_line: u32 = start_line_s.trim().parse().ok()?;
    let start_col: u32 = start_col_s.trim().parse().ok()?;
    let file = norm_slash(file_part.trim());
    if file.is_empty() {
        return None;
    }
    Some(ImplSpan {
        file,
        start_line,
        start_col,
        end_line,
        end_col,
    })
}

/// Parses the function path before `(` in `fn <head>(...) -> ... {`.
/// Returns `None` for closures, coroutines, async bodies, promoted items, or malformed headers.
pub(crate) fn parse_fn_header(head: &str) -> Option<MirFnHeader> {
    let head = head.trim();
    if head.is_empty()
        || head.contains("{closure#")
        || head.contains("{coroutine#")
        || head.contains("{async")
        || head.contains("promoted[")
    {
        return None;
    }
    if let Some(impl_idx) = head.find("<impl at ") {
        return parse_impl_header(head, impl_idx);
    }
    if head.contains('<') || head.contains('>') || head.contains('{') || head.contains('}') {
        return None;
    }
    let segments: Vec<String> = head
        .split("::")
        .map(|s| s.trim().strip_prefix("r#").unwrap_or(s.trim()).to_string())
        .collect();
    if segments.is_empty() || segments.iter().any(|s| s.is_empty()) {
        return None;
    }
    Some(MirFnHeader::PathFn { segments })
}

fn parse_impl_header(head: &str, impl_idx: usize) -> Option<MirFnHeader> {
    let prefix_part = &head[..impl_idx];
    let rest = &head[impl_idx + "<impl at ".len()..];
    let close = rest.find('>')?;
    let span_inner = &rest[..close];
    let after = &rest[close + 1..];
    let method = after.strip_prefix("::")?;
    // Nested impl inside impl or extra path segments after method are out of scope.
    if method.is_empty() || method.contains("::") || method.contains('<') {
        return None;
    }
    let impl_span = parse_impl_span(span_inner)?;
    let module_prefix = if prefix_part.is_empty() {
        Vec::new()
    } else {
        let trimmed = prefix_part.strip_suffix("::")?;
        trimmed
            .split("::")
            .map(|s| s.strip_prefix("r#").unwrap_or(s).to_string())
            .collect()
    };
    Some(MirFnHeader::ImplMethod {
        module_prefix,
        impl_span,
        method: method.strip_prefix("r#").unwrap_or(method).to_string(),
    })
}
