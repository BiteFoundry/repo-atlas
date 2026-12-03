//! Aggregate registration rows and calls through their pointer-to-member fields.
use crate::indirect::{SiteKind, Val, binop, tokens};
use crate::parse::Tu;
use crate::parse::{At, member_base, origin};
use crate::tables::strip;
use clang::{Entity, EntityKind as K, EntityVisitResult, EvaluationResult, TypeKind};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

type Guard = (String, bool);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Fact {
    Row {
        handlers: Vec<(String, String)>,
        flags: Vec<Guard>,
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
        let field = if value.get_kind() == K::UnexposedExpr {
            value
                .get_children()
                .first()
                .filter(|c| c.get_kind() == K::MemberRef)
                .and_then(Entity::get_reference)
                .unwrap_or(field)
        } else {
            field
        };
        let value = strip(value);
        match (kind(field), value.get_kind()) {
            (Some(TypeKind::MemberPointer), K::UnaryOperator) => {
                if let Some(method) = value.get_children().first().and_then(Entity::get_reference)
                    && method.get_kind() == K::Method
                    && let (Some(f), Some(m)) = (field.get_usr(), origin(method).get_usr())
                {
                    handlers.push((f.0, m.0));
                }
            }
            (Some(TypeKind::Bool), K::BoolLiteralExpr) => {
                let value = match value.evaluate() {
                    Some(EvaluationResult::SignedInteger(i)) => i != 0,
                    Some(EvaluationResult::UnsignedInteger(i)) => i != 0,
                    _ => continue,
                };
                if let Some(f) = field.get_usr() {
                    flags.push((f.0, value));
                }
            }
            _ => {}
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

fn condition(expr: Entity, base: Entity, truth: bool) -> Option<Guard> {
    let expr = strip(expr);
    match expr.get_kind() {
        K::MemberRefExpr if variable(expr) == Some(base) => {
            let field = expr.get_reference()?;
            if kind(field) != Some(TypeKind::Bool) {
                return None;
            }
            Some((field.get_usr()?.0, truth))
        }
        K::UnaryOperator if matches!(tokens(&expr).first()?.as_str(), "!" | "not") => {
            condition(*expr.get_children().first()?, base, !truth)
        }
        K::BinaryOperator if truth && matches!(binop(&expr).as_deref(), Some("&&" | "and")) => expr
            .get_children()
            .into_iter()
            .find_map(|c| condition(c, base, true)),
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

/// Inspect only branches containing this invocation and earlier statements in those blocks.
fn guard_at(node: Entity, call: Entity, base: Entity) -> Option<Guard> {
    let at = call.get_location()?.get_expansion_location();
    let kids = node.get_children();
    let i = kids.iter().position(|c| {
        c.get_range().is_some_and(|r| {
            let start = r.get_start().get_expansion_location();
            let end = r.get_end().get_expansion_location();
            start.file == at.file && start.offset <= at.offset && at.offset < end.offset
        })
    })?;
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

// Bind at the original indirect site, so the unfiltered array slot cannot add a rejected row.
pub(super) fn bind(tus: &mut [Tu]) {
    let mut rows = HashMap::new();
    for fact in tus.iter().flat_map(|tu| &tu.member_ptr) {
        if let Fact::Row { handlers, flags } = fact {
            for (field, method) in handlers {
                rows.entry(format!("v:{field}"))
                    .or_insert_with(indexmap::IndexSet::new)
                    .insert((method.clone(), flags.clone()));
            }
        }
    }
    if rows.is_empty() {
        return;
    }

    // Keep ordinary stores and aliases in their original unit. Array initializer flows have a
    // table name. A standalone aggregate emits its object-specific and pooled flows together.
    for tu in tus.iter_mut() {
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
                && entries.iter().any(|(method, _)| method == usr)
            {
                continue;
            }
            let mut write = flow.clone();
            write.to = format!("writes:{}", flow.to);
            writes.push(write);
        }
        tu.indirect.flows.extend(writes);
    }
    for tu in tus {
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
        for site in &mut tu.indirect.sites {
            if site.kind != SiteKind::Dyn {
                continue;
            }
            let Some((field, via, guard)) = dispatches.get(&(site.owner.usr.as_str(), site.at))
            else {
                continue;
            };
            let Some(entries) = rows.get(field) else {
                continue;
            };
            site.name = Some((*via).clone());
            site.from = vec![Val::Slot(format!("writes:{field}"))];
            for (method, flags) in entries {
                if guard
                    .as_ref()
                    .is_none_or(|(name, value)| !flags.iter().any(|(f, v)| f == name && v != value))
                {
                    site.from.push(Val::Fn {
                        usr: method.clone(),
                        def: None,
                    });
                }
            }
        }
    }
}
