//! fixtures/extract-mcp: MCP tools become commands (BUILD-GUIDE 2.2). A JSON-RPC server written by
//! hand, whose `tools/call` arm checks the arguments with one `match` on the tool name and runs the
//! tool with another, a tool router in the rmcp style, and rmcp routes made by hand
//! (`tools/routes.rs`, with stand-ins for rmcp's types in `tools/sdk.rs`).
use pretty_assertions::assert_eq;

mod mcp_input;

#[test]
fn every_tool_is_a_command_with_its_handler_and_description() {
    let (index, ws) = mcp_input::load();
    let (atlas, report) = mcp_input::build(&index, &ws);
    let v = atlas_model::validate(&serde_json::to_value(&atlas).expect("json"));
    assert!(v.ok(), "{:?}", v.errors);
    let tools: Vec<[&str; 4]> = atlas
        .base
        .commands
        .iter()
        .filter(|c| c.group == "MCP")
        .map(|c| {
            assert_eq!(c.verb, "MCP");
            assert_eq!(c.id, format!("MCP {}", c.label));
            [
                c.label.as_str(),
                c.root.trim_start_matches("mcp_demo::"),
                c.desc.as_deref().unwrap_or("-"),
                c.reg.as_deref().unwrap_or("-"),
            ]
        })
        .collect();
    let main = "crates/mcp-demo/src/main.rs";
    let router = "crates/mcp-demo/src/router.rs";
    let routes = "crates/mcp-demo/src/tools/routes.rs";
    let tagged = "crates/mcp-demo/src/tools/tagged.rs";
    assert_eq!(
        tools,
        [
            // the description from the tool list, its first sentence
            [
                "list_items",
                "tools::list_items",
                "Lists every item.",
                &format!("{main}:61")
            ],
            // written after the input schema, at the object's own depth
            [
                "get_item",
                "tools::get_item",
                "Reads one item.",
                &format!("{main}:62")
            ],
            // an or-pattern: two tools, one handler; descriptions from `tool("x", "…", …)`
            [
                "add_item",
                "tools::save_item",
                "Adds an item with a title.",
                &format!("{main}:63")
            ],
            [
                "rename_item",
                "tools::save_item",
                "Renames an item.",
                &format!("{main}:63")
            ],
            // a block of several statements: the clap rule; the description is not a literal, so
            // the handler's doc comment
            [
                "remove_item",
                "tools::remove_item",
                "Removes an item by id.",
                &format!("{main}:64")
            ],
            // a `#[serde(tag = "method")]` enum: the arm on the variant renamed `tools/call`
            [
                "lookup",
                "tools::tagged::lookup",
                "Looks a word up.",
                &format!("{tagged}:47")
            ],
            [
                "define",
                "tools::tagged::define",
                "Defines a word.",
                &format!("{tagged}:48")
            ],
            // rmcp: `#[tool(description = …)]`, then `name = …` with the doc comment
            [
                "increment",
                "router::Counter::increment",
                "Adds one to the counter.",
                &format!("{router}:11")
            ],
            [
                "get_value",
                "router::Counter::get",
                "Reads the counter.",
                &format!("{router}:18")
            ],
            // routes made by hand, where `ToolRoute::new_dyn` is written: the tool is a `let` name
            // and the closure calls one function
            [
                "ping",
                "tools::routes::ping",
                "Answers a ping.",
                &format!("{routes}:52")
            ],
            // `ToolRoute::new(Tool::new(…), Server::echo)`
            [
                "echo",
                "tools::routes::Server::echo",
                "Echoes the text.",
                &format!("{routes}:58")
            ],
            // `with_route((make_tool("shout", "…"), Server::shout))`
            [
                "shout",
                "tools::routes::Server::shout",
                "Shouts the text.",
                &format!("{routes}:62")
            ],
            // `with_route(Server::whisper.name("whisper").description("…"))`
            [
                "whisper",
                "tools::routes::Server::whisper",
                "Whispers the text.",
                &format!("{routes}:63")
            ],
            // `with_async_tool::<StatsTool>()`: the name and description from `impl ToolBase`
            [
                "stats",
                "tools::routes::<StatsTool as AsyncTool<Server>>::invoke",
                "Reports item statistics.",
                &format!("{routes}:71")
            ],
            // `with_sync_tool::<SizeTool>()` without `description()`: the doc comment of `invoke`
            [
                "size",
                "tools::routes::<SizeTool as SyncTool<Server>>::invoke",
                "Adds up the lengths of the items.",
                &format!("{routes}:72")
            ],
        ]
    );
    assert_eq!(report.adapters.mcp_tools, 15);
    // written in place: no function to start from (`tally`: a closure that calls two functions)
    assert_eq!(
        report.adapters.inline_handlers,
        [
            format!("MCP sync_all {main}:68"),
            format!("MCP tally {routes}:64")
        ]
    );
    // `check_args` names the same tools but runs before the dispatch; `route` is reached from no
    // `tools/call` arm; `listed_only` has no arm; `test_only` and `test_route` are in tests;
    // `reset` has no `#[tool]`; the routes named from `jobs` have no literal name; `audit` is matched
    // under `Event::Called`, whose enum has no `tag = "method"`
    let ids: Vec<&str> = atlas.base.commands.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(
        ids.iter().filter(|i| i.starts_with("MCP ")).count(),
        15,
        "{ids:?}"
    );
    for c in &atlas.base.commands {
        assert!(
            c.root != "mcp_demo::check_args" && c.root != "mcp_demo::route",
            "{c:?}"
        );
    }
}
