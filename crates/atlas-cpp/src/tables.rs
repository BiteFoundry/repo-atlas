//! `{"name", function}` tables (C2-3): arrays of structs whose initializer gives each element a name
//! string and a function (`{"add", cmd_add}`, `{"add", &Remote::add}`, ninja's `kTools`), and (C3-5)
//! `std::map` and `std::unordered_map` variables made from such a list
//! (`std::map<std::string, Handler> kCommands = {{"push", push}}`). Elements a macro writes (an
//! X-macro list, a `.def` file included in the initializer) are read from what the macro expands
//! to; an element's place is where its expansion is (the `.def` file's line, the line that uses the
//! list macro). Externally linked record arrays can be defined in a different translation unit
//! from the functions that use them. Their variable USR joins the definition and uses.
//!
//! The parse step records each table and each function that uses it ([`Table`], [`Use`]);
//! [`resolve`] puts them together against the graph's functions. The CLI commands (`cli.rs`) use
//! the tables a word is looked up in; the table edges (C2-1) can use every table and the functions
//! that iterate it.
use crate::cli::FnRef;
use crate::parse::At;
use clang::{Entity, EntityKind, EntityVisitResult, EvaluationResult, TypeKind};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// A table as one translation unit sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Table {
    /// the array variable's USR
    pub usr: String,
    pub name: String,
    /// where the variable is defined, relative to the root
    pub file: String,
    pub line: u32,
    pub entries: Vec<Entry>,
}

/// One element of a table that holds a function.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// the element's first string
    pub name: String,
    /// its second string, when there is one (`{"stats", "count the items", tool_stats}`)
    pub desc: Option<String>,
    /// the USR of the function or method it holds (the first one)
    pub func: String,
    /// where the element starts
    pub at: At,
    /// the file the element is written in when it is not the table's (a `.def` file)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
}

/// A repository function that names a table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Use {
    /// the table's USR
    pub table: String,
    pub func: FnRef,
    /// it names the table inside a loop (`for (t = kTools; t->name; ++t)`, `for (e : kEntries)`)
    pub iterates: bool,
}

pub(crate) fn record_array(var: Entity) -> bool {
    var.get_type()
        .and_then(|t| t.get_canonical_type().get_element_type())
        .is_some_and(|e| e.get_canonical_type().get_kind() == TypeKind::Record)
}

/// The table `var` (an array variable) defines, when its initializer holds at least one element
/// with a string and a function. `file_of` gives the repository file of an entity.
pub(crate) fn table_of(
    var: Entity,
    file_of: &mut dyn FnMut(&Entity) -> Option<String>,
) -> Option<Table> {
    if var.get_kind() != EntityKind::VarDecl {
        return None;
    }
    let def = var.get_definition().unwrap_or(var);
    let array = def.get_type().is_some_and(|t| {
        matches!(
            t.get_kind(),
            TypeKind::ConstantArray | TypeKind::IncompleteArray
        )
    });
    if !array && !is_map(&def) {
        return None;
    }
    let file = file_of(&def)?;
    // an array's list is its child; a map's is the argument of its constructor
    let init = first_init_list(&def)?;
    let mut entries = Vec::new();
    for el in init.get_children() {
        if el.get_kind() != EntityKind::InitListExpr {
            continue;
        }
        let mut strings = Vec::new();
        let mut func = None;
        for part in el.get_children() {
            let p = strip(part);
            match p.get_kind() {
                EntityKind::StringLiteral => {
                    if let Some(s) = string_value(&p) {
                        strings.push(s);
                    }
                }
                EntityKind::UnaryOperator | EntityKind::DeclRefExpr if func.is_none() => {
                    func = function_ref(p);
                }
                _ => {}
            }
        }
        let (Some(name), Some(func)) = (strings.first(), func) else {
            continue;
        };
        let at = el
            .get_range()
            .map(|r| r.get_start().get_expansion_location())
            .map_or(At { line: 0, col: 0 }, |l| At {
                line: l.line,
                col: l.column,
            });
        let el_file = file_of(&el).filter(|f| *f != file);
        entries.push(Entry {
            name: name.clone(),
            desc: strings.get(1).cloned(),
            func,
            at,
            file: el_file,
        });
    }
    if entries.is_empty() {
        return None;
    }
    let loc = def.get_location()?.get_expansion_location();
    Some(Table {
        usr: def.get_canonical_entity().get_usr()?.0,
        name: def.get_name().unwrap_or_default(),
        file,
        line: loc.line,
        entries,
    })
}

/// A `std::map`, `std::unordered_map` (or the multi kinds) variable.
fn is_map(var: &Entity) -> bool {
    let Some(d) = var
        .get_type()
        .map(|t| t.get_canonical_type())
        .and_then(|t| t.get_declaration())
    else {
        return false;
    };
    let d = d.get_template().unwrap_or(d);
    let std = d
        .get_semantic_parent()
        .is_some_and(|p| p.get_name().as_deref() == Some("std"))
        || d.get_semantic_parent()
            .and_then(|p| p.get_semantic_parent())
            .is_some_and(|p| p.get_name().as_deref() == Some("std"));
    std && matches!(
        d.get_name().as_deref(),
        Some("map" | "unordered_map" | "multimap" | "unordered_multimap")
    )
}

/// The first initializer list under `e` (breadth first): an array's, or the one a map's
/// constructor gets.
fn first_init_list<'tu>(e: &Entity<'tu>) -> Option<Entity<'tu>> {
    let mut level: Vec<Entity<'tu>> = e.get_children();
    for _ in 0..12 {
        if let Some(l) = level
            .iter()
            .find(|c| c.get_kind() == EntityKind::InitListExpr)
        {
            return Some(*l);
        }
        level = level.iter().flat_map(|c| c.get_children()).collect();
        if level.is_empty() {
            break;
        }
    }
    None
}

/// The function a table element names: `cmd_add`, `&Remote::add`.
fn function_ref(e: Entity) -> Option<String> {
    let mut e = e;
    if e.get_kind() == EntityKind::UnaryOperator {
        e = strip(e.get_children().into_iter().next()?);
    }
    if e.get_kind() != EntityKind::DeclRefExpr {
        return None;
    }
    let r = e.get_reference()?;
    matches!(
        r.get_kind(),
        EntityKind::FunctionDecl | EntityKind::Method | EntityKind::FunctionTemplate
    )
    .then(|| r.get_usr().map(|u| u.0))
    .flatten()
}

/// Implicit conversions, parentheses and casts taken off.
pub(crate) fn strip(mut e: Entity) -> Entity {
    for _ in 0..16 {
        match e.get_kind() {
            EntityKind::UnexposedExpr | EntityKind::ParenExpr | EntityKind::CStyleCastExpr => {
                let mut last = None;
                e.visit_children(|c, _| {
                    last = Some(c);
                    EntityVisitResult::Continue
                });
                match last {
                    Some(c) => e = c,
                    None => break,
                }
            }
            _ => break,
        }
    }
    e
}

/// The text of a string literal.
pub(crate) fn string_value(e: &Entity) -> Option<String> {
    if e.get_kind() != EntityKind::StringLiteral {
        return None;
    }
    if let Some(EvaluationResult::String(s)) = e.evaluate() {
        return Some(s.to_string_lossy().into_owned());
    }
    let d = e.get_display_name()?;
    let d = d.strip_prefix('"')?.strip_suffix('"')?;
    Some(d.replace("\\\"", "\"").replace("\\\\", "\\"))
}

/// One element of a resolved table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EntryInfo {
    pub name: String,
    pub desc: Option<String>,
    /// the function, by index in the graph's functions
    pub func: usize,
    pub line: u32,
    /// the file it is written in (the table's, or a `.def` file)
    pub file: String,
}

/// A table against the graph: where it is, its elements whose function is in the graph, and the
/// functions that name it in a loop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TableInfo {
    pub usr: String,
    pub name: String,
    pub file: String,
    pub line: u32,
    pub entries: Vec<EntryInfo>,
    /// functions (by index) that iterate it
    pub iterated_by: Vec<usize>,
    /// functions (by index) that name it anywhere
    pub used_by: Vec<usize>,
}

/// Every table the translation units saw, once each (by USR, file and line), with its elements'
/// functions found through `function` (a function key) and `resolve` (a USR and the index of the
/// function that uses the table, for the definition nearest it).
pub(crate) fn resolve(
    tus: &[crate::parse::Tu],
    function: &dyn Fn(&FnRef) -> Option<usize>,
    resolve: &dyn Fn(&str, Option<usize>) -> Option<usize>,
) -> Vec<TableInfo> {
    let mut out: Vec<TableInfo> = Vec::new();
    let mut by_key: HashMap<(String, String, u32), usize> = HashMap::new();
    let mut raw: Vec<&Table> = Vec::new();
    for tu in tus {
        for t in tu.cli.tables.iter().chain(&tu.indirect.table_defs) {
            let key = (t.usr.clone(), t.file.clone(), t.line);
            if by_key.contains_key(&key) {
                continue;
            }
            by_key.insert(key, out.len());
            raw.push(t);
            out.push(TableInfo {
                usr: t.usr.clone(),
                name: t.name.clone(),
                file: t.file.clone(),
                line: t.line,
                entries: Vec::new(),
                iterated_by: Vec::new(),
                used_by: Vec::new(),
            });
        }
    }
    let mut seen: HashSet<(usize, usize, bool)> = HashSet::new();
    for tu in tus {
        for u in &tu.cli.uses {
            let Some(f) = function(&u.func) else { continue };
            for (i, t) in out.iter_mut().enumerate() {
                if t.usr != u.table || !seen.insert((i, f, u.iterates)) {
                    continue;
                }
                if !t.used_by.contains(&f) {
                    t.used_by.push(f);
                }
                if u.iterates && !t.iterated_by.contains(&f) {
                    t.iterated_by.push(f);
                }
            }
        }
    }
    for (t, r) in out.iter_mut().zip(raw) {
        let near = t.used_by.first().copied();
        t.entries = r
            .entries
            .iter()
            .filter_map(|e| {
                resolve(&e.func, near).map(|func| EntryInfo {
                    name: e.name.clone(),
                    desc: e.desc.clone(),
                    func,
                    line: e.at.line,
                    file: e.file.clone().unwrap_or_else(|| r.file.clone()),
                })
            })
            .collect();
        t.used_by.sort_unstable();
        t.iterated_by.sort_unstable();
    }
    out.sort_by(|a, b| (&a.file, a.line, &a.usr).cmp(&(&b.file, b.line, &b.usr)));
    out
}
