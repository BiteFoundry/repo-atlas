//! MCP servers: each tool a server offers becomes a command (group and verb "MCP", label the tool
//! name, registration where the tool is dispatched or declared).
//!
//! | 꼴 | 찾는 것 | 핸들러 |
//! |---|---|---|
//! | 직접 만든 JSON-RPC 서버 | `"tools/call"` 분기(`#[serde(tag = "method")]` enum의 `tools/call` variant 분기도)에서 부르는 함수를 따라가며 만나는, 도구 이름 문자열로 나누는 `match` | 분기가 일을 맡기는 함수 (clap 분기와 같은 규칙) |
//! | rmcp | `#[tool_router]` impl 안의 `#[tool]` 메서드 | 그 메서드 |
//! | rmcp 손으로 만든 라우트 | `ToolRoute::new(_dyn)`, `with_route((도구, 함수))`, `with_route(함수.name("x"))` | 넘긴 함수, 클로저면 그 안에서 부르는 단 하나의 함수 |
//! | rmcp 타입 도구 | `with_async_tool::<T>()`, `with_sync_tool::<T>()`와 `impl ToolBase for T` | `T`의 `invoke` |
//!
//! A string `match` counts as the tool dispatch only when it is reached from an arm whose pattern
//! is the method string `"tools/call"`. The descriptions come from the tool list reached from the
//! `"tools/list"` arm: a literal written as `"name": "x"` (or `name: "x"`) and the first
//! `"description": "…"` literal after it at the same depth of the same object, or a call `f("x", "…", …)` whose first
//! two arguments are literals.
use crate::Ctx;
use crate::adapters::{Found, arm_handler_shared};
use crate::index::{Pos, Range};
use crate::syntax::Arm;
use atlas_model::schema::Command;
use std::collections::{HashMap, HashSet};

/// How far calls are followed from the `tools/call` and `tools/list` arms.
const DEPTH: usize = 3;

pub(crate) fn find(ctx: &Ctx, f: &mut Found) {
    let mut seen: HashSet<String> = HashSet::new();
    hand_written(ctx, f, &mut seen);
    rmcp(ctx, f, &mut seen);
    manual(ctx, f, &mut seen);
}

/// The regions a request reaches from an arm's body, in the order the code runs them: the body,
/// then (depth first, in source order) the bodies of the graph functions called there, up to
/// [`DEPTH`] calls away.
fn reached(ctx: &Ctx, doc: usize, body: Range, from: Option<usize>) -> Vec<(usize, Range)> {
    fn walk(
        ctx: &Ctx,
        doc: usize,
        r: Range,
        depth: usize,
        seen: &mut HashSet<usize>,
        out: &mut Vec<(usize, Range)>,
    ) {
        out.push((doc, r));
        if depth == DEPTH {
            return;
        }
        for (_, g) in ctx.functions_in(doc, r) {
            if seen.insert(g) {
                walk(ctx, ctx.doc_of(g), ctx.range(g), depth + 1, seen, out);
            }
        }
    }
    let mut seen: HashSet<usize> = from.into_iter().collect();
    let mut out = Vec::new();
    walk(ctx, doc, body, 0, &mut seen, &mut out);
    out
}

/// The string literals an arm's pattern (and guard) holds: `"a" | "b" =>` → `[a, b]`.
fn pattern_strings(syn: &crate::syntax::Syntax, a: &Arm) -> Vec<String> {
    syn.strings
        .iter()
        .filter(|(at, _)| a.range.start <= *at && *at < a.body.start)
        .map(|(_, s)| s.clone())
        .collect()
}

/// The source between two positions of a document.
fn between(lines: &[&str], a: Pos, b: Pos) -> String {
    let (al, bl) = (a.line as usize, b.line as usize);
    if al >= lines.len() || bl >= lines.len() || b < a {
        return String::new();
    }
    if al == bl {
        return lines[al]
            .get(a.col as usize..b.col as usize)
            .unwrap_or_default()
            .to_string();
    }
    let mut s = lines[al]
        .get(a.col as usize..)
        .unwrap_or_default()
        .to_string();
    for l in &lines[al + 1..bl] {
        s.push('\n');
        s.push_str(l);
    }
    s.push('\n');
    s.push_str(lines[bl].get(..b.col as usize).unwrap_or_default());
    s
}

/// Whether code that starts inside an object stays in it: every `{` it opens is closed again
/// and it closes none it did not open. Braces inside string literals do not count.
fn same_object(code: &str) -> bool {
    let mut depth = 0i32;
    let mut chars = code.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                while let Some(c) = chars.next() {
                    match c {
                        '\\' => {
                            chars.next();
                        }
                        '"' => break,
                        _ => {}
                    }
                }
            }
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
            }
            _ => {}
        }
    }
    depth == 0
}

/// The code before a position, back to the last line that has any: the literal of
/// `tool(\n    "x",` comes after `tool(`.
fn before<'t>(lines: &[&'t str], at: Pos) -> &'t str {
    let line = lines.get(at.line as usize).copied().unwrap_or_default();
    let mut b = line.get(..at.col as usize).unwrap_or_default().trim_end();
    let mut l = at.line as usize;
    while b.is_empty() && l > 0 {
        l -= 1;
        b = lines[l].trim_end();
    }
    b
}

/// The key a literal is the value of, from the code before it: `"name": "x"` and `name: "x"` →
/// `name`.
fn key_before(before: &str) -> Option<&str> {
    let before = before.trim_end().strip_suffix(':')?.trim_end();
    let key = before
        .strip_suffix('"')
        .map(|b| {
            let start = b.rfind('"').map_or(0, |i| i + 1);
            &b[start..]
        })
        .unwrap_or_else(|| {
            let start = before
                .rfind(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .map_or(0, |i| i + 1);
            &before[start..]
        });
    (!key.is_empty()).then_some(key)
}

/// Where a string literal that starts at `col` ends: `"a\"b"` and `r#"…"#` on one line.
fn lit_end(line: &str, col: usize) -> Option<usize> {
    let s = line.get(col..)?;
    if let Some(raw) = s.strip_prefix('r') {
        let hashes = raw.len() - raw.trim_start_matches('#').len();
        let close = format!("\"{}", "#".repeat(hashes));
        let body = raw.get(hashes + 1..)?;
        return body
            .find(&close)
            .map(|i| col + 1 + hashes + 1 + i + close.len());
    }
    let mut chars = s.char_indices().skip(1);
    while let Some((i, c)) = chars.next() {
        match c {
            '\\' => {
                chars.next();
            }
            '"' => return Some(col + i + 1),
            _ => {}
        }
    }
    None
}

/// Tool name → description, from the code the `tools/list` arms reach.
fn tool_list(ctx: &Ctx, lists: &[(usize, Range)]) -> (HashSet<String>, HashMap<String, String>) {
    let mut names: HashSet<String> = HashSet::new();
    let mut descs: HashMap<String, String> = HashMap::new();
    let mut done: HashSet<(usize, Pos)> = HashSet::new();
    for &(doc, r) in lists {
        let (Some(syn), Some(text)) = (&ctx.syntax[doc], ctx.text(doc)) else {
            continue;
        };
        let lines: Vec<&str> = text.lines().collect();
        // `"name": "x", "description": "…"`: the first description of the same object
        let mut last: Option<(String, Pos)> = None;
        for (at, s) in syn.strings.iter().filter(|(at, _)| r.contains(*at)) {
            if !done.insert((doc, *at)) {
                continue;
            }
            match key_before(before(&lines, *at)) {
                Some("name") => {
                    names.insert(s.clone());
                    last = Some((s.clone(), *at));
                }
                Some("description") => {
                    if let Some((name, from)) = &last
                        && same_object(&between(&lines, *from, *at))
                    {
                        descs.entry(name.clone()).or_insert_with(|| s.clone());
                        last = None;
                    }
                }
                _ => {}
            }
        }
        // `tool("x", "…", schema)`: a call whose first two arguments are literals, also inside a
        // macro (`vec![…]`) where the syntax tree has no calls
        let strs: Vec<&(Pos, String)> = syn
            .strings
            .iter()
            .filter(|(at, _)| r.contains(*at))
            .collect();
        for w in strs.windows(2) {
            let ((a, name), (b, desc)) = (w[0], w[1]);
            let Some(line) = lines.get(a.line as usize) else {
                continue;
            };
            let opens_call = before(&lines, *a)
                .strip_suffix('(')
                .is_some_and(|f| f.ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_'));
            let Some(end) = lit_end(line, a.col as usize) else {
                continue;
            };
            let gap = between(
                &lines,
                Pos {
                    line: a.line,
                    col: end as u32,
                },
                *b,
            );
            if opens_call && gap.trim() == "," {
                names.insert(name.clone());
                descs.entry(name.clone()).or_insert_with(|| desc.clone());
            }
        }
    }
    (names, descs)
}

/// A variant of a `#[serde(tag = "method")]` enum renamed to an MCP method:
/// `#[serde(rename = "tools/call")] ToolsCall { params: CallParams }`.
struct MethodVariant {
    /// the variant's SCIP symbol, when the index has its definition
    symbol: Option<String>,
    enum_name: String,
    name: String,
    method: &'static str,
}

/// The string values a `#[serde(…)]` attribute gives its keys: `tag = "method"`, `rename = "x"`.
fn serde_keys(attrs: &[syn::Attribute]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for a in attrs.iter().filter(|a| a.path().is_ident("serde")) {
        let _ = a.parse_nested_meta(|m| {
            let key = m
                .path
                .get_ident()
                .map(|i| i.to_string())
                .unwrap_or_default();
            if let Ok(v) = m.value()
                && let Ok(s) = v.parse::<syn::LitStr>()
            {
                out.push((key, s.value()));
            } else if m.input.peek(syn::token::Paren) {
                // a nested list (`rename(serialize = "a")`): skip it
                let _ = m.input.parse::<proc_macro2::Group>();
            }
            Ok(())
        });
    }
    out
}

#[derive(Debug, Default)]
pub(crate) struct AstFacts {
    tagged: Vec<(Pos, String, String, &'static str)>,
    tools: Vec<ToolFn>,
    routes: Vec<ManualRoute>,
    types: Vec<TypeRoute>,
    impls: Vec<ToolImpl>,
}

pub(crate) fn ast_facts(file: &syn::File, text: &str, lines: &[&str]) -> AstFacts {
    use syn::visit::Visit as _;

    struct V<'t> {
        lines: &'t [&'t str],
        out: Vec<(Pos, String, String, &'static str)>,
    }
    impl<'ast> syn::visit::Visit<'ast> for V<'_> {
        fn visit_item_enum(&mut self, e: &'ast syn::ItemEnum) {
            if serde_keys(&e.attrs)
                .iter()
                .any(|(k, v)| k == "tag" && v == "method")
            {
                for v in &e.variants {
                    let method = serde_keys(&v.attrs)
                        .into_iter()
                        .find(|(k, _)| k == "rename")
                        .and_then(|(_, m)| match m.as_str() {
                            "tools/call" => Some("tools/call"),
                            "tools/list" => Some("tools/list"),
                            _ => None,
                        });
                    if let Some(method) = method {
                        let at = span_pos(self.lines, v.ident.span().start());
                        self.out
                            .push((at, e.ident.to_string(), v.ident.to_string(), method));
                    }
                }
            }
            syn::visit::visit_item_enum(self, e);
        }
    }
    let mut facts = AstFacts::default();
    if text.contains("tag = \"method\"") && text.contains("\"tools/") {
        let mut v = V {
            lines,
            out: Vec::new(),
        };
        v.visit_file(file);
        facts.tagged = v.out;
    }
    if text.contains("tool_router") {
        let mut v = Rmcp {
            lines,
            out: Vec::new(),
        };
        v.visit_file(file);
        facts.tools = v.out;
    }
    const MARKS: [&str; 4] = ["ToolRoute", "with_route", "_tool::<", "ToolBase"];
    if MARKS.iter().any(|m| text.contains(m)) {
        let mut v = Manual {
            lines,
            lets: Vec::new(),
            routes: Vec::new(),
            types: Vec::new(),
            impls: Vec::new(),
        };
        v.visit_file(file);
        facts.routes = v.routes;
        facts.types = v.types;
        facts.impls = v.impls;
    }
    facts
}

/// The variants of #[serde(tag = "method")] enums standing for tools/call and tools/list.
fn tagged_methods(ctx: &Ctx) -> Vec<MethodVariant> {
    let mut out = Vec::new();
    for (doc, syn) in ctx
        .syntax
        .iter()
        .enumerate()
        .filter_map(|(doc, s)| Some((doc, s.as_ref()?)))
    {
        let defs = &ctx.ix.documents[doc].defs;
        for (at, enum_name, name, method) in &syn.mcp.tagged {
            let symbol = defs
                .iter()
                .find(|d| d.at == *at)
                .map(|d| d.symbol.to_string());
            out.push(MethodVariant {
                symbol,
                enum_name: enum_name.clone(),
                name: name.clone(),
                method,
            });
        }
    }
    out
}

/// The MCP method an arm's pattern names through a variant of [`tagged_methods`]:
/// `Request::ToolsCall { params } =>` → `tools/call`. By the SCIP symbol of the path's last
/// segment, or by the enum and variant names when the index has no symbol for either.
fn variant_method(
    ctx: &Ctx,
    doc: usize,
    a: &Arm,
    tagged: &[MethodVariant],
) -> Option<&'static str> {
    if tagged.is_empty() {
        return None;
    }
    a.alts.iter().flatten().find_map(|p| {
        let sym = ctx.symbol_at(doc, p.at);
        tagged
            .iter()
            .find(|v| match (sym, &v.symbol) {
                (Some(s), Some(t)) => s == t,
                _ => {
                    let n = p.segs.len();
                    p.segs.last() == Some(&v.name) && (n < 2 || p.segs[n - 2] == v.enum_name)
                }
            })
            .map(|v| v.method)
    })
}

fn hand_written(ctx: &Ctx, f: &mut Found, seen: &mut HashSet<String>) {
    let docs = ctx.ix.documents.len();
    // (doc, arm, the function around it) of the method arms, outside tests
    let mut calls: Vec<(usize, &Arm, usize)> = Vec::new();
    let mut lists: Vec<(usize, Range)> = Vec::new();
    let tagged = tagged_methods(ctx);
    for doc in 0..docs {
        let Some(syn) = &ctx.syntax[doc] else {
            continue;
        };
        for a in &syn.arms {
            let method = a
                .pat_str
                .as_deref()
                .or_else(|| variant_method(ctx, doc, a, &tagged));
            if method != Some("tools/call") && method != Some("tools/list") {
                continue;
            }
            let Some(from) = ctx
                .enclosing(doc, a.range.start)
                .filter(|&i| ctx.is_graph(i))
            else {
                continue;
            };
            if method == Some("tools/call") {
                calls.push((doc, a, from));
            } else {
                lists.extend(reached(ctx, doc, a.body, Some(from)));
            }
        }
    }
    if calls.is_empty() {
        return;
    }
    let (listed, descs) = tool_list(ctx, &lists);
    for (doc, call, from) in calls {
        // the string matches the request reaches, in the order they run
        let mut matches: Vec<(usize, Pos, usize)> = Vec::new();
        for (k, (d, r)) in reached(ctx, doc, call.body, Some(from))
            .into_iter()
            .enumerate()
        {
            let Some(syn) = &ctx.syntax[d] else { continue };
            let mut at: Vec<Pos> = syn
                .arms
                .iter()
                .filter(|a| r.contains(a.match_at) && !pattern_strings(syn, a).is_empty())
                .map(|a| a.match_at)
                .collect();
            at.dedup();
            for m in at {
                if !matches.iter().any(|&(md, mp, _)| md == d && mp == m) {
                    matches.push((d, m, k));
                }
            }
        }
        // the dispatch: the match that names the most listed tools (the most names when no list
        // is found); of equal ones the last to run, since checks of the arguments come first
        let score = |d: usize, m: Pos| -> usize {
            let Some(syn) = &ctx.syntax[d] else { return 0 };
            syn.arms
                .iter()
                .filter(|a| a.match_at == m)
                .flat_map(|a| pattern_strings(syn, a))
                .filter(|n| listed.is_empty() || listed.contains(n))
                .count()
        };
        let Some(&(d, m, _)) = matches
            .iter()
            .filter(|&&(d, m, _)| score(d, m) > 0)
            .max_by_key(|&&(d, m, k)| (score(d, m), k))
        else {
            continue;
        };
        // the steps several arms take, counted over every match on the tool names the request
        // reaches: reading an argument (`args.optional_i64("sprint_id")`) is checked in one match
        // and read again in the dispatch, so it is never the handler
        let mut calls_in: HashMap<usize, usize> = HashMap::new();
        for &(md, mp, _) in matches.iter().filter(|&&(md, mp, _)| score(md, mp) > 0) {
            let Some(s) = &ctx.syntax[md] else { continue };
            for a in s.arms.iter().filter(|a| a.match_at == mp) {
                let fns: HashSet<usize> = ctx
                    .functions_in(md, a.body)
                    .into_iter()
                    .map(|(_, i)| i)
                    .collect();
                for i in fns {
                    *calls_in.entry(i).or_default() += 1;
                }
            }
        }
        let shared: HashSet<usize> = calls_in
            .into_iter()
            .filter(|&(_, n)| n > 1)
            .map(|(i, _)| i)
            .collect();
        let Some(syn) = &ctx.syntax[d] else { continue };
        let file = &ctx.ix.documents[d].path;
        for a in syn.arms.iter().filter(|a| a.match_at == m) {
            let handler = arm_handler_shared(ctx, d, a, &shared);
            for name in pattern_strings(syn, a) {
                if !seen.insert(name.clone()) {
                    continue;
                }
                let line = a.range.start.line + 1;
                let Some(root) = handler else {
                    f.report
                        .inline_handlers
                        .push(format!("MCP {name} {file}:{line}"));
                    continue;
                };
                let desc = descs
                    .get(&name)
                    .and_then(|s| atlas_common::source::first_sentence(s))
                    .or_else(|| ctx.summary(root));
                push(ctx, f, name, root, desc, format!("{file}:{line}"));
            }
        }
    }
}

fn push(ctx: &Ctx, f: &mut Found, name: String, root: usize, desc: Option<String>, reg: String) {
    f.commands.push(Command {
        id: format!("MCP {name}"),
        group: "MCP".into(),
        verb: "MCP".into(),
        label: name,
        root: ctx.ids[root].clone(),
        desc,
        reg: Some(reg),
    });
    f.report.mcp_tools += 1;
}

/// The last segment of an attribute's path: `#[rmcp::tool(…)]` → `tool`.
fn attr_name(a: &syn::Attribute) -> String {
    a.path()
        .segments
        .last()
        .map(|s| s.ident.to_string())
        .unwrap_or_default()
}

/// A tool method of an rmcp `#[tool_router]` impl: `#[tool(name = "x", description = "…")]`.
#[derive(Debug)]
struct ToolFn {
    /// where the method's name is written
    at: Pos,
    /// where the `#[tool]` attribute is written
    attr_line: u32,
    name: String,
    desc: Option<String>,
}

struct Rmcp<'t> {
    lines: &'t [&'t str],
    out: Vec<ToolFn>,
}

impl Rmcp<'_> {
    fn pos(&self, lc: proc_macro2::LineColumn) -> Pos {
        span_pos(self.lines, lc)
    }
}

/// A syn position (line from 1, column in characters) as a [`Pos`] (line from 0, column in bytes).
fn span_pos(lines: &[&str], lc: proc_macro2::LineColumn) -> Pos {
    let line = lc.line.saturating_sub(1);
    let text = lines.get(line).copied().unwrap_or("");
    let col = text
        .char_indices()
        .nth(lc.column)
        .map_or(text.len(), |(b, _)| b);
    Pos {
        line: line as u32,
        col: col as u32,
    }
}

impl<'ast> syn::visit::Visit<'ast> for Rmcp<'_> {
    fn visit_item_impl(&mut self, i: &'ast syn::ItemImpl) {
        if i.attrs.iter().any(|a| attr_name(a) == "tool_router") {
            for item in &i.items {
                let syn::ImplItem::Fn(m) = item else { continue };
                let Some(attr) = m.attrs.iter().find(|a| attr_name(a) == "tool") else {
                    continue;
                };
                let (mut name, mut desc) = (None, None);
                if let syn::Meta::List(list) = &attr.meta
                    && let Ok(args) = list.parse_args_with(
                        syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
                    )
                {
                    for a in args {
                        if let syn::Meta::NameValue(nv) = a
                            && let syn::Expr::Lit(syn::ExprLit {
                                lit: syn::Lit::Str(s),
                                ..
                            }) = &nv.value
                        {
                            if nv.path.is_ident("name") {
                                name = Some(s.value());
                            } else if nv.path.is_ident("description") {
                                desc = Some(s.value());
                            }
                        }
                    }
                }
                // without a description, rmcp uses the doc comment
                let desc = desc.or_else(|| {
                    let doc: Vec<String> = m
                        .attrs
                        .iter()
                        .filter(|a| a.path().is_ident("doc"))
                        .filter_map(|a| match &a.meta {
                            syn::Meta::NameValue(syn::MetaNameValue {
                                value:
                                    syn::Expr::Lit(syn::ExprLit {
                                        lit: syn::Lit::Str(s),
                                        ..
                                    }),
                                ..
                            }) => Some(s.value().trim().to_string()),
                            _ => None,
                        })
                        .collect();
                    (!doc.is_empty()).then(|| doc.join("\n"))
                });
                use syn::spanned::Spanned;
                self.out.push(ToolFn {
                    at: self.pos(m.sig.ident.span().start()),
                    attr_line: self.pos(attr.span().start()).line,
                    name: name.unwrap_or_else(|| m.sig.ident.to_string()),
                    desc,
                });
            }
        }
        syn::visit::visit_item_impl(self, i);
    }
}

fn rmcp(ctx: &Ctx, f: &mut Found, seen: &mut HashSet<String>) {
    for (doc, syn) in ctx
        .syntax
        .iter()
        .enumerate()
        .filter_map(|(doc, s)| Some((doc, s.as_ref()?)))
    {
        let path = &ctx.ix.documents[doc].path;
        for t in &syn.mcp.tools {
            // a method outside the graph (test code) is not an entry point
            let Some(root) = ctx.def_at(doc, t.at) else {
                continue;
            };
            if !seen.insert(t.name.clone()) {
                continue;
            }
            let desc = t
                .desc
                .as_deref()
                .and_then(atlas_common::source::first_sentence)
                .or_else(|| ctx.summary(root));
            push(
                ctx,
                f,
                t.name.clone(),
                root,
                desc,
                format!("{path}:{}", t.attr_line + 1),
            );
        }
    }
}

/// A tool route written by hand: `ToolRoute::new_dyn(Tool::new("x", "…", schema), |c| …)`,
/// `with_route((tool, Self::x))`, `with_route(Self::x.name("x").description("…"))`.
#[derive(Debug)]
struct ManualRoute {
    /// where the route is made: the name of `new`, `new_dyn` or `with_route`
    at: Pos,
    name: String,
    desc: Option<String>,
    /// the code that runs the tool
    call: Range,
    /// that code names a function (`Self::x`, `run_x`) rather than being a closure
    path: bool,
}

/// A tool registered by its type: `with_async_tool::<T>()`, `with_sync_tool::<T>()`.
#[derive(Debug)]
struct TypeRoute {
    /// where `with_async_tool` is written
    at: Pos,
    /// where the type's last segment is written, and that segment
    ty_at: Pos,
    ty: String,
}

/// `impl ToolBase for T` (the literals of `name()` and `description()`) or
/// `impl AsyncTool<S> for T` (where `invoke` is written).
#[derive(Debug)]
struct ToolImpl {
    ty_at: Pos,
    ty: String,
    name: Option<String>,
    desc: Option<String>,
    invoke: Option<Pos>,
}

struct Manual<'ast, 't> {
    lines: &'t [&'t str],
    /// per function being visited: the `let` names seen so far and what they are set to
    lets: Vec<HashMap<String, Vec<(Pos, &'ast syn::Expr)>>>,
    routes: Vec<ManualRoute>,
    types: Vec<TypeRoute>,
    impls: Vec<ToolImpl>,
}

/// The text of a string literal, also when it is converted on the spot: `"x"`, `"x".into()`,
/// `Cow::Borrowed("x")`, `Some("x".to_string())`, a block whose value is one of these.
fn lit_str(e: &syn::Expr) -> Option<String> {
    match e {
        syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(s),
            ..
        }) => Some(s.value()),
        syn::Expr::Paren(p) => lit_str(&p.expr),
        syn::Expr::Group(g) => lit_str(&g.expr),
        syn::Expr::Reference(r) => lit_str(&r.expr),
        syn::Expr::Block(b) => block_value(&b.block).and_then(lit_str),
        syn::Expr::MethodCall(m)
            if m.args.is_empty()
                && ["into", "to_string", "to_owned", "into_owned"]
                    .contains(&m.method.to_string().as_str()) =>
        {
            lit_str(&m.receiver)
        }
        syn::Expr::Call(c) if c.args.len() == 1 => match &*c.func {
            syn::Expr::Path(p)
                if p.path.segments.last().is_some_and(|s| {
                    ["Some", "Borrowed", "Owned", "from"].contains(&s.ident.to_string().as_str())
                }) =>
            {
                lit_str(&c.args[0])
            }
            _ => None,
        },
        _ => None,
    }
}

/// The last expression of a block, its value.
fn block_value(b: &syn::Block) -> Option<&syn::Expr> {
    match b.stmts.last()? {
        syn::Stmt::Expr(e, None) => Some(e),
        _ => None,
    }
}

/// The last segment of a path expression: `ToolRoute::<S>::new_dyn` → `new_dyn`.
fn path_segs(e: &syn::Expr) -> Vec<String> {
    match e {
        syn::Expr::Path(p) => p
            .path
            .segments
            .iter()
            .map(|s| s.ident.to_string())
            .collect(),
        _ => Vec::new(),
    }
}

/// The last segment of a type's path and where it is written.
fn type_last(t: &syn::Type) -> Option<&syn::Ident> {
    match t {
        syn::Type::Path(p) => p.path.segments.last().map(|s| &s.ident),
        syn::Type::Reference(r) => type_last(&r.elem),
        syn::Type::Paren(p) => type_last(&p.elem),
        syn::Type::Group(g) => type_last(&g.elem),
        _ => None,
    }
}

impl<'ast> Manual<'ast, '_> {
    fn pos(&self, lc: proc_macro2::LineColumn) -> Pos {
        span_pos(self.lines, lc)
    }

    fn range(&self, e: &impl syn::spanned::Spanned) -> Range {
        let s = e.span();
        Range {
            start: self.pos(s.start()),
            end: self.pos(s.end()),
        }
    }

    /// The name and description of a tool's attributes: `Tool::new("x", "…", schema)` or any call
    /// whose first arguments are literals (`make_tool::<P>("x", "…")`), `Tool { name: …, description:
    /// … }`, a `let` name set to one of these earlier in the function, and methods on them
    /// (`Tool::new(…).with_annotations(…)`).
    fn tool_attr(&self, e: &syn::Expr, at: Pos, depth: usize) -> Option<(String, Option<String>)> {
        if depth > 4 {
            return None;
        }
        match e {
            syn::Expr::Paren(p) => self.tool_attr(&p.expr, at, depth),
            syn::Expr::Group(g) => self.tool_attr(&g.expr, at, depth),
            syn::Expr::Reference(r) => self.tool_attr(&r.expr, at, depth),
            syn::Expr::MethodCall(m) => self.tool_attr(&m.receiver, at, depth),
            syn::Expr::Call(c) => {
                let mut args = c.args.iter();
                let name = lit_str(args.next()?)?;
                Some((name, args.next().and_then(lit_str)))
            }
            syn::Expr::Struct(s) if s.path.segments.last()?.ident == "Tool" => {
                let field = |n: &str| {
                    s.fields.iter().find_map(|f| match &f.member {
                        syn::Member::Named(i) if i == n => lit_str(&f.expr),
                        _ => None,
                    })
                };
                Some((field("name")?, field("description")))
            }
            syn::Expr::Path(p) => {
                let id = p.path.get_ident()?.to_string();
                let (_, init) = self
                    .lets
                    .last()?
                    .get(&id)?
                    .iter()
                    .rev()
                    .find(|(p, _)| *p < at)?;
                self.tool_attr(init, at, depth + 1)
            }
            _ => None,
        }
    }

    fn in_fn(&mut self, visit: impl FnOnce(&mut Self)) {
        self.lets.push(HashMap::new());
        visit(self);
        self.lets.pop();
    }
}

impl<'ast> syn::visit::Visit<'ast> for Manual<'ast, '_> {
    fn visit_item_fn(&mut self, i: &'ast syn::ItemFn) {
        self.in_fn(|v| syn::visit::visit_item_fn(v, i));
    }

    fn visit_impl_item_fn(&mut self, i: &'ast syn::ImplItemFn) {
        self.in_fn(|v| syn::visit::visit_impl_item_fn(v, i));
    }

    fn visit_local(&mut self, l: &'ast syn::Local) {
        syn::visit::visit_local(self, l);
        let mut pat = &l.pat;
        if let syn::Pat::Type(t) = pat {
            pat = &t.pat;
        }
        if let (syn::Pat::Ident(id), Some(init)) = (pat, &l.init) {
            use syn::spanned::Spanned;
            let at = self.pos(l.span().end());
            if let Some(m) = self.lets.last_mut() {
                m.entry(id.ident.to_string())
                    .or_default()
                    .push((at, &init.expr));
            }
        }
    }

    fn visit_expr_call(&mut self, c: &'ast syn::ExprCall) {
        let segs = path_segs(&c.func);
        if let [.., route, new] = segs.as_slice()
            && route == "ToolRoute"
            && (new == "new" || new == "new_dyn")
            && c.args.len() == 2
            && let syn::Expr::Path(p) = &*c.func
            && let Some(last) = p.path.segments.last()
        {
            let at = self.pos(last.ident.span().start());
            if let Some((name, desc)) = self.tool_attr(&c.args[0], at, 0) {
                self.routes.push(ManualRoute {
                    at,
                    name,
                    desc,
                    call: self.range(&c.args[1]),
                    path: matches!(c.args[1], syn::Expr::Path(_)),
                });
            }
        }
        syn::visit::visit_expr_call(self, c);
    }

    fn visit_expr_method_call(&mut self, m: &'ast syn::ExprMethodCall) {
        let method = m.method.to_string();
        let at = self.pos(m.method.span().start());
        if method == "with_route" && m.args.len() == 1 {
            match &m.args[0] {
                // `(Tool::new("x", …), Self::x)`
                syn::Expr::Tuple(t) if t.elems.len() == 2 => {
                    if let Some((name, desc)) = self.tool_attr(&t.elems[0], at, 0) {
                        self.routes.push(ManualRoute {
                            at,
                            name,
                            desc,
                            call: self.range(&t.elems[1]),
                            path: matches!(t.elems[1], syn::Expr::Path(_)),
                        });
                    }
                }
                // `Self::x.name("x").description("…")`
                e @ syn::Expr::MethodCall(_) => {
                    let (mut name, mut desc, mut e) = (None, None, e);
                    while let syn::Expr::MethodCall(c) = e {
                        let lit = c.args.first().and_then(lit_str);
                        match c.method.to_string().as_str() {
                            "name" => name = lit,
                            "description" => desc = lit,
                            _ => {}
                        }
                        e = &c.receiver;
                    }
                    if let (Some(name), syn::Expr::Path(_)) = (name, e) {
                        self.routes.push(ManualRoute {
                            at,
                            name,
                            desc,
                            call: self.range(e),
                            path: true,
                        });
                    }
                }
                _ => {}
            }
        }
        if (method == "with_async_tool" || method == "with_sync_tool")
            && let Some(tf) = &m.turbofish
            && let Some(syn::GenericArgument::Type(t)) = tf.args.first()
            && let Some(id) = type_last(t)
        {
            self.types.push(TypeRoute {
                at,
                ty_at: self.pos(id.span().start()),
                ty: id.to_string(),
            });
        }
        syn::visit::visit_expr_method_call(self, m);
    }

    fn visit_item_impl(&mut self, i: &'ast syn::ItemImpl) {
        let tr = i
            .trait_
            .as_ref()
            .and_then(|(_, p, _)| p.segments.last())
            .map(|s| s.ident.to_string());
        if let (Some(tr), Some(id)) = (tr, type_last(&i.self_ty))
            && ["ToolBase", "AsyncTool", "SyncTool"].contains(&tr.as_str())
        {
            let fns = || {
                i.items.iter().filter_map(|it| match it {
                    syn::ImplItem::Fn(f) => Some(f),
                    _ => None,
                })
            };
            let lit = |n: &str| {
                fns()
                    .find(|f| f.sig.ident == n)
                    .and_then(|f| block_value(&f.block))
                    .and_then(lit_str)
            };
            let invoke = fns()
                .find(|f| f.sig.ident == "invoke")
                .map(|f| self.pos(f.sig.ident.span().start()));
            self.impls.push(ToolImpl {
                ty_at: self.pos(id.span().start()),
                ty: id.to_string(),
                name: lit("name"),
                desc: lit("description"),
                invoke,
            });
        }
        syn::visit::visit_item_impl(self, i);
    }
}

/// A tool [`manual`] found: the handler (none: the tool runs in place) and where it is registered.
struct HandTool {
    name: String,
    root: Option<usize>,
    desc: Option<String>,
    reg: String,
}

/// Tools added to an rmcp `ToolRouter` by hand (docs/BUILD-GUIDE.md 2.2). A route counts where it
/// is made, outside tests; its name has to be a literal.
fn manual(ctx: &Ctx, f: &mut Found, seen: &mut HashSet<String>) {
    let mut routes = Vec::new();
    let mut types = Vec::new();
    let mut impls = Vec::new();
    for (doc, syn) in ctx
        .syntax
        .iter()
        .enumerate()
        .filter_map(|(doc, s)| Some((doc, s.as_ref()?)))
    {
        routes.extend(syn.mcp.routes.iter().map(|r| (doc, r)));
        types.extend(syn.mcp.types.iter().map(|t| (doc, t)));
        impls.extend(syn.mcp.impls.iter().map(|i| (doc, i)));
    }
    let in_graph = |doc: usize, at: Pos| ctx.enclosing(doc, at).is_some_and(|i| ctx.is_graph(i));
    // by (doc, where), so that they come in source order
    let mut out: Vec<((usize, Pos), HandTool)> = Vec::new();
    for (doc, r) in routes {
        if !in_graph(doc, r.at) {
            continue;
        }
        let mut fns: Vec<usize> = Vec::new();
        for (_, i) in ctx.functions_in(doc, r.call) {
            if !fns.contains(&i) {
                fns.push(i);
            }
        }
        // a closure that does more than call one function runs the tool in place
        let root = match fns.as_slice() {
            [i] => Some(*i),
            [i, ..] if r.path => Some(*i),
            _ => None,
        };
        let file = &ctx.ix.documents[doc].path;
        let reg = format!("{file}:{}", r.at.line + 1);
        let (name, desc) = (r.name.clone(), r.desc.clone());
        out.push((
            (doc, r.at),
            HandTool {
                name,
                root,
                desc,
                reg,
            },
        ));
    }
    for (doc, t) in types {
        if !in_graph(doc, t.at) {
            continue;
        }
        // the impls of the same type: by its SCIP symbol, by name when either has none
        let sym = ctx.symbol_at(doc, t.ty_at);
        let same: Vec<_> = impls
            .iter()
            .filter(|(d, i)| match (sym, ctx.symbol_at(*d, i.ty_at)) {
                (Some(a), Some(b)) => a == b,
                _ => i.ty == t.ty,
            })
            .collect();
        let Some(name) = same.iter().find_map(|(_, i)| i.name.clone()) else {
            continue;
        };
        let desc = same.iter().find_map(|(_, i)| i.desc.clone());
        let root = same
            .iter()
            .find_map(|(d, i)| i.invoke.and_then(|at| ctx.def_at(*d, at)));
        let file = &ctx.ix.documents[doc].path;
        let reg = format!("{file}:{}", t.at.line + 1);
        out.push((
            (doc, t.at),
            HandTool {
                name,
                root,
                desc,
                reg,
            },
        ));
    }
    out.sort_by_key(|(at, _)| *at);
    for (
        _,
        HandTool {
            name,
            root,
            desc,
            reg,
        },
    ) in out
    {
        if !seen.insert(name.clone()) {
            continue;
        }
        let Some(root) = root else {
            f.report.inline_handlers.push(format!("MCP {name} {reg}"));
            continue;
        };
        let desc = desc
            .as_deref()
            .and_then(atlas_common::source::first_sentence)
            .or_else(|| ctx.summary(root));
        push(ctx, f, name, root, desc, reg);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys() {
        assert_eq!(key_before(r#"  "name": "#), Some("name"));
        assert_eq!(key_before(r#"Tool { name: "#), Some("name"));
        assert_eq!(key_before(r#"  "name": { "#), None);
        assert_eq!(key_before("f("), None);
        let lines = ["    tool(", "", r#"        "x","#];
        assert_eq!(before(&lines, Pos { line: 2, col: 8 }), "    tool(");
        assert!(same_object(r#""x", "schema": { "a": "}" }, "#));
        assert!(!same_object(r#""x", "schema": { "#));
        assert!(!same_object(r#""x" }, { "#));
        assert_eq!(lit_end(r#"f("a\"b", 1)"#, 2), Some(8));
        assert_eq!(lit_end(r##"f(r#"a"b"#, 1)"##, 2), Some(10));
    }

    #[test]
    fn literals_and_serde_keys() {
        let lit = |s: &str| lit_str(&syn::parse_str(s).expect("expr"));
        assert_eq!(lit(r#""x""#).as_deref(), Some("x"));
        assert_eq!(lit(r#""x".into()"#).as_deref(), Some("x"));
        assert_eq!(lit(r#"Cow::Borrowed("x")"#).as_deref(), Some("x"));
        assert_eq!(lit(r#"Some("x".to_string())"#).as_deref(), Some("x"));
        assert_eq!(lit(r#"{ "x".into() }"#).as_deref(), Some("x"));
        assert_eq!(lit("NAME.into()"), None);
        assert_eq!(lit(r#"format!("x")"#), None);
        let item: syn::ItemEnum = syn::parse_str(
            r#"#[serde(rename(serialize = "a"), tag = "method", content = "params", default)]
            enum R { A }"#,
        )
        .expect("enum");
        assert_eq!(
            serde_keys(&item.attrs),
            [
                ("tag".to_string(), "method".to_string()),
                ("content".to_string(), "params".to_string())
            ]
        );
    }
}
