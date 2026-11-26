//! MCP servers: each tool a server offers becomes a command (group and verb "MCP", label the tool
//! name, registration where the tool is dispatched or declared).
//!
//! | 꼴 | 찾는 것 | 핸들러 |
//! |---|---|---|
//! | 직접 만든 JSON-RPC 서버 | `"tools/call"` 분기에서 부르는 함수를 따라가며 만나는, 도구 이름 문자열로 나누는 `match` | 분기가 일을 맡기는 함수 (clap 분기와 같은 규칙) |
//! | rmcp | `#[tool_router]` impl 안의 `#[tool]` 메서드 | 그 메서드 |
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

fn hand_written(ctx: &Ctx, f: &mut Found, seen: &mut HashSet<String>) {
    let docs = ctx.ix.documents.len();
    // (doc, arm, the function around it) of the method arms, outside tests
    let mut calls: Vec<(usize, &Arm, usize)> = Vec::new();
    let mut lists: Vec<(usize, Range)> = Vec::new();
    for doc in 0..docs {
        let Some(syn) = &ctx.syntax[doc] else {
            continue;
        };
        for a in &syn.arms {
            let method = a.pat_str.as_deref();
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
                    .and_then(|s| crate::source::first_sentence(s))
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
struct ToolFn {
    /// where the method's name is written
    at: Pos,
    /// where the `#[tool]` attribute is written
    attr_line: u32,
    name: String,
    desc: Option<String>,
}

struct Rmcp<'t> {
    lines: Vec<&'t str>,
    out: Vec<ToolFn>,
}

impl Rmcp<'_> {
    fn pos(&self, lc: proc_macro2::LineColumn) -> Pos {
        let line = lc.line.saturating_sub(1);
        let text = self.lines.get(line).copied().unwrap_or("");
        let col = text
            .char_indices()
            .nth(lc.column)
            .map_or(text.len(), |(b, _)| b);
        Pos {
            line: line as u32,
            col: col as u32,
        }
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
    for doc in 0..ctx.ix.documents.len() {
        let Some(text) = ctx.text(doc).filter(|t| t.contains("tool_router")) else {
            continue;
        };
        let Ok(file) = syn::parse_file(text) else {
            continue;
        };
        let mut v = Rmcp {
            lines: text.lines().collect(),
            out: Vec::new(),
        };
        syn::visit::Visit::visit_file(&mut v, &file);
        let path = &ctx.ix.documents[doc].path;
        for t in v.out {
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
                .and_then(crate::source::first_sentence)
                .or_else(|| ctx.summary(root));
            push(
                ctx,
                f,
                t.name,
                root,
                desc,
                format!("{path}:{}", t.attr_line + 1),
            );
        }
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
}
