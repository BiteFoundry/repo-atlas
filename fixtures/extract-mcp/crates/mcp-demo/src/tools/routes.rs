//! Tools added to a router by hand, in the rmcp style (`super::sdk` stands in for rmcp).
#![allow(dead_code)]
use super::sdk::{AsyncTool, CallToolHandlerExt, SyncTool, Tool, ToolBase, ToolRoute, ToolRouter};
use std::borrow::Cow;

pub struct Server {
    pub items: Vec<String>,
}

fn schema() -> String {
    String::from("{}")
}

/// Writes a tool's attributes from its name and description.
fn make_tool(name: &'static str, description: &'static str) -> Tool {
    Tool::new(name, description, schema())
}

impl Server {
    /// Echoes the text back.
    pub fn echo(&self, text: &str) -> String {
        text.to_string()
    }

    /// Shouts the text.
    pub fn shout(&self, text: &str) -> String {
        text.to_uppercase()
    }

    /// Whispers the text.
    pub fn whisper(&self, text: &str) -> String {
        text.to_lowercase()
    }
}

/// Answers a ping with the number of items.
fn ping(server: &Server, _args: &str) -> String {
    format!("pong {}", server.items.len())
}

fn count_items(server: &Server) -> usize {
    server.items.len()
}

fn trim_args(args: &str) -> &str {
    args.trim()
}

/// The tool is a `let` name; the closure hands the call to one function.
pub fn ping_route() -> ToolRoute<Server> {
    let tool = Tool::new("ping", "Answers a ping. Never fails.", schema());
    ToolRoute::new_dyn(tool, |s: &Server, a: &str| ping(s, a))
}

pub fn router(jobs: &[&'static str]) -> ToolRouter<Server> {
    let mut router = ToolRouter::new()
        .with_route(ping_route())
        .with_route(ToolRoute::new(
            Tool::new("echo", "Echoes the text.", schema()),
            Server::echo,
        ))
        .with_route((make_tool("shout", "Shouts the text. Loudly."), Server::shout))
        .with_route(Server::whisper.name("whisper").description("Whispers the text."))
        .with_route(ToolRoute::new_dyn(
            Tool::new("tally", "Counts the items.", schema()),
            |s: &Server, a: &str| {
                let n = count_items(s);
                format!("{n} {}", trim_args(a))
            },
        ))
        .with_async_tool::<StatsTool>()
        .with_sync_tool::<SizeTool>();
    // names from data are not literals: no command
    for job in jobs {
        router.add_route(ToolRoute::new_dyn(
            Tool::new(*job, "Runs a job.", schema()),
            |s: &Server, a: &str| ping(s, a),
        ));
    }
    router
}

pub struct StatsTool;

impl ToolBase for StatsTool {
    fn name() -> Cow<'static, str> {
        "stats".into()
    }

    fn description() -> Option<Cow<'static, str>> {
        Some("Reports item statistics. Cheap.".into())
    }
}

impl AsyncTool<Server> for StatsTool {
    async fn invoke(server: &Server, _param: &str) -> String {
        format!("{} items", count_items(server))
    }
}

pub struct SizeTool;

impl ToolBase for SizeTool {
    fn name() -> Cow<'static, str> {
        Cow::Borrowed("size")
    }
}

impl SyncTool<Server> for SizeTool {
    /// Adds up the lengths of the items.
    fn invoke(server: &Server, _param: &str) -> String {
        server.items.iter().map(String::len).sum::<usize>().to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_route_in_a_test_is_not_a_tool() {
        let r = ToolRoute::new_dyn(
            Tool::new("test_route", "Only in a test.", schema()),
            |s: &Server, a: &str| ping(s, a),
        );
        assert_eq!(r.attr.name, "test_route");
    }
}
