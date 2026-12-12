//! Implicit `Drop::drop` call edges extracted from stable `rustc --emit=mir` output.
//!
//! Ownership transfer and drop elaboration are determined by the Rust compiler in MIR; caller and
//! callee identities are conservatively mapped back to active workspace `Role::Graph` definitions
//! in SCIP without short-name guessing.
//!
//! Scope:
//! - Active product library/binary functions (`Role::Graph`)
//! - Concrete owned locals and parameters with a reachable `drop(_N)` terminator (normal control
//!   flow or reachable unwind cleanup blocks)
//! - Direct `Drop` implementations, recursively owned workspace `struct` fields (retaining the
//!   outer type's own `Drop` impl), and `Vec<T>` locals/struct fields with MIR-proven live contents
//! - Dead/unreachable blocks, drops guarded by a provably-`false` boolean drop flag (e.g.
//!   unconditionally moved values before an unwind edge), and empty/unproven `Vec<T>` values are
//!   filtered out
//! - References, raw pointers, `mem::forget`, `ManuallyDrop`, non-local projections (`drop((_1.0))`),
//!   closures/async state machines, ambiguous names/scopes, and unrecoverable short paths produce
//!   no guessed edges.

pub(crate) mod generated;

use crate::index::{Kind, Pos, Sym};
use crate::symbol::{Desc, Symbol};
use crate::syntax::{ImplInfo, TyRaw, TypeItemKind};
use crate::{Ctx, Def, EdgeKind, LIB_KINDS, Role, Site, module_dir};
use atlas_model::fx::{FxHashMap, FxHashSet};
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

mod mir_base;
pub(crate) mod registered;

/// One compiled Cargo target's textual stable MIR (`rustc --emit=mir`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MirUnit {
    pub package: String,
    pub target_name: String,
    /// Repository-relative Cargo target `src_path`, slash-normalized (e.g. `crates/app/src/main.rs`).
    pub root_file: String,
    pub text: String,
}

/// Control-flow classification of a reachable implicit drop of a local/parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropPathKind {
    /// Reachable only on normal (non-cleanup) control flow.
    NormalOnly,
    /// Reachable only on unwind cleanup blocks (`bbN (cleanup):`).
    UnwindOnly,
    /// Reachable on both normal control flow and unwind cleanup blocks.
    NormalAndUnwind,
}

/// Diagnostic summary of stable MIR implicit-drop analysis (for tests and inspection).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AnalysisStats {
    pub units_received: usize,
    pub units_matched: usize,
    pub functions_parsed: usize,
    pub dead_drops_pruned: usize,
    pub resolved_edges: usize,
    pub normal_edges: usize,
    pub unwind_only_edges: usize,
    pub ambiguous_callers: usize,
    pub unresolved_short_callers: usize,
    pub ambiguous_types: usize,
    pub unrecoverable_short_types: usize,
    pub ambiguous_drop_impls: usize,
}

/// Parsed source span from rustc's `<impl at file:L1:C1: L2:C2>` header segment (1-based).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct ImplSpan {
    pub file: String,
    pub start_line: u32,
    pub start_col: u32,
    pub end_line: u32,
    pub end_col: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum MirFnHeader {
    ImplMethod {
        module_prefix: Vec<String>,
        impl_span: ImplSpan,
        method: String,
    },
    PathFn {
        segments: Vec<String>,
    },
}

#[derive(Debug, Clone)]
pub(crate) struct MirBasicBlock<'mir> {
    pub id: u32,
    pub is_cleanup: bool,
    pub stmts: Vec<String>,
    pub terminator: Option<&'mir str>,
    calls: OnceLock<Box<CachedCall<'mir>>>,
    pub call_span: Option<String>,
}

#[derive(Debug, Clone, Copy)]
enum CallerError {
    Ambiguous,
    ShortArity,
}

#[derive(Debug, Clone)]
pub(crate) struct ParsedMirFn<'mir, H = MirFnHeader> {
    pub header: H,
    pub caller: Option<usize>,
    caller_error: Option<CallerError>,
    lexical_caller: Option<usize>,
    /// Parameter index (`1..=N`) and raw type string from the `fn` signature.
    pub params: Vec<(u32, String)>,
    /// Return type as printed in the signature, using the same paths as MIR call terminators.
    pub return_ty: Option<String>,
    /// Local declarations `let [mut] _N: <ty>;` (including inside `scope` blocks).
    pub locals: HashMap<u32, String>,
    pub blocks: HashMap<u32, MirBasicBlock<'mir>>,
}

/// One live local/parameter drop found by CFG + drop-flag analysis of a [`ParsedMirFn`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LiveLocalDrop {
    pub local: u32,
    pub is_param: bool,
    pub ty: String,
    pub path_kind: DropPathKind,
    /// Element MIR types of `Vec<T>` proven to hold live elements at reachable `drop(_N)` sites
    /// (directly when `_N` is a `Vec<T>` or via a proven non-empty `Vec<T>` moved into struct `_N`).
    pub proven_vec_elems: Vec<(String, DropPathKind)>,
    /// Inner MIR types of `Option<T>` / `Result<T, E>` locals proven to hold a live variant
    /// (`Some` / `Ok` / `Err`) at reachable `drop(_N)` sites.
    pub proven_enum_inners: Vec<(String, DropPathKind)>,
}

/// One live typed projection drop (`drop((<place>: <ty>))`) found by CFG + drop-flag analysis.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LiveProjectionDrop {
    pub ty: String,
    pub path_kind: DropPathKind,
}

/// Result of analyzing one [`ParsedMirFn`]'s control flow and boolean drop flags.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct FnDropAnalysis {
    pub live: Vec<LiveLocalDrop>,
    pub live_projections: Vec<LiveProjectionDrop>,
    pub dead_drops: Vec<u32>,
}

/// Normalizes backslashes to forward slashes and strips leading `./`.
fn norm_slash(path: &str) -> String {
    let s = path.replace('\\', "/");
    s.strip_prefix("./").unwrap_or(&s).to_string()
}

/// Whether `text` carries the standard `rustc --emit=mir` header banner.
fn is_full_rustc_mir(text: &str) -> bool {
    text.lines()
        .take(5)
        .any(|l| l.contains("This output format is intended for human consumers only"))
}

/// Finds the first `(` at bracket depth 0 (skipping `<...>` and `{...}`) and its matching `)`.
fn find_param_parens(s: &str) -> Option<(usize, usize)> {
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
            match b {
                b'<' => angle += 1,
                b'>' => angle = (angle - 1).max(0),
                b'{' => brace += 1,
                b'}' => brace = (brace - 1).max(0),
                b'(' if angle == 0 && brace == 0 => {
                    open = Some(i);
                    paren = 1;
                }
                _ => {}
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

/// Splits a comma-separated list at nesting depth 0, ignoring `->` arrows.
pub(crate) fn split_top_level_commas(s: &str) -> Vec<&str> {
    let bytes = s.as_bytes();
    let mut out = Vec::new();
    let mut start = 0;
    let mut angle: i32 = 0;
    let mut paren: i32 = 0;
    let mut bracket: i32 = 0;
    let mut brace: i32 = 0;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'-' && bytes.get(i + 1) == Some(&b'>') {
            i += 2;
            continue;
        }
        match b {
            b'<' => angle += 1,
            b'>' => angle = (angle - 1).max(0),
            b'(' => paren += 1,
            b')' => paren = (paren - 1).max(0),
            b'[' => bracket += 1,
            b']' => bracket = (bracket - 1).max(0),
            b'{' => brace += 1,
            b'}' => brace = (brace - 1).max(0),
            b',' if angle == 0 && paren == 0 && bracket == 0 && brace == 0 => {
                let part = s[start..i].trim();
                if !part.is_empty() {
                    out.push(part);
                }
                start = i + 1;
            }
            _ => {}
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
fn parse_local_id(s: &str) -> Option<u32> {
    let rest = s.strip_prefix('_')?;
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    rest.parse().ok()
}

/// Parses `<file>:<L1>:<C1>: <L2>:<C2>` from the right so Windows drive colons (`C:/...`) survive.
fn parse_impl_span(inner: &str) -> Option<ImplSpan> {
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
        return Some(MirFnHeader::ImplMethod {
            module_prefix,
            impl_span,
            method: method.strip_prefix("r#").unwrap_or(method).to_string(),
        });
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

/// Parses all non-CTFE, non-closure `fn` items from a stable textual MIR unit.
pub(crate) fn parse_mir_functions(text: &str) -> Vec<ParsedMirFn<'_>> {
    parse_mir_functions_as(text, true, parse_fn_header)
}

fn parse_mir_functions_as<H>(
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
        let params_str = &after_fn[open_p + 1..close_p];
        let mut params = Vec::new();
        for part in split_top_level_commas(params_str) {
            if let Some((lhs, rhs)) = part.split_once(':')
                && let Some(id) = parse_local_id(lhs.trim())
            {
                params.push((id, rhs.trim().to_string()));
            }
        }

        let mut retain_flow = retain_flow;
        let mut locals = HashMap::new();
        let mut blocks = HashMap::new();
        let mut cur_bb: Option<(u32, bool, Vec<&str>)> = None;

        for bl in body {
            let t = bl.trim();
            if let Some((bb_id, is_cleanup, ref mut bb_lines)) = cur_bb {
                if t == "}" {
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
                    blocks.insert(
                        bb_id,
                        MirBasicBlock {
                            id: bb_id,
                            is_cleanup,
                            stmts,
                            terminator,
                            calls: Default::default(),
                            call_span: span.map(str::to_owned),
                        },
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

        out.push(ParsedMirFn {
            header,
            caller: None,
            caller_error: None,
            lexical_caller: None,
            params,
            return_ty: after_fn[close_p + 1..]
                .strip_prefix(" -> ")
                .and_then(|ret| ret.strip_suffix(" {"))
                .map(str::to_owned),
            locals,
            blocks,
        });
    }
    out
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

fn named_call_in_span(ctx: &Ctx, from: usize, block: &MirBasicBlock, method: &str) -> Option<Pos> {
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
fn parse_local_drop_terminator(term: &str) -> Option<u32> {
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
fn parse_typed_projection_drop_terminator(term: &str) -> Option<(String, Option<(u32, u8)>)> {
    let (before_arrow, _) = term.rsplit_once("->")?;
    let inside = before_arrow
        .trim()
        .strip_prefix("drop(")?
        .strip_suffix(')')?
        .trim();
    let inner = inside.strip_prefix('(')?.strip_suffix(')')?;
    let ib = inner.as_bytes();
    let (mut angle, mut paren, mut bracket, mut brace) = (0i32, 0i32, 0i32, 0i32);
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
            b'<' => angle += 1,
            b'>' => angle = (angle - 1).max(0),
            b'(' => paren += 1,
            b')' => paren = (paren - 1).max(0),
            b'[' => bracket += 1,
            b']' => bracket = (bracket - 1).max(0),
            b'{' => brace += 1,
            b'}' => brace = (brace - 1).max(0),
            b':' if angle == 0 && paren == 0 && bracket == 0 && brace == 0 => {
                colon = Some(i);
                break;
            }
            _ => {}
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BoolVal {
    False,
    True,
    Top,
}

impl BoolVal {
    fn join(self, other: Self) -> Self {
        if self == other { self } else { Self::Top }
    }

    fn negate(self) -> Self {
        match self {
            Self::False => Self::True,
            Self::True => Self::False,
            Self::Top => Self::Top,
        }
    }
}

/// Returns true if `line` takes the address of `_id` (`&_id`, `&mut _id`, `&raw const _id`, `&raw mut _id`).
fn line_takes_addr_of_local(line: &str, out: &mut FxHashSet<u32>) {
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
fn parse_copy_or_move_local(expr: &str) -> Option<u32> {
    let e = expr.trim();
    let rest = e
        .strip_prefix("copy ")
        .or_else(|| e.strip_prefix("move "))?;
    parse_local_id(rest.trim())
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

/// Parses a MIR `usize` constant operand (`const 1_usize`, `1_usize`, `1`, `const 0`).
fn parse_mir_const_usize(s: &str) -> Option<usize> {
    let s = s.trim();
    let s = s.strip_prefix("const ").unwrap_or(s).trim();
    let s = s.strip_suffix("_usize").unwrap_or(s).trim();
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// Parses a MIR array type `[Elem; N]`, returning `(Elem, N)`.
fn parse_mir_array_type(s: &str) -> Option<(&str, usize)> {
    let s = s.trim();
    let inner = s.strip_prefix('[')?.strip_suffix(']')?;
    let bytes = inner.as_bytes();
    let mut angle = 0i32;
    let mut paren = 0i32;
    let mut bracket = 0i32;
    let mut brace = 0i32;
    let mut semi = None;
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'<' => angle += 1,
            b'>' => angle = (angle - 1).max(0),
            b'(' => paren += 1,
            b')' => paren = (paren - 1).max(0),
            b'[' => bracket += 1,
            b']' => bracket = (bracket - 1).max(0),
            b'{' => brace += 1,
            b'}' => brace = (brace - 1).max(0),
            b';' if angle == 0 && paren == 0 && bracket == 0 && brace == 0 => {
                semi = Some(i);
            }
            _ => {}
        }
    }
    let sep = semi?;
    let elem = inner[..sep].trim();
    let len = parse_mir_const_usize(&inner[sep + 1..])?;
    (!elem.is_empty()).then_some((elem, len))
}

/// Parses a MIR array type `[Elem; N]`, returning `N`.
fn parse_mir_array_len(s: &str) -> Option<usize> {
    parse_mir_array_type(s).map(|(_, len)| len)
}

fn mir_call_rhs(s: &str) -> (Option<u32>, &str) {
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
    normalized: Option<String>,
    pub generics: Option<Vec<&'a str>>,
    pub args: Vec<&'a str>,
}

// Direct calls strip the assignment even for a projection lvalue. Drop and
// fnptr analysis strip only local assignments and accept different arrows.
// Usually all consumers select the same source slice. Keep distinct parses
// only when a consumer actually asks for another spelling in this block.
#[derive(Clone, Debug)]
struct CachedCall<'a> {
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

    fn call_rhs(&self, rhs: &'a str) -> Option<&MirCall<'a>> {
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

    fn assigned_call(&self) -> Option<(Option<u32>, &MirCall<'a>)> {
        let (lhs, rhs) = assigned_call_parts(self.terminator?)?;
        Some((parse_local_id(lhs), self.call_before(rhs)?.1))
    }
}

/// Splits a MIR path into `(prefix_without_method, method_name)` at the last top-level `::`.
pub(crate) fn split_last_mir_segment(path: &str) -> Option<(&str, &str)> {
    let bytes = path.as_bytes();
    let mut angle = 0i32;
    let mut paren = 0i32;
    let mut bracket = 0i32;
    let mut brace = 0i32;
    let mut last_sep = None;
    let mut i = 0;
    while i + 1 < bytes.len() {
        match bytes[i] {
            b'-' if bytes[i + 1] == b'>' => {
                i += 2;
                continue;
            }
            b'<' => angle += 1,
            b'>' => angle = (angle - 1).max(0),
            b'(' => paren += 1,
            b')' => paren = (paren - 1).max(0),
            b'[' => bracket += 1,
            b']' => bracket = (bracket - 1).max(0),
            b'{' => brace += 1,
            b'}' => brace = (brace - 1).max(0),
            b':' if bytes[i + 1] == b':'
                && angle == 0
                && paren == 0
                && bracket == 0
                && brace == 0 =>
            {
                last_sep = Some(i);
                i += 2;
                continue;
            }
            _ => {}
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

fn mir_turbofish(path: &str) -> (&str, Option<&str>) {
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

/// Returns true if `path` names `std::vec::Vec`, `alloc::vec::Vec`, or `Vec`.
fn is_std_vec_base_path(path: &str) -> bool {
    let base = mir_turbofish(path).0;
    matches!(base, "Vec" | "std::vec::Vec" | "alloc::vec::Vec")
}

/// Parses a `Vec<Elem>` (or `Vec<Elem, Alloc>`) MIR type string, returning `Elem`.
fn parse_vec_elem_type(raw: &str) -> Option<&str> {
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
fn parse_mut_ref_vec_elem(raw: &str) -> Option<&str> {
    let rest = raw.trim().strip_prefix("&mut ")?.trim();
    parse_vec_elem_type(rest)
}

/// Classifies a MIR call returning a `Vec<T>`:
/// - `Some(true)` if MIR proves the constructed `Vec` has at least one live element (`N > 0`)
/// - `Some(false)` if MIR proves the constructed `Vec` is empty (`N == 0`, `new`, `with_capacity`, `default`)
/// - `None` for any other call (treated conservatively as not proven live).
fn classify_vec_ctor_call(call: &MirCall, locals: &HashMap<u32, String>) -> Option<bool> {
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
enum VecMutOp {
    /// Appends or inserts a live element into the `Vec` on normal return.
    Insert,
    /// Capacity-only operation that preserves whether live elements exist.
    Preserve,
    /// Removes elements or runs an unknown `&mut Vec` mutator; conservatively clears proven liveness.
    ClearOrUnknown,
}

fn classify_vec_mut_callee(callee: &str) -> VecMutOp {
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
fn is_infallible_vec_method(callee: &str) -> bool {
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
enum EnumWrapKind {
    Option(String),
    Result(String, String),
}

fn parse_enum_wrap_type(raw: &str) -> Option<EnumWrapKind> {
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

fn parse_mut_ref_enum_wrap(raw: &str) -> Option<EnumWrapKind> {
    let rest = raw.trim().strip_prefix("&mut ")?.trim();
    parse_enum_wrap_type(rest)
}

/// Bit 2 of `DropFlowState::enum_wraps`: marks an `Option`/`Result` local whose variant is
/// unknown (e.g. returned from a callee or extracted from a tuple) rather than provably `None`.
const ENUM_UNKNOWN: u8 = 1 << 2;

/// Classifies an `Option`/`Result` variant constructor RHS into a known 2-bit liveness mask:
/// `Some(1)` = `Some`/`Ok`, `Some(2)` = `Err`, `Some(0)` = `None`, `None` = unrecognized.
fn classify_enum_variant_ctor(rhs: &str, is_result: bool) -> Option<u8> {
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
enum OptionMutOp {
    Take,
    Replace,
    InsertLive,
    ClearOrUnknown,
}

fn classify_option_mut_callee(callee: &str) -> OptionMutOp {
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

fn is_infallible_option_method(callee: &str) -> bool {
    split_last_mir_segment(callee).is_some_and(|(ty_part, method)| {
        is_std_option_base_path(ty_part)
            && matches!(method, "take" | "is_some" | "is_none" | "as_ref" | "as_mut")
    })
}

/// Extracts the base type path from a MIR parameter type like `&'a mut sub::Foo<T>`.
fn strip_receiver_ty(raw: &str) -> String {
    let mut s = raw.trim();
    while let Some(rest) = s.strip_prefix('&') {
        s = rest.trim_start();
        if let Some(after_lt) = s.strip_prefix('\'') {
            let end = after_lt
                .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .unwrap_or(after_lt.len());
            s = after_lt[end..].trim_start();
        }
        if let Some(after_mut) = s.strip_prefix("mut ") {
            s = after_mut.trim_start();
        }
    }
    strip_mir_generics(s)
}

fn find_matching_angle(s: &str) -> Option<usize> {
    let mut depth = 0usize;
    for (i, ch) in s.char_indices() {
        match ch {
            '<' => depth += 1,
            '>' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

fn split_top_level_as(s: &str) -> Option<(&str, &str)> {
    let mut depth = 0usize;
    let bytes = s.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'<' | b'(' | b'[' => depth += 1,
            b'>' | b')' | b']' => depth = depth.saturating_sub(1),
            b' ' if depth == 0 && s[i..].starts_with(" as ") => {
                return Some((&s[..i], &s[i + 4..]));
            }
            _ => {}
        }
    }
    None
}

fn strip_mir_generics(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut depth = 0usize;
    for ch in s.chars() {
        match ch {
            '<' => depth += 1,
            '>' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }
    out.replace("::::", "::")
        .trim_matches(':')
        .trim()
        .to_string()
}

fn qualify_crate_path(path: &str, crate_name: Option<&str>) -> String {
    let path = path.trim_start_matches("::");
    let Some(c) = crate_name else {
        return path.to_string();
    };
    if path.is_empty()
        || path == c
        || path
            .strip_prefix(c)
            .is_some_and(|rest| rest.starts_with("::"))
        || matches!(
            path.split("::").next(),
            Some("std" | "core" | "alloc" | "proc_macro")
        )
    {
        path.to_string()
    } else {
        format!("{c}::{path}")
    }
}

/// Parses a MIR call callee into either a `<Ty as Clone>::clone` type path or a normal path key.
enum ParsedCalleeKind {
    CloneTy(String),
    Path(String),
}

fn parse_mir_callee_kind(callee: &str) -> Option<ParsedCalleeKind> {
    let s = callee.trim();
    let s = s.strip_prefix("const ").unwrap_or(s).trim();
    if s.starts_with('<') {
        let close = find_matching_angle(s)?;
        let inner = s[1..close].trim();
        let tail = s[close + 1..].trim().strip_prefix("::")?;
        let method = mir_turbofish(tail).0.trim();
        if method.is_empty() {
            return None;
        }
        if let Some((ty, trait_part)) = split_top_level_as(inner) {
            if matches!(
                trait_part.trim(),
                "Clone" | "std::clone::Clone" | "core::clone::Clone"
            ) && method == "clone"
            {
                return Some(ParsedCalleeKind::CloneTy(ty.trim().into()));
            }
            return None;
        }
        let ty_base = strip_mir_generics(inner.strip_prefix("impl ").unwrap_or(inner).trim());
        return (!ty_base.is_empty())
            .then(|| ParsedCalleeKind::Path(format!("{ty_base}::{method}")));
    }
    if let Some(ty) = s.strip_suffix("::clone")
        && known_rc_clone(ty)
    {
        return Some(ParsedCalleeKind::CloneTy(ty.into()));
    }
    let path = strip_mir_generics(s);
    (!path.is_empty()).then_some(ParsedCalleeKind::Path(path))
}

fn known_rc_clone(ty: &str) -> bool {
    let (base, args) = ty.split_once('<').unwrap_or((ty, ""));
    matches!(
        base.trim_end_matches("::"),
        "std::sync::Arc" | "alloc::sync::Arc" | "std::rc::Rc" | "alloc::rc::Rc"
    ) && (args.is_empty()
        || matches!(
            split_top_level_commas(args.strip_suffix('>').unwrap_or(args)).as_slice(),
            [_] | [_, "std::alloc::Global" | "alloc::alloc::Global"]
        ))
}

fn known_clone(ty: &str) -> bool {
    ty.starts_with('&')
        || ty.starts_with("*const ")
        || ty.starts_with("*mut ")
        || is_primitive(ty)
        || matches!(ty, "()" | "std::string::String" | "alloc::string::String")
        || known_rc_clone(ty)
}

fn is_infallible_clone_callee_standalone(callee: &str) -> bool {
    matches!(parse_mir_callee_kind(callee), Some(ParsedCalleeKind::CloneTy(ty)) if known_clone(&ty))
}

/// Keys describing one parsed workspace MIR function for nounwind lookup.
struct MirFnIdentity {
    /// Inherent or free-function key (`crate::mod::Ty::method` or `crate::mod::func`).
    path_key: String,
    /// `(prev_seg_or_empty, last_seg)` tail for matching omitted intermediate modules.
    path_tail: (String, String),
    /// When `method == "clone"` on `&Ty`, `(ty_last_seg, full_ty_qual)`.
    clone_ty: Option<(String, String)>,
}

fn mir_fn_identity(func: &ParsedMirFn<'_>, crate_name: Option<&str>) -> Option<MirFnIdentity> {
    match &func.header {
        MirFnHeader::PathFn { segments } => {
            let last = segments.last()?.clone();
            let prev = segments
                .len()
                .checked_sub(2)
                .map(|i| segments[i].clone())
                .unwrap_or_default();
            let path_key = qualify_crate_path(&segments.join("::"), crate_name);
            Some(MirFnIdentity {
                path_key,
                path_tail: (prev, last),
                clone_ty: None,
            })
        }
        MirFnHeader::ImplMethod {
            module_prefix,
            method,
            ..
        } => {
            let (_, first_ty) = func.params.first()?;
            let ty_base = strip_receiver_ty(first_ty);
            if ty_base.is_empty() {
                return None;
            }
            let ty_last = ty_base.rsplit("::").next().unwrap_or(&ty_base).to_string();
            let full_ty = if !module_prefix.is_empty() && !ty_base.contains("::") {
                format!("{}::{ty_base}", module_prefix.join("::"))
            } else {
                ty_base
            };
            let full_ty_qual = qualify_crate_path(&full_ty, crate_name);
            let clone_ty = (method == "clone"
                && func.params.len() == 1
                && first_ty.trim_start().starts_with('&'))
            .then(|| (ty_last.clone(), full_ty_qual.clone()));
            Some(MirFnIdentity {
                path_key: format!("{full_ty_qual}::{method}"),
                path_tail: (ty_last, method.clone()),
                clone_ty,
            })
        }
    }
}

struct NounwindSummary {
    nounwind_paths: FxHashSet<String>,
    by_tail: FxHashMap<(String, String), Vec<(String, bool)>>,
    clones_by_ty: FxHashMap<String, Vec<(String, bool)>>,
}

impl NounwindSummary {
    fn is_infallible(&self, callee: &str, caller_crate: Option<&str>) -> bool {
        if is_infallible_vec_method(callee) || is_infallible_option_method(callee) {
            return true;
        }
        match parse_mir_callee_kind(callee) {
            Some(ParsedCalleeKind::CloneTy(ty_base)) => {
                if known_clone(&ty_base) {
                    return true;
                }
                let ty_last = ty_base.rsplit("::").next().unwrap_or(&ty_base);
                let Some(entries) = self.clones_by_ty.get(ty_last) else {
                    return false;
                };
                let ty_qual = qualify_crate_path(&ty_base, caller_crate);
                let mut matched_any = false;
                for (full_ty, is_nw) in entries {
                    if mir_base::matches_path(full_ty, &ty_qual)
                        || mir_base::matches_path(full_ty, &ty_base)
                    {
                        matched_any = true;
                        if !*is_nw {
                            return false;
                        }
                    }
                }
                matched_any
            }
            Some(ParsedCalleeKind::Path(path)) => {
                let qual = qualify_crate_path(&path, caller_crate);
                if self.nounwind_paths.contains(&qual) || self.nounwind_paths.contains(&path) {
                    return true;
                }
                let mut parts = path.rsplit("::");
                let Some(last) = parts.next() else {
                    return false;
                };
                let prev = parts.next().unwrap_or("");
                let Some(entries) = self.by_tail.get(&(prev.to_string(), last.to_string())) else {
                    return false;
                };
                let mut matched_any = false;
                for (full_key, is_nw) in entries {
                    if mir_base::matches_path(full_key, &qual)
                        || mir_base::matches_path(full_key, &path)
                    {
                        matched_any = true;
                        if !*is_nw {
                            return false;
                        }
                    }
                }
                matched_any
            }
            None => false,
        }
    }
}

/// Bottom-up fixed point over parsed workspace MIR: marks workspace functions (getters,
/// `#[derive(Clone)]`, etc.) whose normal blocks have no `assert`, `drop`, indirect call, or
/// fallible callee as `nounwind`.
fn compute_nounwind_summary<'a>(
    units: impl IntoIterator<Item = (Option<&'a str>, &'a [ParsedMirFn<'a>])>,
) -> NounwindSummary {
    let mut summary = NounwindSummary {
        nounwind_paths: FxHashSet::default(),
        by_tail: FxHashMap::default(),
        clones_by_ty: FxHashMap::default(),
    };
    struct Candidate<'a> {
        id: MirFnIdentity,
        crate_name: Option<&'a str>,
        callees: Vec<&'a str>,
        tail_idx: usize,
        clone_idx: Option<usize>,
    }
    let mut candidates: Vec<Candidate<'a>> = Vec::new();
    for (cname, fns) in units {
        for func in fns {
            let Some(id) = mir_fn_identity(func, cname) else {
                continue;
            };
            let tail_vec = summary.by_tail.entry(id.path_tail.clone()).or_default();
            let tail_idx = tail_vec.len();
            tail_vec.push((id.path_key.clone(), false));
            let clone_idx = id.clone_ty.as_ref().map(|(ty_last, full_ty)| {
                let cv = summary.clones_by_ty.entry(ty_last.clone()).or_default();
                let idx = cv.len();
                cv.push((full_ty.clone(), false));
                idx
            });

            let mut may_unwind = false;
            let mut callees = Vec::new();
            for bb in func.blocks.values() {
                if bb.is_cleanup {
                    continue;
                }
                let Some(term) = bb.terminator.map(str::trim) else {
                    continue;
                };
                if term.starts_with("goto -> ")
                    || term.starts_with("switchInt(")
                    || term.starts_with("falseEdge")
                    || term.starts_with("falseUnwind")
                    || term == "return;"
                    || term == "unreachable;"
                {
                    continue;
                }
                if term.starts_with("assert(")
                    || term.starts_with("drop(")
                    || term == "resume;"
                    || term.starts_with("terminate(")
                {
                    may_unwind = true;
                    break;
                }
                if let Some((before_arrow, _)) = term.rsplit_once("->") {
                    let (_, rhs) = mir_call_rhs(before_arrow);
                    if let Some(MirCall { callee, .. }) = bb.call_rhs(rhs) {
                        callees.push(*callee);
                    } else {
                        may_unwind = true;
                        break;
                    }
                } else {
                    may_unwind = true;
                    break;
                }
            }
            if !may_unwind {
                candidates.push(Candidate {
                    id,
                    crate_name: cname,
                    callees,
                    tail_idx,
                    clone_idx,
                });
            }
        }
    }
    for _ in 0..8 {
        let mut changed = false;
        for cand in &candidates {
            if summary.nounwind_paths.contains(&cand.id.path_key) {
                continue;
            }
            if cand
                .callees
                .iter()
                .all(|callee| summary.is_infallible(callee, cand.crate_name))
            {
                summary.nounwind_paths.insert(cand.id.path_key.clone());
                if let Some(vec) = summary.by_tail.get_mut(&cand.id.path_tail) {
                    vec[cand.tail_idx].1 = true;
                }
                if let (Some((ty_last, _)), Some(cidx)) = (&cand.id.clone_ty, cand.clone_idx)
                    && let Some(vec) = summary.clones_by_ty.get_mut(ty_last)
                {
                    vec[cidx].1 = true;
                }
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    summary
}

/// Parses `&mut _N` into `Some(N)`.
fn parse_mut_ref_local(rhs: &str) -> Option<u32> {
    let rest = rhs.trim().strip_prefix("&mut ")?.trim();
    parse_local_id(rest)
}

/// Parses `&mut (*_N)` into `Some(N)`.
fn parse_mut_reborrow_local(rhs: &str) -> Option<u32> {
    let rest = rhs.trim().strip_prefix("&mut ")?.trim();
    let inner = rest.strip_prefix('(')?.strip_suffix(')')?.trim();
    let target = inner.strip_prefix('*')?.trim();
    parse_local_id(target)
}

/// Parses `&mut (_N.k: std::vec::Vec<Elem>)` into `Some((N, Elem))`.
fn parse_struct_vec_field_mut_ref(rhs: &str) -> Option<(u32, &str)> {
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
fn parse_move_local(expr: &str) -> Option<u32> {
    let rest = expr.trim().strip_prefix("move ")?;
    parse_local_id(rest.trim())
}

/// Extracts local ids moved/copied directly as operands inside a struct or tuple aggregate RHS
/// (e.g. `VecHolder { items: move _2 }` or `(move _2, const 1_u32)`), returning `(local_id, is_move)`.
fn extract_aggregate_operand_locals(rhs: &str) -> Vec<(u32, bool)> {
    let s = rhs.trim();
    if s.starts_with('&') || s.starts_with("const ") || s.starts_with("discriminant(") {
        return Vec::new();
    }
    // Only consider struct literals (`Foo { ... }`), tuple structs (`Foo(...)`), or tuples (`(...)`).
    if !((s.contains('{') && s.ends_with('}')) || (s.contains('(') && s.ends_with(')'))) {
        return Vec::new();
    }
    let bytes = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let rem = &bytes[i..];
        let is_move = if rem.starts_with(b"move _") {
            Some(true)
        } else if rem.starts_with(b"copy _") {
            Some(false)
        } else {
            None
        };
        if let Some(moved) = is_move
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VecRefTarget {
    Unknown,
    LocalVec(usize),
    StructVecField(usize, usize),
    Conflict,
}

impl VecRefTarget {
    fn join(self, other: Self) -> Self {
        match (self, other) {
            (Self::Unknown, x) | (x, Self::Unknown) => x,
            (a, b) if a == b => a,
            _ => Self::Conflict,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LocalRefTarget {
    Unknown,
    Local(usize),
    Conflict,
}

impl LocalRefTarget {
    fn join(self, other: Self) -> Self {
        match (self, other) {
            (Self::Unknown, x) | (x, Self::Unknown) => x,
            (a, b) if a == b => a,
            _ => Self::Conflict,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
struct DropFlowState {
    bools: Vec<BoolVal>,
    vecs: Vec<bool>,
    vec_refs: Vec<VecRefTarget>,
    struct_vecs: Vec<u64>,
    enum_wraps: Vec<u8>,
    enum_refs: Vec<LocalRefTarget>,
}

impl DropFlowState {
    fn join_from(&mut self, other: &Self) -> bool {
        let mut changed = false;
        for (c, n) in self.bools.iter_mut().zip(other.bools.iter()) {
            let joined = c.join(*n);
            if joined != *c {
                *c = joined;
                changed = true;
            }
        }
        for (c, n) in self.vecs.iter_mut().zip(other.vecs.iter()) {
            let joined = *c || *n;
            if joined != *c {
                *c = joined;
                changed = true;
            }
        }
        for (c, n) in self.vec_refs.iter_mut().zip(other.vec_refs.iter()) {
            let joined = c.join(*n);
            if joined != *c {
                *c = joined;
                changed = true;
            }
        }
        for (c, n) in self.struct_vecs.iter_mut().zip(other.struct_vecs.iter()) {
            let joined = *c | *n;
            if joined != *c {
                *c = joined;
                changed = true;
            }
        }
        for (c, n) in self.enum_wraps.iter_mut().zip(other.enum_wraps.iter()) {
            let joined = *c | *n;
            if joined != *c {
                *c = joined;
                changed = true;
            }
        }
        for (c, n) in self.enum_refs.iter_mut().zip(other.enum_refs.iter()) {
            let joined = c.join(*n);
            if joined != *c {
                *c = joined;
                changed = true;
            }
        }
        changed
    }
}

/// Runs forward CFG reachability with sound boolean drop-flag constant propagation and MIR-evidenced
/// `Vec` live-contents tracking on `func`.
#[cfg(test)]
pub(crate) fn analyze_fn_drops(func: &ParsedMirFn) -> FnDropAnalysis {
    analyze_fn_drops_with(func, None, None)
}

/// A typed projection `drop((p: T))` site found in a basic block terminator.
struct ProjDropSite {
    bb_id: u32,
    is_cleanup: bool,
    ty: String,
    variant_guard: Option<(u32, u8)>,
}

/// Immutable per-function tracking plan for [`analyze_fn_drops_with`]: drop sites plus the
/// interned indices of tracked `bool`, `Vec`, `&mut Vec`, struct and enum-wrap locals.
struct DropPlan {
    all_local_drops: Vec<(u32, bool, u32)>,
    all_proj_drops: Vec<ProjDropSite>,
    tracked_idx: FxHashMap<u32, usize>,
    elem_ty_pool: Vec<String>,
    elem_ty_idx: HashMap<String, usize>,
    tracked_vec_idx: FxHashMap<u32, usize>,
    vec_elem_pool: Vec<Option<usize>>,
    tracked_ref_idx: FxHashMap<u32, usize>,
    struct_vec_idx: FxHashMap<u32, usize>,
    tracked_enum_ids: Vec<u32>,
    tracked_enum_idx: FxHashMap<u32, usize>,
    enum_wrap_kinds: Vec<EnumWrapKind>,
    tracked_enum_ref_idx: FxHashMap<u32, usize>,
}

impl DropPlan {
    fn build(func: &ParsedMirFn<'_>) -> Option<(Self, DropFlowState)> {
        // Collect every basic block that executes a local `drop(_N)` or typed projection `drop((p: T))`.
        let mut all_local_drops: Vec<(u32, bool, u32)> = Vec::new();
        let mut all_proj_drops: Vec<ProjDropSite> = Vec::new();
        for bb in func.blocks.values() {
            if let Some(term) = bb.terminator {
                if let Some(local) = parse_local_drop_terminator(term) {
                    all_local_drops.push((bb.id, bb.is_cleanup, local));
                } else if let Some((ty, variant_guard)) =
                    parse_typed_projection_drop_terminator(term)
                {
                    all_proj_drops.push(ProjDropSite {
                        bb_id: bb.id,
                        is_cleanup: bb.is_cleanup,
                        ty,
                        variant_guard,
                    });
                }
            }
        }
        if (all_local_drops.is_empty() && all_proj_drops.is_empty())
            || !func.blocks.contains_key(&0)
        {
            return None;
        }

        // Track non-address-taken `bool` locals (never parameters).
        let param_ids: FxHashSet<u32> = func.params.iter().map(|(id, _)| *id).collect();
        let mut addr_taken = FxHashSet::default();
        for bb in func.blocks.values() {
            for stmt in &bb.stmts {
                line_takes_addr_of_local(stmt, &mut addr_taken);
            }
            if let Some(term) = bb.terminator {
                line_takes_addr_of_local(term, &mut addr_taken);
            }
        }
        let mut tracked_ids: Vec<u32> = func
            .locals
            .iter()
            .filter(|(id, ty)| {
                ty.as_str() == "bool" && !param_ids.contains(id) && !addr_taken.contains(id)
            })
            .map(|(id, _)| *id)
            .collect();
        tracked_ids.sort_unstable();
        let tracked_idx: FxHashMap<u32, usize> = tracked_ids
            .iter()
            .enumerate()
            .map(|(idx, &id)| (id, idx))
            .collect();
        let n_tracked = tracked_ids.len();

        // Track non-param `Vec<Elem>` locals, `&mut Vec<Elem>` ref locals, and struct locals that
        // receive a tracked `Vec` or have a `&mut (_N.k: Vec<Elem>)` field borrow.
        let mut elem_ty_pool: Vec<String> = Vec::new();
        let mut elem_ty_idx: HashMap<String, usize> = HashMap::new();
        let mut intern_elem = |elem: &str| -> Option<usize> {
            if let Some(&idx) = elem_ty_idx.get(elem) {
                return Some(idx);
            }
            if elem_ty_pool.len() >= 64 {
                return None;
            }
            let idx = elem_ty_pool.len();
            elem_ty_pool.push(elem.to_string());
            elem_ty_idx.insert(elem.to_string(), idx);
            Some(idx)
        };

        let mut tracked_vec_ids: Vec<u32> = func
            .locals
            .iter()
            .filter(|(id, ty)| !param_ids.contains(id) && parse_vec_elem_type(ty).is_some())
            .map(|(id, _)| *id)
            .collect();
        tracked_vec_ids.sort_unstable();
        let tracked_vec_idx: FxHashMap<u32, usize> = tracked_vec_ids
            .iter()
            .enumerate()
            .map(|(idx, &id)| (id, idx))
            .collect();
        let mut vec_elem_pool: Vec<Option<usize>> = Vec::with_capacity(tracked_vec_ids.len());
        for &id in &tracked_vec_ids {
            let elem = parse_vec_elem_type(&func.locals[&id]).and_then(&mut intern_elem);
            vec_elem_pool.push(elem);
        }

        let mut tracked_ref_ids: Vec<u32> = func
            .locals
            .iter()
            .filter(|(id, ty)| !param_ids.contains(id) && parse_mut_ref_vec_elem(ty).is_some())
            .map(|(id, _)| *id)
            .collect();
        tracked_ref_ids.sort_unstable();
        let tracked_ref_idx: FxHashMap<u32, usize> = tracked_ref_ids
            .iter()
            .enumerate()
            .map(|(idx, &id)| (id, idx))
            .collect();

        // Pre-scan for struct locals that may hold a proven-live `Vec` (either initialized via an
        // aggregate referencing a tracked `Vec`, or mutated via `&mut (_owner.k: Vec<Elem>)`).
        let mut struct_vec_set: FxHashSet<u32> = FxHashSet::default();
        if !tracked_vec_ids.is_empty() || !tracked_ref_ids.is_empty() {
            for bb in func.blocks.values() {
                for stmt in &bb.stmts {
                    let s = stmt.trim().trim_end_matches(';').trim();
                    let Some((lhs_raw, rhs_raw)) = s.split_once('=') else {
                        continue;
                    };
                    let lhs = lhs_raw.trim();
                    let rhs = rhs_raw.trim();
                    if let Some(lhs_id) = parse_local_id(lhs) {
                        if let Some((owner, elem)) = parse_struct_vec_field_mut_ref(rhs) {
                            if !param_ids.contains(&owner)
                                && !tracked_vec_idx.contains_key(&owner)
                                && func.locals.contains_key(&owner)
                            {
                                struct_vec_set.insert(owner);
                                let _ = intern_elem(elem);
                            }
                        } else if !param_ids.contains(&lhs_id)
                            && !tracked_vec_idx.contains_key(&lhs_id)
                            && !tracked_ref_idx.contains_key(&lhs_id)
                            && !tracked_idx.contains_key(&lhs_id)
                            && func.locals.contains_key(&lhs_id)
                            && extract_aggregate_operand_locals(rhs)
                                .iter()
                                .any(|(op, _)| tracked_vec_idx.contains_key(op))
                        {
                            struct_vec_set.insert(lhs_id);
                        }
                    }
                }
            }
            // Include locals that receive copies/moves or outer aggregates from already-marked struct locals.
            loop {
                let before = struct_vec_set.len();
                for bb in func.blocks.values() {
                    for stmt in &bb.stmts {
                        let s = stmt.trim().trim_end_matches(';').trim();
                        let Some((lhs_raw, rhs_raw)) = s.split_once('=') else {
                            continue;
                        };
                        let Some(lhs_id) = parse_local_id(lhs_raw.trim()) else {
                            continue;
                        };
                        if param_ids.contains(&lhs_id)
                            || tracked_vec_idx.contains_key(&lhs_id)
                            || tracked_ref_idx.contains_key(&lhs_id)
                            || tracked_idx.contains_key(&lhs_id)
                            || !func.locals.contains_key(&lhs_id)
                        {
                            continue;
                        }
                        let rhs = rhs_raw.trim();
                        let from_struct = parse_copy_or_move_local(rhs)
                            .is_some_and(|op| struct_vec_set.contains(&op))
                            || extract_aggregate_operand_locals(rhs)
                                .iter()
                                .any(|(op, _)| struct_vec_set.contains(op));
                        if from_struct {
                            struct_vec_set.insert(lhs_id);
                        }
                    }
                }
                if struct_vec_set.len() == before {
                    break;
                }
            }
        }
        let mut tracked_enum_ids: Vec<u32> = func
            .locals
            .iter()
            .filter(|(id, ty)| !param_ids.contains(id) && parse_enum_wrap_type(ty).is_some())
            .map(|(id, _)| *id)
            .collect();
        tracked_enum_ids.sort_unstable();
        let tracked_enum_idx: FxHashMap<u32, usize> = tracked_enum_ids
            .iter()
            .enumerate()
            .map(|(idx, &id)| (id, idx))
            .collect();
        let enum_wrap_kinds: Vec<EnumWrapKind> = tracked_enum_ids
            .iter()
            .map(|id| parse_enum_wrap_type(&func.locals[id]).expect("tracked enum wrap"))
            .collect();

        let mut tracked_enum_ref_ids: Vec<u32> = func
            .locals
            .iter()
            .filter(|(id, ty)| !param_ids.contains(id) && parse_mut_ref_enum_wrap(ty).is_some())
            .map(|(id, _)| *id)
            .collect();
        tracked_enum_ref_ids.sort_unstable();
        let tracked_enum_ref_idx: FxHashMap<u32, usize> = tracked_enum_ref_ids
            .iter()
            .enumerate()
            .map(|(idx, &id)| (id, idx))
            .collect();

        // Include `Option::take` / `Option::replace` receiver locals that hold a tracked `Vec` so
        // `struct_vecs` transfers cleanly on `Option<Vec<T>>::take`.
        if !struct_vec_set.is_empty() {
            for &eid in &tracked_enum_ids {
                if let EnumWrapKind::Option(inner) = &enum_wrap_kinds[tracked_enum_idx[&eid]]
                    && parse_vec_elem_type(inner).is_some()
                {
                    struct_vec_set.insert(eid);
                }
            }
        }

        let mut struct_vec_ids: Vec<u32> = struct_vec_set.into_iter().collect();
        struct_vec_ids.sort_unstable();
        let struct_vec_idx: FxHashMap<u32, usize> = struct_vec_ids
            .iter()
            .enumerate()
            .map(|(idx, &id)| (id, idx))
            .collect();

        let init_state = DropFlowState {
            bools: vec![BoolVal::Top; n_tracked],
            vecs: vec![false; tracked_vec_ids.len()],
            vec_refs: vec![VecRefTarget::Unknown; tracked_ref_ids.len()],
            struct_vecs: vec![0; struct_vec_ids.len()],
            enum_wraps: vec![0; tracked_enum_ids.len()],
            enum_refs: vec![LocalRefTarget::Unknown; tracked_enum_ref_ids.len()],
        };
        Some((
            Self {
                all_local_drops,
                all_proj_drops,
                tracked_idx,
                elem_ty_pool,
                elem_ty_idx,
                tracked_vec_idx,
                vec_elem_pool,
                tracked_ref_idx,
                struct_vec_idx,
                tracked_enum_ids,
                tracked_enum_idx,
                enum_wrap_kinds,
                tracked_enum_ref_idx,
            },
            init_state,
        ))
    }

    /// Applies one MIR statement to `st`.
    fn transfer_stmt(&self, st: &mut DropFlowState, stmt: &str) {
        let Self {
            tracked_idx,
            elem_ty_idx,
            tracked_vec_idx,
            vec_elem_pool,
            tracked_ref_idx,
            struct_vec_idx,
            tracked_enum_idx,
            enum_wrap_kinds,
            tracked_enum_ref_idx,
            ..
        } = self;
        let s = stmt.trim().trim_end_matches(';').trim();
        if let Some(inner) = s
            .strip_prefix("StorageDead(")
            .and_then(|r| r.strip_suffix(')'))
        {
            if let Some(id) = parse_local_id(inner.trim()) {
                if let Some(&idx) = tracked_idx.get(&id) {
                    st.bools[idx] = BoolVal::Top;
                }
                if let Some(&vidx) = tracked_vec_idx.get(&id) {
                    st.vecs[vidx] = false;
                    for r in &mut st.vec_refs {
                        if *r == VecRefTarget::LocalVec(vidx) {
                            *r = VecRefTarget::Unknown;
                        }
                    }
                }
                if let Some(&ridx) = tracked_ref_idx.get(&id) {
                    st.vec_refs[ridx] = VecRefTarget::Unknown;
                }
                if let Some(&sidx) = struct_vec_idx.get(&id) {
                    st.struct_vecs[sidx] = 0;
                    for r in &mut st.vec_refs {
                        if matches!(*r, VecRefTarget::StructVecField(o, _) if o == sidx) {
                            *r = VecRefTarget::Unknown;
                        }
                    }
                }
                if let Some(&eidx) = tracked_enum_idx.get(&id) {
                    st.enum_wraps[eidx] = 0;
                    for r in &mut st.enum_refs {
                        if *r == LocalRefTarget::Local(eidx) {
                            *r = LocalRefTarget::Unknown;
                        }
                    }
                }
                if let Some(&eridx) = tracked_enum_ref_idx.get(&id) {
                    st.enum_refs[eridx] = LocalRefTarget::Unknown;
                }
            }
            return;
        }
        if let Some((lhs_raw, rhs_raw)) = s.split_once('=') {
            let lhs = lhs_raw.trim();
            let rhs = rhs_raw.trim();
            if let Some(id) = parse_local_id(lhs) {
                if let Some(&eidx) = tracked_enum_idx.get(&id) {
                    let is_result = matches!(enum_wrap_kinds[eidx], EnumWrapKind::Result(_, _));
                    let live_mask = if let Some(src) = parse_copy_or_move_local(rhs)
                        && let Some(&src_eidx) = tracked_enum_idx.get(&src)
                    {
                        let was = st.enum_wraps[src_eidx];
                        if parse_move_local(rhs).is_some() {
                            st.enum_wraps[src_eidx] = 0;
                        }
                        was
                    } else {
                        classify_enum_variant_ctor(rhs, is_result).unwrap_or(ENUM_UNKNOWN)
                    };
                    st.enum_wraps[eidx] = live_mask;
                } else if let Some(&eridx) = tracked_enum_ref_idx.get(&id) {
                    st.enum_refs[eridx] = if let Some(e_id) = parse_mut_ref_local(rhs)
                        && let Some(&eidx) = tracked_enum_idx.get(&e_id)
                    {
                        LocalRefTarget::Local(eidx)
                    } else if let Some(src_r) =
                        parse_copy_or_move_local(rhs).or_else(|| parse_mut_reborrow_local(rhs))
                        && let Some(&src_eridx) = tracked_enum_ref_idx.get(&src_r)
                    {
                        st.enum_refs[src_eridx]
                    } else {
                        LocalRefTarget::Unknown
                    };
                } else {
                    if let Some(src) = parse_move_local(rhs)
                        && let Some(&eidx) = tracked_enum_idx.get(&src)
                    {
                        st.enum_wraps[eidx] = 0;
                    }
                    for (op, moved) in extract_aggregate_operand_locals(rhs) {
                        if moved && let Some(&eidx) = tracked_enum_idx.get(&op) {
                            st.enum_wraps[eidx] = 0;
                        }
                    }
                }
                if let Some(&idx) = tracked_idx.get(&id) {
                    st.bools[idx] = if rhs == "const false" {
                        BoolVal::False
                    } else if rhs == "const true" {
                        BoolVal::True
                    } else if let Some(src) = parse_copy_or_move_local(rhs) {
                        tracked_idx
                            .get(&src)
                            .map_or(BoolVal::Top, |&sidx| st.bools[sidx])
                    } else if let Some(inner) =
                        rhs.strip_prefix("Not(").and_then(|r| r.strip_suffix(')'))
                        && let Some(src) = parse_copy_or_move_local(inner)
                    {
                        tracked_idx
                            .get(&src)
                            .map_or(BoolVal::Top, |&sidx| st.bools[sidx].negate())
                    } else {
                        BoolVal::Top
                    };
                } else if let Some(&vidx) = tracked_vec_idx.get(&id) {
                    let live = parse_copy_or_move_local(rhs)
                        .and_then(|src| tracked_vec_idx.get(&src).copied())
                        .is_some_and(|src_vidx| {
                            let was = st.vecs[src_vidx];
                            if parse_move_local(rhs).is_some() {
                                st.vecs[src_vidx] = false;
                            }
                            was
                        });
                    st.vecs[vidx] = live;
                } else if let Some(&ridx) = tracked_ref_idx.get(&id) {
                    st.vec_refs[ridx] = if let Some(v_id) = parse_mut_ref_local(rhs)
                        && let Some(&vidx) = tracked_vec_idx.get(&v_id)
                    {
                        VecRefTarget::LocalVec(vidx)
                    } else if let Some((owner, elem)) = parse_struct_vec_field_mut_ref(rhs)
                        && let Some(&sidx) = struct_vec_idx.get(&owner)
                        && let Some(&pidx) = elem_ty_idx.get(elem)
                    {
                        VecRefTarget::StructVecField(sidx, pidx)
                    } else if let Some(src_r) =
                        parse_copy_or_move_local(rhs).or_else(|| parse_mut_reborrow_local(rhs))
                        && let Some(&src_ridx) = tracked_ref_idx.get(&src_r)
                    {
                        st.vec_refs[src_ridx]
                    } else {
                        VecRefTarget::Unknown
                    };
                } else if let Some(&sidx) = struct_vec_idx.get(&id) {
                    if let Some(src) = parse_copy_or_move_local(rhs)
                        && let Some(&src_sidx) = struct_vec_idx.get(&src)
                    {
                        let was = st.struct_vecs[src_sidx];
                        if parse_move_local(rhs).is_some() {
                            st.struct_vecs[src_sidx] = 0;
                        }
                        st.struct_vecs[sidx] = was;
                    } else {
                        let mut mask = 0u64;
                        for (op, moved) in extract_aggregate_operand_locals(rhs) {
                            if let Some(&vidx) = tracked_vec_idx.get(&op) {
                                if st.vecs[vidx]
                                    && let Some(pidx) = vec_elem_pool[vidx]
                                {
                                    mask |= 1u64 << pidx;
                                }
                                if moved {
                                    st.vecs[vidx] = false;
                                }
                            } else if let Some(&src_sidx) = struct_vec_idx.get(&op) {
                                mask |= st.struct_vecs[src_sidx];
                                if moved {
                                    st.struct_vecs[src_sidx] = 0;
                                }
                            }
                        }
                        st.struct_vecs[sidx] = mask;
                    }
                } else {
                    // Moving a tracked `Vec` or struct local into any untracked destination
                    // (e.g. a temporary before a call or return slot `_0`) transfers ownership
                    // out of the source local.
                    if let Some(src) = parse_move_local(rhs) {
                        if let Some(&vidx) = tracked_vec_idx.get(&src) {
                            st.vecs[vidx] = false;
                        }
                        if let Some(&sidx) = struct_vec_idx.get(&src) {
                            st.struct_vecs[sidx] = 0;
                        }
                    }
                    for (op, moved) in extract_aggregate_operand_locals(rhs) {
                        if moved {
                            if let Some(&vidx) = tracked_vec_idx.get(&op) {
                                st.vecs[vidx] = false;
                            }
                            if let Some(&sidx) = struct_vec_idx.get(&op) {
                                st.struct_vecs[sidx] = 0;
                            }
                        }
                    }
                }
            }
        }
    }

    /// Applies the block terminator `term` to `st` and returns the successor edge states.
    fn transfer_terminator<'mir>(
        &self,
        func: &ParsedMirFn<'mir>,
        bb: &MirBasicBlock<'mir>,
        nounwind: Option<&NounwindSummary>,
        caller_crate: Option<&str>,
        st: DropFlowState,
        term: &'mir str,
    ) -> Vec<(u32, DropFlowState)> {
        let Self {
            tracked_idx,
            tracked_vec_idx,
            tracked_ref_idx,
            struct_vec_idx,
            tracked_enum_ids,
            tracked_enum_idx,
            tracked_enum_ref_idx,
            ..
        } = self;
        let mut edges: Vec<(u32, DropFlowState)> = Vec::new();

        if let Some(rest) = term.strip_prefix("goto -> ") {
            if let Some(tgt) = parse_bb_id(rest.trim_end_matches(';')) {
                edges.push((tgt, st));
            }
        } else if let Some(rest) = term.strip_prefix("switchInt(") {
            if let Some((scrut, arrow_rest)) = rest.split_once(") -> ") {
                let scrut = scrut.trim();
                let arms_str = arrow_rest
                    .trim()
                    .trim_end_matches(';')
                    .trim()
                    .strip_prefix('[')
                    .and_then(|r| r.strip_suffix(']'))
                    .unwrap_or("");
                let mut arms: Vec<(&str, u32)> = Vec::new();
                for arm in arms_str.split(',') {
                    if let Some((k, tgt)) = arm.split_once(':')
                        && let Some(bb_t) = parse_bb_id(tgt.trim())
                    {
                        arms.push((k.trim(), bb_t));
                    }
                }
                let scrut_idx =
                    parse_copy_or_move_local(scrut).and_then(|id| tracked_idx.get(&id).copied());
                let val = if scrut == "const false"
                    || scrut.starts_with("const 0_")
                    || scrut == "const 0"
                {
                    BoolVal::False
                } else if scrut == "const true"
                    || scrut.starts_with("const 1_")
                    || scrut == "const 1"
                {
                    BoolVal::True
                } else {
                    scrut_idx.map_or(BoolVal::Top, |idx| st.bools[idx])
                };

                match val {
                    BoolVal::False => {
                        let mut matched = false;
                        for &(k, tgt) in &arms {
                            if k == "0" || k == "false" {
                                edges.push((tgt, st.clone()));
                                matched = true;
                            }
                        }
                        if !matched {
                            for &(k, tgt) in &arms {
                                if k == "otherwise" {
                                    edges.push((tgt, st.clone()));
                                }
                            }
                        }
                    }
                    BoolVal::True => {
                        let mut matched = false;
                        for &(k, tgt) in &arms {
                            if k == "1" || k == "true" {
                                edges.push((tgt, st.clone()));
                                matched = true;
                            }
                        }
                        if !matched {
                            for &(k, tgt) in &arms {
                                if k == "otherwise" {
                                    edges.push((tgt, st.clone()));
                                }
                            }
                        }
                    }
                    BoolVal::Top => {
                        let has_false_arm = arms.iter().any(|(k, _)| *k == "0" || *k == "false");
                        let has_true_arm = arms.iter().any(|(k, _)| *k == "1" || *k == "true");
                        for &(k, tgt) in &arms {
                            let mut nst = st.clone();
                            if let Some(idx) = scrut_idx {
                                if k == "0" || k == "false" {
                                    nst.bools[idx] = BoolVal::False;
                                } else if k == "1" || k == "true" {
                                    nst.bools[idx] = BoolVal::True;
                                } else if k == "otherwise" {
                                    if has_false_arm && !has_true_arm {
                                        nst.bools[idx] = BoolVal::True;
                                    } else if has_true_arm && !has_false_arm {
                                        nst.bools[idx] = BoolVal::False;
                                    }
                                }
                            }
                            edges.push((tgt, nst));
                        }
                    }
                }
            }
        } else if term.starts_with("falseEdge") || term.starts_with("falseUnwind") {
            if let Some((_, after)) = term.split_once("->") {
                for (label, tgt) in parse_labeled_targets(after) {
                    if label == "real" {
                        edges.push((tgt, st.clone()));
                    }
                }
            }
        } else if term == "return;"
            || term == "resume;"
            || term == "unreachable;"
            || term.starts_with("terminate(")
            || term.starts_with("tailcall ")
        {
            // No successors.
        } else if let Some((before_arrow, after_arrow)) = term.rsplit_once("->") {
            // Call, drop, assert, yield, inline asm.
            let (ret_lhs_id, rhs) = mir_call_rhs(before_arrow);
            let ret_lhs_bool = ret_lhs_id.and_then(|id| tracked_idx.get(&id).copied());
            let parsed_call = bb.call_rhs(rhs);
            // Any `Vec` or struct local moved as a call argument transfers ownership to the callee
            // before the call body executes (on both return and unwind paths).
            let mut post_move_st = st.clone();
            if let Some(MirCall { args, .. }) = parsed_call {
                for arg in args {
                    if let Some(moved_id) = parse_move_local(arg) {
                        if let Some(&vidx) = tracked_vec_idx.get(&moved_id) {
                            post_move_st.vecs[vidx] = false;
                        }
                        if let Some(&sidx) = struct_vec_idx.get(&moved_id) {
                            post_move_st.struct_vecs[sidx] = 0;
                        }
                        if let Some(&eidx) = tracked_enum_idx.get(&moved_id) {
                            post_move_st.enum_wraps[eidx] = 0;
                        }
                    }
                }
            }
            let infallible_call = parsed_call.is_some_and(|MirCall { callee, .. }| {
                if let Some(nw) = nounwind {
                    nw.is_infallible(callee, caller_crate)
                } else {
                    is_infallible_vec_method(callee)
                        || is_infallible_option_method(callee)
                        || is_infallible_clone_callee_standalone(callee)
                }
            });
            for (label, tgt) in parse_labeled_targets(after_arrow) {
                if label == "unwind" && infallible_call {
                    continue;
                }
                let mut nst = post_move_st.clone();
                if matches!(label, "return" | "success" | "resume" | "target") {
                    if let Some(idx) = ret_lhs_bool {
                        nst.bools[idx] = BoolVal::Top;
                    }
                    let mut transferred_enum: Option<u8> = None;
                    let mut transferred_struct_vec: u64 = 0;
                    if let Some(MirCall { callee, args, .. }) = parsed_call {
                        let opt_op = classify_option_mut_callee(callee);
                        if matches!(opt_op, OptionMutOp::Take | OptionMutOp::Replace)
                            && let Some(arg0) = args.first()
                            && let Some(arg0_id) = parse_copy_or_move_local(arg0)
                            && let Some(&eridx) = tracked_enum_ref_idx.get(&arg0_id)
                            && let LocalRefTarget::Local(src_eidx) = st.enum_refs[eridx]
                        {
                            transferred_enum = Some(st.enum_wraps[src_eidx]);
                            if let Some(&src_sidx) = struct_vec_idx.get(&tracked_enum_ids[src_eidx])
                            {
                                transferred_struct_vec = st.struct_vecs[src_sidx];
                            }
                        }
                    }
                    if let Some(lhs_id) = ret_lhs_id {
                        if let Some(&vidx) = tracked_vec_idx.get(&lhs_id) {
                            let is_live = parsed_call
                                .and_then(|call| classify_vec_ctor_call(call, &func.locals))
                                .unwrap_or(false);
                            nst.vecs[vidx] = is_live;
                        }
                        if let Some(&ridx) = tracked_ref_idx.get(&lhs_id) {
                            nst.vec_refs[ridx] = VecRefTarget::Unknown;
                        }
                        if let Some(&sidx) = struct_vec_idx.get(&lhs_id) {
                            nst.struct_vecs[sidx] = transferred_struct_vec;
                        }
                        if let Some(&eidx) = tracked_enum_idx.get(&lhs_id) {
                            nst.enum_wraps[eidx] = transferred_enum.unwrap_or(ENUM_UNKNOWN);
                        }
                        if let Some(&eridx) = tracked_enum_ref_idx.get(&lhs_id) {
                            nst.enum_refs[eridx] = LocalRefTarget::Unknown;
                        }
                    }
                    if let Some(MirCall { callee, args, .. }) = parsed_call {
                        let opt_op = classify_option_mut_callee(callee);
                        for (aidx, arg) in args.iter().enumerate() {
                            let Some(arg_id) = parse_copy_or_move_local(arg) else {
                                continue;
                            };
                            let Some(&eridx) = tracked_enum_ref_idx.get(&arg_id) else {
                                continue;
                            };
                            let LocalRefTarget::Local(target_eidx) = st.enum_refs[eridx] else {
                                continue;
                            };
                            let eff = if aidx == 0 {
                                opt_op
                            } else {
                                OptionMutOp::ClearOrUnknown
                            };
                            match eff {
                                OptionMutOp::InsertLive | OptionMutOp::Replace => {
                                    nst.enum_wraps[target_eidx] = 1;
                                }
                                OptionMutOp::Take | OptionMutOp::ClearOrUnknown => {
                                    nst.enum_wraps[target_eidx] =
                                        if matches!(eff, OptionMutOp::Take) {
                                            0
                                        } else {
                                            ENUM_UNKNOWN
                                        };
                                    if let Some(&sidx) =
                                        struct_vec_idx.get(&tracked_enum_ids[target_eidx])
                                    {
                                        nst.struct_vecs[sidx] = 0;
                                    }
                                }
                            }
                        }
                    }
                    // Apply `&mut Vec` method effects on the normal return edge only (not on
                    // unwind, so e.g. an OOM unwind during `Vec::push` on an empty Vec stays empty).
                    if let Some(MirCall { callee, args, .. }) = parsed_call {
                        let op = classify_vec_mut_callee(callee);
                        if op != VecMutOp::Preserve {
                            // If `arg0` is a `&mut Vec` ref local, apply `op` to its target; if any
                            // other argument passes a `&mut Vec` ref local to an unknown callee,
                            // conservatively clear its proven liveness.
                            for (aidx, arg) in args.iter().enumerate() {
                                let Some(arg_id) = parse_copy_or_move_local(arg) else {
                                    continue;
                                };
                                let Some(&ridx) = tracked_ref_idx.get(&arg_id) else {
                                    continue;
                                };
                                let eff = if aidx == 0 {
                                    op
                                } else {
                                    VecMutOp::ClearOrUnknown
                                };
                                match (eff, st.vec_refs[ridx]) {
                                    (VecMutOp::Insert, VecRefTarget::LocalVec(vidx)) => {
                                        nst.vecs[vidx] = true;
                                    }
                                    (
                                        VecMutOp::Insert,
                                        VecRefTarget::StructVecField(sidx, pidx),
                                    ) => {
                                        nst.struct_vecs[sidx] |= 1u64 << pidx;
                                    }
                                    (VecMutOp::ClearOrUnknown, VecRefTarget::LocalVec(vidx)) => {
                                        nst.vecs[vidx] = false;
                                    }
                                    (
                                        VecMutOp::ClearOrUnknown,
                                        VecRefTarget::StructVecField(sidx, pidx),
                                    ) => {
                                        nst.struct_vecs[sidx] &= !(1u64 << pidx);
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                }
                edges.push((tgt, nst));
            }
        }
        edges
    }

    /// Aggregates live vs dead drops from the recorded pre-`drop(` terminator states.
    fn summarize(
        self,
        func: &ParsedMirFn<'_>,
        pre_term_state: &FxHashMap<u32, DropFlowState>,
    ) -> FnDropAnalysis {
        let Self {
            all_local_drops,
            all_proj_drops,
            elem_ty_pool,
            tracked_vec_idx,
            vec_elem_pool,
            struct_vec_idx,
            tracked_enum_idx,
            enum_wrap_kinds,
            ..
        } = self;
        let mut out = FnDropAnalysis::default();

        // Aggregate live vs dead local drops.
        let param_map: FxHashMap<u32, &str> = func
            .params
            .iter()
            .map(|(id, ty)| (*id, ty.as_str()))
            .collect();
        let mut live_by_local: FxHashMap<u32, (bool, bool)> = FxHashMap::default();
        let mut live_vecs_by_local: FxHashMap<u32, FxHashMap<usize, (bool, bool)>> =
            FxHashMap::default();
        let mut live_enums_by_local: FxHashMap<u32, [(bool, bool); 2]> = FxHashMap::default();
        let mut dead_set: FxHashSet<u32> = FxHashSet::default();

        for (bb_id, is_cleanup, local) in all_local_drops {
            if let Some(st) = pre_term_state.get(&bb_id) {
                let entry = live_by_local.entry(local).or_insert((false, false));
                if is_cleanup {
                    entry.1 = true;
                } else {
                    entry.0 = true;
                }
                if let Some(&eidx) = tracked_enum_idx.get(&local)
                    && (st.enum_wraps[eidx] & 0b11) != 0
                {
                    let mask = st.enum_wraps[eidx];
                    let slots = live_enums_by_local.entry(local).or_default();
                    for (bit, slot) in slots.iter_mut().enumerate() {
                        if (mask & (1u8 << bit)) != 0 {
                            if is_cleanup {
                                slot.1 = true;
                            } else {
                                slot.0 = true;
                            }
                        }
                    }
                }
                if let Some(&vidx) = tracked_vec_idx.get(&local)
                    && st.vecs[vidx]
                    && let Some(pidx) = vec_elem_pool[vidx]
                {
                    let ve = live_vecs_by_local
                        .entry(local)
                        .or_default()
                        .entry(pidx)
                        .or_insert((false, false));
                    if is_cleanup {
                        ve.1 = true;
                    } else {
                        ve.0 = true;
                    }
                }
                if let Some(&sidx) = struct_vec_idx.get(&local)
                    && st.struct_vecs[sidx] != 0
                {
                    let mask = st.struct_vecs[sidx];
                    for pidx in 0..elem_ty_pool.len() {
                        if (mask & (1u64 << pidx)) != 0 {
                            let ve = live_vecs_by_local
                                .entry(local)
                                .or_default()
                                .entry(pidx)
                                .or_insert((false, false));
                            if is_cleanup {
                                ve.1 = true;
                            } else {
                                ve.0 = true;
                            }
                        }
                    }
                }
            } else {
                dead_set.insert(local);
            }
        }

        let mut live_locals: Vec<u32> = live_by_local.keys().copied().collect();
        live_locals.sort_unstable();
        for local in live_locals {
            let (has_normal, has_cleanup) = live_by_local[&local];
            let (is_param, ty) = if let Some(&ty) = param_map.get(&local) {
                (true, ty.to_string())
            } else if let Some(ty) = func.locals.get(&local) {
                (false, ty.clone())
            } else {
                continue;
            };
            let path_kind = match (has_normal, has_cleanup) {
                (true, true) => DropPathKind::NormalAndUnwind,
                (true, false) => DropPathKind::NormalOnly,
                (false, true) => DropPathKind::UnwindOnly,
                (false, false) => continue,
            };
            let mut proven_vec_elems = Vec::new();
            if let Some(map) = live_vecs_by_local.get(&local) {
                let mut idxs: Vec<usize> = map.keys().copied().collect();
                idxs.sort_unstable();
                for pidx in idxs {
                    let (vn, vu) = map[&pidx];
                    let vkind = match (vn, vu) {
                        (true, true) => DropPathKind::NormalAndUnwind,
                        (true, false) => DropPathKind::NormalOnly,
                        (false, true) => DropPathKind::UnwindOnly,
                        (false, false) => continue,
                    };
                    proven_vec_elems.push((elem_ty_pool[pidx].clone(), vkind));
                }
            }
            let mut proven_enum_inners = Vec::new();
            if let Some(slots) = live_enums_by_local.get(&local)
                && let Some(&eidx) = tracked_enum_idx.get(&local)
            {
                let kind_of = |(n, u)| match (n, u) {
                    (true, true) => Some(DropPathKind::NormalAndUnwind),
                    (true, false) => Some(DropPathKind::NormalOnly),
                    (false, true) => Some(DropPathKind::UnwindOnly),
                    (false, false) => None,
                };
                match &enum_wrap_kinds[eidx] {
                    EnumWrapKind::Option(inner) => {
                        if let Some(ekind) = kind_of(slots[0]) {
                            proven_enum_inners.push((inner.clone(), ekind));
                        }
                    }
                    EnumWrapKind::Result(ok_ty, err_ty) => {
                        if let Some(ekind) = kind_of(slots[0]) {
                            proven_enum_inners.push((ok_ty.clone(), ekind));
                        }
                        if let Some(ekind) = kind_of(slots[1]) {
                            proven_enum_inners.push((err_ty.clone(), ekind));
                        }
                    }
                }
            }
            out.live.push(LiveLocalDrop {
                local,
                is_param,
                ty,
                path_kind,
                proven_vec_elems,
                proven_enum_inners,
            });
        }
        let mut live_proj_by_ty: HashMap<String, (bool, bool)> = HashMap::new();
        for proj in all_proj_drops {
            let Some(st) = pre_term_state.get(&proj.bb_id) else {
                continue;
            };
            if let Some((enum_local, bit)) = proj.variant_guard
                && let Some(&eidx) = tracked_enum_idx.get(&enum_local)
                && (st.enum_wraps[eidx] & (bit | ENUM_UNKNOWN)) == 0
            {
                continue;
            }
            let entry = live_proj_by_ty.entry(proj.ty).or_insert((false, false));
            if proj.is_cleanup {
                entry.1 = true;
            } else {
                entry.0 = true;
            }
        }
        let mut proj_tys: Vec<String> = live_proj_by_ty.keys().cloned().collect();
        proj_tys.sort_unstable();
        for ty in proj_tys {
            let (has_normal, has_cleanup) = live_proj_by_ty[&ty];
            let path_kind = match (has_normal, has_cleanup) {
                (true, true) => DropPathKind::NormalAndUnwind,
                (true, false) => DropPathKind::NormalOnly,
                (false, true) => DropPathKind::UnwindOnly,
                (false, false) => continue,
            };
            out.live_projections
                .push(LiveProjectionDrop { ty, path_kind });
        }
        let mut dead: Vec<u32> = dead_set
            .into_iter()
            .filter(|id| !live_by_local.contains_key(id))
            .collect();
        dead.sort_unstable();
        out.dead_drops = dead;
        out
    }
}

fn analyze_fn_drops_with(
    func: &ParsedMirFn,
    nounwind: Option<&NounwindSummary>,
    caller_crate: Option<&str>,
) -> FnDropAnalysis {
    let Some((plan, init_state)) = DropPlan::build(func) else {
        return FnDropAnalysis::default();
    };
    let mut in_state: FxHashMap<u32, DropFlowState> = FxHashMap::default();
    let mut pre_term_state: FxHashMap<u32, DropFlowState> = FxHashMap::default();
    in_state.insert(0, init_state);
    let mut worklist: Vec<u32> = vec![0];

    while let Some(bb_id) = worklist.pop() {
        let Some(bb) = func.blocks.get(&bb_id) else {
            continue;
        };
        let mut st = in_state[&bb_id].clone();

        // Statement transfer.
        for stmt in &bb.stmts {
            plan.transfer_stmt(&mut st, stmt);
        }

        // Terminator transfer.
        let Some(term) = bb.terminator else {
            continue;
        };
        let term = term.trim();
        if term.starts_with("drop(") {
            pre_term_state.insert(bb_id, st.clone());
        }
        let edges = plan.transfer_terminator(func, bb, nounwind, caller_crate, st, term);

        for (tgt, nst) in edges {
            if !func.blocks.contains_key(&tgt) {
                continue;
            }
            match in_state.get_mut(&tgt) {
                None => {
                    in_state.insert(tgt, nst);
                    worklist.push(tgt);
                }
                Some(cur) => {
                    if cur.join_from(&nst) {
                        worklist.push(tgt);
                    }
                }
            }
        }
    }

    plan.summarize(func, &pre_term_state)
}

/// Parsed concrete owned type path from a MIR type string (top-level generics stripped).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MirTypePath {
    pub(crate) segments: Vec<String>,
}

fn is_primitive(ty: &str) -> bool {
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
        || s.starts_with('&')
        || s.starts_with('*')
        || s.starts_with('(')
        || s.starts_with('[')
        || s.starts_with('{')
        || s.starts_with('<')
        || s.starts_with("dyn ")
        || s.starts_with("impl ")
        || s.starts_with("fn(")
        || s.starts_with("unsafe ")
        || s.starts_with("extern ")
        || s.starts_with("for<")
        || s == "!"
    {
        return None;
    }

    // Parse optional trailing `<...>` generic arguments at the top level.
    let (base, args) = if let Some(open) = s.find('<') {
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
        (s[..open].trim(), args)
    } else {
        (s, Vec::new())
    };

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

/// Parses a MIR type string into a concrete owned path (rejecting references, pointers, tuples,
/// arrays/slices, `dyn`, `impl`, `fn`, closures, primitives, and `!`).
#[cfg(test)]
fn parse_concrete_mir_type(raw: &str) -> Option<MirTypePath> {
    parse_mir_type_base_and_args(raw).map(|(p, _)| p)
}

/// Converts a 1-based `(line, char_col)` MIR position into a 0-based UTF-8 byte-offset [`Pos`].
fn mir_pos_to_scip(ctx: &Ctx, doc: usize, line_1: u32, col_1: u32) -> Pos {
    let line0 = line_1.saturating_sub(1);
    let char_col0 = col_1.saturating_sub(1) as usize;
    let byte_col = ctx.line(doc, line0).map_or(char_col0, |line| {
        line.char_indices()
            .nth(char_col0)
            .map_or(line.len(), |(b, _)| b)
    });
    Pos {
        line: line0,
        col: byte_col as u32,
    }
}

/// Distinguishes a module-level workspace type from a function-local shadowing type that
/// `rust-analyzer scip` assigns the same SCIP symbol string.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct TypeId {
    sym: Sym,
    pub(crate) local_scope: Option<usize>,
}

/// Whether `symbol` is `core::ops::drop::Drop` or `std::ops::drop::Drop` (never a workspace trait).
fn is_std_drop_trait(symbol: &str, members: &HashSet<&str>) -> bool {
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
fn first_mir_type_arg<'a>(args: &[&'a str]) -> Option<&'a str> {
    args.iter()
        .copied()
        .find(|a| !a.starts_with('\'') && parse_mir_const_usize(a).is_none())
}

/// Whether `segments` names a std/core/alloc wrapper that unconditionally drops its first type arg.
fn is_always_owning_std_mir_path(segments: &[String]) -> bool {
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
fn is_always_owning_std_scip_symbol(symbol: &str, members: &HashSet<String>) -> bool {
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

/// Computes a document's crate-relative module path segments (e.g. `crates/foo/src/a/b.rs` -> `["a", "b"]`).
fn doc_module_segments(ctx: &Ctx, doc: usize, target_src: &str) -> Vec<String> {
    let d = &ctx.ix.documents[doc];
    if d.path == target_src {
        return Vec::new();
    }
    // Prefer SCIP namespaces of a top-level non-module def in `doc` when unambiguous (handles #[path]).
    let mut shortest_ns: Option<Vec<String>> = None;
    for def in &d.defs {
        let kind = ctx.ix.kind(&def.symbol);
        if kind == Kind::Module || kind == Kind::Field || kind == Kind::Variant {
            continue;
        }
        let Some(sym) = Symbol::parse(&def.symbol) else {
            continue;
        };
        let ns: Vec<String> = sym
            .descriptors
            .iter()
            .take_while(|x| matches!(x, Desc::Namespace(_)))
            .map(|x| match x {
                Desc::Namespace(n) => n.clone(),
                _ => unreachable!(),
            })
            .collect();
        if shortest_ns.as_ref().is_none_or(|cur| ns.len() < cur.len()) {
            shortest_ns = Some(ns);
        }
    }
    if let Some(ns) = shortest_ns {
        return ns;
    }
    // Fallback for barrel files containing only `pub use` items: derive from path relative to target root.
    let dir = module_dir(target_src);
    let rel = d.path.strip_prefix(&dir).unwrap_or(&d.path);
    let rel = rel.strip_suffix(".rs").unwrap_or(rel);
    let rel = rel.strip_suffix("/mod").unwrap_or(rel);
    if rel.is_empty() || matches!(rel, "lib" | "main" | "mod") {
        Vec::new()
    } else {
        rel.split('/')
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect()
    }
}

/// Whether document `doc` can belong to Cargo target `(pkg_idx, target_idx)`.
fn doc_in_target(ctx: &Ctx, doc: usize, pkg_idx: usize, target_idx: usize) -> bool {
    ctx.doc_in_target(doc, (pkg_idx, target_idx))
}

/// Finds the innermost `ImplInfo` in `doc` containing `at`.
pub(crate) fn innermost_impl<'c, 'a>(
    ctx: &'c Ctx<'a>,
    doc: usize,
    at: Pos,
) -> Option<(usize, &'c ImplInfo)> {
    let syn = ctx.syntax[doc].as_ref()?;
    let i = syn.impl_ranges.find(at, |_| true)?;
    Some((i, &syn.impls[i]))
}

/// Matches a MIR impl header to its source impl, preferring an exact token match.
fn match_mir_impl_block(ctx: &Ctx, doc: usize, span: &ImplSpan) -> Option<usize> {
    let syn = ctx.syntax[doc].as_ref()?;
    let pos = mir_pos_to_scip(ctx, doc, span.start_line, span.start_col);
    syn.impl_ranges
        .matches(pos)
        .into_iter()
        .filter(|&i| {
            let at = syn.impls[i].impl_at;
            at == pos || (pos < at && at.line - pos.line <= 1)
        })
        .min_by_key(|&i| {
            let im = &syn.impls[i];
            (im.impl_at != pos, std::cmp::Reverse(im.range.start), i)
        })
}

/// Computes transitive normal dependency reachability per workspace package index.
fn reachable_workspace_packages(ctx: &Ctx) -> Vec<Option<HashSet<usize>>> {
    let name_to_idx: HashMap<&str, usize> = ctx
        .ws
        .packages
        .iter()
        .enumerate()
        .map(|(i, p)| (p.name.as_str(), i))
        .collect();
    let n = ctx.ws.packages.len();
    let mut out = Vec::with_capacity(n);
    for start in 0..n {
        if ctx.ws.packages[start].deps.is_none() {
            out.push(None);
            continue;
        }
        let mut seen = HashSet::from([start]);
        let mut stack = vec![start];
        while let Some(cur) = stack.pop() {
            if let Some(deps) = &ctx.ws.packages[cur].deps {
                for dep in deps {
                    if let Some(&di) = name_to_idx.get(dep.as_str())
                        && seen.insert(di)
                    {
                        stack.push(di);
                    }
                }
            }
        }
        out.push(Some(seen));
    }
    out
}

const MAX_FIELD_DEPTH: usize = 16;

pub(crate) type WorkspaceTypePaths = HashMap<(usize, String), Vec<(Option<usize>, TypeId)>>;
type TypePathsByName<'a> = HashMap<&'a str, Vec<(usize, &'a str, &'a [(Option<usize>, TypeId)])>>;
pub(crate) type ParsedUnit<'mir> = (Option<(usize, usize)>, bool, Vec<ParsedMirFn<'mir>>);

struct StructDefInfo {
    doc: usize,
    type_params: Vec<String>,
    fields: Vec<TyRaw>,
}

/// Resolved owned type for recursive workspace struct-field drop expansion.
#[derive(Debug, Clone)]
enum OwnedTy {
    Workspace {
        tid: TypeId,
        type_args: Vec<Option<OwnedTy>>,
    },
    Tuple(Vec<OwnedTy>),
}

#[derive(Default)]
struct MirCallerDefs<'a> {
    methods: HashMap<(usize, usize, &'a str), Vec<usize>>,
    paths: HashMap<String, Vec<usize>>,
    names: HashMap<&'a str, Vec<usize>>,
}

pub(crate) struct DropIndex<'a> {
    ctx: &'a Ctx<'a>,
    defs: &'a [Def],
    caller_defs: HashMap<&'a str, MirCallerDefs<'a>>,
    docs_by_path: HashMap<&'a str, Vec<usize>>,
    members: HashSet<String>,
    /// `crate_ident` (`target.name.replace('-', "_")`) -> workspace `(pkg_idx, target_idx)` for lib targets.
    crate_ident_to_lib: HashMap<String, Vec<(usize, usize)>>,
    /// Per package: transitive reachable workspace package indices (`None` if deps metadata absent).
    reachable_pkgs: Vec<Option<HashSet<usize>>>,
    /// `(pkg_idx, crate_rel_path)` -> `(target_opt, TypeId)` for canonical type defs and `pub use` re-exports.
    pub(crate) type_by_path: WorkspaceTypePaths,
    /// How many distinct workspace type definitions share a `TypeId` (detects intra-function collisions).
    type_def_count: HashMap<TypeId, usize>,
    /// Workspace `struct` definitions with their owned field ASTs (for field drop descent).
    struct_defs: HashMap<TypeId, Vec<StructDefInfo>>,
    /// Workspace `type Alias = Target;` definitions: `TypeId` -> `(doc, rhs TyRaw)`.
    aliases: HashMap<TypeId, Vec<(usize, TyRaw)>>,
    /// `TypeId` -> active `Role::Graph` `Drop::drop` def indices.
    drop_impls: HashMap<TypeId, Vec<usize>>,
    /// Known workspace type names that have a `Drop::drop` impl (for accurate unresolved diagnostics).
    drop_type_names: HashSet<String>,
    /// Per `(pkg_idx, target_idx)` with a full rustc `MirUnit`: set of `(doc, impl_idx)` whose `::drop` was compiled.
    compiled_drop_impls: HashMap<(usize, usize), HashSet<(usize, usize)>>,
}

impl<'a> DropIndex<'a> {
    pub(crate) fn impl_visible(&self, caller: (usize, usize), owner: (usize, usize)) -> bool {
        caller == owner
            || ((caller.0 == owner.0
                || self.reachable_pkgs[caller.0]
                    .as_ref()
                    .is_some_and(|set| set.contains(&owner.0)))
                && self.ctx.ws.packages[owner.0].targets[owner.1]
                    .kind
                    .iter()
                    .any(|k| LIB_KINDS.contains(&k.as_str())))
    }

    /// Stable MIR may omit the package and module from a type that is unique in its unit.
    pub(crate) fn mir_type_ambiguous(&self, target: (usize, usize), raw: &str) -> bool {
        let raw = raw.trim_start_matches('&').trim_start_matches("mut ");
        let Some((path, _)) = parse_mir_type_base_and_args(raw) else {
            return false;
        };
        let name = path.segments.join("::");
        let mut types = self
            .type_by_path
            .iter()
            .filter(|((_, path), _)| {
                path == &name || (!name.contains("::") && path.rsplit("::").next() == Some(&name))
            })
            .flat_map(|((pkg, _), entries)| {
                entries.iter().filter_map(|(ti, tid)| {
                    let visible = match ti {
                        Some(ti) => self.impl_visible(target, (*pkg, *ti)),
                        None => {
                            target.0 == *pkg
                                || self.reachable_pkgs[target.0]
                                    .as_ref()
                                    .is_some_and(|set| set.contains(pkg))
                        }
                    };
                    visible.then_some(tid)
                })
            });
        types
            .next()
            .is_some_and(|first| types.any(|other| first != other))
    }

    fn build(
        ctx: &'a Ctx<'a>,
        defs: &'a [Def],
        members: &HashSet<&str>,
        skip_doc: &[bool],
        parsed_units: &[ParsedUnit],
    ) -> Self {
        let mut crate_ident_to_lib: HashMap<String, Vec<(usize, usize)>> = HashMap::new();
        let pkg_name_to_idx: HashMap<&str, usize> = ctx
            .ws
            .packages
            .iter()
            .enumerate()
            .map(|(i, p)| (p.name.as_str(), i))
            .collect();
        for (pi, p) in ctx.ws.packages.iter().enumerate() {
            let mut has_lib = false;
            for (ti, t) in p.targets.iter().enumerate() {
                if t.kind.iter().any(|k| LIB_KINDS.contains(&k.as_str())) {
                    has_lib = true;
                    crate_ident_to_lib
                        .entry(t.name.replace('-', "_"))
                        .or_default()
                        .push((pi, ti));
                }
            }
            if !has_lib && !p.targets.is_empty() {
                crate_ident_to_lib
                    .entry(p.name.replace('-', "_"))
                    .or_default()
                    .push((pi, 0));
            }
        }

        let reachable_pkgs = reachable_workspace_packages(ctx);

        // 1. Collect all workspace Type defs (separating aliases from concrete ADTs).
        let mut type_by_path = WorkspaceTypePaths::new();
        let mut type_def_count: HashMap<TypeId, usize> = HashMap::new();
        let mut struct_defs: HashMap<TypeId, Vec<StructDefInfo>> = HashMap::new();
        let mut aliases: HashMap<TypeId, Vec<(usize, TyRaw)>> = HashMap::new();

        for (di, d) in ctx.ix.documents.iter().enumerate() {
            if skip_doc[di] {
                continue;
            }
            let syn = ctx.syntax[di].as_ref();
            let target_opt = ctx.target_of_doc(di).map(|(_, t)| t);
            for def in &d.defs {
                if ctx.ix.kind(&def.symbol) != Kind::Type {
                    continue;
                }
                let Some(sym) = Symbol::parse(&def.symbol) else {
                    continue;
                };
                if !members.contains(sym.package.as_str()) {
                    continue;
                }
                let Some(&pi) = pkg_name_to_idx.get(sym.package.as_str()) else {
                    continue;
                };
                let enclosing_fn = ctx.enclosing(di, def.at);
                if let Some(f) = enclosing_fn
                    && defs[f].role != Role::Graph
                {
                    continue;
                }
                let tid = TypeId {
                    sym: def.symbol.clone(),
                    local_scope: enclosing_fn,
                };
                // Check if this is a `type Alias = Target;` or a `struct` with owned fields.
                if let Some(ti) = syn.and_then(|s| s.type_items.iter().find(|t| t.at == def.at)) {
                    if ti.kind == TypeItemKind::Alias {
                        if let Some(rhs) = &ti.alias_target {
                            aliases.entry(tid).or_default().push((di, rhs.clone()));
                        }
                        continue;
                    }
                    if ti.kind == TypeItemKind::Struct && !ti.fields.is_empty() {
                        struct_defs
                            .entry(tid.clone())
                            .or_default()
                            .push(StructDefInfo {
                                doc: di,
                                type_params: ti.type_params.clone(),
                                fields: ti.fields.clone(),
                            });
                    }
                }

                *type_def_count.entry(tid.clone()).or_default() += 1;
                let crate_path = if let Some(f) = enclosing_fn {
                    let fn_path = defs[f].sym.crate_path();
                    let raw_cp = sym.crate_path();
                    if raw_cp.starts_with(&format!("{fn_path}::")) {
                        raw_cp
                    } else if let Some(Desc::Type(ty_name)) = sym.descriptors.last() {
                        format!("{fn_path}::{ty_name}")
                    } else {
                        raw_cp
                    }
                } else {
                    sym.crate_path()
                };
                type_by_path
                    .entry((pi, crate_path))
                    .or_default()
                    .push((target_opt, tid));
            }
        }

        // Helper to resolve workspace type aliases conservatively (before `self` is constructed).
        let resolve_alias_raw = |start: &TypeId| -> Option<TypeId> {
            let mut cur = start.clone();
            let mut visited = HashSet::new();
            for _ in 0..8 {
                let Some(list) = aliases.get(&cur) else {
                    return Some(cur);
                };
                if list.len() != 1 || !visited.insert(cur.clone()) {
                    return None;
                }
                let (adoc, rhs) = &list[0];
                let TyRaw::Path {
                    at, qself: false, ..
                } = rhs
                else {
                    return None;
                };
                let target_raw = ctx.symbol_at(*adoc, *at)?;
                if ctx.ix.kind(target_raw) != Kind::Type {
                    return None;
                }
                let target_sym = Symbol::parse(target_raw)?;
                if !members.contains(target_sym.package.as_str()) {
                    return None;
                }
                let next_scope = cur.local_scope.filter(|&f| {
                    let cand = TypeId {
                        sym: Sym::from(target_raw),
                        local_scope: Some(f),
                    };
                    type_def_count.contains_key(&cand) || aliases.contains_key(&cand)
                });
                cur = TypeId {
                    sym: Sym::from(target_raw),
                    local_scope: next_scope,
                };
            }
            None
        };

        // 2. Collect module-level `pub use` re-exports into `type_by_path`.
        for (di, d) in ctx.ix.documents.iter().enumerate() {
            if skip_doc[di] {
                continue;
            }
            let Some(syn) = ctx.syntax[di].as_ref() else {
                continue;
            };
            if syn.reexports.is_empty() {
                continue;
            }
            let Some(pkg) = ctx.ws.package_of(&d.path) else {
                continue;
            };
            let Some(&pi) = pkg_name_to_idx.get(pkg.name.as_str()) else {
                continue;
            };
            let target_opt = ctx.target_of_doc(di).map(|(_, t)| t);
            let target_src = target_opt
                .and_then(|t| pkg.targets.get(t))
                .or_else(|| pkg.targets.first())
                .map_or("", |t| t.src_path.as_str());
            let doc_mods = doc_module_segments(ctx, di, target_src);

            for re in &syn.reexports {
                let Some(target_raw) = ctx.symbol_at(di, re.target_at) else {
                    continue;
                };
                if ctx.ix.kind(target_raw) != Kind::Type {
                    continue;
                }
                let Some(target_sym) = Symbol::parse(target_raw) else {
                    continue;
                };
                if !members.contains(target_sym.package.as_str()) {
                    continue;
                }
                let raw_tid = TypeId {
                    sym: Sym::from(target_raw),
                    local_scope: None,
                };
                let Some(resolved) = resolve_alias_raw(&raw_tid) else {
                    continue;
                };
                if !type_def_count.contains_key(&resolved) {
                    continue;
                }
                let mut segs = doc_mods.clone();
                segs.extend(re.inline_mods.iter().cloned());
                segs.push(re.name.clone());
                let exported_path = segs.join("::");
                type_by_path
                    .entry((pi, exported_path))
                    .or_default()
                    .push((target_opt, resolved));
            }
        }

        // 3. Index active `Role::Graph` manual `Drop::drop` implementations.
        let mut drop_impls: HashMap<TypeId, Vec<usize>> = HashMap::new();
        let mut drop_type_names: HashSet<String> = HashSet::new();

        for (i, d) in defs.iter().enumerate() {
            if d.role != Role::Graph || d.sym.method() != Some("drop") || d.sym.impl_of().is_none()
            {
                continue;
            }
            let Some((_, im)) = innermost_impl(ctx, d.doc, d.at) else {
                continue;
            };
            let Some((_, trait_at)) = &im.trait_ else {
                continue;
            };
            let Some(tr_sym) = ctx.symbol_at(d.doc, *trait_at) else {
                continue;
            };
            if !is_std_drop_trait(tr_sym, members) {
                continue;
            }
            let TyRaw::Path {
                at: self_at,
                qself: false,
                ..
            } = &im.self_ty
            else {
                continue;
            };
            let Some(self_raw) = ctx.symbol_at(d.doc, *self_at) else {
                continue;
            };
            if ctx.ix.kind(self_raw) != Kind::Type {
                continue;
            }
            let Some(self_sym) = Symbol::parse(self_raw) else {
                continue;
            };
            if !members.contains(self_sym.package.as_str()) {
                continue;
            }
            let impl_fn = ctx.enclosing(d.doc, im.range.start);
            let local_scope = impl_fn.filter(|&f| {
                let cand = TypeId {
                    sym: Sym::from(self_raw),
                    local_scope: Some(f),
                };
                type_def_count.contains_key(&cand) || aliases.contains_key(&cand)
            });
            let raw_tid = TypeId {
                sym: Sym::from(self_raw),
                local_scope,
            };
            let Some(resolved_tid) = resolve_alias_raw(&raw_tid) else {
                continue;
            };
            if let Some(parsed) = Symbol::parse(&resolved_tid.sym)
                && let Some(Desc::Type(ty_name)) = parsed.descriptors.last()
            {
                drop_type_names.insert(ty_name.clone());
            }
            drop_impls.entry(resolved_tid).or_default().push(i);
        }

        let mut caller_defs: HashMap<&str, MirCallerDefs<'_>> = HashMap::new();
        for (i, d) in defs
            .iter()
            .enumerate()
            .filter(|(_, d)| d.role != Role::TestOnly)
        {
            let mut owners = vec![d.sym.package.as_str()];
            for &(pi, _) in ctx.module_units[d.doc].keys() {
                let name = ctx.ws.packages[pi].name.as_str();
                if !owners.contains(&name) {
                    owners.push(name);
                }
            }
            for owner in owners {
                let entry = caller_defs.entry(owner).or_default();
                if d.sym.impl_of().is_none() {
                    entry.paths.entry(d.sym.crate_path()).or_default().push(i);
                    if let Some(name) = d.sym.method() {
                        entry.names.entry(name).or_default().push(i);
                    }
                } else if let Some(name) = d.sym.method()
                    && let Some((imp, _)) = innermost_impl(ctx, d.doc, d.at)
                {
                    entry.methods.entry((d.doc, imp, name)).or_default().push(i);
                }
            }
        }
        let mut docs_by_path: HashMap<&str, Vec<usize>> = HashMap::new();
        for (i, doc) in ctx.ix.documents.iter().enumerate() {
            docs_by_path.entry(&doc.path).or_default().push(i);
        }

        // 4. Record MIR-compiled `::drop` impl blocks per `(pkg_idx, target_idx)` from full rustc MIR.
        let mut compiled_drop_impls: HashMap<(usize, usize), HashSet<(usize, usize)>> =
            HashMap::new();
        for (target_key, full_rustc, fns) in parsed_units {
            let Some((pi, ti)) = *target_key else {
                continue;
            };
            if !*full_rustc {
                continue;
            }
            let entry = compiled_drop_impls.entry((pi, ti)).or_default();
            for f in fns {
                if let MirFnHeader::ImplMethod {
                    impl_span, method, ..
                } = &f.header
                    && method == "drop"
                    && let Some(doc) =
                        find_doc_for_mir_file(ctx, &docs_by_path, pi, ti, &impl_span.file)
                    && let Some(impl_idx) = match_mir_impl_block(ctx, doc, impl_span)
                {
                    entry.insert((doc, impl_idx));
                }
            }
        }

        Self {
            ctx,
            defs,
            caller_defs,
            docs_by_path,
            members: members.iter().map(|s| (*s).to_string()).collect(),
            crate_ident_to_lib,
            reachable_pkgs,
            type_by_path,
            type_def_count,
            struct_defs,
            aliases,
            drop_impls,
            drop_type_names,
            compiled_drop_impls,
        }
    }

    fn resolve_caller(
        &self,
        pkg_idx: usize,
        target_idx: usize,
        func: &ParsedMirFn,
        error: &mut Option<CallerError>,
        compared: &mut usize,
    ) -> Option<usize> {
        let defs = self
            .caller_defs
            .get(self.ctx.ws.packages[pkg_idx].name.as_str())?;
        let in_target = |i: usize| doc_in_target(self.ctx, self.defs[i].doc, pkg_idx, target_idx);
        let arity = |i| fn_arity_compatible(self.ctx, self.defs, i, func.params.len());
        let mut unique = |candidates: &mut dyn Iterator<Item = usize>| {
            let first = candidates.next()?;
            if candidates.next().is_some() {
                *error = Some(CallerError::Ambiguous);
                return None;
            }
            Some(first)
        };
        match &func.header {
            MirFnHeader::ImplMethod {
                module_prefix,
                impl_span,
                method,
            } => {
                let doc = find_doc_for_mir_file(
                    self.ctx,
                    &self.docs_by_path,
                    pkg_idx,
                    target_idx,
                    &impl_span.file,
                )?;
                let imp = match_mir_impl_block(self.ctx, doc, impl_span)?;
                let cands = defs.methods.get(&(doc, imp, method.as_str()))?;
                unique(&mut cands.iter().copied().filter(|&i| {
                    *compared += 1;
                    module_prefix.is_empty()
                        || cands.len() == 1
                        || impl_def_matches_prefix(self.ctx, self.defs, i, module_prefix)
                }))
            }
            MirFnHeader::PathFn { segments } => {
                if let Some(cands) = defs.paths.get(&segments.join("::")) {
                    let mut candidates = cands
                        .iter()
                        .copied()
                        .filter(|&i| {
                            *compared += 1;
                            in_target(i)
                        })
                        .peekable();
                    if candidates.peek().is_some() {
                        return unique(&mut candidates).filter(|&i| arity(i));
                    }
                }
                let [name] = segments.as_slice() else {
                    return None;
                };
                let i = unique(
                    &mut defs.names.get(name.as_str())?.iter().copied().filter(|&i| {
                        *compared += 1;
                        !self.ctx.ix.is_trait_method(&self.defs[i].symbol) && in_target(i)
                    }),
                )?;
                if !arity(i) {
                    *error = Some(CallerError::ShortArity);
                    return None;
                }
                Some(i)
            }
        }
    }

    /// Resolves a workspace `TyRaw` (from a `struct` field, type alias RHS, or parameter signature)
    /// into an [`OwnedTy`], rejecting references, raw pointers, slices/arrays, `dyn`, `impl`, and
    /// external/std wrappers (including `ManuallyDrop`, `MaybeUninit`, `PhantomData`, `Vec`, `Option`).
    fn ty_raw_to_owned_ty(
        &self,
        doc: usize,
        local_scope: Option<usize>,
        ty_raw: &TyRaw,
        bindings: &HashMap<&str, &OwnedTy>,
        depth: usize,
    ) -> Option<OwnedTy> {
        if depth > MAX_FIELD_DEPTH {
            return None;
        }
        match ty_raw {
            TyRaw::Tuple(elems) => {
                let resolved: Vec<OwnedTy> = elems
                    .iter()
                    .filter_map(|e| {
                        self.ty_raw_to_owned_ty(doc, local_scope, e, bindings, depth + 1)
                    })
                    .collect();
                (!resolved.is_empty()).then_some(OwnedTy::Tuple(resolved))
            }
            TyRaw::Path {
                name,
                segs,
                args,
                at,
                qself: false,
                ..
            } => {
                if *segs == 1
                    && args.is_empty()
                    && let Some(bound) = bindings.get(name.as_str())
                {
                    return Some((*bound).clone());
                }
                let raw_sym = self.ctx.symbol_at(doc, *at)?;
                if is_always_owning_std_scip_symbol(raw_sym, &self.members) {
                    let inner = args.first()?;
                    return self.ty_raw_to_owned_ty(doc, local_scope, inner, bindings, depth + 1);
                }
                if self.ctx.ix.kind(raw_sym) != Kind::Type {
                    return None;
                }
                let parsed_sym = Symbol::parse(raw_sym)?;
                if !self.members.contains(parsed_sym.package.as_str()) {
                    return None;
                }
                let next_scope = local_scope.filter(|&f| {
                    let cand = TypeId {
                        sym: Sym::from(raw_sym),
                        local_scope: Some(f),
                    };
                    self.type_def_count.contains_key(&cand) || self.aliases.contains_key(&cand)
                });
                let raw_tid = TypeId {
                    sym: Sym::from(raw_sym),
                    local_scope: next_scope,
                };
                if let Some(list) = self.aliases.get(&raw_tid) {
                    if list.len() != 1 {
                        return None;
                    }
                    let (adoc, rhs) = &list[0];
                    return self.ty_raw_to_owned_ty(
                        *adoc,
                        raw_tid.local_scope,
                        rhs,
                        bindings,
                        depth + 1,
                    );
                }
                let type_args: Vec<Option<OwnedTy>> = args
                    .iter()
                    .map(|a| self.ty_raw_to_owned_ty(doc, local_scope, a, bindings, depth + 1))
                    .collect();
                Some(OwnedTy::Workspace {
                    tid: raw_tid,
                    type_args,
                })
            }
            TyRaw::Array(_, Some(0))
            | TyRaw::Path { qself: true, .. }
            | TyRaw::Ref(_)
            | TyRaw::Slice(_)
            | TyRaw::Dyn(_)
            | TyRaw::Impl(_)
            | TyRaw::Other => None,
            TyRaw::Array(elem, _) => {
                self.ty_raw_to_owned_ty(doc, local_scope, elem, bindings, depth + 1)
            }
        }
    }

    /// Resolves a MIR type string into an [`OwnedTy`] (supporting workspace paths, generic type
    /// arguments, and owned tuples; returning `None` for refs, pointers, primitives, and std/core/alloc).
    fn resolve_mir_owned_type(
        &self,
        pkg_idx: usize,
        target_idx: usize,
        raw_ty: &str,
        depth: usize,
        record_unresolved: bool,
        stats: &mut AnalysisStats,
    ) -> Option<OwnedTy> {
        if depth > MAX_FIELD_DEPTH {
            return None;
        }
        let trimmed = raw_ty.trim();
        if let Some(inner) = trimmed.strip_prefix('(').and_then(|r| r.strip_suffix(')')) {
            let elems: Vec<OwnedTy> = split_top_level_commas(inner)
                .into_iter()
                .filter_map(|e| {
                    self.resolve_mir_owned_type(pkg_idx, target_idx, e, depth + 1, false, stats)
                })
                .collect();
            return (!elems.is_empty()).then_some(OwnedTy::Tuple(elems));
        }
        if let Some((elem, len)) = parse_mir_array_type(trimmed) {
            return (len > 0)
                .then(|| {
                    self.resolve_mir_owned_type(pkg_idx, target_idx, elem, depth + 1, false, stats)
                })
                .flatten();
        }

        let (concrete, raw_args) = parse_mir_type_base_and_args(trimmed)?;
        let last_seg = concrete.segments.last()?.as_str();

        // Fast skip for std/core/alloc paths unless shadowed by a local workspace module,
        // unwrapping always-owning wrappers into their first type argument.
        if concrete.segments.len() >= 2
            && matches!(concrete.segments[0].as_str(), "std" | "core" | "alloc")
            && !self
                .type_by_path
                .contains_key(&(pkg_idx, concrete.segments.join("::")))
        {
            if is_always_owning_std_mir_path(&concrete.segments)
                && let Some(inner) = first_mir_type_arg(&raw_args)
            {
                return self.resolve_mir_owned_type(
                    pkg_idx,
                    target_idx,
                    inner,
                    depth + 1,
                    false,
                    stats,
                );
            }
            return None;
        }

        let full_path = concrete.segments.join("::");
        let mut candidates: Vec<TypeId> =
            self.lookup_type_in_crate(pkg_idx, target_idx, &full_path);

        if concrete.segments.len() >= 2 {
            let first = concrete.segments[0].as_str();
            let rest = concrete.segments[1..].join("::");
            if let Some(libs) = self.crate_ident_to_lib.get(first) {
                let reach = &self.reachable_pkgs[pkg_idx];
                for &(ext_pkg, ext_target) in libs {
                    if ext_pkg == pkg_idx {
                        continue;
                    }
                    if reach.as_ref().is_some_and(|set| !set.contains(&ext_pkg)) {
                        continue;
                    }
                    candidates.extend(self.lookup_type_in_crate(ext_pkg, ext_target, &rest));
                }
            }
        }

        let mut unique: Vec<TypeId> = Vec::new();
        for c in candidates {
            if !unique.contains(&c) {
                unique.push(c);
            }
        }
        let tid = match unique.as_slice() {
            [one] => one.clone(),
            [] => {
                if record_unresolved
                    && concrete.segments.len() == 1
                    && self.drop_type_names.contains(last_seg)
                {
                    stats.unrecoverable_short_types += 1;
                }
                return None;
            }
            _ => {
                stats.ambiguous_types += 1;
                return None;
            }
        };

        let type_args: Vec<Option<OwnedTy>> = raw_args
            .into_iter()
            .filter(|a| !a.starts_with('\'') && parse_mir_const_usize(a).is_none())
            .map(|a| self.resolve_mir_owned_type(pkg_idx, target_idx, a, depth + 1, false, stats))
            .collect();
        Some(OwnedTy::Workspace { tid, type_args })
    }

    /// Resolves a MIR local/parameter drop type to a unique workspace [`OwnedTy`].
    fn resolve_drop_owned_type(
        &self,
        pkg_idx: usize,
        target_idx: usize,
        caller_idx: usize,
        func: &ParsedMirFn,
        drop: &LiveLocalDrop,
        stats: &mut AnalysisStats,
    ) -> Option<OwnedTy> {
        let trimmed = drop.ty.trim();
        if (trimmed.starts_with('(') && trimmed.ends_with(')'))
            || (trimmed.starts_with('[') && trimmed.ends_with(']'))
        {
            return self.resolve_mir_owned_type(pkg_idx, target_idx, trimmed, 0, false, stats);
        }
        let (concrete, raw_args) = parse_mir_type_base_and_args(trimmed)?;
        let last_seg = concrete.segments.last()?.as_str();

        // Fast skip for std/core/alloc paths unless shadowed by a local workspace module.
        if concrete.segments.len() >= 2
            && matches!(concrete.segments[0].as_str(), "std" | "core" | "alloc")
            && !self
                .type_by_path
                .contains_key(&(pkg_idx, concrete.segments.join("::")))
        {
            return self.resolve_mir_owned_type(pkg_idx, target_idx, trimmed, 0, false, stats);
        }

        // For parameters `_1 .. _K`, resolve directly from the caller's SCIP/syn `FnSig`
        // (or enclosing `ImplInfo.self_ty` for owned `self`) so trimmed parameter short names
        // never rely on short-name guessing.
        if drop.is_param {
            if let Some(owned) =
                self.resolve_param_owned_type_from_scip(caller_idx, func, drop.local, &concrete)
            {
                return Some(owned);
            }
            // If MIR already provided a qualified path (`a::Guard` or `dep::Guard`), fall through
            // to exact path resolution; if MIR only gave a bare short name, only allow exact
            // crate-root match and otherwise report unrecoverable short type.
            if concrete.segments.len() == 1 {
                let root_match =
                    self.lookup_type_in_crate(pkg_idx, target_idx, &concrete.segments[0]);
                return match root_match.as_slice() {
                    [one] => {
                        let type_args = raw_args
                            .into_iter()
                            .filter(|a| !a.starts_with('\'') && parse_mir_const_usize(a).is_none())
                            .map(|a| {
                                self.resolve_mir_owned_type(pkg_idx, target_idx, a, 1, false, stats)
                            })
                            .collect();
                        Some(OwnedTy::Workspace {
                            tid: one.clone(),
                            type_args,
                        })
                    }
                    [] => {
                        if matches!(
                            last_seg,
                            "Box" | "Pin" | "RefCell" | "Cell" | "Mutex" | "RwLock"
                        ) && let Some(inner) = first_mir_type_arg(&raw_args)
                        {
                            return self.resolve_mir_owned_type(
                                pkg_idx, target_idx, inner, 1, false, stats,
                            );
                        }
                        if self.drop_type_names.contains(last_seg) {
                            stats.unrecoverable_short_types += 1;
                        }
                        None
                    }
                    _ => {
                        stats.ambiguous_types += 1;
                        None
                    }
                };
            }
        }

        self.resolve_mir_owned_type(pkg_idx, target_idx, trimmed, 0, true, stats)
    }

    fn lookup_type_in_crate(
        &self,
        pkg_idx: usize,
        target_idx: usize,
        crate_rel_path: &str,
    ) -> Vec<TypeId> {
        let Some(entries) = self
            .type_by_path
            .get(&(pkg_idx, crate_rel_path.to_string()))
        else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (topt, tid) in entries {
            if (topt.is_none() || *topt == Some(target_idx)) && !out.contains(tid) {
                out.push(tid.clone());
            }
        }
        out
    }

    fn resolve_param_owned_type_from_scip(
        &self,
        caller_idx: usize,
        func: &ParsedMirFn,
        local_id: u32,
        concrete: &MirTypePath,
    ) -> Option<OwnedTy> {
        let param_pos = func.params.iter().position(|(id, _)| *id == local_id)?;
        let caller = &self.defs[caller_idx];
        let syn = self.ctx.syntax[caller.doc].as_ref()?;
        let sig = syn.fn_sig_at(caller.at)?;
        if sig.inputs.len() != func.params.len() {
            return None;
        }
        let input = &sig.inputs[param_pos];
        let is_owned_self = matches!(
            &input.ty,
            TyRaw::Path {
                name,
                segs: 1,
                qself: false,
                ..
            } if name == "Self"
        );
        let ty_raw = if is_owned_self {
            let (_, im) = innermost_impl(self.ctx, caller.doc, caller.at)?;
            &im.self_ty
        } else {
            &input.ty
        };
        let empty = HashMap::new();
        let owned = self.ty_raw_to_owned_ty(caller.doc, None, ty_raw, &empty, 0)?;
        let expected_name = concrete.segments.last()?.as_str();
        // Cross-check resolved SCIP type name (or unwrapped always-owning std wrapper) against MIR.
        let wrapper_matches = matches!(
            ty_raw,
            TyRaw::Path { at, qself: false, .. }
                if self.ctx.symbol_at(caller.doc, *at).is_some_and(|raw_sym| {
                    is_always_owning_std_scip_symbol(raw_sym, &self.members)
                        && Symbol::parse(raw_sym)
                            .and_then(|p| match p.descriptors.last() {
                                Some(Desc::Type(ty_name)) => Some(ty_name.as_str() == expected_name),
                                _ => None,
                            })
                            .unwrap_or(false)
                })
        );
        if wrapper_matches {
            return Some(owned);
        }
        let OwnedTy::Workspace { ref tid, .. } = owned else {
            return None;
        };
        let parsed = Symbol::parse(&tid.sym)?;
        let Some(Desc::Type(ty_name)) = parsed.descriptors.last() else {
            return None;
        };
        if ty_name.as_str() != expected_name {
            return None;
        }
        Some(owned)
    }

    /// Collects the outer type's own active `Drop::drop` impl (if any) and recursively descends
    /// into owned fields of uniquely defined workspace `struct` definitions.
    fn collect_drop_callees(
        &self,
        owned: &OwnedTy,
        visited: &mut HashSet<TypeId>,
        depth: usize,
        stats: &mut AnalysisStats,
        out: &mut Vec<usize>,
    ) {
        if depth > MAX_FIELD_DEPTH {
            return;
        }
        match owned {
            OwnedTy::Tuple(elems) => {
                for el in elems {
                    self.collect_drop_callees(el, visited, depth + 1, stats, out);
                }
            }
            OwnedTy::Workspace { tid, type_args } => {
                // 1. Retain outer type's own manual `Drop::drop` impl when present.
                if let Some(callee) = self.resolve_drop_callee(tid, stats)
                    && !out.contains(&callee)
                {
                    out.push(callee);
                }
                // 2. Descend into owned fields of a uniquely defined workspace `struct`.
                if self.type_def_count.get(tid).copied().unwrap_or(0) != 1 {
                    return;
                }
                let Some(defs_list) = self.struct_defs.get(tid) else {
                    return;
                };
                if defs_list.len() != 1 {
                    return;
                }
                if !visited.insert(tid.clone()) {
                    return;
                }
                let info = &defs_list[0];
                let mut bindings: HashMap<&str, &OwnedTy> = HashMap::new();
                for (pname, arg) in info.type_params.iter().zip(type_args.iter()) {
                    if let Some(a) = arg {
                        bindings.insert(pname.as_str(), a);
                    }
                }
                for field_ty in &info.fields {
                    if let Some(field_owned) =
                        self.ty_raw_to_owned_ty(info.doc, tid.local_scope, field_ty, &bindings, 0)
                    {
                        self.collect_drop_callees(&field_owned, visited, depth + 1, stats, out);
                    }
                }
                visited.remove(tid);
            }
        }
    }

    /// Resolves a workspace [`TypeId`] to its unique active `Role::Graph` `Drop::drop` definition.
    fn resolve_drop_callee(&self, tid: &TypeId, stats: &mut AnalysisStats) -> Option<usize> {
        if self.type_def_count.get(tid).copied().unwrap_or(0) > 1 {
            stats.ambiguous_types += 1;
            return None;
        }
        let all = self.drop_impls.get(tid)?;
        if all.is_empty() {
            return None;
        }
        let mut filtered: Vec<usize> = all.clone();
        // If multiple Drop impls exist for `tid` (e.g. unknown-cfg platforms) or the Drop impl
        // carries a non-unconditional `#[cfg]`, cross-check against full rustc MIR of the defining
        // target when available.
        let need_mir_check = filtered.len() > 1
            || filtered
                .iter()
                .any(|&c| !self.defs[c].cfg.is_unconditional());
        if need_mir_check {
            filtered.retain(|&c| {
                let d = &self.defs[c];
                let Some((pi, ti)) = self.ctx.target_of_doc(d.doc) else {
                    return true;
                };
                let Some(compiled) = self.compiled_drop_impls.get(&(pi, ti)) else {
                    return true;
                };
                let Some((impl_idx, _)) = innermost_impl(self.ctx, d.doc, d.at) else {
                    return true;
                };
                compiled.contains(&(d.doc, impl_idx))
            });
        }
        match filtered.as_slice() {
            [one] => Some(*one),
            [] => None,
            _ => {
                stats.ambiguous_drop_impls += 1;
                None
            }
        }
    }
}

/// Checks whether `defs[idx]`'s `syn` `FnSig` (when present) has the same parameter count as MIR.
fn fn_arity_compatible(ctx: &Ctx, defs: &[Def], idx: usize, mir_params: usize) -> bool {
    let d = &defs[idx];
    let Some(syn) = ctx.syntax[d.doc].as_ref() else {
        return true;
    };
    let Some(sig) = syn.fn_sig_at(d.at) else {
        return true;
    };
    sig.inputs.len() == mir_params
}

/// Checks whether an impl method `Def`'s module/enclosing-fn prefix matches MIR's `module_prefix`.
fn impl_def_matches_prefix(ctx: &Ctx, defs: &[Def], idx: usize, prefix: &[String]) -> bool {
    let d = &defs[idx];
    let mut segs: Vec<String> = d
        .sym
        .descriptors
        .iter()
        .take_while(|x| matches!(x, Desc::Namespace(_)))
        .map(|x| match x {
            Desc::Namespace(n) => n.clone(),
            _ => unreachable!(),
        })
        .collect();
    if let Some(enclosing) = ctx.enclosing(d.doc, d.range.start)
        && let Some(m) = defs[enclosing].sym.method()
    {
        segs.push(m.to_string());
    }
    segs == prefix
}

/// Matches a `MirUnit` to its workspace `(package_idx, target_idx)`.
fn match_mir_unit_target(ctx: &Ctx, unit: &MirUnit) -> Option<(usize, usize)> {
    let root_norm = norm_slash(&unit.root_file);
    let (pi, pkg) = ctx
        .ws
        .packages
        .iter()
        .enumerate()
        .find(|(_, p)| p.name == unit.package)?;
    // Prefer exact match on both `src_path` and `target_name`.
    if let Some(ti) = pkg
        .targets
        .iter()
        .position(|t| norm_slash(&t.src_path) == root_norm && t.name == unit.target_name)
    {
        return Some((pi, ti));
    }
    // Fallback: unique match on `src_path` within the package.
    let by_root: Vec<usize> = pkg
        .targets
        .iter()
        .enumerate()
        .filter(|(_, t)| norm_slash(&t.src_path) == root_norm)
        .map(|(i, _)| i)
        .collect();
    if by_root.len() == 1 {
        return Some((pi, by_root[0]));
    }
    None
}

/// Matches a MIR `<impl at file:...>` path to a unique SCIP document in `(pkg_idx, target_idx)`.
fn find_doc_for_mir_file(
    ctx: &Ctx,
    docs_by_path: &HashMap<&str, Vec<usize>>,
    pkg_idx: usize,
    target_idx: usize,
    mir_file: &str,
) -> Option<usize> {
    let norm = norm_slash(mir_file);
    let matching = |path: &str| {
        docs_by_path
            .get(path)
            .into_iter()
            .flatten()
            .copied()
            .filter(|&doc| doc_in_target(ctx, doc, pkg_idx, target_idx))
    };
    matching(&norm).next().or_else(|| {
        let mut matches = norm
            .match_indices('/')
            .flat_map(|(i, _)| matching(&norm[i + 1..]));
        let first = matches.next()?;
        matches.next().is_none().then_some(first)
    })
}

pub(crate) struct MirEdges {
    pub sites: Vec<(usize, Site)>,
    pub drop_stats: AnalysisStats,
    pub direct_sites: Vec<(usize, Site)>,
    pub generated: generated::Evidence,
    pub timings: Vec<crate::PhaseTiming>,
}

/// Extracts MIR call sites, direct call pairs and implicit Drop diagnostic counts.
pub(crate) fn analyze_edges(
    ctx: &Ctx,
    defs: &[Def],
    members: &HashSet<&str>,
    skip_doc: &[bool],
    mir: &[MirUnit],
    exec: &crate::callable::ExecEvidence,
) -> MirEdges {
    let mut stats = AnalysisStats {
        units_received: mir.len(),
        ..AnalysisStats::default()
    };
    use crate::PhaseTiming;
    use std::time::Instant;

    let mut timings = Vec::new();
    if mir.is_empty() {
        return MirEdges {
            sites: Vec::new(),
            drop_stats: stats,
            direct_sites: Vec::new(),
            generated: Default::default(),
            timings: ["mir.parse", "mir.map_callers", "mir.drop_flow"]
                .map(PhaseTiming::empty)
                .into(),
        };
    }

    let start = Instant::now();
    let weight = |i: usize| mir[i].text.len();
    let mut parsed_units: Vec<ParsedUnit> = atlas_common::par::map(mir.len(), weight, |i| {
        let unit = &mir[i];
        let target = match_mir_unit_target(ctx, unit);
        let full = is_full_rustc_mir(&unit.text);
        let fns = if target.is_some() {
            parse_mir_functions(&unit.text)
        } else {
            Vec::new()
        };
        (target, full, fns)
    });

    stats.units_matched = parsed_units.iter().filter(|(t, _, _)| t.is_some()).count();
    stats.functions_parsed = parsed_units.iter().map(|(_, _, fns)| fns.len()).sum();

    timings.push(PhaseTiming::new(
        "mir.parse",
        start,
        &[("mirBodies", stats.functions_parsed)],
    ));
    let start = Instant::now();
    let drop_index = DropIndex::build(ctx, defs, members, skip_doc, &parsed_units);
    let mut compared = 0;
    for (target, _, fns) in &mut parsed_units {
        let Some((pkg, ti)) = *target else { continue };
        for f in fns {
            let mut error = None;
            f.caller = drop_index.resolve_caller(pkg, ti, f, &mut error, &mut compared);
            f.caller_error = error;
            f.lexical_caller = f
                .caller
                .or_else(|| mir_base::lexical_caller(&drop_index, (pkg, ti), f, &mut compared));
        }
    }
    timings.push(PhaseTiming::new(
        "mir.map_callers",
        start,
        &[
            ("callerLookups", stats.functions_parsed),
            ("defsCompared", compared),
        ],
    ));
    let start = Instant::now();
    let mut type_paths = TypePathsByName::new();
    for ((pkg, path), entries) in &drop_index.type_by_path {
        let name = path.rsplit("::").next().unwrap_or(path);
        type_paths
            .entry(name)
            .or_default()
            .push((*pkg, path, entries));
    }
    let ((direct_sites, generated), mut conversions) = atlas_common::par::both(
        || mir_base::direct_calls(&drop_index, &parsed_units, mir, &type_paths, exec),
        || crate::convert::mir_edges(ctx, &drop_index, &parsed_units),
    );
    conversions.extend(crate::fnptr::mir_edges(ctx, &parsed_units));
    conversions.extend(registered::mir_edges(ctx, &drop_index, &parsed_units));
    timings.push(PhaseTiming::new(
        "mir.call_edges",
        start,
        &[(
            "directCallPairs",
            direct_sites
                .chunk_by(|(from, a), (other, b)| from == other && a.to == b.to)
                .count(),
        )],
    ));
    let start = Instant::now();
    let has_drops = !drop_index.drop_impls.is_empty();
    // Track per-(caller, callee) whether normal and/or unwind paths exist; preserve deterministic order.
    let mut pair_order: Vec<(usize, usize)> = Vec::new();
    let mut pair_kinds: HashMap<(usize, usize), (bool, bool)> = HashMap::new();
    let mut record_pair = |caller_idx: usize, callee_idx: usize, path_kind: DropPathKind| {
        if callee_idx == caller_idx {
            return;
        }
        let pair = (caller_idx, callee_idx);
        let entry = pair_kinds.entry(pair).or_insert_with(|| {
            pair_order.push(pair);
            (false, false)
        });
        match path_kind {
            DropPathKind::NormalOnly => entry.0 = true,
            DropPathKind::UnwindOnly => entry.1 = true,
            DropPathKind::NormalAndUnwind => {
                entry.0 = true;
                entry.1 = true;
            }
        }
    };

    let crate_names: Vec<String> = mir
        .iter()
        .map(|u| u.target_name.replace('-', "_"))
        .collect();
    let nounwind = has_drops.then(|| {
        compute_nounwind_summary(
            parsed_units
                .iter()
                .zip(crate_names.iter())
                .map(|(unit, cname)| (Some(cname.as_str()), unit.2.as_slice())),
        )
    });
    let analyses = atlas_common::par::map(if has_drops { mir.len() } else { 0 }, weight, |i| {
        let cname = Some(crate_names[i].as_str());
        parsed_units[i]
            .2
            .iter()
            .map(|f| analyze_fn_drops_with(f, nounwind.as_ref(), cname))
            .collect::<Vec<_>>()
    });
    for ((target_key, _, fns), analyses) in parsed_units.iter().zip(analyses) {
        let Some((pkg_idx, target_idx)) = *target_key else {
            continue;
        };
        for (func, analysis) in fns.iter().zip(analyses) {
            stats.dead_drops_pruned += analysis.dead_drops.len();
            if analysis.live.is_empty() && analysis.live_projections.is_empty() {
                continue;
            }
            let Some(caller_idx) = func.caller else {
                match func.caller_error {
                    Some(CallerError::Ambiguous) => stats.ambiguous_callers += 1,
                    Some(CallerError::ShortArity) => stats.unresolved_short_callers += 1,
                    None => {}
                }
                continue;
            };
            for drop in &analysis.live {
                // 1. Direct type's own `Drop` impl + recursively owned workspace struct fields.
                if let Some(owned) = drop_index.resolve_drop_owned_type(
                    pkg_idx, target_idx, caller_idx, func, drop, &mut stats,
                ) {
                    let mut callees = Vec::new();
                    let mut visited = HashSet::new();
                    drop_index.collect_drop_callees(
                        &owned,
                        &mut visited,
                        0,
                        &mut stats,
                        &mut callees,
                    );
                    for callee_idx in callees {
                        record_pair(caller_idx, callee_idx, drop.path_kind);
                    }
                }
                // 2. Proven live `Vec<T>` contents and proven `Option`/`Result` variant inners.
                for (elem_ty, elem_path_kind) in drop
                    .proven_vec_elems
                    .iter()
                    .chain(drop.proven_enum_inners.iter())
                {
                    if let Some(elem_owned) = drop_index
                        .resolve_mir_owned_type(pkg_idx, target_idx, elem_ty, 0, false, &mut stats)
                    {
                        let mut callees = Vec::new();
                        let mut visited = HashSet::new();
                        drop_index.collect_drop_callees(
                            &elem_owned,
                            &mut visited,
                            0,
                            &mut stats,
                            &mut callees,
                        );
                        for callee_idx in callees {
                            record_pair(caller_idx, callee_idx, *elem_path_kind);
                        }
                    }
                }
            }
            // 3. Concrete typed projection drops (`local_field`, `deref_field`, `variant_downcast`).
            for proj in &analysis.live_projections {
                if let Some(owned) = drop_index
                    .resolve_mir_owned_type(pkg_idx, target_idx, &proj.ty, 0, false, &mut stats)
                {
                    let mut callees = Vec::new();
                    let mut visited = HashSet::new();
                    drop_index.collect_drop_callees(
                        &owned,
                        &mut visited,
                        0,
                        &mut stats,
                        &mut callees,
                    );
                    for callee_idx in callees {
                        record_pair(caller_idx, callee_idx, proj.path_kind);
                    }
                }
            }
        }
    }

    let mut out = Vec::with_capacity(pair_order.len());
    for (from, to) in pair_order {
        let (has_normal, has_unwind) = pair_kinds[&(from, to)];
        stats.resolved_edges += 1;
        if has_normal {
            stats.normal_edges += 1;
        } else if has_unwind {
            stats.unwind_only_edges += 1;
        }
        out.push((
            from,
            Site {
                to,
                kind: EdgeKind::Call,
                cond: None,
                via: Some("implicit Drop".to_string()),
                inferred: true,
                site: None,
            },
        ));
    }
    out.extend(conversions);
    timings.push(PhaseTiming::new(
        "mir.drop_flow",
        start,
        &[(
            "mirBodies",
            if has_drops { stats.functions_parsed } else { 0 },
        )],
    ));
    MirEdges {
        sites: out,
        drop_stats: stats,
        direct_sites,
        generated,
        timings,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projected_coroutine_call_retains_its_source_span() {
        let span = "src/lib.rs:6:14: 6:30";
        for (term, is_call) in [
            (
                "(((*_3) as variant#2).0: T) = <T as Default>::default() -> [return: bb1]",
                true,
            ),
            ("drop(((*_3) as variant#2).0) -> [return: bb1]", false),
            ("switchInt(copy _4) -> [0: bb1, otherwise: bb2]", false),
        ] {
            let mir = format!(
                "fn f() -> () {{\n    bb0: {{\n        {term}; // scope 0 at {span}\n    }}\n}}"
            );
            let functions = parse_mir_functions(&mir);
            let block = &functions[0].blocks[&0];
            assert_eq!(block.call_span.as_deref(), is_call.then_some(span));
            assert_eq!(
                block
                    .assigned_call()
                    .map(|(dest, call)| (dest, call.callee)),
                is_call.then_some((None, "<T as Default>::default"))
            );
        }
    }

    #[test]
    fn drop_snapshots_cover_normal_and_unwind_sites_and_prune_dead_blocks() {
        let mir = r#"
fn sample(_1: Guard, _2: Pair) -> () {
    let _3: Unreachable;
    bb0: {
        _0 = may_unwind() -> [return: bb1, unwind: bb4];
    }
    bb1: {
        drop(_1) -> [return: bb2, unwind continue];
    }
    bb2: {
        drop((_2.0: Inner)) -> [return: bb3, unwind continue];
    }
    bb3: {
        return;
    }
    bb4 (cleanup): {
        drop((_2.0: Inner)) -> [return: bb5, unwind terminate(cleanup)];
    }
    bb5 (cleanup): {
        drop(_1) -> [return: bb6, unwind terminate(cleanup)];
    }
    bb6 (cleanup): {
        resume;
    }
    bb7: {
        drop(_3) -> [return: bb3, unwind continue];
    }
}
"#;
        assert_eq!(
            analyze_fn_drops(&parse_mir_functions(mir)[0]),
            FnDropAnalysis {
                live: vec![LiveLocalDrop {
                    local: 1,
                    is_param: true,
                    ty: "Guard".into(),
                    path_kind: DropPathKind::NormalAndUnwind,
                    proven_vec_elems: vec![],
                    proven_enum_inners: vec![]
                }],
                live_projections: vec![LiveProjectionDrop {
                    ty: "Inner".into(),
                    path_kind: DropPathKind::NormalAndUnwind
                }],
                dead_drops: vec![3],
            }
        );
    }

    #[test]
    fn shared_operands_agree_with_mir_call_grammar() {
        fn check(block: &MirBasicBlock) {
            let Some(term) = block.terminator else { return };
            let spaced = term.rsplit_once(" -> ").map(|(s, _)| s);
            let assigned = term
                .rsplit_once(" -> [")
                .and_then(|(s, _)| s.split_once(" = "));
            for before in [
                term.rsplit_once("->").map(|(s, _)| s),
                spaced,
                assigned.map(|(_, rhs)| rhs),
            ]
            .into_iter()
            .flatten()
            {
                let expected = split_mir_call(before);
                let actual = block.call_before(before);
                assert_eq!(
                    actual.map(|(lhs, c)| (lhs, c.callee, c.args.clone())),
                    expected,
                    "{term}"
                );
                if let Some((_, call)) = actual {
                    assert_eq!(
                        (call.base, call.generics.clone()),
                        strip_mir_turbofish(call.callee),
                        "{term}"
                    );
                    assert_eq!(
                        call.normalized.as_deref().unwrap_or(call.base),
                        call.base.replace("r#", "")
                    );
                    assert!(std::ptr::eq(call, block.call_before(before).unwrap().1));
                }
            }
            let expected = assigned.and_then(|(lhs, rhs)| {
                let (_, callee, args) = split_mir_call(rhs)?;
                Some((parse_local_id(lhs), callee, args.len()))
            });
            assert_eq!(
                block
                    .assigned_call()
                    .map(|(lhs, c)| (lhs, c.callee, c.args.len())),
                expected,
                "{term}"
            );
        }

        for term in [
            "_1 = r#mod::r#type::<fn((u8, u8)) -> u8, Vec<(A, B)>>(copy _2, nested((1,2)), [3,4]) -> [return: bb1]",
            "_1 = foo::<>() -> [return: bb0]",
            "(_2.0: u8) = Foo::f(move _3) -> [return: bb1]",
            "_1 = _2 = nested(x) -> [return: bb1]",
            "_4=copy _2(move _1)->[return: bb1]",
            "drop((_1.0: T)) -> [return: bb1]",
            "goto -> bb1",
            "return;",
            "_1 = foo(a -> [return: bb0]",
            "_1 = foo() trailing -> [return: bb0]",
            "_1 = foo() -> [odd -> tail]",
            "_1 = foo() -> [odd->tail]",
            "_1 = () -> [return: bb0]",
        ] {
            let body = format!("fn test() -> () {{\n    bb0: {{\n        {term}\n    }}\n}}");
            check(&parse_mir_functions(&body)[0].blocks[&0]);
        }
        let mir = "fn f() -> () {\n    bb0: {\n        _7 = r#mod::r#type::<fn(u8) -> u8, (A, B)>(copy _2, nested((1, 2))) -> [return: bb1];\n    }\n}";
        let functions = parse_mir_functions(mir);
        let block = &functions[0].blocks[&0];
        let (dest, call) = block.assigned_call().unwrap();
        assert_eq!(dest, Some(7));
        assert_eq!(call.normalized.as_deref(), Some("mod::type"));
        assert_eq!(
            call.generics.as_deref(),
            Some(["fn(u8) -> u8", "(A, B)"].as_slice())
        );
        assert_eq!(call.args, ["copy _2", "nested((1, 2))"]);
        let before = block.terminator.unwrap().rsplit_once("->").unwrap().0;
        assert!(std::ptr::eq(call, block.call_before(before).unwrap().1));

        for fixture in [
            include_str!("../tests/fixtures/fmt_macro.mir"),
            include_str!("../tests/fixtures/convert.mir"),
            include_str!("../tests/fixtures/serde-1.mir"),
        ] {
            for body in parse_mir_functions(fixture) {
                for block in body.blocks.values() {
                    check(block);
                }
            }
        }
    }

    /// A MIR aggregate line can carry a non-ASCII string constant; scanning it for
    /// `move _N` / `copy _N` operands must not slice inside a multi-byte character.
    #[test]
    fn aggregate_operands_with_non_ascii_const() {
        assert_eq!(
            extract_aggregate_operand_locals("(const \"컴파일\", move _2)"),
            vec![(2, true)]
        );
        assert_eq!(
            extract_aggregate_operand_locals(
                "Holder { name: const \"이름\", a: copy _3, b: move _14 }"
            ),
            vec![(3, false), (14, true)]
        );
    }

    #[test]
    fn parses_impl_and_path_headers() {
        let h = parse_fn_header(
            r"meter::<impl at crates\rtt-audio\src\meter.rs:121:1: 121:25>::with_frame_observer",
        )
        .expect("impl header");
        assert_eq!(
            h,
            MirFnHeader::ImplMethod {
                module_prefix: vec!["meter".into()],
                impl_span: ImplSpan {
                    file: "crates/rtt-audio/src/meter.rs".into(),
                    start_line: 121,
                    start_col: 1,
                    end_line: 121,
                    end_col: 25,
                },
                method: "with_frame_observer".into(),
            }
        );

        let win_abs =
            parse_fn_header(r"a::<impl at C:\Users\user\proj\src\lib.rs:5:5: 5:24>::drop")
                .expect("windows abs impl header");
        assert_eq!(
            win_abs,
            MirFnHeader::ImplMethod {
                module_prefix: vec!["a".into()],
                impl_span: ImplSpan {
                    file: "C:/Users/user/proj/src/lib.rs".into(),
                    start_line: 5,
                    start_col: 5,
                    end_line: 5,
                    end_col: 24,
                },
                method: "drop".into(),
            }
        );

        assert_eq!(
            parse_fn_header("m1::deep::dup"),
            Some(MirFnHeader::PathFn {
                segments: vec!["m1".into(), "deep".into(), "dup".into()]
            })
        );
        assert_eq!(
            parse_fn_header("load_target"),
            Some(MirFnHeader::PathFn {
                segments: vec!["load_target".into()]
            })
        );
        assert!(parse_fn_header("foo::{closure#0}").is_none());
        assert!(parse_fn_header("afn::{coroutine#0}").is_none());
    }

    #[test]
    fn skips_ctfe_and_handles_fn_trait_arrow_in_params() {
        let mir = r#"
// MIR FOR CTFE
fn a::Guard(_1: i32) -> a::Guard {
    let mut _0: a::Guard;
    bb0: {
        return;
    }
}

fn meter::<impl at crates\rtt-audio\src\meter.rs:121:1: 121:25>::with_frame_observer(_1: WasapiActivityMeter, _2: Arc<dyn Fn(u32, u32) -> bool + Send + Sync>) -> WasapiActivityMeter {
    let mut _0: meter::WasapiActivityMeter;
    bb0: {
        drop(_1) -> [return: bb1, unwind continue];
    }
    bb1: {
        return;
    }
}
"#;
        let fns = parse_mir_functions(mir);
        assert_eq!(fns.len(), 1);
        assert_eq!(fns[0].params.len(), 2);
        assert_eq!(fns[0].params[0], (1, "WasapiActivityMeter".into()));
        assert_eq!(
            fns[0].params[1],
            (2, "Arc<dyn Fn(u32, u32) -> bool + Send + Sync>".into())
        );
    }

    #[test]
    fn prunes_dead_drop_after_unconditional_move_drop_flag() {
        // Mirrors RTT's `merge_notion_proposal`: `_45` is set true then immediately false before unwind.
        let mir = r#"
fn review::<impl at crates\rtt-notes\src\review.rs:398:1: 398:17>::merge_notion_proposal(_1: &ReviewQueue) -> () {
    let mut _0: ();
    let _8: exporter::TempMarkdownFile;
    let mut _13: exporter::TempMarkdownFile;
    let mut _45: bool;
    scope 1 {
        debug tmp => _8;
    }

    bb0: {
        _45 = const false;
        goto -> bb1;
    }

    bb1: {
        _45 = const true;
        _8 = move _13;
        _45 = const false;
        _0 = callee(move _8) -> [return: bb2, unwind: bb4];
    }

    bb2: {
        return;
    }

    bb3 (cleanup): {
        drop(_8) -> [return: bb5, unwind terminate(cleanup)];
    }

    bb4 (cleanup): {
        switchInt(copy _45) -> [0: bb5, otherwise: bb3];
    }

    bb5 (cleanup): {
        resume;
    }
}
"#;
        let fns = parse_mir_functions(mir);
        assert_eq!(fns.len(), 1);
        let analysis = analyze_fn_drops(&fns[0]);
        assert!(
            analysis.live.is_empty(),
            "expected dead drop to be pruned: {analysis:?}"
        );
        assert_eq!(analysis.dead_drops, vec![8]);
    }

    #[test]
    fn keeps_live_branch_drop_and_distinguishes_normal_vs_unwind_vs_abort() {
        let unwind_mir = r#"
fn branch_move(_1: bool) -> Option<a::Guard> {
    let mut _0: std::option::Option<a::Guard>;
    let _2: a::Guard;
    let mut _4: bool;

    bb0: {
        _4 = const false;
        _4 = const true;
        switchInt(copy _1) -> [0: bb2, otherwise: bb1];
    }
    bb1: {
        _4 = const false;
        goto -> bb3;
    }
    bb2: {
        goto -> bb3;
    }
    bb3: {
        switchInt(copy _4) -> [0: bb4, otherwise: bb5];
    }
    bb4: {
        return;
    }
    bb5: {
        drop(_2) -> [return: bb4, unwind continue];
    }
}

fn panic_only() -> a::Guard {
    let mut _0: a::Guard;
    let _1: a::Guard;
    let _2: ();

    bb0: {
        _2 = may_panic() -> [return: bb1, unwind: bb2];
    }
    bb1: {
        _0 = move _1;
        return;
    }
    bb2 (cleanup): {
        drop(_1) -> [return: bb3, unwind terminate(cleanup)];
    }
    bb3 (cleanup): {
        resume;
    }
}

fn dead_cleanup_abort() -> a::Guard {
    let mut _0: a::Guard;
    let _1: a::Guard;
    let _2: ();

    bb0: {
        _2 = may_panic() -> [return: bb1, unwind unreachable];
    }
    bb1: {
        _0 = move _1;
        return;
    }
    bb2 (cleanup): {
        drop(_1) -> [return: bb3, unwind terminate(cleanup)];
    }
    bb3 (cleanup): {
        resume;
    }
}
"#;
        let fns = parse_mir_functions(unwind_mir);
        assert_eq!(fns.len(), 3);

        let a0 = analyze_fn_drops(&fns[0]);
        assert_eq!(a0.live.len(), 1);
        assert_eq!(a0.live[0].local, 2);
        assert_eq!(a0.live[0].path_kind, DropPathKind::NormalOnly);

        let a1 = analyze_fn_drops(&fns[1]);
        assert_eq!(a1.live.len(), 1);
        assert_eq!(a1.live[0].local, 1);
        assert_eq!(a1.live[0].path_kind, DropPathKind::UnwindOnly);

        let a2 = analyze_fn_drops(&fns[2]);
        assert!(a2.live.is_empty());
        assert_eq!(a2.dead_drops, vec![1]);
    }

    #[test]
    fn concrete_type_parser_filters_refs_wrappers_and_strips_top_level_generics() {
        assert_eq!(
            parse_concrete_mir_type("terminal::TerminalGuard<terminal::CrosstermOps>"),
            Some(MirTypePath {
                segments: vec!["terminal".into(), "TerminalGuard".into()]
            })
        );
        assert_eq!(
            parse_concrete_mir_type("rtt_runtime::single_instance::SingleInstanceGuard"),
            Some(MirTypePath {
                segments: vec![
                    "rtt_runtime".into(),
                    "single_instance".into(),
                    "SingleInstanceGuard".into(),
                ]
            })
        );
        assert!(parse_concrete_mir_type("&a::Guard").is_none());
        assert!(parse_concrete_mir_type("&mut a::Guard").is_none());
        assert!(parse_concrete_mir_type("*mut a::Guard").is_none());
        assert!(parse_concrete_mir_type("(a::Guard, u32)").is_none());
        assert!(parse_concrete_mir_type("[a::Guard; 2]").is_none());
        assert!(parse_concrete_mir_type("dyn MyTrait").is_none());
        assert!(parse_concrete_mir_type("u32").is_none());
        assert!(parse_concrete_mir_type("!").is_none());
    }

    #[test]
    fn handles_typed_field_projection_drops_and_ignores_untyped_deref_and_false_edges() {
        let mir = r#"
fn proj_and_false_edge(_1: a::Guard) -> () {
    let mut _0: ();
    let _2: a::Guard;
    bb0: {
        drop((_1.0: a::Inner)) -> [return: bb1, unwind continue];
    }
    bb1: {
        drop((*_1)) -> [return: bb2, unwind continue];
    }
    bb2: {
        falseEdge -> [real: bb3, imaginary: bb4];
    }
    bb3: {
        return;
    }
    bb4: {
        drop(_2) -> [return: bb3, unwind continue];
    }
}
"#;
        let fns = parse_mir_functions(mir);
        let analysis = analyze_fn_drops(&fns[0]);
        assert!(analysis.live.is_empty());
        assert_eq!(analysis.live_projections.len(), 1);
        assert_eq!(analysis.live_projections[0].ty, "a::Inner");
        assert_eq!(
            analysis.live_projections[0].path_kind,
            DropPathKind::NormalOnly
        );
        assert_eq!(analysis.dead_drops, vec![2]);
    }

    #[test]
    fn typed_projection_drops_respect_parser_drop_flags_and_variant_downcast_none() {
        assert_eq!(
            parse_typed_projection_drop_terminator(
                "drop((_8.1: writer::WriterHandle)) -> [return: bb1, unwind continue];"
            ),
            Some(("writer::WriterHandle".to_string(), None))
        );
        assert_eq!(
            parse_typed_projection_drop_terminator(
                "drop(((*_1).0: a::Guard)) -> [return: bb1, unwind continue];"
            ),
            Some(("a::Guard".to_string(), None))
        );
        assert_eq!(
            parse_typed_projection_drop_terminator(
                "drop(((_4 as Some).0: hotkey::HotkeyHandle)) -> [return: bb1, unwind continue];"
            ),
            Some(("hotkey::HotkeyHandle".to_string(), Some((4, 1))))
        );
        assert_eq!(
            parse_typed_projection_drop_terminator(
                "drop(((_5 as Err).0: a::ErrGuard)) -> [return: bb1, unwind continue];"
            ),
            Some(("a::ErrGuard".to_string(), Some((5, 2))))
        );
        assert_eq!(
            parse_typed_projection_drop_terminator(
                "drop((*_1)) -> [return: bb1, unwind continue];"
            ),
            None
        );
        assert_eq!(
            parse_typed_projection_drop_terminator(
                "drop(_1[_2]) -> [return: bb1, unwind continue];"
            ),
            None
        );
        assert_eq!(
            parse_typed_projection_drop_terminator("drop(_1) -> [return: bb1, unwind continue];"),
            None
        );

        let mir = r#"
fn dead_field_proj_drop(_1: a::Pair) -> () {
    let mut _0: ();
    let mut _2: bool;
    bb0: {
        _2 = const true;
        _2 = const false;
        switchInt(copy _2) -> [0: bb2, otherwise: bb1];
    }
    bb1: {
        drop((_1.1: a::Guard)) -> [return: bb2, unwind continue];
    }
    bb2: {
        return;
    }
}

fn variant_downcast_none_vs_unknown() -> () {
    let mut _0: ();
    let _1: std::option::Option<a::Guard>;
    let _2: std::option::Option<a::Guard>;
    let _3: ();
    bb0: {
        _1 = Option::<a::Guard>::None;
        _2 = make_opt() -> [return: bb1, unwind continue];
    }
    bb1: {
        _3 = may_panic() -> [return: bb2, unwind: bb3];
    }
    bb2: {
        return;
    }
    bb3 (cleanup): {
        drop(((_1 as Some).0: a::Guard)) -> [return: bb4, unwind terminate(cleanup)];
    }
    bb4 (cleanup): {
        drop(((_2 as Some).0: a::Inner)) -> [return: bb5, unwind terminate(cleanup)];
    }
    bb5 (cleanup): {
        resume;
    }
}
"#;
        let fns = parse_mir_functions(mir);
        assert_eq!(fns.len(), 2);

        let a_dead = analyze_fn_drops(&fns[0]);
        assert!(a_dead.live_projections.is_empty());

        let a_downcast = analyze_fn_drops(&fns[1]);
        assert_eq!(a_downcast.live_projections.len(), 1);
        assert_eq!(a_downcast.live_projections[0].ty, "a::Inner");
        assert_eq!(
            a_downcast.live_projections[0].path_kind,
            DropPathKind::UnwindOnly
        );
    }

    // ---- End-to-end extraction & conservative symbol-to-def mapping tests ----

    use crate::conditions::BuildEnv;
    use crate::index::{Def as ScipDef, Document, Index, Info, Range, Ref as ScipRef};
    use crate::workspace::{Package, Target, Workspace};
    use atlas_common::config::Config;
    use atlas_model::schema::{BaseCommit, Confidence, Repo};

    fn pos_of(src: &str, needle: &str) -> Pos {
        let byte = src
            .find(needle)
            .unwrap_or_else(|| panic!("needle not found: {needle:?}"));
        let line = src[..byte].bytes().filter(|&b| b == b'\n').count() as u32;
        let line_start = src[..byte].rfind('\n').map_or(0, |i| i + 1);
        Pos {
            line,
            col: (byte - line_start) as u32,
        }
    }

    fn pos_of_nth(src: &str, needle: &str, nth: usize) -> Pos {
        let mut start = 0;
        for _ in 0..=nth {
            let rel = src[start..]
                .find(needle)
                .unwrap_or_else(|| panic!("needle #{nth} not found: {needle:?}"));
            start += rel + needle.len();
        }
        let byte = start - needle.len();
        let line = src[..byte].bytes().filter(|&b| b == b'\n').count() as u32;
        let line_start = src[..byte].rfind('\n').map_or(0, |i| i + 1);
        Pos {
            line,
            col: (byte - line_start) as u32,
        }
    }

    fn item_range(src: &str, header_needle: &str) -> Range {
        let byte = src
            .find(header_needle)
            .unwrap_or_else(|| panic!("item not found: {header_needle:?}"));
        let start = pos_of(src, header_needle);
        // Walk from `byte` until balanced `{ ... }` closes (or `;` for unit structs).
        let bytes = src.as_bytes();
        let mut i = byte;
        let mut depth = 0i32;
        let mut seen_brace = false;
        while i < bytes.len() {
            match bytes[i] {
                b'{' => {
                    depth += 1;
                    seen_brace = true;
                }
                b'}' => {
                    depth -= 1;
                    if seen_brace && depth == 0 {
                        i += 1;
                        break;
                    }
                }
                b';' if !seen_brace => {
                    i += 1;
                    break;
                }
                _ => {}
            }
            i += 1;
        }
        let line = src[..i].bytes().filter(|&b| b == b'\n').count() as u32;
        let line_start = src[..i].rfind('\n').map_or(0, |p| p + 1);
        Range {
            start,
            end: Pos {
                line,
                col: (i - line_start) as u32,
            },
        }
    }

    fn add_sym(ix: &mut Index, sym: &str, kind: Kind) {
        ix.symbols.insert(
            Sym::from(sym),
            Info {
                kind,
                doc: None,
                sig: None,
            },
        );
    }

    fn make_doc(path: &str, defs: Vec<ScipDef>, mut refs: Vec<ScipRef>) -> Document {
        refs.sort_by_key(|r| r.at);
        Document {
            path: path.to_string(),
            defs,
            refs,
            locals: Vec::new(),
            local_occ: Vec::new(),
            local_info: HashMap::new(),
        }
    }

    fn dummy_repo() -> (Repo, BaseCommit, Config) {
        (
            Repo {
                name: "demo".into(),
                badge: None,
                version: None,
                example: None,
                lang: None,
            },
            BaseCommit {
                sha: "0000000".into(),
                title: Some("test".into()),
                pr: None,
                merged_at: None,
            },
            Config::default(),
        )
    }

    #[test]
    fn mir_direct_calls_fill_missing_edges_and_keep_named_owners() {
        let src = r#"
struct Host;
trait Service { fn serve(); }
impl Host {
    fn inherent() {
        fn impl_inner() {
            (|| inside_closure())();
        }
        impl_inner();
    }
}
impl Service for Host {
    fn serve() {}
}
fn free() { free(); }
fn inside_closure() {}
fn only_inferred() {}
fn only_dormant() {}
fn only_discarded() {}
fn already() {}
mod other { pub fn inner() {} }
mod left { pub fn same() {} }
mod right { pub fn same() -> () {} }
async fn outer(flag: bool) {
    fn inner() {
        free();
        (|| inside_closure())();
    }
    Host::inherent();
    <Host as Service>::serve();
    left::same();
    inner();
    async { free(); }.await;
    let _dormant = || { only_dormant(); Host::inherent(); };
    let _ = [0].into_iter().map(|_| only_discarded());
    external::register(|| {
        only_inferred();
        Host::inherent();
        (|| inside_closure())();
    });
    if flag { already(); }
}
"#;
        let mut ix = Index::default();
        let mut defs = Vec::new();
        for (path, kind, item, name) in [
            ("Host#", Kind::Type, "struct Host;", "Host;"),
            ("Service#", Kind::Trait, "trait Service", "Service {"),
            (
                "impl#[Host]inherent().",
                Kind::Function,
                "fn inherent()",
                "inherent() {",
            ),
            (
                "impl#[Host][Service]serve().",
                Kind::Function,
                "fn serve() {}",
                "serve() {}",
            ),
            (
                "impl_inner().",
                Kind::Function,
                "fn impl_inner()",
                "impl_inner() {",
            ),
            ("free().", Kind::Function, "fn free()", "free() {"),
            (
                "inside_closure().",
                Kind::Function,
                "fn inside_closure()",
                "inside_closure() {",
            ),
            (
                "only_inferred().",
                Kind::Function,
                "fn only_inferred()",
                "only_inferred() {",
            ),
            (
                "only_dormant().",
                Kind::Function,
                "fn only_dormant()",
                "only_dormant() {",
            ),
            (
                "only_discarded().",
                Kind::Function,
                "fn only_discarded()",
                "only_discarded() {",
            ),
            ("already().", Kind::Function, "fn already()", "already() {"),
            (
                "other/inner().",
                Kind::Function,
                "pub fn inner()",
                "inner() {}",
            ),
            (
                "left/same().",
                Kind::Function,
                "pub fn same() {}",
                "same() {}",
            ),
            (
                "right/same().",
                Kind::Function,
                "pub fn same() -> ()",
                "same() -> ()",
            ),
            ("outer().", Kind::Function, "fn outer(", "outer(flag"),
            ("inner().", Kind::Function, "fn inner() {\n", "inner() {\n"),
        ] {
            let sym = format!("rust-analyzer cargo demo 0.1.0 {path}");
            add_sym(&mut ix, &sym, kind);
            defs.push(ScipDef {
                symbol: Sym::from(sym.as_str()),
                at: pos_of(src, name),
                range: item_range(src, item),
            });
        }
        ix.documents = vec![make_doc(
            "src/lib.rs",
            defs,
            vec![
                ScipRef {
                    symbol: Sym::from("rust-analyzer cargo demo 0.1.0 already()."),
                    at: pos_of(src, "already();"),
                },
                ScipRef {
                    symbol: Sym::from("rust-analyzer cargo external 0.1.0 register()."),
                    at: pos_of(src, "register(||"),
                },
                ScipRef {
                    symbol: Sym::from("rust-analyzer cargo core 0.0.0 iter/Iterator#map()."),
                    at: pos_of(src, "map(|_|"),
                },
            ],
        )];
        let ws = Workspace {
            packages: vec![Package {
                name: "demo".into(),
                dir: String::new(),
                description: None,
                targets: vec![Target {
                    name: "demo".into(),
                    kind: vec!["lib".into()],
                    src_path: "src/lib.rs".into(),
                    optional_feature: false,
                    required_features: Vec::new(),
                }],
                deps: Some(Vec::new()),
                dev_deps: Some(Vec::new()),
                features: None,
                dep_edges: None,
            }],
        };
        let inherent = pos_of(src, "impl Host {").line + 1;
        let concrete = pos_of(src, "impl Service for Host {").line + 1;
        let method = format!("<impl at src/lib.rs:{inherent}:1: {inherent}:10>::inherent");
        let serve = format!("<impl at src/lib.rs:{concrete}:1: {concrete}:22>::serve");
        let span = |kind: &str, needle: &str, nth| {
            let Pos { line, col } = pos_of_nth(src, needle, nth);
            let (line, col) = (line + 1, col + 1);
            format!("{{{kind}@src/lib.rs:{line}:{col}: {line}:{}}}", col + 2)
        };
        let impl_closure = span("closure", "|| inside_closure()", 0);
        let inner_closure = span("closure", "|| inside_closure()", 1);
        let dormant = span("closure", "|| { only_dormant()", 0);
        let discarded = span("closure", "|_| only_discarded()", 0);
        let inferred = span("closure", "|| {\n        only_inferred()", 0);
        let inferred_nested = span("closure", "|| inside_closure()", 2);
        let future = span("async block", "async { free(); }", 0);
        let mut mir = String::new();
        for (head, calls) in [
            ("outer(_1: bool)".into(), &[][..]),
            (
                "outer::{closure#0}(_1: Pin<&mut {async fn body of outer()}>)".into(),
                &[
                    "Host::inherent()",
                    "<Host as Service>::serve()",
                    "same()",
                    "already()",
                ][..],
            ),
            (
                format!("outer::{{closure#0}}::{{closure#0}}(_1: Pin<&mut {future}>)"),
                &["free()"],
            ),
            (
                format!("outer::{{closure#0}}::{{closure#1}}(_1: &{dormant})"),
                &["only_dormant()", "Host::inherent()"],
            ),
            (
                format!("outer::{{closure#0}}::{{closure#3}}(_1: &{discarded})"),
                &["only_discarded()"],
            ),
            (
                format!("outer::{{closure#0}}::{{closure#2}}(_1: &{inferred})"),
                &["only_inferred()", "Host::inherent()"],
            ),
            (
                format!(
                    "outer::{{closure#0}}::{{closure#2}}::{{closure#0}}(_1: &{inferred_nested})"
                ),
                &["inside_closure()"],
            ),
            ("outer::inner()".into(), &["free()"]),
            (
                format!("outer::inner::{{closure#0}}(_1: &{inner_closure})"),
                &["inside_closure()"],
            ),
            (format!("{method}()"), &[]),
            (format!("{method}::impl_inner()"), &[]),
            (
                format!("{method}::impl_inner::{{closure#0}}(_1: &{impl_closure})"),
                &["inside_closure()"],
            ),
            (format!("{serve}()"), &[]),
            ("free()".into(), &["free()"]),
            ("inside_closure()".into(), &[]),
            ("only_inferred()".into(), &[]),
            ("only_dormant()".into(), &[]),
            ("only_discarded()".into(), &[]),
            ("already()".into(), &[]),
            ("other::inner()".into(), &[]),
            ("left::same()".into(), &[]),
            ("right::same()".into(), &[]),
        ] {
            use std::fmt::Write;
            writeln!(mir, "fn {head} -> () {{").unwrap();
            for (bb, call) in calls.iter().enumerate() {
                writeln!(
                    mir,
                    "    bb{bb}: {{\n        _0 = {call} -> [return: bb{}, unwind continue];\n    }}",
                    bb + 1,
                )
                .unwrap();
            }
            writeln!(
                mir,
                "    bb{}: {{\n        return;\n    }}\n}}\n",
                calls.len()
            )
            .unwrap();
        }

        let read = |p: &str| (p == "src/lib.rs").then(|| src.to_string());
        let (repo, commit, config) = dummy_repo();
        let input = crate::Input {
            index: &ix,
            workspace: &ws,
            read: &read,
            repo,
            commit,
            config: &config,
        };
        let env = BuildEnv::direct(&config);
        let (base, _) = crate::try_extract_with_mir(&input, &env, &[]).expect("base");
        assert_eq!(base.base.edges.len(), 1);
        assert!(base.base.edges[0].cond.is_some());
        let (atlas, report) = crate::try_extract_with_mir(
            &input,
            &env,
            &[MirUnit {
                package: "demo".into(),
                target_name: "demo".into(),
                root_file: "src/lib.rs".into(),
                text: mir,
            }],
        )
        .expect("direct MIR calls");
        let existing = &base.base.edges[0];
        assert!(atlas.base.edges.contains(existing));
        let added: Vec<_> = atlas
            .base
            .edges
            .iter()
            .filter(|&edge| edge != existing)
            .map(|e| {
                assert_eq!(e.kind, EdgeKind::Call);
                assert_eq!(e.via.as_deref(), Some("MIR call"));
                assert_eq!(e.cond, None);
                ((e.from.as_str(), e.to.as_str()), e.conf)
            })
            .collect();
        assert_eq!(
            added
                .into_iter()
                .collect::<std::collections::BTreeMap<_, _>>(),
            [
                (("demo::impl_inner", "demo::inside_closure"), None),
                (("demo::inner", "demo::free"), None),
                (("demo::inner", "demo::inside_closure"), None),
                (("demo::free", "demo::free"), None),
                (("demo::outer", "demo::<Host as Service>::serve"), None),
                (("demo::outer", "demo::Host::inherent"), None),
                (("demo::outer", "demo::free"), None),
                (
                    ("demo::outer", "demo::only_inferred"),
                    Some(Confidence::Inferred)
                ),
                (
                    ("demo::outer", "demo::only_dormant"),
                    Some(Confidence::Inferred)
                ),
                (
                    ("demo::outer", "demo::inside_closure"),
                    Some(Confidence::Inferred)
                ),
            ]
            .into_iter()
            .collect()
        );
        assert_eq!(atlas.base.edges.len(), 11);
        assert_eq!(report.edges.get("call"), Some(&11));
        assert_eq!(report.inferred_edges, 3);
    }

    #[test]
    fn nested_cfg_regression_mir_resolves_qualified_callees_and_bare_pick() {
        let src = r#"
fn first() {
    fn helper() {}
    helper();
}
fn second() {
    fn helper() { }
    helper();
}
fn solo() {
    fn pick() {}
    pick();
}
"#;
        let mut ix = Index::default();
        let defs = [
            ("first", "fn first()", "first()"),
            ("helper", "fn helper() {}", "helper() {}"),
            ("second", "fn second()", "second()"),
            ("helper", "fn helper() { }", "helper() { }"),
            ("solo", "fn solo()", "solo()"),
            ("pick", "fn pick() {}", "pick() {}"),
        ]
        .into_iter()
        .map(|(name, header, pos)| {
            let sym = format!("rust-analyzer cargo demo 0.1.0 {name}().");
            add_sym(&mut ix, &sym, Kind::Function);
            ScipDef {
                symbol: sym.into(),
                at: pos_of(src, pos),
                range: item_range(src, header),
            }
        })
        .collect();
        ix.documents = vec![make_doc("src/lib.rs", defs, Vec::new())];
        let ws = Workspace {
            packages: vec![Package {
                name: "demo".into(),
                targets: vec![Target {
                    name: "demo".into(),
                    kind: vec!["lib".into()],
                    src_path: "src/lib.rs".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }],
        };
        let (repo, commit, config) = dummy_repo();
        let input = crate::Input {
            index: &ix,
            workspace: &ws,
            read: &|p| (p == "src/lib.rs").then(|| src.to_string()),
            repo,
            commit,
            config: &config,
        };
        let mut mir = String::new();
        for (outer, callee) in [
            ("first", "first::helper"),
            ("second", "second::helper"),
            ("solo", "pick"),
        ] {
            use std::fmt::Write;
            writeln!(
                mir,
                "fn {outer}() -> () {{\n    bb0: {{\n        _0 = {callee}() -> [return: bb1, unwind continue];\n    }}\n    bb1: {{\n        return;\n    }}\n}}\n"
            )
            .unwrap();
            writeln!(
                mir,
                "fn {callee}() -> () {{\n    bb0: {{\n        return;\n    }}\n}}\n"
            )
            .unwrap();
        }
        let (atlas, _) = crate::try_extract_with_mir(
            &input,
            &BuildEnv::direct(&config),
            &[MirUnit {
                package: "demo".into(),
                target_name: "demo".into(),
                root_file: "src/lib.rs".into(),
                text: mir,
            }],
        )
        .expect("direct MIR calls");
        let edges: Vec<_> = atlas
            .base
            .edges
            .iter()
            .map(|e| {
                assert_eq!(e.kind, EdgeKind::Call);
                assert_eq!(e.via.as_deref(), Some("MIR call"));
                assert_eq!(e.conf, None);
                (e.from.as_str(), e.to.as_str())
            })
            .collect();
        assert_eq!(
            edges,
            [
                ("demo::first", "demo::helper@src/lib.rs"),
                ("demo::second", "demo::helper@src/lib.rs#2"),
                ("demo::solo", "demo::pick"),
            ]
        );
    }

    #[test]
    fn mir_direct_merge_preserves_other_edge_kinds() {
        let existing = Site {
            to: 1,
            kind: EdgeKind::Spawn,
            cond: Some(vec![crate::Guard {
                label: "flag".into(),
                full: None,
            }]),
            via: Some("spawn evidence".into()),
            inferred: true,
            site: None,
        };
        let mir = |to, inferred| Site {
            to,
            kind: EdgeKind::Call,
            cond: None,
            via: Some("MIR call".into()),
            inferred,
            site: None,
        };
        let mut outgoing = vec![vec![existing.clone()], vec![], vec![]];
        crate::add_mir_sites(&mut outgoing, vec![(0, mir(1, true)), (0, mir(2, false))]);
        let sites = &outgoing[0];
        assert_eq!(sites.len(), 2);
        assert_eq!(sites[0].to, existing.to);
        assert_eq!(sites[0].kind, existing.kind);
        assert_eq!(sites[0].cond, existing.cond);
        assert_eq!(sites[0].via, existing.via);
        assert!(sites[0].inferred);
        assert_eq!(sites[1].to, 2);
        assert_eq!(sites[1].via.as_deref(), Some("MIR call"));
        assert!(!sites[1].inferred);
    }

    #[test]
    fn end_to_end_cross_crate_reexport_alias_params_shadowing_and_negatives() {
        let lib_src = r#"pub mod inner {
    pub struct Guard(pub u32);
    impl Drop for Guard {
        fn drop(&mut self) {}
    }
    impl Guard {
        pub fn consume(self) -> u32 {
            self.0
        }
    }
    pub fn trimmed_free_owner() -> u32 {
        let g = Guard(1);
        g.0
    }
}

pub use inner::Guard;

pub type GuardAlias = inner::Guard;

pub fn take_param(g: Guard) -> u32 {
    g.0
}

pub fn take_alias_param(g: GuardAlias) -> u32 {
    g.0
}

pub fn early_return_multi(flag: bool) -> u32 {
    let g = Guard(2);
    if flag {
        return g.0;
    }
    g.0 + 1
}

pub fn return_only() -> Guard {
    Guard(3)
}

pub mod alpha {
    pub struct Token;
    impl Drop for Token {
        fn drop(&mut self) {}
    }
    pub fn own_alpha() {
        let _t = Token;
    }
}

pub mod beta {
    pub struct Token;
    impl Drop for Token {
        fn drop(&mut self) {}
    }
    pub fn own_beta() {
        let _t = Token;
    }
}

pub struct Ambiguous(pub u32);
impl Drop for Ambiguous {
    fn drop(&mut self) {}
}

pub fn own_outer_ambiguous() -> u32 {
    let a = Ambiguous(1);
    a.0
}

pub fn local_shadow_ambiguous() -> u32 {
    struct Ambiguous(u32);
    impl Drop for Ambiguous {
        fn drop(&mut self) {}
    }
    let inner = Ambiguous(2);
    inner.0
}

pub struct GenGuard<T>(pub T);
impl<T> Drop for GenGuard<T> {
    fn drop(&mut self) {}
}
pub fn own_generic_guard() {
    let _g = GenGuard(1u32);
}

pub trait Drop {
    fn drop(&mut self);
}
pub struct FakeDropTy;
impl Drop for FakeDropTy {
    fn drop(&mut self) {}
}
pub fn own_fake_drop() {
    let _f = FakeDropTy;
}
"#;

        let bin_src = r#"fn main() {
    let _g = guard_lib::Guard(9);
}
"#;

        let std_drop = "rust-analyzer cargo core std ops/drop/Drop#";
        let guard_ty = "rust-analyzer cargo guard-lib 0.1.0 inner/Guard#";
        let guard_drop = "rust-analyzer cargo guard-lib 0.1.0 inner/impl#[Guard][Drop]drop().";
        let guard_consume = "rust-analyzer cargo guard-lib 0.1.0 inner/impl#[Guard]consume().";
        let trimmed_free = "rust-analyzer cargo guard-lib 0.1.0 inner/trimmed_free_owner().";
        let alias_ty = "rust-analyzer cargo guard-lib 0.1.0 GuardAlias#";
        let take_param = "rust-analyzer cargo guard-lib 0.1.0 take_param().";
        let take_alias_param = "rust-analyzer cargo guard-lib 0.1.0 take_alias_param().";
        let early_ret = "rust-analyzer cargo guard-lib 0.1.0 early_return_multi().";
        let ret_only = "rust-analyzer cargo guard-lib 0.1.0 return_only().";
        let alpha_tok = "rust-analyzer cargo guard-lib 0.1.0 alpha/Token#";
        let alpha_drop = "rust-analyzer cargo guard-lib 0.1.0 alpha/impl#[Token][Drop]drop().";
        let own_alpha = "rust-analyzer cargo guard-lib 0.1.0 alpha/own_alpha().";
        let beta_tok = "rust-analyzer cargo guard-lib 0.1.0 beta/Token#";
        let beta_drop = "rust-analyzer cargo guard-lib 0.1.0 beta/impl#[Token][Drop]drop().";
        let own_beta = "rust-analyzer cargo guard-lib 0.1.0 beta/own_beta().";
        let amb_ty = "rust-analyzer cargo guard-lib 0.1.0 Ambiguous#";
        let amb_drop = "rust-analyzer cargo guard-lib 0.1.0 impl#[Ambiguous][Drop]drop().";
        let own_outer_amb = "rust-analyzer cargo guard-lib 0.1.0 own_outer_ambiguous().";
        let local_shadow = "rust-analyzer cargo guard-lib 0.1.0 local_shadow_ambiguous().";
        let gen_ty = "rust-analyzer cargo guard-lib 0.1.0 GenGuard#";
        let gen_drop = "rust-analyzer cargo guard-lib 0.1.0 impl#[`GenGuard<T>`][Drop]drop().";
        let own_gen = "rust-analyzer cargo guard-lib 0.1.0 own_generic_guard().";
        let fake_trait = "rust-analyzer cargo guard-lib 0.1.0 Drop#";
        let fake_ty = "rust-analyzer cargo guard-lib 0.1.0 FakeDropTy#";
        let fake_drop = "rust-analyzer cargo guard-lib 0.1.0 impl#[FakeDropTy][Drop]drop().";
        let own_fake = "rust-analyzer cargo guard-lib 0.1.0 own_fake_drop().";
        let app_main = "rust-analyzer cargo app 0.1.0 main().";

        let mut ix = Index::default();
        add_sym(&mut ix, std_drop, Kind::Trait);
        for s in [
            guard_ty, alias_ty, alpha_tok, beta_tok, amb_ty, gen_ty, fake_ty,
        ] {
            add_sym(&mut ix, s, Kind::Type);
        }
        add_sym(&mut ix, fake_trait, Kind::Trait);
        for s in [
            guard_drop,
            guard_consume,
            trimmed_free,
            take_param,
            take_alias_param,
            early_ret,
            ret_only,
            alpha_drop,
            own_alpha,
            beta_drop,
            own_beta,
            amb_drop,
            own_outer_amb,
            local_shadow,
            gen_drop,
            own_gen,
            fake_drop,
            own_fake,
            app_main,
        ] {
            add_sym(&mut ix, s, Kind::Function);
        }

        // Helper for local Ambiguous def/drop positions (second occurrence in file).
        let outer_amb_impl_drop_at = pos_of_nth(lib_src, "fn drop(", 3);
        let local_amb_impl_drop_at = pos_of_nth(lib_src, "fn drop(", 4);
        let gen_impl_drop_at = pos_of_nth(lib_src, "fn drop(", 5);
        let fake_impl_drop_at = pos_of_nth(lib_src, "fn drop(", 7);

        let fn_range_at = |src: &str, needle: &str, nth: usize| -> Range {
            let p = pos_of_nth(src, needle, nth);
            let line_start = src
                .lines()
                .take(p.line as usize)
                .map(|l| l.len() + 1)
                .sum::<usize>();
            let byte = line_start + p.col as usize;
            let bytes = src.as_bytes();
            let mut i = byte;
            let mut depth = 0i32;
            let mut seen = false;
            while i < bytes.len() {
                if bytes[i] == b'{' {
                    depth += 1;
                    seen = true;
                } else if bytes[i] == b'}' {
                    depth -= 1;
                    if seen && depth == 0 {
                        i += 1;
                        break;
                    }
                }
                i += 1;
            }
            let end_line = src[..i].bytes().filter(|&b| b == b'\n').count() as u32;
            let end_ls = src[..i].rfind('\n').map_or(0, |k| k + 1);
            Range {
                start: p,
                end: Pos {
                    line: end_line,
                    col: (i - end_ls) as u32,
                },
            }
        };

        let lib_defs = vec![
            ScipDef {
                symbol: Sym::from(guard_ty),
                at: pos_of(lib_src, "Guard(pub u32)"),
                range: item_range(lib_src, "pub struct Guard(pub u32);"),
            },
            ScipDef {
                symbol: Sym::from(guard_drop),
                at: pos_of_nth(lib_src, "drop(&mut self)", 0),
                range: fn_range_at(lib_src, "fn drop(&mut self)", 0),
            },
            ScipDef {
                symbol: Sym::from(guard_consume),
                at: pos_of(lib_src, "consume(self)"),
                range: item_range(lib_src, "pub fn consume(self)"),
            },
            ScipDef {
                symbol: Sym::from(trimmed_free),
                at: pos_of(lib_src, "trimmed_free_owner()"),
                range: item_range(lib_src, "pub fn trimmed_free_owner()"),
            },
            ScipDef {
                symbol: Sym::from(alias_ty),
                at: pos_of(lib_src, "GuardAlias ="),
                range: item_range(lib_src, "pub type GuardAlias = inner::Guard;"),
            },
            ScipDef {
                symbol: Sym::from(take_param),
                at: pos_of(lib_src, "take_param("),
                range: item_range(lib_src, "pub fn take_param("),
            },
            ScipDef {
                symbol: Sym::from(take_alias_param),
                at: pos_of(lib_src, "take_alias_param("),
                range: item_range(lib_src, "pub fn take_alias_param("),
            },
            ScipDef {
                symbol: Sym::from(early_ret),
                at: pos_of(lib_src, "early_return_multi("),
                range: item_range(lib_src, "pub fn early_return_multi("),
            },
            ScipDef {
                symbol: Sym::from(ret_only),
                at: pos_of(lib_src, "return_only("),
                range: item_range(lib_src, "pub fn return_only("),
            },
            ScipDef {
                symbol: Sym::from(alpha_tok),
                at: pos_of_nth(lib_src, "Token;", 0),
                range: item_range(lib_src, "pub struct Token;"),
            },
            ScipDef {
                symbol: Sym::from(alpha_drop),
                at: pos_of_nth(lib_src, "drop(&mut self)", 1),
                range: fn_range_at(lib_src, "fn drop(&mut self)", 1),
            },
            ScipDef {
                symbol: Sym::from(own_alpha),
                at: pos_of(lib_src, "own_alpha()"),
                range: item_range(lib_src, "pub fn own_alpha()"),
            },
            ScipDef {
                symbol: Sym::from(beta_tok),
                at: Pos {
                    line: pos_of_nth(lib_src, "pub struct Token;", 1).line,
                    col: pos_of_nth(lib_src, "pub struct Token;", 1).col
                        + "pub struct ".len() as u32,
                },
                range: Range {
                    start: pos_of_nth(lib_src, "pub struct Token;", 1),
                    end: pos_of_nth(lib_src, "pub struct Token;", 1),
                },
            },
            ScipDef {
                symbol: Sym::from(beta_drop),
                at: pos_of_nth(lib_src, "drop(&mut self)", 2),
                range: fn_range_at(lib_src, "fn drop(&mut self)", 2),
            },
            ScipDef {
                symbol: Sym::from(own_beta),
                at: pos_of(lib_src, "own_beta()"),
                range: item_range(lib_src, "pub fn own_beta()"),
            },
            ScipDef {
                symbol: Sym::from(amb_ty),
                at: pos_of(lib_src, "Ambiguous(pub u32)"),
                range: item_range(lib_src, "pub struct Ambiguous(pub u32);"),
            },
            ScipDef {
                symbol: Sym::from(amb_drop),
                at: Pos {
                    line: outer_amb_impl_drop_at.line,
                    col: outer_amb_impl_drop_at.col + 3,
                },
                range: fn_range_at(lib_src, "fn drop(", 3),
            },
            ScipDef {
                symbol: Sym::from(own_outer_amb),
                at: pos_of(lib_src, "own_outer_ambiguous()"),
                range: item_range(lib_src, "pub fn own_outer_ambiguous()"),
            },
            ScipDef {
                symbol: Sym::from(local_shadow),
                at: pos_of(lib_src, "local_shadow_ambiguous()"),
                range: item_range(lib_src, "pub fn local_shadow_ambiguous()"),
            },
            // Function-local `struct Ambiguous` and `impl Drop for Ambiguous` with IDENTICAL SCIP symbols!
            ScipDef {
                symbol: Sym::from(amb_ty),
                at: pos_of(lib_src, "Ambiguous(u32)"),
                range: item_range(lib_src, "struct Ambiguous(u32);"),
            },
            ScipDef {
                symbol: Sym::from(amb_drop),
                at: Pos {
                    line: local_amb_impl_drop_at.line,
                    col: local_amb_impl_drop_at.col + 3,
                },
                range: fn_range_at(lib_src, "fn drop(", 4),
            },
            ScipDef {
                symbol: Sym::from(gen_ty),
                at: pos_of(lib_src, "GenGuard<T>(pub T)"),
                range: item_range(lib_src, "pub struct GenGuard<T>(pub T);"),
            },
            ScipDef {
                symbol: Sym::from(gen_drop),
                at: Pos {
                    line: gen_impl_drop_at.line,
                    col: gen_impl_drop_at.col + 3,
                },
                range: fn_range_at(lib_src, "fn drop(", 5),
            },
            ScipDef {
                symbol: Sym::from(own_gen),
                at: pos_of(lib_src, "own_generic_guard()"),
                range: item_range(lib_src, "pub fn own_generic_guard()"),
            },
            ScipDef {
                symbol: Sym::from(fake_ty),
                at: pos_of(lib_src, "FakeDropTy;"),
                range: item_range(lib_src, "pub struct FakeDropTy;"),
            },
            ScipDef {
                symbol: Sym::from(fake_drop),
                at: Pos {
                    line: fake_impl_drop_at.line,
                    col: fake_impl_drop_at.col + 3,
                },
                range: fn_range_at(lib_src, "fn drop(", 7),
            },
            ScipDef {
                symbol: Sym::from(own_fake),
                at: pos_of(lib_src, "own_fake_drop()"),
                range: item_range(lib_src, "pub fn own_fake_drop()"),
            },
        ];

        // Add SCIP references for impl traits, impl self types, pub use re-export, alias RHS, and fn param types.
        let mut lib_refs = Vec::new();
        // `impl Drop for Guard`
        lib_refs.push(ScipRef {
            symbol: Sym::from(std_drop),
            at: pos_of(lib_src, "Drop for Guard"),
        });
        lib_refs.push(ScipRef {
            symbol: Sym::from(guard_ty),
            at: pos_of(lib_src, "Guard {\n        fn drop"),
        });
        // `impl Guard`
        lib_refs.push(ScipRef {
            symbol: Sym::from(guard_ty),
            at: pos_of(lib_src, "Guard {\n        pub fn consume"),
        });
        // `pub use inner::Guard;`
        let reex_guard = pos_of(lib_src, "inner::Guard;");
        lib_refs.push(ScipRef {
            symbol: Sym::from(guard_ty),
            at: Pos {
                line: reex_guard.line,
                col: reex_guard.col + "inner::".len() as u32,
            },
        });
        // `pub type GuardAlias = inner::Guard;`
        let alias_rhs = pos_of(lib_src, "inner::Guard;\n\npub fn take_param");
        lib_refs.push(ScipRef {
            symbol: Sym::from(guard_ty),
            at: Pos {
                line: alias_rhs.line,
                col: alias_rhs.col + "inner::".len() as u32,
            },
        });
        // `fn take_param(g: Guard)`
        let tp_pos = pos_of(lib_src, "g: Guard)");
        lib_refs.push(ScipRef {
            symbol: Sym::from(guard_ty),
            at: Pos {
                line: tp_pos.line,
                col: tp_pos.col + 3,
            },
        });
        // `fn take_alias_param(g: GuardAlias)`
        let tap_pos = pos_of(lib_src, "g: GuardAlias)");
        lib_refs.push(ScipRef {
            symbol: Sym::from(alias_ty),
            at: Pos {
                line: tap_pos.line,
                col: tap_pos.col + 3,
            },
        });
        // `alpha::Token` Drop
        lib_refs.push(ScipRef {
            symbol: Sym::from(std_drop),
            at: pos_of_nth(lib_src, "Drop for Token", 0),
        });
        let at_tok = pos_of_nth(lib_src, "for Token {", 0);
        lib_refs.push(ScipRef {
            symbol: Sym::from(alpha_tok),
            at: Pos {
                line: at_tok.line,
                col: at_tok.col + 4,
            },
        });
        // `beta::Token` Drop
        lib_refs.push(ScipRef {
            symbol: Sym::from(std_drop),
            at: pos_of_nth(lib_src, "Drop for Token", 1),
        });
        let bt_tok = pos_of_nth(lib_src, "for Token {", 1);
        lib_refs.push(ScipRef {
            symbol: Sym::from(beta_tok),
            at: Pos {
                line: bt_tok.line,
                col: bt_tok.col + 4,
            },
        });
        // outer `impl Drop for Ambiguous`
        lib_refs.push(ScipRef {
            symbol: Sym::from(std_drop),
            at: pos_of_nth(lib_src, "Drop for Ambiguous", 0),
        });
        let oa_pos = pos_of_nth(lib_src, "for Ambiguous {", 0);
        lib_refs.push(ScipRef {
            symbol: Sym::from(amb_ty),
            at: Pos {
                line: oa_pos.line,
                col: oa_pos.col + 4,
            },
        });
        // local `impl Drop for Ambiguous`
        lib_refs.push(ScipRef {
            symbol: Sym::from(std_drop),
            at: pos_of_nth(lib_src, "Drop for Ambiguous", 1),
        });
        let la_pos = pos_of_nth(lib_src, "for Ambiguous {", 1);
        lib_refs.push(ScipRef {
            symbol: Sym::from(amb_ty),
            at: Pos {
                line: la_pos.line,
                col: la_pos.col + 4,
            },
        });
        // `impl<T> Drop for GenGuard<T>`
        lib_refs.push(ScipRef {
            symbol: Sym::from(std_drop),
            at: pos_of(lib_src, "Drop for GenGuard<T>"),
        });
        let gg_pos = pos_of(lib_src, "for GenGuard<T>");
        lib_refs.push(ScipRef {
            symbol: Sym::from(gen_ty),
            at: Pos {
                line: gg_pos.line,
                col: gg_pos.col + 4,
            },
        });
        // workspace fake `impl Drop for FakeDropTy` -> ref points to workspace `fake_trait`!
        lib_refs.push(ScipRef {
            symbol: Sym::from(fake_trait),
            at: pos_of(lib_src, "Drop for FakeDropTy"),
        });
        let fd_pos = pos_of(lib_src, "for FakeDropTy");
        lib_refs.push(ScipRef {
            symbol: Sym::from(fake_ty),
            at: Pos {
                line: fd_pos.line,
                col: fd_pos.col + 4,
            },
        });

        let bin_defs = vec![ScipDef {
            symbol: Sym::from(app_main),
            at: pos_of(bin_src, "main()"),
            range: item_range(bin_src, "fn main()"),
        }];

        ix.documents = vec![
            make_doc("crates/app/src/main.rs", bin_defs, Vec::new()),
            make_doc("crates/guard-lib/src/lib.rs", lib_defs, lib_refs),
        ];

        let ws = Workspace {
            packages: vec![
                Package {
                    name: "app".into(),
                    dir: "crates/app".into(),
                    description: None,
                    targets: vec![Target {
                        name: "app".into(),
                        kind: vec!["bin".into()],
                        src_path: "crates/app/src/main.rs".into(),
                        optional_feature: false,
                        required_features: Vec::new(),
                    }],
                    deps: Some(vec!["guard-lib".into()]),
                    dev_deps: Some(Vec::new()),
                    features: None,
                    dep_edges: None,
                },
                Package {
                    name: "guard-lib".into(),
                    dir: "crates/guard-lib".into(),
                    description: None,
                    targets: vec![Target {
                        name: "guard_lib".into(),
                        kind: vec!["lib".into()],
                        src_path: "crates/guard-lib/src/lib.rs".into(),
                        optional_feature: false,
                        required_features: Vec::new(),
                    }],
                    deps: Some(Vec::new()),
                    dev_deps: Some(Vec::new()),
                    features: None,
                    dep_edges: None,
                },
            ],
        };

        let consume_impl_line = pos_of(lib_src, "impl Guard {").line + 1;
        let lib_mir = format!(
            r#"
fn inner::<impl at crates\guard-lib\src\lib.rs:{consume_impl_line}:5: {consume_impl_line}:15>::consume(_1: Guard) -> u32 {{
    let mut _0: u32;
    bb0: {{
        _0 = copy (_1.0: u32);
        drop(_1) -> [return: bb1, unwind continue];
    }}
    bb1: {{
        return;
    }}
}}

fn trimmed_free_owner() -> u32 {{
    let mut _0: u32;
    let _1: inner::Guard;
    bb0: {{
        drop(_1) -> [return: bb1, unwind continue];
    }}
    bb1: {{
        return;
    }}
}}

fn take_param(_1: Guard) -> u32 {{
    let mut _0: u32;
    bb0: {{
        drop(_1) -> [return: bb1, unwind continue];
    }}
    bb1: {{
        return;
    }}
}}

fn take_alias_param(_1: Guard) -> u32 {{
    let mut _0: u32;
    bb0: {{
        drop(_1) -> [return: bb1, unwind continue];
    }}
    bb1: {{
        return;
    }}
}}

fn early_return_multi(_1: bool) -> u32 {{
    let mut _0: u32;
    let _2: inner::Guard;
    bb0: {{
        switchInt(copy _1) -> [0: bb2, otherwise: bb1];
    }}
    bb1: {{
        drop(_2) -> [return: bb3, unwind: bb4];
    }}
    bb2: {{
        drop(_2) -> [return: bb3, unwind: bb4];
    }}
    bb3: {{
        return;
    }}
    bb4 (cleanup): {{
        drop(_2) -> [return: bb5, unwind terminate(cleanup)];
    }}
    bb5 (cleanup): {{
        resume;
    }}
}}

fn return_only() -> Guard {{
    let mut _0: inner::Guard;
    bb0: {{
        return;
    }}
}}

fn own_alpha() -> () {{
    let mut _0: ();
    let _1: alpha::Token;
    bb0: {{
        drop(_1) -> [return: bb1, unwind continue];
    }}
    bb1: {{
        return;
    }}
}}

fn own_beta() -> () {{
    let mut _0: ();
    let _1: beta::Token;
    bb0: {{
        drop(_1) -> [return: bb1, unwind continue];
    }}
    bb1: {{
        return;
    }}
}}

fn own_outer_ambiguous() -> u32 {{
    let mut _0: u32;
    let _1: Ambiguous;
    bb0: {{
        drop(_1) -> [return: bb1, unwind continue];
    }}
    bb1: {{
        return;
    }}
}}

fn local_shadow_ambiguous() -> u32 {{
    let mut _0: u32;
    let _1: local_shadow_ambiguous::Ambiguous;
    bb0: {{
        drop(_1) -> [return: bb1, unwind continue];
    }}
    bb1: {{
        return;
    }}
}}

fn own_generic_guard() -> () {{
    let mut _0: ();
    let _1: GenGuard<u32>;
    bb0: {{
        drop(_1) -> [return: bb1, unwind continue];
    }}
    bb1: {{
        return;
    }}
}}

fn own_fake_drop() -> () {{
    let mut _0: ();
    let _1: FakeDropTy;
    bb0: {{
        drop(_1) -> [return: bb1, unwind continue];
    }}
    bb1: {{
        return;
    }}
}}
"#
        );

        let bin_mir = r#"
fn main() -> () {
    let mut _0: ();
    let _1: guard_lib::Guard;
    bb0: {
        drop(_1) -> [return: bb1, unwind continue];
    }
    bb1: {
        return;
    }
}
"#;

        let read = |p: &str| -> Option<String> {
            match p {
                "crates/guard-lib/src/lib.rs" => Some(lib_src.to_string()),
                "crates/app/src/main.rs" => Some(bin_src.to_string()),
                _ => None,
            }
        };
        let (repo, commit, config) = dummy_repo();
        let input = crate::Input {
            index: &ix,
            workspace: &ws,
            read: &read,
            repo,
            commit,
            config: &config,
        };
        let env = BuildEnv::direct(&config);

        // 1. Empty MIR matches existing `try_extract_with_conditions` identically.
        let (base_atlas, _) = crate::try_extract_with_conditions(&input, &env).expect("base");
        let (empty_mir_atlas, _) =
            crate::try_extract_with_mir(&input, &env, &[]).expect("empty mir");
        assert_eq!(base_atlas.base.edges, empty_mir_atlas.base.edges);

        // 2. With MIR units: check exact recovered implicit Drop pairs, edge attributes, dedup,
        //    and zero cross-links / false positives.
        let units = vec![
            MirUnit {
                package: "guard-lib".into(),
                target_name: "guard_lib".into(),
                root_file: "crates/guard-lib/src/lib.rs".into(),
                text: lib_mir,
            },
            MirUnit {
                package: "app".into(),
                target_name: "app".into(),
                root_file: "crates/app/src/main.rs".into(),
                text: bin_mir.into(),
            },
        ];
        let (atlas, _report) = crate::try_extract_with_mir(&input, &env, &units).expect("with mir");

        let drop_edges: Vec<(&str, &str)> = atlas
            .base
            .edges
            .iter()
            .filter(|e| e.via.as_deref() == Some("implicit Drop"))
            .map(|e| {
                assert_eq!(e.kind, EdgeKind::Call);
                assert_eq!(e.conf, Some(Confidence::Inferred));
                assert_eq!(e.cond, None);
                (e.from.as_str(), e.to.as_str())
            })
            .collect();

        // Expected exact set of implicit Drop edges (10 pairs, no duplicates, no cross-links).
        let expected = [
            ("app::main", "guard_lib::inner::<Guard as Drop>::drop"),
            (
                "guard_lib::inner::Guard::consume",
                "guard_lib::inner::<Guard as Drop>::drop",
            ),
            (
                "guard_lib::inner::trimmed_free_owner",
                "guard_lib::inner::<Guard as Drop>::drop",
            ),
            (
                "guard_lib::take_param",
                "guard_lib::inner::<Guard as Drop>::drop",
            ),
            (
                "guard_lib::take_alias_param",
                "guard_lib::inner::<Guard as Drop>::drop",
            ),
            (
                "guard_lib::early_return_multi",
                "guard_lib::inner::<Guard as Drop>::drop",
            ),
            (
                "guard_lib::alpha::own_alpha",
                "guard_lib::alpha::<Token as Drop>::drop",
            ),
            (
                "guard_lib::beta::own_beta",
                "guard_lib::beta::<Token as Drop>::drop",
            ),
            (
                "guard_lib::own_outer_ambiguous",
                "guard_lib::<Ambiguous as Drop>::drop@crates/guard-lib/src/lib.rs",
            ),
            (
                "guard_lib::local_shadow_ambiguous",
                "guard_lib::<Ambiguous as Drop>::drop@crates/guard-lib/src/lib.rs#2",
            ),
            (
                "guard_lib::own_generic_guard",
                "guard_lib::<GenGuard<T> as Drop>::drop",
            ),
        ];

        assert_eq!(
            drop_edges.len(),
            expected.len(),
            "got edges: {drop_edges:#?}"
        );
        for pair in expected {
            assert!(
                drop_edges.contains(&pair),
                "missing expected edge {pair:?}; got: {drop_edges:#?}"
            );
        }
        // Forbidden negatives & cross-links:
        assert!(
            !drop_edges
                .iter()
                .any(|(f, _)| *f == "guard_lib::return_only")
        );
        assert!(
            !drop_edges
                .iter()
                .any(|(f, _)| *f == "guard_lib::own_fake_drop")
        );
        assert!(!drop_edges.contains(&(
            "guard_lib::own_outer_ambiguous",
            "guard_lib::<Ambiguous as Drop>::drop@crates/guard-lib/src/lib.rs#2"
        )));
        assert!(!drop_edges.contains(&(
            "guard_lib::local_shadow_ambiguous",
            "guard_lib::<Ambiguous as Drop>::drop@crates/guard-lib/src/lib.rs"
        )));
        assert!(!drop_edges.contains(&(
            "guard_lib::alpha::own_alpha",
            "guard_lib::beta::<Token as Drop>::drop"
        )));

        // Verify `libTrait` on Drop::drop functions is preserved.
        let guard_drop_fn = atlas
            .base
            .functions
            .iter()
            .find(|f| f.id == "guard_lib::inner::<Guard as Drop>::drop")
            .expect("guard drop fn");
        assert_eq!(
            guard_drop_fn.lib_trait.as_deref(),
            Some("core::ops::drop::Drop")
        );
    }

    #[test]
    fn refuses_ambiguous_bare_callers_and_unrecoverable_short_param_types() {
        let lib_src = r#"pub mod a {
    pub struct Hidden;
    impl Drop for Hidden {
        fn drop(&mut self) {}
    }
    pub fn dup() {
        let _h = Hidden;
    }
}
pub mod b {
    pub fn dup() {}
}
pub fn unparsed_param_owner() {}
"#;

        let std_drop = "rust-analyzer cargo core std ops/drop/Drop#";
        let hidden_ty = "rust-analyzer cargo demo 0.1.0 a/Hidden#";
        let hidden_drop = "rust-analyzer cargo demo 0.1.0 a/impl#[Hidden][Drop]drop().";
        let dup_a = "rust-analyzer cargo demo 0.1.0 a/dup().";
        let dup_b = "rust-analyzer cargo demo 0.1.0 b/dup().";
        let unparsed_owner = "rust-analyzer cargo demo 0.1.0 unparsed_param_owner().";

        let mut ix = Index::default();
        add_sym(&mut ix, std_drop, Kind::Trait);
        add_sym(&mut ix, hidden_ty, Kind::Type);
        for s in [hidden_drop, dup_a, dup_b, unparsed_owner] {
            add_sym(&mut ix, s, Kind::Function);
        }

        let mut refs = vec![
            ScipRef {
                symbol: Sym::from(std_drop),
                at: pos_of(lib_src, "Drop for Hidden"),
            },
            ScipRef {
                symbol: Sym::from(hidden_ty),
                at: Pos {
                    line: pos_of(lib_src, "for Hidden {").line,
                    col: pos_of(lib_src, "for Hidden {").col + 4,
                },
            },
        ];
        refs.sort_by_key(|r| r.at);

        ix.documents = vec![make_doc(
            "src/lib.rs",
            vec![
                ScipDef {
                    symbol: Sym::from(hidden_ty),
                    at: pos_of(lib_src, "Hidden;"),
                    range: item_range(lib_src, "pub struct Hidden;"),
                },
                ScipDef {
                    symbol: Sym::from(hidden_drop),
                    at: pos_of(lib_src, "drop(&mut self)"),
                    range: item_range(lib_src, "fn drop(&mut self)"),
                },
                ScipDef {
                    symbol: Sym::from(dup_a),
                    at: pos_of_nth(lib_src, "dup()", 0),
                    range: item_range(lib_src, "pub fn dup() {\n        let _h = Hidden;"),
                },
                ScipDef {
                    symbol: Sym::from(dup_b),
                    at: pos_of_nth(lib_src, "dup()", 1),
                    range: item_range(lib_src, "pub fn dup() {}"),
                },
                ScipDef {
                    symbol: Sym::from(unparsed_owner),
                    at: pos_of(lib_src, "unparsed_param_owner()"),
                    range: item_range(lib_src, "pub fn unparsed_param_owner()"),
                },
            ],
            refs,
        )];

        let ws = Workspace {
            packages: vec![Package {
                name: "demo".into(),
                dir: String::new(),
                description: None,
                targets: vec![Target {
                    name: "demo".into(),
                    kind: vec!["lib".into()],
                    src_path: "src/lib.rs".into(),
                    optional_feature: false,
                    required_features: Vec::new(),
                }],
                deps: Some(Vec::new()),
                dev_deps: Some(Vec::new()),
                features: None,
                dep_edges: None,
            }],
        };

        // 1. Bare `fn dup()` with two active `dup` fns -> ambiguous, MUST NOT guess either.
        // 2. `unparsed_param_owner(_1: Hidden)` where FnSig has 0 params (arity mismatch) and
        //    MIR gave a bare short submodule type `Hidden` -> MUST NOT guess `a::Hidden`.
        let mir = r#"
fn dup() -> () {
    let mut _0: ();
    let _1: a::Hidden;
    bb0: {
        drop(_1) -> [return: bb1, unwind continue];
    }
    bb1: {
        return;
    }
}

fn unparsed_param_owner() -> () {
    let mut _0: ();
    let _1: Hidden;
    bb0: {
        drop(_1) -> [return: bb1, unwind continue];
    }
    bb1: {
        return;
    }
}
"#;
        let read = |p: &str| (p == "src/lib.rs").then(|| lib_src.to_string());
        let (repo, commit, config) = dummy_repo();
        let input = crate::Input {
            index: &ix,
            workspace: &ws,
            read: &read,
            repo,
            commit,
            config: &config,
        };
        let env = BuildEnv::direct(&config);
        let units = vec![MirUnit {
            package: "demo".into(),
            target_name: "demo".into(),
            root_file: "src/lib.rs".into(),
            text: mir.into(),
        }];
        let (atlas, _) = crate::try_extract_with_mir(&input, &env, &units).expect("extract");
        let drop_edges: Vec<_> = atlas
            .base
            .edges
            .iter()
            .filter(|e| e.via.as_deref() == Some("implicit Drop"))
            .collect();
        assert!(
            drop_edges.is_empty(),
            "ambiguous bare caller and bare submodule type must produce 0 edges, got: {drop_edges:#?}"
        );
    }

    #[test]
    fn cfg_gated_drop_and_unwind_vs_abort_mir() {
        let lib_src = r#"pub struct CfgGuard;

#[cfg(not(feature = "alt"))]
impl Drop for CfgGuard {
    fn drop(&mut self) {}
}

#[cfg(feature = "alt")]
impl Drop for CfgGuard {
    fn drop(&mut self) {}
}

pub fn own_cfg_guard() {
    let _g = CfgGuard;
}

pub fn panic_only_guard() -> CfgGuard {
    let g = CfgGuard;
    panic!("boom");
}
"#;

        let std_drop = "rust-analyzer cargo core std ops/drop/Drop#";
        let cfg_ty = "rust-analyzer cargo cfg-demo 0.1.0 CfgGuard#";
        let cfg_drop = "rust-analyzer cargo cfg-demo 0.1.0 impl#[CfgGuard][Drop]drop().";
        let own_cfg = "rust-analyzer cargo cfg-demo 0.1.0 own_cfg_guard().";
        let panic_only = "rust-analyzer cargo cfg-demo 0.1.0 panic_only_guard().";

        let mut ix = Index::default();
        add_sym(&mut ix, std_drop, Kind::Trait);
        add_sym(&mut ix, cfg_ty, Kind::Type);
        for s in [cfg_drop, own_cfg, panic_only] {
            add_sym(&mut ix, s, Kind::Function);
        }

        let fn_range_nth = |needle: &str, nth: usize| -> Range {
            let p = pos_of_nth(lib_src, needle, nth);
            let line_start = lib_src
                .lines()
                .take(p.line as usize)
                .map(|l| l.len() + 1)
                .sum::<usize>();
            let byte = line_start + p.col as usize;
            let bytes = lib_src.as_bytes();
            let mut i = byte;
            let mut depth = 0i32;
            let mut seen = false;
            while i < bytes.len() {
                if bytes[i] == b'{' {
                    depth += 1;
                    seen = true;
                } else if bytes[i] == b'}' {
                    depth -= 1;
                    if seen && depth == 0 {
                        i += 1;
                        break;
                    }
                }
                i += 1;
            }
            let end_line = lib_src[..i].bytes().filter(|&b| b == b'\n').count() as u32;
            let end_ls = lib_src[..i].rfind('\n').map_or(0, |k| k + 1);
            Range {
                start: p,
                end: Pos {
                    line: end_line,
                    col: (i - end_ls) as u32,
                },
            }
        };

        let drop0_fn = pos_of_nth(lib_src, "fn drop(&mut self)", 0);
        let drop1_fn = pos_of_nth(lib_src, "fn drop(&mut self)", 1);
        let mut refs = vec![
            ScipRef {
                symbol: Sym::from(std_drop),
                at: pos_of_nth(lib_src, "Drop for CfgGuard", 0),
            },
            ScipRef {
                symbol: Sym::from(cfg_ty),
                at: Pos {
                    line: pos_of_nth(lib_src, "for CfgGuard {", 0).line,
                    col: pos_of_nth(lib_src, "for CfgGuard {", 0).col + 4,
                },
            },
            ScipRef {
                symbol: Sym::from(std_drop),
                at: pos_of_nth(lib_src, "Drop for CfgGuard", 1),
            },
            ScipRef {
                symbol: Sym::from(cfg_ty),
                at: Pos {
                    line: pos_of_nth(lib_src, "for CfgGuard {", 1).line,
                    col: pos_of_nth(lib_src, "for CfgGuard {", 1).col + 4,
                },
            },
        ];
        refs.sort_by_key(|r| r.at);

        ix.documents = vec![make_doc(
            "src/lib.rs",
            vec![
                ScipDef {
                    symbol: Sym::from(cfg_ty),
                    at: pos_of(lib_src, "CfgGuard;"),
                    range: item_range(lib_src, "pub struct CfgGuard;"),
                },
                ScipDef {
                    symbol: Sym::from(cfg_drop),
                    at: Pos {
                        line: drop0_fn.line,
                        col: drop0_fn.col + 3,
                    },
                    range: fn_range_nth("fn drop(&mut self)", 0),
                },
                ScipDef {
                    symbol: Sym::from(cfg_drop),
                    at: Pos {
                        line: drop1_fn.line,
                        col: drop1_fn.col + 3,
                    },
                    range: fn_range_nth("fn drop(&mut self)", 1),
                },
                ScipDef {
                    symbol: Sym::from(own_cfg),
                    at: pos_of(lib_src, "own_cfg_guard()"),
                    range: item_range(lib_src, "pub fn own_cfg_guard()"),
                },
                ScipDef {
                    symbol: Sym::from(panic_only),
                    at: pos_of(lib_src, "panic_only_guard()"),
                    range: item_range(lib_src, "pub fn panic_only_guard()"),
                },
            ],
            refs,
        )];

        let mut features = std::collections::BTreeMap::new();
        features.insert("alt".into(), Vec::new());
        let ws = Workspace {
            packages: vec![Package {
                name: "cfg-demo".into(),
                dir: String::new(),
                description: None,
                targets: vec![Target {
                    name: "cfg_demo".into(),
                    kind: vec!["lib".into()],
                    src_path: "src/lib.rs".into(),
                    optional_feature: false,
                    required_features: Vec::new(),
                }],
                deps: Some(Vec::new()),
                dev_deps: Some(Vec::new()),
                features: Some(features),
                dep_edges: Some(Vec::new()),
            }],
        };

        let active_drop_line = pos_of_nth(lib_src, "impl Drop for CfgGuard", 0).line + 1;
        let unwind_mir = format!(
            r#"// WARNING: This output format is intended for human consumers only
fn <impl at src\lib.rs:{active_drop_line}:1: {active_drop_line}:23>::drop(_1: &mut CfgGuard) -> () {{
    let mut _0: ();
    bb0: {{
        return;
    }}
}}

fn own_cfg_guard() -> () {{
    let mut _0: ();
    let _1: CfgGuard;
    bb0: {{
        drop(_1) -> [return: bb1, unwind continue];
    }}
    bb1: {{
        return;
    }}
}}

fn panic_only_guard() -> CfgGuard {{
    let mut _0: CfgGuard;
    let _1: CfgGuard;
    let _2: !;
    bb0: {{
        _2 = core::panicking::panic(const "boom") -> unwind: bb1;
    }}
    bb1 (cleanup): {{
        drop(_1) -> [return: bb2, unwind terminate(cleanup)];
    }}
    bb2 (cleanup): {{
        resume;
    }}
}}
"#
        );

        let abort_mir = format!(
            r#"// WARNING: This output format is intended for human consumers only
fn <impl at src\lib.rs:{active_drop_line}:1: {active_drop_line}:23>::drop(_1: &mut CfgGuard) -> () {{
    let mut _0: ();
    bb0: {{
        return;
    }}
}}

fn own_cfg_guard() -> () {{
    let mut _0: ();
    let _1: CfgGuard;
    bb0: {{
        drop(_1) -> [return: bb1, unwind unreachable];
    }}
    bb1: {{
        return;
    }}
}}

fn panic_only_guard() -> CfgGuard {{
    let mut _0: CfgGuard;
    let _1: !;
    bb0: {{
        _1 = core::panicking::panic(const "boom") -> unwind unreachable;
    }}
}}
"#
        );

        let read = |p: &str| (p == "src/lib.rs").then(|| lib_src.to_string());
        let (repo, commit, config) = dummy_repo();
        let input = crate::Input {
            index: &ix,
            workspace: &ws,
            read: &read,
            repo,
            commit,
            config: &config,
        };
        let env = BuildEnv::direct(&config);

        // Unwind build: both `own_cfg_guard` and `panic_only_guard` link to the single active Drop impl.
        let (unwind_atlas, _) = crate::try_extract_with_mir(
            &input,
            &env,
            &[MirUnit {
                package: "cfg-demo".into(),
                target_name: "cfg_demo".into(),
                root_file: "src/lib.rs".into(),
                text: unwind_mir,
            }],
        )
        .expect("unwind");
        let unwind_edges: Vec<(&str, &str)> = unwind_atlas
            .base
            .edges
            .iter()
            .filter(|e| e.via.as_deref() == Some("implicit Drop"))
            .map(|e| (e.from.as_str(), e.to.as_str()))
            .collect();
        assert_eq!(
            unwind_edges,
            vec![
                (
                    "cfg_demo::own_cfg_guard",
                    "cfg_demo::<CfgGuard as Drop>::drop"
                ),
                (
                    "cfg_demo::panic_only_guard",
                    "cfg_demo::<CfgGuard as Drop>::drop"
                ),
            ]
        );

        // Abort build: `own_cfg_guard` keeps its normal drop edge, while `panic_only_guard` has 0.
        let (abort_atlas, _) = crate::try_extract_with_mir(
            &input,
            &env,
            &[MirUnit {
                package: "cfg-demo".into(),
                target_name: "cfg_demo".into(),
                root_file: "src/lib.rs".into(),
                text: abort_mir,
            }],
        )
        .expect("abort");
        let abort_edges: Vec<(&str, &str)> = abort_atlas
            .base
            .edges
            .iter()
            .filter(|e| e.via.as_deref() == Some("implicit Drop"))
            .map(|e| (e.from.as_str(), e.to.as_str()))
            .collect();
        assert_eq!(
            abort_edges,
            vec![(
                "cfg_demo::own_cfg_guard",
                "cfg_demo::<CfgGuard as Drop>::drop"
            )]
        );
    }

    #[test]
    fn vec_liveness_distinguishes_proven_live_from_empty_popped_and_push_unwind() {
        let mir = r#"
fn owns_vec_macro() -> () {
    let mut _0: ();
    let _1: std::vec::Vec<sub::Guard>;
    let mut _2: std::boxed::Box<std::mem::MaybeUninit<[sub::Guard; 1]>>;
    bb0: {
        _1 = std::boxed::box_assume_init_into_vec_unsafe::<Guard, 1>(copy _2) -> [return: bb1, unwind continue];
    }
    bb1: {
        drop(_1) -> [return: bb2, unwind continue];
    }
    bb2: {
        return;
    }
}

fn owns_vec_push_split_bb() -> () {
    let mut _0: ();
    let mut _1: std::vec::Vec<sub::Guard>;
    let _2: ();
    let mut _3: &mut std::vec::Vec<sub::Guard>;
    let mut _4: sub::Guard;
    bb0: {
        _1 = Vec::<sub::Guard>::new() -> [return: bb1, unwind continue];
    }
    bb1: {
        _3 = &mut _1;
        _4 = sub::Guard::new(const 1_u32) -> [return: bb2, unwind: bb4];
    }
    bb2: {
        _2 = Vec::<sub::Guard>::push(move _3, move _4) -> [return: bb3, unwind: bb4];
    }
    bb3: {
        drop(_1) -> [return: bb5, unwind continue];
    }
    bb4 (cleanup): {
        drop(_1) -> [return: bb6, unwind terminate(cleanup)];
    }
    bb5: {
        return;
    }
    bb6 (cleanup): {
        resume;
    }
}

fn vec_push_then_forget() -> () {
    let mut _0: ();
    let mut _1: std::vec::Vec<sub::Guard>;
    let _2: ();
    let mut _3: &mut std::vec::Vec<sub::Guard>;
    let mut _4: sub::Guard;
    let _5: ();
    let mut _6: std::vec::Vec<sub::Guard>;
    let mut _7: bool;
    bb0: {
        _7 = const true;
        _1 = Vec::<sub::Guard>::new() -> [return: bb1, unwind continue];
    }
    bb1: {
        _3 = &mut _1;
        _4 = sub::Guard(const 1_u32);
        _2 = Vec::<sub::Guard>::push(move _3, move _4) -> [return: bb2, unwind: bb6];
    }
    bb2: {
        _7 = const false;
        _6 = move _1;
        _5 = std::mem::forget::<Vec<sub::Guard>>(move _6) -> [return: bb3, unwind: bb6];
    }
    bb3: {
        return;
    }
    bb4 (cleanup): {
        resume;
    }
    bb5 (cleanup): {
        drop(_1) -> [return: bb4, unwind terminate(cleanup)];
    }
    bb6 (cleanup): {
        switchInt(copy _7) -> [0: bb4, otherwise: bb5];
    }
}

fn vec_empty_and_zero_len() -> () {
    let mut _0: ();
    let _1: std::vec::Vec<sub::Guard>;
    let _2: std::vec::Vec<sub::Guard>;
    let _3: std::vec::Vec<sub::Guard>;
    bb0: {
        _1 = Vec::<sub::Guard>::new() -> [return: bb1, unwind continue];
    }
    bb1: {
        _2 = Vec::<sub::Guard>::with_capacity(const 4_usize) -> [return: bb2, unwind continue];
    }
    bb2: {
        _3 = <Vec<sub::Guard> as From<[sub::Guard; 0]>>::from(const []) -> [return: bb3, unwind continue];
    }
    bb3: {
        drop(_3) -> [return: bb4, unwind continue];
    }
    bb4: {
        drop(_2) -> [return: bb5, unwind continue];
    }
    bb5: {
        drop(_1) -> [return: bb6, unwind continue];
    }
    bb6: {
        return;
    }
}

fn vec_push_then_pop() -> () {
    let mut _0: ();
    let mut _1: std::vec::Vec<sub::Guard>;
    let _2: ();
    let mut _3: &mut std::vec::Vec<sub::Guard>;
    let mut _4: sub::Guard;
    let mut _5: std::option::Option<sub::Guard>;
    let mut _6: &mut std::vec::Vec<sub::Guard>;
    bb0: {
        _1 = Vec::<sub::Guard>::new() -> [return: bb1, unwind continue];
    }
    bb1: {
        _3 = &mut _1;
        _4 = sub::Guard(const 1_u32);
        _2 = Vec::<sub::Guard>::push(move _3, move _4) -> [return: bb2, unwind continue];
    }
    bb2: {
        _6 = &mut _1;
        _5 = Vec::<sub::Guard>::pop(move _6) -> [return: bb3, unwind continue];
    }
    bb3: {
        drop(_1) -> [return: bb4, unwind continue];
    }
    bb4: {
        return;
    }
}

fn vec_push_then_panic_unwind_only() -> () {
    let mut _0: ();
    let mut _1: std::vec::Vec<sub::Guard>;
    let _2: ();
    let mut _3: &mut std::vec::Vec<sub::Guard>;
    let mut _4: sub::Guard;
    let _5: !;
    bb0: {
        _1 = Vec::<sub::Guard>::new() -> [return: bb1, unwind continue];
    }
    bb1: {
        _3 = &mut _1;
        _4 = sub::Guard(const 1_u32);
        _2 = Vec::<sub::Guard>::push(move _3, move _4) -> [return: bb2, unwind: bb3];
    }
    bb2: {
        _5 = core::panicking::panic(const "boom") -> unwind: bb3;
    }
    bb3 (cleanup): {
        drop(_1) -> [return: bb4, unwind terminate(cleanup)];
    }
    bb4 (cleanup): {
        resume;
    }
}
"#;
        let fns = parse_mir_functions(mir);
        assert_eq!(fns.len(), 6);

        let a_macro = analyze_fn_drops(&fns[0]);
        assert_eq!(
            a_macro.live[0].proven_vec_elems,
            vec![("sub::Guard".to_string(), DropPathKind::NormalOnly)]
        );

        let a_push = analyze_fn_drops(&fns[1]);
        assert_eq!(
            a_push.live[0].proven_vec_elems,
            vec![("sub::Guard".to_string(), DropPathKind::NormalOnly)]
        );

        let a_forget = analyze_fn_drops(&fns[2]);
        assert!(
            a_forget.live.iter().all(|d| d.proven_vec_elems.is_empty()),
            "OOM unwind before push returns must not claim live vec contents: {:?}",
            a_forget.live
        );

        let a_empty = analyze_fn_drops(&fns[3]);
        assert!(
            a_empty.live.iter().all(|d| d.proven_vec_elems.is_empty()),
            "empty Vec constructors must not claim live vec contents: {:?}",
            a_empty.live
        );

        let a_pop = analyze_fn_drops(&fns[4]);
        assert!(
            a_pop.live.iter().all(|d| d.proven_vec_elems.is_empty()),
            "popped Vec must not claim live vec contents: {:?}",
            a_pop.live
        );

        let a_panic = analyze_fn_drops(&fns[5]);
        assert_eq!(
            a_panic.live[0].proven_vec_elems,
            vec![("sub::Guard".to_string(), DropPathKind::UnwindOnly)]
        );
    }

    #[test]
    fn prunes_unwind_drop_across_infallible_clone_and_nounwind_getters_but_keeps_panicking_clone() {
        let mir = r#"
fn connect::<impl at src/connect.rs:10:10: 10:15>::clone(_1: &connect::Peer) -> connect::Peer {
    let mut _0: connect::Peer;
    let mut _2: std::string::String;
    let _3: &std::string::String;
    bb0: {
        _3 = &((*_1).0: std::string::String);
        _2 = <std::string::String as Clone>::clone(move _3) -> [return: bb1, unwind continue];
    }
    bb1: {
        _0 = connect::Peer { name: move _2 };
        return;
    }
}

fn connect::<impl at src/connect.rs:20:1: 20:20>::host(_1: &connect::ReadyClient) -> &connect::Peer {
    let mut _0: &connect::Peer;
    bb0: {
        _0 = &((*_1).0: connect::Peer);
        return;
    }
}

fn connect::<impl at src/connect.rs:30:1: 30:22>::clone(_1: &connect::BadClone) -> connect::BadClone {
    let mut _0: connect::BadClone;
    let _2: !;
    bb0: {
        _2 = core::panicking::panic(const "boom") -> unwind continue;
    }
}

fn connect::move_after_arc_clone(_1: connect::Guard) -> () {
    let mut _0: ();
    let _2: std::sync::Arc<u32>;
    let _3: &std::sync::Arc<u32>;
    let _4: std::option::Option<connect::Guard>;
    bb0: {
        _3 = &(_1.0: std::sync::Arc<u32>);
        _2 = <std::sync::Arc<u32> as Clone>::clone(move _3) -> [return: bb1, unwind: bb3];
    }
    bb1: {
        _4 = Option::<connect::Guard>::Some(move _1);
        return;
    }
    bb3 (cleanup): {
        drop(_1) -> [return: bb4, unwind terminate(cleanup)];
    }
    bb4 (cleanup): {
        resume;
    }
}

fn connect::move_after_getter_and_derived_clone(_1: connect::ReadyClient) -> () {
    let mut _0: ();
    let _2: &connect::Peer;
    let _3: &connect::ReadyClient;
    let _4: connect::Peer;
    let _5: std::option::Option<connect::ReadyClient>;
    bb0: {
        _3 = &_1;
        _2 = connect::ReadyClient::host(move _3) -> [return: bb1, unwind: bb4];
    }
    bb1: {
        _4 = <connect::Peer as Clone>::clone(move _2) -> [return: bb2, unwind: bb4];
    }
    bb2: {
        _5 = Option::<connect::ReadyClient>::Some(move _1);
        return;
    }
    bb4 (cleanup): {
        drop(_1) -> [return: bb5, unwind terminate(cleanup)];
    }
    bb5 (cleanup): {
        resume;
    }
}

fn connect::move_after_panicking_clone(_1: connect::Guard, _2: &connect::BadClone) -> () {
    let mut _0: ();
    let _3: connect::BadClone;
    let _4: std::option::Option<connect::Guard>;
    bb0: {
        _3 = <connect::BadClone as Clone>::clone(_2) -> [return: bb1, unwind: bb3];
    }
    bb1: {
        _4 = Option::<connect::Guard>::Some(move _1);
        return;
    }
    bb3 (cleanup): {
        drop(_1) -> [return: bb4, unwind terminate(cleanup)];
    }
    bb4 (cleanup): {
        resume;
    }
}
"#;
        let fns = parse_mir_functions(mir);
        assert_eq!(fns.len(), 6);
        let summary = compute_nounwind_summary([(Some("app"), fns.as_slice())]);

        let a_arc = analyze_fn_drops_with(&fns[3], Some(&summary), Some("app"));
        assert!(
            a_arc.live.is_empty(),
            "Arc::clone before move must not leave a spurious unwind drop: {:?}",
            a_arc.live
        );

        let a_getter = analyze_fn_drops_with(&fns[4], Some(&summary), Some("app"));
        assert!(
            a_getter.live.is_empty(),
            "nounwind getter + derived Clone before move must not leave a spurious unwind drop: {:?}",
            a_getter.live
        );

        let a_bad = analyze_fn_drops_with(&fns[5], Some(&summary), Some("app"));
        assert_eq!(
            a_bad.live.len(),
            1,
            "manual panicking Clone before move must preserve its unwind drop: {:?}",
            a_bad.live
        );
        assert_eq!(a_bad.live[0].path_kind, DropPathKind::UnwindOnly);

        for ty in [
            "u32",
            "&[connect::BadClone]",
            "std::rc::Rc<connect::BadClone>",
        ] {
            assert!(
                summary.is_infallible(&format!("<{ty} as Clone>::clone"), Some("app")),
                "{ty}"
            );
        }
        for ty in [
            "external::Missing",
            "external::Peer",
            "std::vec::Vec<connect::BadClone>",
        ] {
            let caller = &mir[mir.find("fn connect::move_after_panicking_clone").unwrap()..];
            let caller = caller.replace("connect::BadClone", ty);
            let fns = parse_mir_functions(&caller);
            for summary in [Some(&summary), None] {
                let analysis = analyze_fn_drops_with(&fns[0], summary, Some("app"));
                assert_eq!(analysis.live.len(), 1, "{ty}");
                assert_eq!(analysis.live[0].path_kind, DropPathKind::UnwindOnly, "{ty}");
            }
        }
    }
}
