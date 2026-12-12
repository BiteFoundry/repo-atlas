use super::*;

/// Parses all non-CTFE, non-closure `fn` items from a stable textual MIR unit.
pub(crate) fn parse_mir_functions(text: &str) -> Vec<ParsedMirFn<'_>> {
    parse_mir_functions_as(text, true, parse_fn_header)
}

pub(super) fn parse_mir_functions_as<H>(
    text: &str,
    retain_flow: bool,
    mut parse_header: impl FnMut(&str) -> Option<H>,
) -> Vec<ParsedMirFn<'_, H>> {
    let mut lines = text.lines();
    let mut out = Vec::new();
    let mut next_is_ctfe = false;

    while let Some(line) = lines.next() {
        let trimmed = line.trim();
        if trimmed == "// MIR FOR CTFE" {
            next_is_ctfe = true;
            continue;
        }
        if !line.starts_with("fn ") {
            if !trimmed.is_empty() && !trimmed.starts_with("//") {
                next_is_ctfe = false;
            }
            continue;
        }

        let is_ctfe = next_is_ctfe;
        next_is_ctfe = false;

        let body = lines.by_ref().take_while(|line| *line != "}");
        let parsed = (!is_ctfe)
            .then(|| {
                let after_fn = line.strip_prefix("fn ")?;
                let (open_p, close_p) = find_param_parens(after_fn)?;
                Some((
                    parse_header(&after_fn[..open_p])?,
                    after_fn,
                    open_p,
                    close_p,
                ))
            })
            .flatten();
        let Some((header, after_fn, open_p, close_p)) = parsed else {
            body.for_each(drop);
            continue;
        };
        out.push(parse_body(
            header,
            &after_fn[open_p + 1..close_p],
            &after_fn[close_p + 1..],
            body,
            retain_flow,
        ));
    }
    out
}

fn parse_body<'a, H>(
    header: H,
    params_str: &str,
    after_params: &str,
    body: impl Iterator<Item = &'a str>,
    mut retain_flow: bool,
) -> ParsedMirFn<'a, H> {
    let mut params = Vec::new();
    for part in split_top_level_commas(params_str) {
        if let Some((lhs, rhs)) = part.split_once(':')
            && let Some(id) = parse_local_id(lhs.trim())
        {
            params.push((id, rhs.trim().to_string()));
        }
    }

    let mut locals = HashMap::new();
    let mut blocks = HashMap::new();
    let mut cur_bb: Option<(u32, bool, Vec<&str>)> = None;

    for bl in body {
        let t = bl.trim();
        if let Some((bb_id, is_cleanup, ref mut bb_lines)) = cur_bb {
            if t == "}" {
                blocks.insert(
                    bb_id,
                    finish_block(bb_id, is_cleanup, bb_lines, retain_flow),
                );
                cur_bb = None;
            } else if !t.is_empty() && !t.starts_with("//") {
                if !retain_flow {
                    bb_lines.clear();
                }
                bb_lines.push(t);
            }
            continue;
        }

        if let Some((bb_id, is_cleanup)) = parse_bb_header(t) {
            cur_bb = Some((bb_id, is_cleanup, Vec::new()));
        } else if t.starts_with("let ")
            && (retain_flow || mir_base::callback_type(t))
            && let Some((id, ty)) = parse_local_decl(mir_line(t).0)
        {
            retain_flow = true;
            locals.insert(id, ty);
        }
    }

    ParsedMirFn {
        header,
        caller: None,
        caller_error: None,
        lexical_caller: None,
        params,
        return_ty: after_params
            .strip_prefix(" -> ")
            .and_then(|ret| ret.strip_suffix(" {"))
            .map(str::to_owned),
        locals,
        blocks,
    }
}

fn finish_block<'a>(
    bb_id: u32,
    is_cleanup: bool,
    bb_lines: &mut Vec<&'a str>,
    retain_flow: bool,
) -> MirBasicBlock<'a> {
    let (terminator, span) = bb_lines.pop().map_or((None, None), |line| {
        let (code, span) = mir_line(line);
        let call = assigned_call_parts(code).is_some();
        (Some(code), span.filter(|_| call))
    });
    let stmts = if retain_flow {
        bb_lines
            .drain(..)
            .map(|line| mir_line(line).0.to_owned())
            .collect()
    } else {
        Vec::new()
    };
    MirBasicBlock {
        id: bb_id,
        is_cleanup,
        stmts,
        terminator,
        calls: Default::default(),
        call_span: span.map(str::to_owned),
    }
}
// Span-aware rustc appends `// scope N at file:line:col: line:col`.
fn mir_line(line: &str) -> (&str, Option<&str>) {
    let Some((code, annotation)) = line.rsplit_once("// ") else {
        return (line, None);
    };
    let code = code.trim_end();
    if !code.ends_with(';') {
        return (line, None);
    }
    let span = annotation.strip_prefix("at ").or_else(|| {
        annotation
            .strip_prefix("scope ")?
            .split_once(" at ")
            .map(|(_, at)| at)
    });
    (code, span)
}

pub(crate) fn call_condition(
    ctx: &Ctx,
    from: usize,
    block: &MirBasicBlock,
) -> Option<crate::SiteCond> {
    let range = call_range(ctx, from, block)?;
    ctx.cond_at(ctx.defs[from].doc, range.start, from)
}

fn call_range(ctx: &Ctx, from: usize, block: &MirBasicBlock) -> Option<crate::Range> {
    let span = block.call_span.as_deref()?;
    let (start, end) = span
        .rsplit_once(": ")
        .map_or((span, None), |(start, end)| (start, Some(end)));
    let (path_line, col) = start.rsplit_once(':')?;
    let (path, line) = path_line.rsplit_once(':')?;
    let def = &ctx.defs[from];
    let path = norm_slash(path);
    let source = &ctx.ix.documents[def.doc].path;
    if path != *source && !path.strip_suffix(source).is_some_and(|p| p.ends_with('/')) {
        return None;
    }
    let (line, col) = (line.parse().ok()?, col.parse().ok()?);
    if line == 0 || col == 0 || ctx.line(def.doc, line - 1)?.chars().count() < (col - 1) as usize {
        return None;
    }
    let at = mir_pos_to_scip(ctx, def.doc, line, col);
    let end = end
        .and_then(|end| {
            let (line, col) = end.split_once(':')?;
            Some(mir_pos_to_scip(
                ctx,
                def.doc,
                line.parse().ok()?,
                col.parse().ok()?,
            ))
        })
        .unwrap_or(at);
    def.range
        .contains(at)
        .then_some(crate::Range { start: at, end })
}

pub(super) fn named_call_in_span(
    ctx: &Ctx,
    from: usize,
    block: &MirBasicBlock,
    method: &str,
) -> Option<Pos> {
    let range = call_range(ctx, from, block)?;
    let syntax = ctx.syntax[ctx.defs[from].doc].as_ref()?;
    let start = syntax.calls.partition_point(|call| call.at < range.start);
    syntax.calls[start..]
        .iter()
        .take_while(|call| call.at < range.end)
        .find(|call| call.name == method)
        .map(|call| call.at)
}

/// Parses `bb12: {` or `bb12 (cleanup): {`.
fn parse_bb_header(trimmed: &str) -> Option<(u32, bool)> {
    let rest = trimmed.strip_prefix("bb")?;
    let digits_end = rest
        .bytes()
        .position(|b| !b.is_ascii_digit())
        .unwrap_or(rest.len());
    if digits_end == 0 {
        return None;
    }
    let id: u32 = rest[..digits_end].parse().ok()?;
    let tail = rest[digits_end..].trim();
    if tail == ": {" {
        Some((id, false))
    } else if tail == "(cleanup): {" {
        Some((id, true))
    } else {
        None
    }
}

/// Parses `let _12: some::Type;` or `let mut _12: some::Type;`.
fn parse_local_decl(trimmed: &str) -> Option<(u32, String)> {
    let rest = trimmed.strip_prefix("let ")?;
    let rest = rest.strip_prefix("mut ").unwrap_or(rest);
    let body = rest.strip_suffix(';')?;
    let (lhs, rhs) = body.split_once(':')?;
    let id = parse_local_id(lhs.trim())?;
    let ty = rhs.trim();
    if ty.is_empty() {
        return None;
    }
    Some((id, ty.to_string()))
}

/// Parses a plain local `drop(_N) -> ...;` terminator, returning `Some(N)`.
/// Rejects projections like `drop((_1.0: T))`, `drop((*_1))`, `drop(_1[_2])`.
pub(super) fn parse_local_drop_terminator(term: &str) -> Option<u32> {
    let rest = term.strip_prefix("drop(")?;
    let close = rest.find(')')?;
    let inside = rest[..close].trim();
    let after = rest[close + 1..].trim_start();
    if !after.starts_with("->") {
        return None;
    }
    parse_local_id(inside)
}

/// Parses a typed projection `drop((<place>: <Type>)) -> ...;` terminator (covering `local_field`,
/// `deref_field`, and `variant_downcast`), returning `(type_str, optional_variant_guard)`.
/// Rejects untyped projections like `drop((*_1))` and `drop(_1[_2])`.
pub(super) fn parse_typed_projection_drop_terminator(
    term: &str,
) -> Option<(String, Option<(u32, u8)>)> {
    let (before_arrow, _) = term.rsplit_once("->")?;
    let inside = before_arrow
        .trim()
        .strip_prefix("drop(")?
        .strip_suffix(')')?
        .trim();
    let inner = inside.strip_prefix('(')?.strip_suffix(')')?;
    let ib = inner.as_bytes();
    let mut depth = Nesting::default();
    let mut colon = None;
    let mut i = 0;
    while i < ib.len() {
        if (ib[i] == b'-' && ib.get(i + 1) == Some(&b'>'))
            || (ib[i] == b':' && ib.get(i + 1) == Some(&b':'))
        {
            i += 2;
            continue;
        }
        match ib[i] {
            b':' if depth.at_top() => {
                colon = Some(i);
                break;
            }
            _ => depth.advance(ib[i]),
        }
        i += 1;
    }
    let colon = colon?;
    let place = inner[..colon].trim();
    let ty = inner[colon + 1..].trim();
    if place.is_empty() || ty.is_empty() {
        return None;
    }
    Some((ty.to_string(), parse_variant_downcast_guard(place)))
}

/// Extracts `(local_id, variant_bit)` from `(_N as Some).0` / `(_N as Ok).0` / `(_N as Err).0`.
fn parse_variant_downcast_guard(place: &str) -> Option<(u32, u8)> {
    let (base, field) = place.rsplit_once('.')?;
    if field.is_empty() || !field.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let downcast = base.trim().strip_prefix('(')?.strip_suffix(')')?;
    let (lhs, variant) = downcast.split_once(" as ")?;
    let local = parse_local_id(lhs.trim())?;
    let bit = match variant.trim() {
        "Some" | "Ok" => 1,
        "Err" => 2,
        _ => return None,
    };
    Some((local, bit))
}

/// Parses `bb<N>` token.
pub(crate) fn parse_bb_id(tok: &str) -> Option<u32> {
    let rest = tok.trim().strip_prefix("bb")?;
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    rest.parse().ok()
}

/// Parses target `(label, bb_id)` pairs after `->` in a MIR terminator.
/// Handles `[return: bb1, unwind: bb2]`, `[return: bb1, unwind continue]`, `unwind: bb2`, etc.
pub(crate) fn parse_labeled_targets(after_arrow: &str) -> Vec<(&str, u32)> {
    let s = after_arrow.trim().trim_end_matches(';').trim();
    let inner = s
        .strip_prefix('[')
        .and_then(|r| r.strip_suffix(']'))
        .unwrap_or(s);
    let mut out = Vec::new();
    for part in inner.split(',') {
        let part = part.trim();
        if let Some((label, target)) = part.split_once(':')
            && let Some(bb) = parse_bb_id(target.trim())
        {
            out.push((label.trim(), bb));
        }
    }
    out
}

pub(super) fn mir_call_rhs(s: &str) -> (Option<u32>, &str) {
    let s = s.trim();
    if let Some((lhs, rhs)) = s.split_once('=')
        && let Some(id) = parse_local_id(lhs.trim())
    {
        (Some(id), rhs.trim())
    } else {
        (None, s)
    }
}

fn mir_call_body(rhs: &str) -> Option<(&str, Vec<&str>)> {
    let (open, close) = find_param_parens(rhs)?;
    if !rhs[close + 1..].trim().is_empty() {
        return None;
    }
    Some((
        rhs[..open].trim(),
        split_top_level_commas(&rhs[open + 1..close]),
    ))
}

// Also used for expressions inside statements, outside a call terminator.
pub(crate) fn split_mir_call(before_arrow: &str) -> Option<(Option<u32>, &str, Vec<&str>)> {
    let (lhs, rhs) = mir_call_rhs(before_arrow);
    let (callee, args) = mir_call_body(rhs)?;
    Some((lhs, callee, args))
}

#[derive(Clone, Debug)]
pub(crate) struct MirCall<'a> {
    pub callee: &'a str,
    pub base: &'a str,
    pub(super) normalized: Option<String>,
    pub generics: Option<Vec<&'a str>>,
    pub args: Vec<&'a str>,
}

// Direct calls strip the assignment even for a projection lvalue. Drop and
// fnptr analysis strip only local assignments and accept different arrows.
// Usually all consumers select the same source slice. Keep distinct parses
// only when a consumer actually asks for another spelling in this block.
#[derive(Clone, Debug)]
pub(super) struct CachedCall<'a> {
    rhs: &'a str,
    parsed: Option<MirCall<'a>>,
    alternate: OnceLock<Box<CachedCall<'a>>>,
}

fn assigned_call_parts(terminator: &str) -> Option<(&str, &str)> {
    terminator.rsplit_once(" -> [")?.0.split_once(" = ")
}

impl<'a> MirBasicBlock<'a> {
    pub(crate) fn call_before(&self, before: &'a str) -> Option<(Option<u32>, &MirCall<'a>)> {
        let (lhs, rhs) = mir_call_rhs(before);
        Some((lhs, self.call_rhs(rhs)?))
    }

    pub(super) fn call_rhs(&self, rhs: &'a str) -> Option<&MirCall<'a>> {
        let mut slot = &self.calls;
        loop {
            let cached = slot.get_or_init(|| {
                let parsed = mir_call_body(rhs).map(|(callee, args)| {
                    let (base, generics) = strip_mir_turbofish(callee);
                    MirCall {
                        callee,
                        base,
                        normalized: base.contains("r#").then(|| base.replace("r#", "")),
                        generics,
                        args,
                    }
                });
                Box::new(CachedCall {
                    rhs,
                    parsed,
                    alternate: OnceLock::new(),
                })
            });
            if std::ptr::eq(cached.rhs, rhs) {
                return cached.parsed.as_ref();
            }
            slot = &cached.alternate;
        }
    }

    pub(super) fn assigned_call(&self) -> Option<(Option<u32>, &MirCall<'a>)> {
        let (lhs, rhs) = assigned_call_parts(self.terminator?)?;
        Some((parse_local_id(lhs), self.call_before(rhs)?.1))
    }
}
