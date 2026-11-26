//! A JSON-RPC server whose requests are a `#[serde(tag = "method")]` enum: the variant renamed
//! `tools/call` stands for the method string.
#![allow(dead_code)]
use crate::json;
use mcp_macros::Deserialize;

#[derive(Deserialize)]
#[serde(tag = "method", content = "params")]
pub enum Request {
    #[serde(rename = "initialize")]
    Initialize,
    #[serde(rename = "tools/list")]
    ToolsList,
    #[serde(rename = "tools/call")]
    ToolsCall(CallParams),
}

/// Not MCP: the same rename in an enum without `tag = "method"`.
#[derive(Deserialize)]
pub enum Event {
    #[serde(rename = "tools/call")]
    Called(CallParams),
}

pub struct CallParams {
    pub name: String,
    pub arguments: String,
}

pub fn serve(req: Request) -> String {
    match req {
        Request::Initialize => String::from("{}"),
        Request::ToolsList => list().join(","),
        Request::ToolsCall(p) => call(&p.name, &p.arguments),
    }
}

fn list() -> Vec<String> {
    vec![
        json!({ "name": "lookup", "description": "Looks a word up. Offline." }),
        json!({ "name": "define", "description": "Defines a word." }),
    ]
}

fn call(name: &str, args: &str) -> String {
    match name {
        "lookup" => lookup(args),
        "define" => define(args),
        _ => String::from("unknown tool"),
    }
}

/// Finds a word.
fn lookup(word: &str) -> String {
    format!("found {word}")
}

/// Explains a word.
fn define(word: &str) -> String {
    format!("{word}: a word")
}

/// Not a dispatch: `Event::Called` stands for no method.
pub fn on_event(e: Event) -> String {
    match e {
        Event::Called(p) => match p.name.as_str() {
            "audit" => lookup(&p.arguments),
            _ => String::new(),
        },
    }
}
