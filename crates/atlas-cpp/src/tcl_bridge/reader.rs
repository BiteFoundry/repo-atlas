use super::Facts;
use crate::parse::{Scope, is_container, is_function, origin, visit_decls};
use crate::tables::{string_value, strip};
use clang::{Entity, EntityKind as K, EvaluationResult, TypeKind};
use std::collections::HashMap;
use std::path::PathBuf;

/// Read the AST of the already parsed unit, keeping facts in repository files.
pub(crate) fn collect(children: &[Entity], scope: &Scope) -> Facts {
    let mut reader = Reader {
        scope,
        configured: !scope.command_registrars.is_empty()
            || scope.app_vars.is_some()
            || scope.messages.is_some(),
        files: HashMap::new(),
        facts: Facts::default(),
    };
    visit_decls(children, scope, |e| {
        if is_function(e.get_kind()) && e.is_definition() && reader.file_ref(&e).is_some() {
            reader.function(e);
        }
    });
    reader.facts
}

pub(super) struct Reader<'a> {
    pub(super) scope: &'a Scope,
    /// the scope names registrars, app variables or messages (C8)
    pub(super) configured: bool,
    files: HashMap<PathBuf, Option<String>>,
    pub(super) facts: Facts,
}

impl Reader<'_> {
    pub(super) fn file_of(&mut self, e: &Entity) -> Option<String> {
        self.file_ref(e).map(str::to_owned)
    }

    fn file_ref(&mut self, e: &Entity) -> Option<&str> {
        let path = e.get_location()?.get_expansion_location().file?.get_path();
        self.files
            .entry(path)
            .or_insert_with_key(|path| self.scope.shown(path))
            .as_deref()
    }

    pub(super) fn target(&mut self, e: Entity) -> Option<String> {
        let callee = origin(e.get_reference()?);
        if !is_function(callee.get_kind()) || callee.get_name()?.starts_with("Tcl_") {
            return None;
        }
        self.file_ref(&callee)?;
        Some(callee.get_usr()?.0)
    }
}

/// `*` matches any run of characters.
pub(super) fn glob(pattern: &[u8], text: &[u8]) -> bool {
    match pattern {
        [] => text.is_empty(),
        [b'*', rest @ ..] => (0..=text.len()).any(|i| glob(rest, &text[i..])),
        [c, rest @ ..] => text.first() == Some(c) && glob(rest, &text[1..]),
    }
}

/// The name with its namespaces and classes: `app::Registry::add`.
pub(super) fn qualified_name(e: Entity) -> String {
    let mut parts = vec![e.get_name().unwrap_or_default()];
    let mut parent = e.get_semantic_parent();
    while let Some(p) = parent {
        if is_container(p.get_kind())
            && let Some(name) = p.get_name()
        {
            parts.push(name);
        }
        parent = p.get_semantic_parent();
    }
    parts.reverse();
    parts.join("::")
}

/// The name of an enum constant or of a constant variable used as a message ID.
pub(super) fn constant_name(e: Entity) -> Option<String> {
    if e.get_kind() != K::DeclRefExpr {
        return None;
    }
    let decl = e.get_reference()?;
    let constant = match decl.get_kind() {
        K::EnumConstantDecl => true,
        K::VarDecl => decl.get_type()?.is_const_qualified(),
        _ => false,
    };
    constant.then(|| decl.get_name()).flatten()
}

pub(super) fn operand(e: Entity) -> Option<Entity> {
    strip(e).get_child(0).map(strip)
}

pub(super) fn var_ref(e: Entity) -> Option<Entity> {
    let e = strip(e);
    if e.get_kind() != K::DeclRefExpr {
        return None;
    }
    let var = e.get_reference()?;
    (var.get_kind() == K::VarDecl).then_some(var)
}

pub(super) fn initializer(var: Entity) -> Option<Entity> {
    var.get_definition()
        .unwrap_or(var)
        .get_children()
        .into_iter()
        .last()
        .map(strip)
}

pub(super) fn member_base(e: Entity) -> Option<Entity> {
    let e = strip(e);
    (e.get_kind() == K::MemberRefExpr)
        .then(|| operand(e))
        .flatten()
}

pub(super) fn expression_tokens(e: Entity) -> Option<Vec<String>> {
    let tokens: Vec<_> = e
        .get_range()?
        .tokenize()
        .iter()
        .map(|t| t.get_spelling())
        .collect();
    (!tokens.is_empty()).then_some(tokens)
}

pub(super) fn handler_ref(e: Entity) -> Option<String> {
    let mut e = strip(e);
    if e.get_kind() == K::UnaryOperator {
        e = operand(e)?;
    }
    if !matches!(e.get_kind(), K::DeclRefExpr | K::MemberRefExpr) {
        return None;
    }
    let handler = origin(e.get_reference()?);
    is_function(handler.get_kind())
        .then(|| handler.get_usr().map(|u| u.0))
        .flatten()
}

pub(super) fn literal_arg(e: Entity) -> Option<String> {
    literal_arg_stripped(strip(e))
}

pub(super) fn literal_arg_stripped(e: Entity) -> Option<String> {
    string_value(&e).or_else(|| {
        let var = var_ref(e)?;
        let pointee = var.get_type()?.get_canonical_type().get_pointee_type()?;
        if !pointee.is_const_qualified() {
            return None;
        }
        string_value(&initializer(var)?)
    })
}

pub(super) fn string_table(var: Entity) -> Option<Vec<Option<String>>> {
    if !matches!(
        var.get_type()?.get_canonical_type().get_kind(),
        TypeKind::ConstantArray | TypeKind::IncompleteArray
    ) {
        return None;
    }
    let init = initializer(var)?;
    (init.get_kind() == K::InitListExpr).then(|| {
        // Keep the slots of nonliteral entries so the index still matches the C array.
        init.get_children()
            .into_iter()
            .map(|e| string_value(&strip(e)))
            .collect()
    })
}

pub(super) fn case_index(e: Entity) -> Option<usize> {
    match e.evaluate()? {
        EvaluationResult::UnsignedInteger(n) => n.try_into().ok(),
        EvaluationResult::SignedInteger(n) => n.try_into().ok(),
        _ => None,
    }
}
