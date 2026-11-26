//! A stdio JSON-RPC MCP server written by hand: `tools/call` checks the arguments, then a `match` on
//! the tool name runs the tool.
mod catalog;
mod router;
mod tools;

/// Writes its tokens as text, like `serde_json::json!` reads them.
macro_rules! json {
    ($($t:tt)*) => {
        stringify!($($t)*).to_string()
    };
}
pub(crate) use json;

fn main() {
    let mut counter = router::Counter::default();
    for line in std::io::stdin().lines().map_while(Result::ok) {
        let (method, rest) = line.split_once(' ').unwrap_or((&line, ""));
        let (name, args) = rest.split_once(' ').unwrap_or((rest, ""));
        let out = if method.starts_with('/') {
            route(method)
        } else if method == "count" {
            counter.increment();
            counter.get().to_string()
        } else if method == "reset" {
            counter.reset();
            String::new()
        } else {
            handle(method, name, args)
        };
        println!("{out}");
    }
}

fn handle(method: &str, name: &str, args: &str) -> String {
    match method {
        "initialize" => json!({ "protocolVersion": "2025-06-18" }),
        "tools/list" => catalog::tool_catalog().join(","),
        "tools/call" => {
            if !check_args(name, args) {
                return String::from("invalid arguments");
            }
            call_tool(name, args)
        }
        _ => String::from("method not found"),
    }
}

/// Checks a tool's arguments: a match on the same names that runs before the dispatch.
fn check_args(name: &str, args: &str) -> bool {
    match name {
        "list_items" | "sync_all" => true,
        "get_item" | "remove_item" => !args.is_empty(),
        "add_item" | "rename_item" => args.contains("title"),
        _ => false,
    }
}

fn call_tool(name: &str, args: &str) -> String {
    match name {
        "list_items" => tools::list_items(),
        "get_item" => tools::get_item(args),
        "add_item" | "rename_item" => tools::save_item(args),
        "remove_item" => {
            let id = args.trim();
            tools::remove_item(id)
        }
        "sync_all" => {
            let n = args.len();
            format!("synced {n}")
        }
        _ => String::from("unknown tool"),
    }
}

/// Not MCP: a string match that no `tools/call` arm reaches, with one tool's name in it.
fn route(path: &str) -> String {
    match path {
        "/list_items" | "list_items" => tools::list_items(),
        "/health" => String::from("ok"),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_server_in_a_test_is_not_an_entry_point() {
        let out = match "tools/call" {
            "tools/call" => match "test_only" {
                "test_only" => super::tools::list_items(),
                _ => String::new(),
            },
            _ => String::new(),
        };
        assert!(!out.is_empty());
    }
}
