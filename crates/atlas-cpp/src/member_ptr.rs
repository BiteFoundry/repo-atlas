//! Aggregate registration rows and calls through their pointer-to-member fields.
use crate::indirect::{Flow, SiteKind, Val, binop, tokens};
use crate::parse::Tu;
use crate::parse::{At, member_base, origin};
use crate::tables::strip;
use clang::{Entity, EntityKind as K, EntityVisitResult, EvaluationResult, Type, TypeKind};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};

/// The values of a row field a dispatch needs: one of them, or none of them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Guard {
    In(String, Vec<i128>),
    NotIn(String, Vec<i128>),
}

impl Guard {
    /// A row whose constant fields can pass.
    fn admits(&self, flags: &[(String, i128)]) -> bool {
        let (Guard::In(name, values) | Guard::NotIn(name, values)) = self;
        let inside = matches!(self, Guard::In(..));
        !flags
            .iter()
            .any(|(f, v)| f == name && values.contains(v) != inside)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Fact {
    Row {
        /// (field, method, the method is virtual)
        handlers: Vec<(String, String, bool)>,
        /// constant bool, enum and integer fields
        flags: Vec<(String, i128)>,
    },
    Dispatch {
        caller: String,
        at: At,
        field: String,
        via: String,
        guard: Option<Guard>,
    },
}

fn kind(e: Entity) -> Option<TypeKind> {
    Some(e.get_type()?.get_canonical_type().get_kind())
}

/// A bool, enum or integer field.
fn discrete(field: Entity) -> bool {
    field.get_type().is_some_and(|t| {
        let t = t.get_canonical_type();
        t.is_integer() || t.get_kind() == TypeKind::Enum
    })
}

/// An enum is signed by its underlying type.
fn signed(t: Type) -> bool {
    let t = t.get_canonical_type();
    match t
        .get_declaration()
        .and_then(|d| d.get_enum_underlying_type())
    {
        Some(u) if t.get_kind() == TypeKind::Enum => signed(u),
        _ => t.is_signed_integer(),
    }
}

fn number(e: Entity) -> Option<i128> {
    match e.evaluate()? {
        EvaluationResult::SignedInteger(i) => Some(i.into()),
        EvaluationResult::UnsignedInteger(u) => Some(u.into()),
        _ => None,
    }
}

pub(crate) fn row(init: Entity, facts: &mut Vec<Fact>) {
    if init.get_kind() != K::InitListExpr {
        return;
    }
    let Some(ty) = init.get_type().map(|t| t.get_canonical_type()) else {
        return;
    };
    let Some(fields) = ty.get_fields() else {
        return;
    };
    if !fields
        .iter()
        .any(|&f| kind(f) == Some(TypeKind::MemberPointer))
    {
        return;
    }
    // Positional clauses initialize bases first and skip unnamed bit-fields.
    let bases = ty
        .get_declaration()
        .into_iter()
        .flat_map(|d| d.get_children())
        .filter(|c| c.get_kind() == K::BaseSpecifier)
        .count();
    let fields = fields
        .into_iter()
        .filter(|f| !f.is_bit_field() || f.get_name().is_some_and(|n| !n.is_empty()));
    let mut handlers = Vec::new();
    let mut flags = Vec::new();
    for (field, value) in fields.zip(init.get_children().into_iter().skip(bases)) {
        // A C++20 designated initializer names its field even when earlier fields are omitted.
        let named = (value.get_kind() == K::UnexposedExpr)
            .then(|| value.get_children())
            .filter(|kids| kids.first().is_some_and(|c| c.get_kind() == K::MemberRef));
        let (field, value) = match named.as_deref() {
            Some([name, .., init]) => (name.get_reference().unwrap_or(field), *init),
            _ => (field, value),
        };
        if kind(field) == Some(TypeKind::MemberPointer) {
            let value = strip(value);
            if value.get_kind() == K::UnaryOperator
                && let Some(method) = value.get_children().first().and_then(Entity::get_reference)
                && method.get_kind() == K::Method
                && let (Some(f), Some(m)) = (field.get_usr(), origin(method).get_usr())
            {
                handlers.push((f.0, m.0, method.is_virtual_method()));
            }
        // Evaluated with its conversions: `static_cast<unsigned char>(257)` stores 1.
        } else if discrete(field)
            && let (Some(f), Some(v)) = (field.get_usr(), number(value))
        {
            flags.push((f.0, v));
        }
    }
    if !handlers.is_empty() {
        facts.push(Fact::Row { handlers, flags });
    }
}

// Only a direct row variable or parameter can establish that two field reads use the same row.
fn variable(member: Entity) -> Option<Entity> {
    let base = strip(member_base(&member)?);
    (base.get_kind() == K::DeclRefExpr)
        .then(|| base.get_reference())
        .flatten()
}

/// The bool, enum or integer field of the row `base` that `operand` reads.
fn field_of<'tu>(operand: Entity<'tu>, base: Entity<'tu>) -> Option<Entity<'tu>> {
    let member = strip(operand);
    let field = member.get_reference()?;
    (member.get_kind() == K::MemberRefExpr && variable(member) == Some(base) && discrete(field))
        .then_some(field)
}

/// `constant`, converted like the field it is compared with, as a value of the field. None when
/// that conversion changes field values: `int(-1) == UINT_MAX` holds.
fn value_of(field: Entity, constant: Entity) -> Option<i128> {
    if signed(field.get_type()?) && !signed(constant.get_type()?) {
        return None;
    }
    number(constant)
}

/// `row.field == constant` in either order, when it is `equal`.
fn compare(expr: Entity, base: Entity, equal: bool) -> Option<Guard> {
    let kids = expr.get_children();
    let [a, b] = kids.as_slice() else {
        return None;
    };
    let (field, constant) = match field_of(*a, base) {
        Some(field) => (field, *b),
        None => (field_of(*b, base)?, *a),
    };
    let (name, values) = (field.get_usr()?.0, vec![value_of(field, constant)?]);
    Some(if equal {
        Guard::In(name, values)
    } else {
        Guard::NotIn(name, values)
    })
}

fn condition(expr: Entity, base: Entity, truth: bool) -> Option<Guard> {
    let expr = strip(expr);
    match expr.get_kind() {
        K::MemberRefExpr if variable(expr) == Some(base) => {
            let field = expr.get_reference()?;
            if kind(field) != Some(TypeKind::Bool) {
                return None;
            }
            Some(Guard::In(field.get_usr()?.0, vec![truth.into()]))
        }
        K::UnaryOperator if matches!(tokens(&expr).first()?.as_str(), "!" | "not") => {
            condition(*expr.get_children().first()?, base, !truth)
        }
        // Either operand is needed only of a true `&&` and a false `||`.
        K::BinaryOperator => match (binop(&expr)?.as_str(), truth) {
            ("&&" | "and", true) | ("||" | "or", false) => expr
                .get_children()
                .into_iter()
                .find_map(|c| condition(c, base, truth)),
            ("==", _) => compare(expr, base, truth),
            ("!=" | "not_eq", _) => compare(expr, base, !truth),
            _ => None,
        },
        _ => None,
    }
}

fn before(stmt: Entity, base: Entity) -> Option<Guard> {
    if stmt.get_kind() == K::IfStmt {
        let kids = stmt.get_children();
        let [cond, body] = kids.as_slice() else {
            return None;
        };
        let returns = body.get_kind() == K::ReturnStmt
            || (body.get_kind() == K::CompoundStmt
                && body.get_children().last()?.get_kind() == K::ReturnStmt);
        return returns.then(|| condition(*cond, base, false)).flatten();
    }
    if !stmt.is_expression() {
        return None;
    }
    // assert expands differently across C libraries. Use the AST of its written argument.
    let words = tokens(&stmt);
    let [name, open, argument @ .., close] = words.as_slice() else {
        return None;
    };
    if name != "assert" || open != "(" || close != ")" {
        return None;
    }
    let mut guard = None;
    stmt.visit_children(|child, _| {
        if tokens(&child) == argument {
            guard = condition(child, base, true);
            EntityVisitResult::Break
        } else {
            EntityVisitResult::Recurse
        }
    });
    guard
}

/// The statement among `kids` that holds `call`.
fn holding(kids: &[Entity], call: Entity) -> Option<usize> {
    let at = call.get_location()?.get_expansion_location();
    kids.iter().position(|c| {
        c.get_range().is_some_and(|r| {
            let start = r.get_start().get_expansion_location();
            let end = r.get_end().get_expansion_location();
            start.file == at.file && start.offset <= at.offset && at.offset < end.offset
        })
    })
}

/// A statement after which no statement of its switch runs.
pub(crate) fn exits(stmt: Entity) -> bool {
    match strip(stmt).get_kind() {
        K::BreakStmt | K::ReturnStmt | K::ContinueStmt | K::ThrowExpr => true,
        K::CompoundStmt => stmt.get_children().last().is_some_and(|&s| exits(s)),
        _ => false,
    }
}

/// A call in a switch body: guards inside its statement, earlier statements of its case, then
/// its case labels when no other case's statements can run into them. clang nests stacked labels
/// and the first statement in `CaseStmt`s; the statements after it are siblings.
fn case_guard(cond: Entity, body: Entity, call: Entity, base: Entity) -> Option<Guard> {
    let stmts = match body.get_kind() {
        K::CompoundStmt => body.get_children(),
        _ => vec![body],
    };
    let at = holding(&stmts, call)?;
    let field = field_of(cond, base);
    let (mut values, mut open, mut seen) = (None, false, Vec::new());
    for (i, &stmt) in stmts[..=at].iter().enumerate() {
        let mut first = stmt;
        let mut labels = (!open).then(Vec::new);
        while matches!(first.get_kind(), K::CaseStmt | K::DefaultStmt) {
            let kids = first.get_children();
            labels = match kids.as_slice() {
                [value, _] if first.get_kind() == K::CaseStmt => labels
                    .zip(field.and_then(|f| value_of(f, *value)))
                    .map(|(mut l, v)| {
                        l.push(v);
                        l
                    }),
                _ => None,
            };
            first = *kids.last()?;
        }
        if first != stmt {
            (values, seen) = (labels, Vec::new());
        }
        if i == at {
            return (stmt != call)
                .then(|| guard_at(stmt, call, base))
                .flatten()
                .or_else(|| seen.iter().rev().find_map(|&s| before(s, base)))
                .or_else(|| Some(Guard::In(field?.get_usr()?.0, values?)));
        }
        seen.push(first);
        open = !exits(first);
    }
    None
}

/// Inspect only branches containing this invocation and earlier statements in those blocks.
fn guard_at(node: Entity, call: Entity, base: Entity) -> Option<Guard> {
    let kids = node.get_children();
    let i = holding(&kids, call)?;
    if node.get_kind() == K::SwitchStmt && i > 0 && i + 1 == kids.len() {
        return case_guard(kids[i - 1], kids[i], call, base);
    }
    if kids[i] != call
        && let Some(guard) = guard_at(kids[i], call, base)
    {
        return Some(guard);
    }
    match node.get_kind() {
        K::IfStmt if i > 0 && kids[0].is_expression() => condition(kids[0], base, i == 1),
        K::CompoundStmt => kids[..i].iter().rev().find_map(|&s| before(s, base)),
        _ => None,
    }
}

pub(crate) fn dispatch(owner: Entity, call: Entity, callee: Entity, at: At) -> Option<Fact> {
    let op = strip(callee);
    if op.get_kind() != K::BinaryOperator || !matches!(binop(&op).as_deref(), Some("->*" | ".*")) {
        return None;
    }
    let rhs = strip(*op.get_children().get(1)?);
    let field = rhs.get_reference()?;
    if rhs.get_kind() != K::MemberRefExpr || kind(field) != Some(TypeKind::MemberPointer) {
        return None;
    }
    Some(Fact::Dispatch {
        caller: owner.get_usr()?.0,
        at,
        field: field.get_usr()?.0,
        via: format!(
            "{}.{}",
            field.get_semantic_parent()?.get_name()?,
            field.get_name()?
        ),
        guard: variable(rhs).and_then(|base| guard_at(owner, call, base)),
    })
}

type Handlers = indexmap::IndexSet<(String, bool, Vec<(String, i128)>)>;
type Rows = HashMap<String, Handlers>;
type Origins = HashMap<(String, String), BTreeSet<Option<String>>>;

// Bind at the original indirect site, so the unfiltered array slot cannot add a rejected row.
// C-1: a production unit's site takes the rows production units register, a test unit's every row.
pub(super) fn bind(tus: &mut [Tu], test_units: &[bool]) {
    let test = |u: usize| usize::from(test_units.get(u).copied().unwrap_or(false));
    let mut rows = [Rows::new(), Rows::new()];
    for (u, tu) in tus.iter().enumerate() {
        for fact in &tu.member_ptr {
            let Fact::Row { handlers, flags } = fact else {
                continue;
            };
            for (field, method, dynamic) in handlers {
                for rows in &mut rows[test(u)..] {
                    rows.entry(format!("v:{field}")).or_default().insert((
                        method.clone(),
                        *dynamic,
                        flags.clone(),
                    ));
                }
            }
        }
    }
    if rows[1].is_empty() {
        return;
    }

    // Keep ordinary stores and aliases in their original unit. Array initializer flows have a
    // table name. A standalone aggregate emits its object-specific and pooled flows together.
    let mut origins = [Origins::new(), Origins::new()];
    for (u, tu) in tus.iter_mut().enumerate() {
        let scope = test(u);
        record_writes(tu, &rows[scope], &mut origins[scope..]);
    }
    for (u, tu) in tus.iter_mut().enumerate() {
        let scope = test(u);
        bind_dispatches(tu, u, &rows[scope], &origins[scope]);
    }
}

fn record_writes(tu: &mut Tu, rows: &Rows, origins: &mut [Origins]) {
    let mut writes = Vec::new();
    let mut last = None;
    for flow in &tu.indirect.flows {
        let previous = last.replace(flow);
        let Some(entries) = rows.get(&flow.to) else {
            continue;
        };
        let initialized = flow.table.is_some()
            || previous.is_some_and(|prev| {
                prev.to
                    .rsplit_once('|')
                    .is_some_and(|(_, field)| field == flow.to)
                    && prev.from == flow.from
            });
        if initialized
            && let [Val::Fn { usr, .. }] = flow.from.as_slice()
            && entries.iter().any(|(method, ..)| method == usr)
        {
            for origins in origins.iter_mut() {
                origins
                    .entry((flow.to.clone(), usr.clone()))
                    .or_default()
                    .insert(flow.table.clone());
            }
            continue;
        }
        let mut write = flow.clone();
        write.to = format!("writes:{}", flow.to);
        writes.push(write);
    }
    tu.indirect.flows.extend(writes);
}

fn bind_dispatches(tu: &mut Tu, u: usize, rows: &Rows, origins: &Origins) {
    let dispatches: HashMap<_, _> = tu
        .member_ptr
        .iter()
        .filter_map(|fact| match fact {
            Fact::Dispatch {
                caller,
                at,
                field,
                via,
                guard,
            } => Some(((caller.as_str(), *at), (format!("v:{field}"), via, guard))),
            Fact::Row { .. } => None,
        })
        .collect();
    let owners = &tu.indirect.owners;
    for (site_idx, site) in tu.indirect.sites.iter_mut().enumerate() {
        if site.kind != SiteKind::Dyn {
            continue;
        }
        let owner_usr = owners[site.owner as usize].usr.as_str();
        let Some((field, via, guard)) = dispatches.get(&(owner_usr, site.at)) else {
            continue;
        };
        let Some(entries) = rows.get(field) else {
            continue;
        };
        site.name = Some((*via).clone());
        site.from = vec![Val::Slot(format!("writes:{field}"))];
        let mut single_table = site.elem.is_some();
        for (method, dynamic, flags) in entries {
            if guard.as_ref().is_none_or(|g| g.admits(flags)) {
                single_table = single_table
                    && origins
                        .get(&(field.clone(), method.clone()))
                        .is_some_and(|tables| tables.len() == 1 && tables.contains(&site.elem));
                site.from.push(Val::Fn {
                    usr: method.clone(),
                    def: None,
                    dynamic: *dynamic,
                });
            }
        }
        if single_table && site.from.len() > 1 {
            let slot = format!("mptr:{field}#{u}:{site_idx}");
            for handler in site.from.drain(1..) {
                tu.indirect.flows.push(Flow {
                    to: slot.clone(),
                    from: vec![handler],
                    table: site.elem.clone(),
                    virt: None,
                    local: false,
                    field_default: false,
                });
            }
            site.from.push(Val::Slot(slot));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::{Parser, Scope, Unit};

    #[test]
    fn array_element_dispatch_names_its_table() {
        let (tu, resolved) = crate::indirect::tests::resolved_graph(
            "member-table",
            r#"
struct M { void fire(); void on() {} };
struct Transition { void (M::*handler)(); };
const Transition kTransitions[] = {{&M::on}};
void M::fire() {
    for (const Transition &t : kTransitions) (this->*t.handler)();
}
"#,
        );
        let edge = resolved
            .edges
            .iter()
            .find(|e| tu.defs[e.from].name == "fire" && tu.defs[e.to].name == "on")
            .unwrap();
        assert_eq!(edge.via.as_deref(), Some("kTransitions 표"));
    }

    #[test]
    fn only_selected_virtual_handlers_are_called_dynamically() {
        let dir =
            std::env::temp_dir().join(format!("atlas-member-ptr-dynamic-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("v.cpp");
        std::fs::write(
            &file,
            r#"
struct V { virtual int on(); virtual int off(); int plain(); };
using Fn = int (V::*)();
enum class Mode { On, Off, Plain };
struct Row { Mode mode; Fn h; };
const Row rows[] = {{Mode::On, &V::on}, {Mode::Off, &V::off}, {Mode::Plain, &V::plain}};
int pick(V& v, const Row& r) {
    if (r.mode == Mode::Off) return 0;
    return (v.*r.h)();
}
"#,
        )
        .unwrap();
        let scope = Scope {
            root: crate::paths::simplify(std::fs::canonicalize(&dir).unwrap()),
            ..Scope::default()
        };
        let unit = Unit {
            file: file.clone(),
            dir: dir.clone(),
            args: vec![
                "clang++".into(),
                "-std=c++20".into(),
                "-c".into(),
                file.display().to_string(),
            ],
            outputs: Vec::new(),
        };
        let mut tus = {
            let _guard = crate::lock();
            vec![Parser::new().unwrap().parse(&unit, &scope)]
        };
        bind(&mut tus, &[]);
        let site = tus[0]
            .indirect
            .sites
            .iter()
            .find(|s| s.name.as_deref() == Some("Row.h"))
            .unwrap();
        let handlers: Vec<_> = site
            .from
            .iter()
            .filter_map(|v| match v {
                Val::Fn { usr, dynamic, .. } => Some((usr.rsplit('@').next()?, *dynamic)),
                _ => None,
            })
            .collect();
        assert_eq!(handlers, [("on#", true), ("plain#", false)]);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
