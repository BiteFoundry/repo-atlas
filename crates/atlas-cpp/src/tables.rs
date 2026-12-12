//! `{"name", function}` tables (C2-3): arrays of structs whose initializer gives each element a name
//! string and a function (`{"add", cmd_add}`, `{"add", &Remote::add}`, ninja's `kTools`), and (C3-5)
//! `std::map`, `std::unordered_map`, `std::array` and `std::vector` variables made from such a list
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
    let container = std_container(&def);
    if !array && container.is_none() {
        return None;
    }
    let file = file_of(&def)?;
    // an array's list is its child; a map's or vector's is the argument of its constructor
    let mut init = first_init_list(&def)?;
    // a `std::array`'s list holds one list, its member array's: `std::array<Row, 2> a{{...}}`
    if container.as_deref() == Some("array")
        && let [inner] = init.get_children()[..]
        && inner.get_kind() == EntityKind::InitListExpr
    {
        init = inner;
    }
    let mut entries = Vec::new();
    for el in init.get_children() {
        // a row can be written `Row{"one", f}`
        let row = strip(el);
        if row.get_kind() != EntityKind::InitListExpr {
            continue;
        }
        let mut strings = Vec::new();
        let mut func = None;
        for part in row.get_children() {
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

/// The container a `std::map`, `std::unordered_map` (or the multi kinds), `std::array` or
/// `std::vector` variable is, by name.
fn std_container(var: &Entity) -> Option<String> {
    let d = var.get_type()?.get_canonical_type().get_declaration()?;
    let d = d.get_template().unwrap_or(d);
    let std = d
        .get_semantic_parent()
        .is_some_and(|p| p.get_name().as_deref() == Some("std"))
        || d.get_semantic_parent()
            .and_then(|p| p.get_semantic_parent())
            .is_some_and(|p| p.get_name().as_deref() == Some("std"));
    let name = d.get_name()?;
    (std && matches!(
        name.as_str(),
        "map" | "unordered_map" | "multimap" | "unordered_multimap" | "array" | "vector"
    ))
    .then_some(name)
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

/// The function a table element names: `cmd_add`, `&Remote::add`, `&run<int>` (its template).
fn function_ref(e: Entity) -> Option<String> {
    let mut e = e;
    if e.get_kind() == EntityKind::UnaryOperator {
        e = strip(e.get_children().into_iter().next()?);
    }
    if e.get_kind() != EntityKind::DeclRefExpr {
        return None;
    }
    let r = e.get_reference()?;
    // `&run<int>` names its template through a lookup; one with several candidates names none
    let r = match r.get_kind() {
        EntityKind::OverloadedDeclRef => match r.get_overloaded_declarations()?.as_slice() {
            [only] => *only,
            _ => return None,
        },
        _ => r,
    };
    let r = crate::parse::origin(r);
    matches!(
        r.get_kind(),
        EntityKind::FunctionDecl | EntityKind::Method | EntityKind::FunctionTemplate
    )
    .then(|| r.get_usr().map(|u| u.0))
    .flatten()
}

/// Implicit conversions, parentheses and casts taken off. A C++ cast to a class stays unless it
/// wraps a braced list (`Row{"one", f}`): it calls a converting constructor.
pub(crate) fn strip(mut e: Entity) -> Entity {
    for _ in 0..16 {
        let cxx_cast = match e.get_kind() {
            EntityKind::UnexposedExpr | EntityKind::ParenExpr | EntityKind::CStyleCastExpr => false,
            EntityKind::StaticCastExpr
            | EntityKind::ReinterpretCastExpr
            | EntityKind::ConstCastExpr
            | EntityKind::FunctionalCastExpr => true,
            _ => break,
        };
        // the operand is the last child, after a cast's TypeRef
        let mut last = None;
        e.visit_children(|c, _| {
            last = Some(c);
            EntityVisitResult::Continue
        });
        let Some(c) = last else { break };
        if cxx_cast
            && c.get_kind() != EntityKind::InitListExpr
            && e.get_type()
                .is_some_and(|t| t.get_canonical_type().get_kind() == TypeKind::Record)
        {
            break;
        }
        e = c;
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
    /// units that defined this table variant
    pub units: Vec<usize>,
    pub entries: Vec<EntryInfo>,
    /// functions (by index) that iterate it
    pub iterated_by: Vec<usize>,
    /// functions (by index) that name it anywhere
    pub used_by: Vec<usize>,
}

/// Every table the translation units saw, once per distinct entry list at (USR, file, line), with
/// its elements' functions found through `function` (a function key and its unit) and `resolve`
/// (a USR and the index of the function that uses the table, for the definition nearest it).
pub(crate) fn resolve(
    tus: &[crate::parse::Tu],
    function: &dyn Fn(&FnRef, usize) -> Option<usize>,
    resolve: &dyn Fn(&str, Option<usize>) -> Option<usize>,
) -> Vec<TableInfo> {
    let (mut out, raw) = collect_tables(tus);
    record_uses(tus, function, &mut out);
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
    out.sort_by(|a, b| {
        (&a.file, a.line, &a.usr, &a.units).cmp(&(&b.file, b.line, &b.usr, &b.units))
    });
    out
}

fn collect_tables(tus: &[crate::parse::Tu]) -> (Vec<TableInfo>, Vec<&Table>) {
    let mut out: Vec<TableInfo> = Vec::new();
    let mut by_key: HashMap<(String, String, u32), Vec<usize>> = HashMap::new();
    let mut raw: Vec<&Table> = Vec::new();
    for (ui, tu) in tus.iter().enumerate() {
        for t in tu.cli.tables.iter().chain(&tu.indirect.table_defs) {
            let key = (t.usr.clone(), t.file.clone(), t.line);
            let existing = by_key.get(&key).and_then(|idxs| {
                idxs.iter()
                    .copied()
                    .find(|&idx| raw[idx].entries == t.entries)
            });
            if let Some(idx) = existing {
                if !out[idx].units.contains(&ui) {
                    out[idx].units.push(ui);
                }
                continue;
            }
            let idx = out.len();
            by_key.entry(key).or_default().push(idx);
            raw.push(t);
            out.push(TableInfo {
                usr: t.usr.clone(),
                name: t.name.clone(),
                file: t.file.clone(),
                line: t.line,
                units: vec![ui],
                entries: Vec::new(),
                iterated_by: Vec::new(),
                used_by: Vec::new(),
            });
        }
    }
    (out, raw)
}

fn record_uses(
    tus: &[crate::parse::Tu],
    function: &dyn Fn(&FnRef, usize) -> Option<usize>,
    out: &mut [TableInfo],
) {
    let mut seen: HashSet<(usize, usize, bool)> = HashSet::new();
    for (ui, tu) in tus.iter().enumerate() {
        for u in &tu.cli.uses {
            let Some(f) = function(&u.func, ui) else {
                continue;
            };
            let has_local = out
                .iter()
                .any(|t| t.usr == u.table && t.units.contains(&ui));
            for (i, t) in out.iter_mut().enumerate() {
                if t.usr != u.table || (has_local && !t.units.contains(&ui)) {
                    continue;
                }
                if !seen.insert((i, f, u.iterates)) {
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use clang::diagnostic::Severity;

    const SRC: &str = r#"
#include <array>
#include <map>
#include <string>
#include <vector>

void plain(int) {}
void second(int) {}
void other(double) {}
template <class T> void run(int) {}
void pick(int) {}
void pick(double) {}

using F = void (*)(int);
struct Row { const char* name; F fn; };
struct Name { Name(const char*) {} };

Row casts[] = {{"sc", static_cast<F>(&plain)}, {"rc", reinterpret_cast<F>(&other)}, {"fc", F(&second)}};
std::array<Row, 2> braces{{{"one", &plain}, {"two", &second}}};
std::array<Row, 2> typed{{Row{"one", &plain}, Row{"two", &second}}};
std::vector<Row> vec{{"one", &plain}, {"two", &second}};
Row single[] = {{"one", &plain}};
std::map<std::string, F> commands = {{"push", &plain}};
Row tpl[] = {{"one", &run<int>}, {"two", static_cast<F>(&run<int>)}};
Row amb[] = {{"amb", &pick}};
Name functional = Name("x");
Name named = static_cast<Name>("x");
"#;

    type Rows = Vec<(String, String)>;

    /// The tables `SRC` defines by variable name, each row as (name, function name), and the kind
    /// `strip` leaves of each variable's initializer.
    fn parse() -> (HashMap<String, Rows>, HashMap<String, EntityKind>) {
        let _guard = crate::lock();
        let clang = clang::Clang::new().unwrap();
        let index = clang::Index::new(&clang, false, false);
        let mut args = vec!["-std=c++17".to_string()];
        if let Some(dir) = crate::parse::detect_resource_dir() {
            args.push(format!("-resource-dir={}", dir.display()));
        }
        let tu = index
            .parser("t.cpp")
            .arguments(&args)
            .unsaved(&[clang::Unsaved::new("t.cpp", SRC)])
            .parse()
            .unwrap();
        let errors: Vec<_> = tu
            .get_diagnostics()
            .into_iter()
            .filter(|d| d.get_severity() >= Severity::Error)
            .map(|d| d.get_text())
            .collect();
        assert!(errors.is_empty(), "{errors:?}");
        let top = tu.get_entity().get_children();
        let names: HashMap<String, String> = top
            .iter()
            .filter_map(|e| Some((e.get_usr()?.0, e.get_name()?)))
            .collect();
        let (mut tables, mut stripped) = (HashMap::new(), HashMap::new());
        for v in top.iter().filter(|e| {
            e.get_kind() == EntityKind::VarDecl
                && e.get_location().is_some_and(|l| l.is_in_main_file())
        }) {
            let name = v.get_name().unwrap();
            if let Some(init) = v.get_children().last() {
                stripped.insert(name.clone(), strip(*init).get_kind());
            }
            if let Some(t) = table_of(*v, &mut |_| Some("t.cpp".into())) {
                let rows = t.entries.into_iter();
                let rows = rows.map(|e| (e.name, names.get(&e.func).cloned().unwrap_or(e.func)));
                tables.insert(name, rows.collect());
            }
        }
        (tables, stripped)
    }

    fn rows(r: &[(&str, &str)]) -> Rows {
        r.iter()
            .map(|(n, f)| (n.to_string(), f.to_string()))
            .collect()
    }

    #[test]
    fn casts_around_function_pointers_come_off() {
        let (tables, stripped) = parse();
        let want = rows(&[("sc", "plain"), ("rc", "other"), ("fc", "second")]);
        assert_eq!(tables["casts"], want);
        // a cast that calls a converting constructor stays
        assert_eq!(stripped["functional"], EntityKind::FunctionalCastExpr);
        assert_eq!(stripped["named"], EntityKind::StaticCastExpr);
    }

    #[test]
    fn std_array_and_vector_rows() {
        let (tables, _) = parse();
        let two = rows(&[("one", "plain"), ("two", "second")]);
        assert_eq!(tables["braces"], two);
        assert_eq!(tables["typed"], two);
        assert_eq!(tables["vec"], two);
    }

    #[test]
    fn a_single_row_of_an_array_or_map_stays_a_row() {
        let (tables, _) = parse();
        assert_eq!(tables["single"], rows(&[("one", "plain")]));
        assert_eq!(tables["commands"], rows(&[("push", "plain")]));
    }

    #[test]
    fn template_rows_name_the_template_and_an_overload_set_names_none() {
        let (tables, _) = parse();
        assert_eq!(tables["tpl"], rows(&[("one", "run"), ("two", "run")]));
        assert!(!tables.contains_key("amb"));
    }
}
