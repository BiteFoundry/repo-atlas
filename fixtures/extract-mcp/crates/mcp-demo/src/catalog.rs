//! What `tools/list` returns: objects written with `json!`, and a helper that takes the name and
//! the description.
use crate::json;

const NOTE: &str = "Ids are never reused.";

fn tool(name: &str, description: &str, schema: String) -> String {
    format!("{{\"name\":\"{name}\",\"description\":\"{description}\",\"inputSchema\":{schema}}}")
}

pub fn tool_catalog() -> Vec<String> {
    let remove = format!("Removes an item. {NOTE}");
    vec![
        json!({
            "name": "list_items",
            "description": "Lists every item. Pages by cursor.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Filter by name." }
                }
            }
        }),
        json!({
            "name": "get_item",
            "inputSchema": {
                "type": "object",
                "properties": { "id": { "type": "string", "description": "The item's id {uuid}." } }
            },
            "description": "Reads one item."
        }),
        tool(
            "add_item",
            "Adds an item with a title.",
            json!({ "type": "object" }),
        ),
        tool("rename_item", "Renames an item.", json!({ "type": "object" })),
        tool("remove_item", &remove, json!({ "type": "object" })),
        json!({ "name": "sync_all", "description": "Syncs everything." }),
        json!({ "name": "listed_only", "description": "Listed, but no arm runs it." }),
    ]
}
