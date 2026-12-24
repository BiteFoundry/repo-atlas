use super::*;

/// How far calls are followed from the `tools/call` and `tools/list` arms.
const DEPTH: usize = 3;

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
pub(super) fn same_object(code: &str) -> bool {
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
pub(super) fn before<'t>(lines: &[&'t str], at: Pos) -> &'t str {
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
pub(super) fn key_before(before: &str) -> Option<&str> {
    let before = before.trim_end().strip_suffix(':')?.trim_end();
    let key = before
        .strip_suffix('"')
        .map(|b| {
            let start = b.rfind('"').map_or(0, |i| i + 1);
            &b[start..]
        })
        .unwrap_or_else(|| {
            let start = before
                .char_indices()
                .rev()
                .find(|(_, c)| !(c.is_ascii_alphanumeric() || *c == '_'))
                .map_or(0, |(i, c)| i + c.len_utf8());
            &before[start..]
        });
    (!key.is_empty()).then_some(key)
}

/// Where a string literal that starts at `col` ends: `"a\"b"` and `r#"…"#` on one line.
pub(super) fn lit_end(line: &str, col: usize) -> Option<usize> {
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

fn request_matches(ctx: &Ctx, doc: usize, call: &Arm, from: usize) -> Vec<(usize, Pos, usize)> {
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
    matches
}

fn dispatch(
    ctx: &Ctx,
    matches: &[(usize, Pos, usize)],
    listed: &HashSet<String>,
) -> Option<(usize, Pos, HashSet<usize>)> {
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
    let &(d, m, _) = matches
        .iter()
        .filter(|&&(d, m, _)| score(d, m) > 0)
        .max_by_key(|&&(d, m, k)| (score(d, m), k))?;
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
    Some((d, m, shared))
}

pub(super) fn hand_written(ctx: &Ctx, f: &mut Found, seen: &mut HashSet<String>) {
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
        let matches = request_matches(ctx, doc, call, from);
        let Some((d, m, shared)) = dispatch(ctx, &matches, &listed) else {
            continue;
        };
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
