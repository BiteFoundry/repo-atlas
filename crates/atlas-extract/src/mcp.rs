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

mod facts;
mod manual;
mod rmcp;
mod tools;

pub(crate) use facts::{AstFacts, ast_facts};
use manual::{ManualRoute, ToolImpl, TypeRoute, manual};
use rmcp::{ToolFn, rmcp};
use tools::hand_written;

pub(crate) fn find(ctx: &Ctx, f: &mut Found) {
    let mut seen: HashSet<String> = HashSet::new();
    hand_written(ctx, f, &mut seen);
    rmcp(ctx, f, &mut seen);
    manual(ctx, f, &mut seen);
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

#[cfg(test)]
mod tests {
    use super::*;
    use super::{
        facts::serde_keys,
        manual::lit_str,
        tools::{before, key_before, lit_end, same_object},
    };

    #[test]
    fn keys() {
        assert_eq!(key_before(r#"  "name": "#), Some("name"));
        assert_eq!(key_before(r#"Tool { name: "#), Some("name"));
        assert_eq!(key_before(r#"  "name": { "#), None);
        assert_eq!(key_before("f("), None);
        assert_eq!(key_before("Tool { 필드: "), None);
        assert_eq!(key_before("Tool { 필드name: "), Some("name"));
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
