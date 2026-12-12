//! HTTP and gRPC entry points (PLAN-cpp C2-4, docs/result-cpp2/C2-4-design.md): routes of
//! cpp-httplib, Crow, Drogon and hand-written Boost.Beast routers, and the methods of gRPC C++
//! generated services the repository overrides. They become commands the way the Rust extractor's
//! axum, actix-web and tonic adapters make them (`HTTP API` and `gRPC` groups); client requests
//! (`httplib::Client`, generated gRPC stubs) become `net` edges to the handler they reach.
//!
//! The work is in two steps because units are parsed in worker processes: `collect_children`
//! reads one translation unit's AST into [`TuHttp`] (functions named by USR), and [`finish`] turns
//! all units' findings into commands and edges once the functions have ids.
//!
//! Frameworks are told by the qualified name of the declaration a call names (`httplib::Server`,
//! `crow::Crow`, `drogon::HttpAppFramework`, `boost::beast::http`), not by where the header is.

use crate::parse::Scope;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

mod beast;
mod emit;
mod facts;
mod reader;
mod routes;
mod rpc;

pub use emit::{Context, Found, finish, route_matches};
pub use facts::*;
pub(crate) use reader::collect_children;
pub use reader::literal_text;

struct Reader<'s> {
    scope: &'s Scope,
    files: HashMap<PathBuf, Option<String>>,
    out: TuHttp,
    /// header-only libraries kept in the repository (`vendored.rs`): library code, not handlers
    libs: &'s [String],
    /// route tables read, with the verb they were read under
    seen_tables: HashSet<(String, Option<String>)>,
}

#[cfg(test)]
mod tests {
    use super::emit::join_path;
    use super::reader::verb_name;
    use super::routes::{strip_query, url_path};
    use super::*;

    #[test]
    fn literals_are_read_as_written() {
        assert_eq!(literal_text("\"/a\"").as_deref(), Some("/a"));
        assert_eq!(literal_text(r#""a\"b""#).as_deref(), Some("a\"b"));
        assert_eq!(
            literal_text(r#"R"(/api/(\d+))""#).as_deref(),
            Some(r"/api/(\d+)")
        );
        assert_eq!(literal_text(r#"R"x(a)"b)x""#).as_deref(), Some(r#"a)"b"#));
        assert_eq!(literal_text("u8\"/x\"").as_deref(), Some("/x"));
        assert_eq!(literal_text("42"), None);
    }

    #[test]
    fn paths_and_matching() {
        assert_eq!(url_path("http://h:1/api/x?y=1").as_deref(), Some("/api/x"));
        assert_eq!(url_path("/api").as_deref(), Some("/api"));
        assert_eq!(url_path("api"), None);
        assert!(route_matches("/api/orders/:id", "/api/orders/7"));
        assert!(route_matches("/orders/<int>", "/orders/7"));
        assert!(route_matches(r"/orders/(\d+)", "/orders/7"));
        assert!(route_matches("/orders/{id}", "/orders/7"));
        assert!(!route_matches("/orders", "/orders/7"));
        assert_eq!(
            join_path("/admin/reports", "/stock"),
            "/admin/reports/stock"
        );
        assert_eq!(strip_query("/login?user={u}"), "/login");
        assert_eq!(verb_name("delete_"), "DELETE");
        assert_eq!(verb_name("Post"), "POST");
    }
}
