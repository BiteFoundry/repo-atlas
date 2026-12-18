//! Header-only libraries kept inside the repository (C3-5): a vendored `CLI11.hpp`, `cxxopts.hpp`,
//! `crow_all.h` or `httplib.h` is written in a repository file, so its functions would be
//! repository functions. They are told by the library's API names, not by where the header is: a
//! top-level namespace of the library's name that defines the library's marker class with a body
//! for its marker method (`CLI::App::add_subcommand`). The functions in such a namespace are left
//! out like an installed library's: not functions of the graph, never the handler of a command,
//! and calls to them are calls out of the repository. A namespace of that name without the marker
//! (a project's own `namespace CLI`) stays, and so does the library of the repository the library
//! comes from (cxxopts' own repository): there the marker is in a public header (one the project
//! installs, or one under `include/` when it has no install rules, `Scope::public`).
use crate::parse::Scope;
use clang::{Entity, EntityKind};

/// (namespace, class, method) of each library.
const MARKERS: [(&str, &str, &str); 4] = [
    ("CLI", "App", "add_subcommand"),
    ("cxxopts", "Options", "parse_positional"),
    ("crow", "Crow", "route_dynamic"),
    ("httplib", "Server", "set_mount_point"),
];

/// The namespaces of the libraries: the decl filter keeps each of their redeclarations, so that
/// [`libraries_in`] finds a library wherever it is declared.
pub(crate) fn marker_namespaces() -> &'static [&'static str] {
    const NAMES: [&str; MARKERS.len()] = {
        let mut names = [""; MARKERS.len()];
        let mut i = 0;
        while i < MARKERS.len() {
            names[i] = MARKERS[i].0;
            i += 1;
        }
        names
    };
    &NAMES
}

/// Whether `e` has a body written in a repository file that is not a public header.
fn defined_in_repo(e: &Entity, scope: &Scope) -> bool {
    let Some(d) = e.get_definition() else {
        return false;
    };
    d.get_location()
        .and_then(|l| l.get_expansion_location().file)
        .and_then(|f| scope.relative(&f.get_path()))
        .is_some_and(|r| !scope.is_public(&r))
}

fn is_class(k: EntityKind) -> bool {
    matches!(
        k,
        EntityKind::ClassDecl | EntityKind::StructDecl | EntityKind::ClassTemplate
    )
}

/// The libraries (their namespace names) a translation unit has a vendored copy of.
pub(crate) fn libraries_in(children: &[Entity], scope: &Scope) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for ns in children {
        if ns.get_kind() != EntityKind::Namespace {
            continue;
        }
        let Some(name) = ns.get_name() else { continue };
        if out.contains(&name) {
            continue;
        }
        let Some(&(_, class, method)) = MARKERS.iter().find(|m| m.0 == name) else {
            continue;
        };
        let found = ns.get_children().iter().any(|c| {
            is_class(c.get_kind())
                && c.get_name().as_deref() == Some(class)
                && c.get_children().iter().any(|m| {
                    matches!(
                        m.get_kind(),
                        EntityKind::Method | EntityKind::FunctionTemplate
                    ) && m.get_name().as_deref() == Some(method)
                        && defined_in_repo(m, scope)
                })
        });
        if found {
            out.push(name);
        }
    }
    out
}

/// The outermost named namespace around `e`.
fn outer_namespace(e: &Entity) -> Option<String> {
    let mut found = None;
    let mut p = e.get_semantic_parent();
    for _ in 0..64 {
        let Some(x) = p else { break };
        match x.get_kind() {
            EntityKind::TranslationUnit => break,
            EntityKind::Namespace => found = x.get_name(),
            _ => {}
        }
        p = x.get_semantic_parent();
    }
    found
}

/// Whether `e` (a function or anything declared in a namespace) is in one of `libs`.
pub fn of(e: &Entity, libs: &[String]) -> bool {
    !libs.is_empty() && outer_namespace(e).is_some_and(|n| libs.contains(&n))
}
