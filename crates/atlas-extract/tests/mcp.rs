//! fixtures/extract-mcp: MCP tools become commands (BUILD-GUIDE 2.2). A JSON-RPC server written by
//! hand, whose `tools/call` arm checks the arguments with one `match` on the tool name and runs the
//! tool with another, and a tool router in the rmcp style.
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
        ]
    );
    assert_eq!(report.adapters.mcp_tools, 7);
    // written in place: no function to start from
    assert_eq!(
        report.adapters.inline_handlers,
        [format!("MCP sync_all {main}:68")]
    );
    // `check_args` names the same tools but runs before the dispatch; `route` is reached from no
    // `tools/call` arm; `listed_only` has no arm; `test_only` is in a test; `reset` has no `#[tool]`
    let ids: Vec<&str> = atlas.base.commands.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(
        ids.iter().filter(|i| i.starts_with("MCP ")).count(),
        7,
        "{ids:?}"
    );
    for c in &atlas.base.commands {
        assert!(
            c.root != "mcp_demo::check_args" && c.root != "mcp_demo::route",
            "{c:?}"
        );
    }
}
