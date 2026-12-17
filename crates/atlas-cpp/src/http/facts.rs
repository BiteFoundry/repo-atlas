use serde::{Deserialize, Serialize};

/// A function as one unit sees it: its USR and, when the unit has its definition, the file of it.
/// A USR alone does not tell two programs' `main` apart.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FnRef {
    pub usr: String,
    pub file: Option<String>,
}

/// `file:line`, the file relative to the repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Loc {
    pub file: String,
    pub line: u32,
}

/// One registered route.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Route {
    /// `GET`, `POST`, … one command each; `ANY` when nothing limits it; `FALLBACK` and `SERVICE`
    /// are reported, never commands
    pub verbs: Vec<String>,
    /// as written; for a Crow blueprint, the rule under the blueprint's prefix
    pub path: String,
    /// `None`: no repository function handles it (code written in place, a library service)
    pub handler: Option<FnRef>,
    pub reg: Loc,
    /// the function that registers it, to leave out the routes test programs build
    pub from: Option<FnRef>,
    /// a Crow blueprint (its variable's USR) the path is relative to
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blueprint: Option<String>,
}

/// A Crow blueprint variable and the prefix its constructor gets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Blueprint {
    pub usr: String,
    pub prefix: String,
}

/// `register_blueprint`: the child blueprint under an app (`parent: None`) or a blueprint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mount {
    pub parent: Option<String>,
    pub child: String,
}

/// A method of a gRPC generated service that a repository class overrides.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rpc {
    pub method: FnRef,
    /// the generated class's name (`Inventory`) and the method's (`GetStock`)
    pub service: String,
    pub name: String,
    pub reg: Loc,
}

/// A client request in a repository function.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    pub from: FnRef,
    /// `GET` … for HTTP, `gRPC` for a stub call
    pub verb: String,
    /// the URL path, or `Service.Method`
    pub target: String,
    pub at: Loc,
}

/// What one translation unit shows.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TuHttp {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub routes: Vec<Route>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blueprints: Vec<Blueprint>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mounts: Vec<Mount>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rpcs: Vec<Rpc>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requests: Vec<Request>,
}

impl TuHttp {
    pub(crate) fn shrink(&mut self) {
        self.routes.shrink_to_fit();
        self.blueprints.shrink_to_fit();
        self.mounts.shrink_to_fit();
        self.rpcs.shrink_to_fit();
        self.requests.shrink_to_fit();
    }
}

impl TuHttp {
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

/// The report's `adapters` part, with the Rust extractor's keys (`crates/atlas-extract`'s
/// `AdapterReport`) for what C/C++ has.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdapterReport {
    pub routes: usize,
    /// gRPC service methods
    pub rpcs: usize,
    /// HTTP requests whose path matched no route, gRPC calls that matched no service method
    pub unmatched_requests: Vec<String>,
    /// routes handled by code written in place rather than a function: `VERB path file:line`
    pub inline_handlers: Vec<String>,
    /// commands that got the same id: the id and where each is registered. All are kept
    /// (`GET /x (target)`, `GET /x #2`)
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub command_collisions: Vec<String>,
}
