//! C/C++ non-call repository symbol reference collection (C1) and post-preprocessing normalized
//! AST `semHash` (C5). Implemented in Wave 3A Track 3A-1.
//!
//! One walk of a function definition gives both: the types, fields, globals and enumerators of
//! the repository its body names (with whether a field or global is read or written), and a hash
//! of the body's AST that a comment, a layout change or a local's new name leaves alone. The
//! macros a body expands come from the unit's preprocessing record, by line.
use crate::indirect::{binop_kids, unop_kids};
use crate::parse::file_cache::with_file_id;
use crate::parse::{RawRefSymbol, RawRefUse, Scope, childless, origin};
use atlas_model::fx::FxHashMap;
use atlas_model::schema::{
    REF_MAY_WRITE as MAY_WRITE, REF_READ as READ, REF_WRITE as WRITE, RefKind,
};
use clang::{Entity, EntityKind as K, EntityVisitResult, Type, TypeKind};
use sha2::{Digest, Sha256};
use std::cell::LazyCell;
use std::collections::BTreeMap;
use std::fmt::Write as _;

/// An argument passed to a `const T*` or `const T&` parameter; never stored.
const CONST_ARG: u8 = 8;
/// The overloaded operators that read and write the object they are members of.
const UPDATE_OPS: &[&str] = &[
    "operator+=",
    "operator-=",
    "operator*=",
    "operator/=",
    "operator%=",
    "operator&=",
    "operator|=",
    "operator^=",
    "operator<<=",
    "operator>>=",
    "operator++",
    "operator--",
];

/// The references of one translation unit: its symbol table and what finds a symbol again.
pub(crate) struct Refs<'a, 'tu> {
    scope: &'a Scope,
    /// clang file unique ID → relative path (None: outside the repository)
    files: FxHashMap<(u64, u64, u64), Option<String>>,
    /// file unique ID → (line, expansion) of the macros expanded in it, by line
    macros: FxHashMap<(u64, u64, u64), Vec<(u32, Entity<'tu>)>>,
    /// a referenced entity → its place in `symbols` (None: not a repository symbol)
    targets: FxHashMap<Entity<'tu>, Option<u32>>,
    /// cached canonical key (USR or name) for `semHash` reference hashing
    ref_keys: FxHashMap<Entity<'tu>, String>,
    /// what a call of each function called gives its arguments
    passing: FxHashMap<Entity<'tu>, Passing>,
    /// a class or enum → [`type_text`] of the canonical types hashed so far that it, or a pointer
    /// or reference to it, is
    type_texts: FxHashMap<Entity<'tu>, Vec<(Type<'tu>, String)>>,
    by_symbol: FxHashMap<String, u32>,
    buffers: Buffers<'tu>,
    pub(crate) symbols: Vec<RawRefSymbol>,
    pub(crate) op_unknown: usize,
}

/// What the walk of one function fills, kept for the next one's: empty between two walks.
#[derive(Default)]
struct Buffers<'tu> {
    /// the nodes to visit, the next one last; None closes the node opened before it. The access
    /// is what a node's place in its parent gives; the flag: inside the body's braces
    stack: Vec<Option<(Entity<'tu>, u8, bool)>>,
    /// the children of the node visited
    kids: Vec<Entity<'tu>>,
    /// the access of those of `kids` that do not get the node's common one
    given: Vec<(Entity<'tu>, u8)>,
    /// parameters and locals by the order they are declared in, so a new name changes nothing
    locals: FxHashMap<Entity<'tu>, u32>,
    /// the lines the body's nodes start on
    lines: Vec<u32>,
}

/// First 16 lowercase hex digits of a SHA-256, as `atlas_model::hash::body_hash` writes them.
fn hex16(h: Sha256) -> String {
    h.finalize()
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A canonical type as text. An unnamed type's text has where it is written, by absolute path.
fn type_text(t: Type) -> String {
    let s = t.get_canonical_type().get_display_name();
    match s.find(" at ") {
        Some(i) if s.contains('(') => s[..i].to_string(),
        _ => s,
    }
}

/// `ns::Class::name`: the name with its named namespaces, classes and enum.
fn qualified(e: &Entity) -> String {
    let mut parts = vec![e.get_name().unwrap_or_default()];
    let mut p = e.get_semantic_parent();
    while let Some(x) = p {
        let named = matches!(
            x.get_kind(),
            K::Namespace
                | K::ClassDecl
                | K::StructDecl
                | K::UnionDecl
                | K::EnumDecl
                | K::ClassTemplate
                | K::ClassTemplatePartialSpecialization
        );
        if named
            && !x.is_anonymous()
            && let Some(n) = x.get_name()
        {
            parts.push(n);
        }
        p = x.get_semantic_parent();
    }
    parts.reverse();
    parts.join("::")
}

fn is_record(k: K) -> bool {
    matches!(
        k,
        K::StructDecl
            | K::ClassDecl
            | K::UnionDecl
            | K::ClassTemplate
            | K::ClassTemplatePartialSpecialization
    )
}

/// What kind of repository symbol a referenced entity is, if any.
fn kind_of(t: &Entity) -> Option<RefKind> {
    match t.get_kind() {
        K::EnumDecl | K::TypedefDecl | K::TypeAliasDecl => Some(RefKind::Type),
        k if is_record(k) => Some(RefKind::Type),
        K::FieldDecl => Some(RefKind::Field),
        K::EnumConstantDecl => Some(RefKind::Enumerator),
        // a static data member, or a variable of a file or a namespace; not a local
        K::VarDecl => match t.get_semantic_parent().map(|p| p.get_kind()) {
            Some(k) if is_record(k) => Some(RefKind::Field),
            // a newer libclang's translation unit is a kind the clang crate does not know
            Some(
                K::TranslationUnit
                | K::NotImplemented
                | K::Namespace
                | K::LinkageSpec
                | K::UnexposedDecl,
            ) => Some(RefKind::Global),
            _ => None,
        },
        _ => None,
    }
}

/// What a change of the symbol's declaration changes: its type, value or layout.
fn sig_of(t: &Entity, kind: RefKind) -> String {
    let ty = || t.get_type().map(type_text).unwrap_or_default();
    match kind {
        RefKind::Enumerator => t
            .get_enum_constant_value()
            .map(|(v, _)| v.to_string())
            .unwrap_or_default(),
        RefKind::Type if is_record(t.get_kind()) => {
            let mut h = Sha256::new();
            for f in t.get_children() {
                if f.get_kind() == K::FieldDecl {
                    h.update(format!("{}:{};", f.get_name().unwrap_or_default(), {
                        f.get_type().map(type_text).unwrap_or_default()
                    }));
                }
            }
            format!("{}{{{}}}", ty(), hex16(h))
        }
        RefKind::Type => match t.get_typedef_underlying_type() {
            Some(u) => type_text(u),
            None => ty(),
        },
        _ => ty(),
    }
}

/// The access an argument gets from a parameter of type `t`: `T&` or `T*` may write it,
/// `const T&` or `const T*` only reads it; 0 for the others.
fn param_access(t: Type) -> u8 {
    let t = t.get_canonical_type();
    if !matches!(t.get_kind(), TypeKind::LValueReference | TypeKind::Pointer) {
        return 0;
    }
    match t.get_pointee_type() {
        Some(p) if p.is_const_qualified() => READ | CONST_ARG,
        Some(_) => MAY_WRITE,
        None => 0,
    }
}

/// Whether an object of type `t` cannot be written: a const type, or an array of const elements.
fn is_const_type(mut t: Type) -> bool {
    // libclang keeps the const of `const int m[2][3]` on the array, not on its elements
    t = t.get_canonical_type();
    while !t.is_const_qualified() {
        match t.get_element_type() {
            Some(e) => t = e.get_canonical_type(),
            None => return false,
        }
    }
    true
}

/// Whether `t` is a pointer to what cannot be written through it: the type of `&k` for a const `k`.
fn is_const_pointee(t: Type) -> bool {
    let t = t.get_canonical_type();
    t.get_kind() == TypeKind::Pointer && t.get_pointee_type().is_some_and(is_const_type)
}

/// What a call of one function gives its arguments.
struct Passing {
    /// a method: an operator written as one takes its object as the first argument
    method: bool,
    /// the access that object gets: `=` writes it, `+=` and the like read and write it
    object: u8,
    /// the access of the argument for each parameter ([`param_access`])
    params: Box<[u8]>,
}

impl Passing {
    fn of(callee: &Entity) -> Self {
        let method = callee.get_kind() == K::Method;
        let object = match callee.get_name().as_deref() {
            _ if !method => 0,
            Some("operator=") => WRITE,
            Some(op) if UPDATE_OPS.contains(&op) => READ | WRITE,
            _ => 0,
        };
        let params = (callee.get_type().and_then(|t| t.get_argument_types()))
            .unwrap_or_default()
            .into_iter()
            .map(param_access)
            .collect();
        Self {
            method,
            object,
            params,
        }
    }
}

impl<'a, 'tu> Refs<'a, 'tu> {
    /// `macros`: the expansions written in repository files, with the file ID and line of each.
    pub(crate) fn new(
        scope: &'a Scope,
        expansions: Vec<((u64, u64, u64), u32, Entity<'tu>)>,
    ) -> Self {
        let mut macros: FxHashMap<(u64, u64, u64), Vec<(u32, Entity<'tu>)>> = FxHashMap::default();
        for (file, line, e) in expansions {
            macros.entry(file).or_default().push((line, e));
        }
        for list in macros.values_mut() {
            list.sort_by_key(|(line, _)| *line);
        }
        Self {
            scope,
            files: FxHashMap::default(),
            macros,
            targets: FxHashMap::default(),
            ref_keys: FxHashMap::default(),
            passing: FxHashMap::default(),
            type_texts: FxHashMap::default(),
            by_symbol: FxHashMap::default(),
            buffers: Buffers::default(),
            symbols: Vec::new(),
            op_unknown: 0,
        }
    }

    /// Where `e` is written, when in a repository file: the relative path and the line.
    fn place(&mut self, e: &Entity) -> Option<(String, u32)> {
        let loc = e.get_location()?.get_expansion_location();
        let file = loc.file?;
        let shown = self
            .files
            .entry(file.get_id())
            .or_insert_with(|| self.scope.relative(&file.get_path()))
            .clone()?;
        Some((shown, loc.line))
    }

    fn intern(&mut self, s: RawRefSymbol) -> u32 {
        if let Some(&i) = self.by_symbol.get(&s.symbol) {
            return i;
        }
        let i = self.symbols.len() as u32;
        self.by_symbol.insert(s.symbol.clone(), i);
        self.symbols.push(s);
        i
    }

    /// The symbol of the entity a reference names (or of the macro an expansion expands).
    fn symbol(&mut self, raw: Entity<'tu>) -> Option<(u32, RefKind)> {
        let found = match self.targets.get(&raw) {
            Some(found) => *found,
            None => {
                let found = self.resolve(raw);
                self.targets.insert(raw, found);
                found
            }
        };
        found.map(|i| (i, self.symbols[i as usize].kind))
    }

    fn resolve(&mut self, raw: Entity<'tu>) -> Option<u32> {
        if raw.get_kind() == K::MacroDefinition {
            let (file, line) = self.place(&raw)?;
            let name = raw.get_name()?;
            let r = raw.get_range()?;
            let (a, b) = (
                r.get_start().get_file_location(),
                r.get_end().get_file_location(),
            );
            let sig = with_file_id(a.file?, |bytes| {
                let text = bytes.get(a.offset as usize..b.offset as usize)?;
                Some(hex16(Sha256::new_with_prefix(text)))
            })
            .unwrap_or_default();
            return Some(self.intern(RawRefSymbol {
                symbol: format!("macro:{file}:{line}:{name}"),
                name,
                kind: RefKind::Macro,
                file,
                line,
                sig,
            }));
        }
        let t = origin(raw);
        let kind = kind_of(&t)?;
        // one declaration for every unit: a type's definition, a variable's first declaration
        let t = match kind {
            RefKind::Type => t.get_definition().unwrap_or(t),
            _ => t.get_canonical_entity(),
        };
        let (file, line) = self.place(&t)?;
        let name = qualified(&t);
        let symbol = match t.get_usr() {
            Some(u) => u.0,
            None => format!("{}:{file}:{line}:{name}", kind.as_str()),
        };
        let sig = sig_of(&t, kind);
        Some(self.intern(RawRefSymbol {
            symbol,
            name,
            kind,
            file,
            line,
            sig,
        }))
    }

    /// Adds to `given` the access each argument of a call gets from the parameter it is passed to.
    fn argument_access(&mut self, call: &Entity<'tu>, given: &mut Vec<(Entity<'tu>, u8)>) {
        let Some(callee) = call.get_reference() else {
            return;
        };
        let p = (self.passing.entry(callee)).or_insert_with(|| Passing::of(&callee));
        if p.object == 0 && p.params.iter().all(|&a| a == 0) {
            return;
        }
        let Some(args) = call.get_arguments() else {
            return;
        };
        let member = p.method && args.len() == p.params.len() + 1;
        if member && p.object != 0 {
            given.push((args[0], p.object));
        }
        let passed = args.into_iter().skip(usize::from(member)).zip(&p.params);
        given.extend(passed.filter(|(_, a)| **a != 0).map(|(e, &a)| (e, a)));
    }

    /// Cached canonical hash key (USR or name) for a non-local referenced entity.
    fn ref_key(&mut self, raw: Entity<'tu>) -> &str {
        self.ref_keys.entry(raw).or_insert_with(|| {
            let t = origin(raw);
            let parameter = matches!(
                t.get_kind(),
                K::TemplateTypeParameter
                    | K::NonTypeTemplateParameter
                    | K::TemplateTemplateParameter
            );
            match t.get_usr().filter(|u| !parameter && !u.0.is_empty()) {
                Some(u) => u.0,
                None => t.get_name().unwrap_or_default(),
            }
        })
    }

    /// The references, the semantic hash and the active line count of the function definition
    /// `e`, which is written from line `first` to line `last` of its file. The active lines are
    /// those a node of the compiled body starts on: none of an inactive `#if` branch.
    pub(crate) fn function(
        &mut self,
        e: Entity<'tu>,
        first: u32,
        last: u32,
    ) -> (Vec<RawRefUse>, String, u32) {
        let mut uses: BTreeMap<(u32, u32), u8> = BTreeMap::new();
        let mut hash = Sha256::new();
        let mut buffers = std::mem::take(&mut self.buffers);
        let Buffers {
            stack,
            kids,
            given,
            locals,
            lines,
        } = &mut buffers;
        children_into(e, kids);
        stack.extend(kids.drain(..).rev().map(|c| Some((c, READ, false))));
        while let Some(next) = stack.pop() {
            let Some((n, access, in_body)) = next else {
                hash.update(b")\0");
                continue;
            };
            let k = n.get_kind();
            // read once, and only for a node of the body or a reference
            let at = LazyCell::new(|| Some(n.get_location()?.get_expansion_location().line));
            // a constructor's member initializers are outside the braces: an empty body has 0 lines
            if in_body
                && k != K::CompoundStmt
                && let Some(line) = *at
                && lines.last() != Some(&line)
            {
                lines.push(line);
            }
            hash.update(b"(");
            hash.update((k as i32).to_le_bytes());
            hash.update([0]);
            stack.push(None);
            if !childless(k) {
                children_into(n, kids);
            }
            let rest = self.child_access(n, k, access, (kids, given), &mut hash, locals);
            if let Some(t) = reference_target(n, k)
                && let Some((sym, access)) = self.record_reference(t, k, access, locals, &mut hash)
            {
                *uses.entry((sym, at.unwrap_or(first))).or_default() |= access;
            }
            let in_body = in_body || k == K::CompoundStmt;
            stack.extend(kids.drain(..).rev().map(|c| {
                let access = given.iter().find(|(g, _)| *g == c).map_or(rest, |g| g.1);
                Some((c, access, in_body))
            }));
            given.clear();
        }
        lines.sort_unstable();
        lines.dedup();
        let active_lines = lines.len() as u32;
        lines.clear();
        locals.clear();
        self.buffers = buffers;
        self.macro_uses(e, first, last, &mut uses);
        let uses = uses
            .into_iter()
            .map(|((sym, line), access)| RawRefUse { sym, access, line })
            .collect();
        (uses, hex16(hash), active_lines)
    }

    fn macro_uses(
        &mut self,
        e: Entity<'tu>,
        first: u32,
        last: u32,
        uses: &mut BTreeMap<(u32, u32), u8>,
    ) {
        let file = e
            .get_location()
            .and_then(|l| l.get_expansion_location().file)
            .map(|f| f.get_id());
        let Some(file) = file else { return };
        let Some(list) = self.macros.get(&file) else {
            return;
        };
        let from = list.partition_point(|(line, _)| *line < first);
        let to = list.partition_point(|(line, _)| *line <= last);
        for i in from..to {
            let (line, expansion) = self.macros[&file][i];
            if let Some(definition) = expansion.get_reference()
                && let Some((sym, _)) = self.symbol(definition)
            {
                uses.entry((sym, line)).or_default();
            }
        }
    }

    /// Hashes what node `n` is and fills `given` with the access of some of its children `kids`;
    /// the access of the others.
    fn child_access(
        &mut self,
        n: Entity<'tu>,
        k: K,
        access: u8,
        (kids, given): (&[Entity<'tu>], &mut Vec<(Entity<'tu>, u8)>),
        hash: &mut Sha256,
        locals: &mut FxHashMap<Entity<'tu>, u32>,
    ) -> u8 {
        let mut rest = READ;
        match k {
            K::VarDecl | K::ParmDecl => {
                let ordinal = locals.len() as u32;
                locals.insert(n, ordinal);
                self.hash_type(n, hash);
            }
            K::ParenExpr | K::UnexposedExpr => rest = access,
            // `const_cast<int*>(&k)` may write what a const parameter would not
            K::ConstCastExpr => {
                self.hash_value(n, k, hash);
                rest = access & !CONST_ARG;
            }
            K::ArraySubscriptExpr => given.extend(kids.first().map(|b| (*b, access))),
            K::MemberRefExpr if access & !CONST_ARG != READ => {
                // Writing `s.field = x` also mutates value struct `s`; `p->field = x` only reads `p`.
                if let Some(&base) = kids.first()
                    && !base
                        .get_type()
                        .is_some_and(|t| t.get_canonical_type().get_kind() == TypeKind::Pointer)
                {
                    given.push((base, access & !CONST_ARG));
                }
            }
            K::BinaryOperator | K::CompoundAssignOperator | K::UnaryOperator => {
                let target = self.operator_access(n, k, access, kids, hash);
                given.extend(kids.first().map(|lhs| (*lhs, target)));
            }
            K::CallExpr => self.argument_access(&n, given),
            _ => self.hash_value(n, k, hash),
        }
        rest
    }

    fn operator_access(
        &mut self,
        n: Entity<'tu>,
        k: K,
        access: u8,
        kids: &[Entity<'tu>],
        hash: &mut Sha256,
    ) -> u8 {
        let op = if k == K::UnaryOperator {
            unop_kids(&n, kids)
        } else {
            binop_kids(&n, kids)
        };
        let target = match (k, op.as_deref()) {
            (K::CompoundAssignOperator, _) => READ | WRITE,
            (K::BinaryOperator, Some("=")) => WRITE,
            (K::UnaryOperator, Some("++" | "--")) => READ | WRITE,
            (K::UnaryOperator, Some("&")) => {
                if access & CONST_ARG != 0 || n.get_type().is_some_and(is_const_pointee) {
                    READ
                } else {
                    MAY_WRITE
                }
            }
            (K::BinaryOperator | K::UnaryOperator, None) => {
                self.op_unknown += 1;
                READ
            }
            _ => READ,
        };
        hash.update(op.as_deref().unwrap_or("?").as_bytes());
        hash.update([0]);
        target
    }

    fn record_reference(
        &mut self,
        t: Entity<'tu>,
        k: K,
        access: u8,
        locals: &mut FxHashMap<Entity<'tu>, u32>,
        hash: &mut Sha256,
    ) -> Option<(u32, u8)> {
        let local = locals.get(&t).copied().or_else(|| {
            (matches!(t.get_kind(), K::VarDecl | K::ParmDecl) && kind_of(&t).is_none()).then(|| {
                let ordinal = locals.len() as u32;
                locals.insert(t, ordinal);
                ordinal
            })
        });
        if let Some(ordinal) = local {
            hash.update(b"L");
            hash.update(ordinal.to_le_bytes());
            hash.update([0]);
            return None;
        }
        let key = self.ref_key(t);
        hash.update(key.as_bytes());
        hash.update([0]);
        let named = matches!(
            k,
            K::TypeRef | K::TemplateRef | K::MemberRef | K::MemberRefExpr | K::DeclRefExpr
        );
        if !named {
            return None;
        }
        let (sym, kind) = self.symbol(t)?;
        Some((sym, symbol_access(kind, k, t, access)))
    }
}

/// Adds the children of `e` to `out`, in libclang's order.
fn children_into<'tu>(e: Entity<'tu>, out: &mut Vec<Entity<'tu>>) {
    e.visit_children(|c, _| {
        out.push(c);
        EntityVisitResult::Continue
    });
}

/// Text hashed as it is written, without a `String` of it.
struct HashText<'a>(&'a mut Sha256);

impl std::fmt::Write for HashText<'_> {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        self.0.update(s.as_bytes());
        Ok(())
    }
}

impl<'tu> Refs<'_, 'tu> {
    /// Hashes the text of `n`'s type.
    fn hash_type(&mut self, n: Entity<'tu>, hash: &mut Sha256) {
        let Some(t) = n.get_type().map(|t| t.get_canonical_type()) else {
            return;
        };
        let mut base = t;
        // not of an undeduced `auto`, whose pointee is itself
        while matches!(
            base.get_kind(),
            TypeKind::Pointer | TypeKind::LValueReference | TypeKind::RValueReference
        ) && let Some(pointee) = base.get_pointee_type()
        {
            base = pointee;
        }
        if let Some(d) = base.get_declaration() {
            let texts = self.type_texts.entry(d).or_default();
            let i = texts.iter().position(|(seen, _)| *seen == t);
            let i = i.unwrap_or_else(|| {
                texts.push((t, type_text(t)));
                texts.len() - 1
            });
            hash.update(texts[i].1.as_bytes());
        } else {
            hash.update(type_text(t).as_bytes());
        }
        hash.update([0]);
    }

    fn hash_value(&mut self, n: Entity<'tu>, k: K, hash: &mut Sha256) {
        match k {
            K::IntegerLiteral
            | K::FloatingLiteral
            | K::CharacterLiteral
            | K::BoolLiteralExpr
            | K::UnaryExpr => match n.evaluate() {
                Some(v) if v != clang::EvaluationResult::Unexposed => {
                    let _ = write!(HashText(hash), "{v:?}");
                    hash.update([0]);
                }
                _ => self.hash_type(n, hash),
            },
            K::StringLiteral => {
                if let Some(s) = n.get_display_name() {
                    hash.update(s.as_bytes());
                    hash.update([0]);
                }
            }
            K::CStyleCastExpr
            | K::StaticCastExpr
            | K::DynamicCastExpr
            | K::ReinterpretCastExpr
            | K::ConstCastExpr
            | K::FunctionalCastExpr => self.hash_type(n, hash),
            _ => {}
        }
    }
}

fn reference_target(n: Entity, k: K) -> Option<Entity> {
    let ref_bearing = matches!(
        k,
        K::TypeRef
            | K::TemplateRef
            | K::MemberRef
            | K::MemberRefExpr
            | K::DeclRefExpr
            | K::CallExpr
            | K::OverloadedDeclRef
            | K::UnexposedExpr
    );
    ref_bearing.then(|| n.get_reference()).flatten()
}

fn symbol_access(kind: RefKind, k: K, t: Entity, access: u8) -> u8 {
    let access = access & !CONST_ARG;
    match kind {
        RefKind::Field | RefKind::Global if k == K::MemberRef => WRITE,
        // a const object is not written by its address or a by-value pass
        RefKind::Field | RefKind::Global
            if access & (WRITE | MAY_WRITE) != 0
                && origin(t).get_type().is_some_and(is_const_type) =>
        {
            READ
        }
        RefKind::Field | RefKind::Global => access,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::{MAY_WRITE, READ, WRITE};

    /// The access `func` makes to each global it names, by name.
    fn access(source: &str, func: &str) -> Vec<(String, u8)> {
        let (tu, _) = crate::indirect::tests::resolved_graph("refs-const-arg", source);
        let d = tu.defs.iter().find(|d| d.name == func).expect("function");
        let mut out: Vec<(String, u8)> = (d.refs.iter())
            .map(|u| (tu.ref_symbols[u.sym as usize].name.clone(), u.access))
            .filter(|(n, _)| n.starts_with("g_") || n.starts_with('s'))
            .collect();
        out.sort();
        out
    }

    #[test]
    fn a_const_parameter_only_reads_its_argument() {
        let src = "int g_tpl, g_tpl_w, g_op, g_def, g_var, g_cref, g_cptr, g_mut;
struct S {
  bool operator==(const int* p) const { return p != nullptr; }
  S& operator+=(const S&) { return *this; }
};
S s1, s2;
template <class T> void put(T* p) { (void)p; }
void def(const int* p, const int* q = nullptr) { (void)p; (void)q; }
void var(const int* p, ...) { (void)p; }
void cref(const int& r) { (void)r; }
void cptr(const int* p) { (void)p; }
void mut(int* p) { (void)p; }
void f() {
  put<const int>(&g_tpl);
  put(&g_tpl_w);
  S s;
  (void)(s == &g_op);
  def(&g_def);
  var(&g_var, 1, 2);
  cref(g_cref);
  cptr(&g_cptr);
  mut(&g_mut);
  s1 += s2;
}
";
        let got = access(src, "f");
        let want = [
            ("g_cptr", READ),
            ("g_cref", READ),
            ("g_def", READ),
            ("g_mut", MAY_WRITE),
            ("g_op", READ),
            ("g_tpl", READ),
            ("g_tpl_w", MAY_WRITE),
            ("g_var", READ),
            ("s1", READ | WRITE),
            ("s2", READ),
        ];
        let want: Vec<(String, u8)> = want.iter().map(|(n, a)| (n.to_string(), *a)).collect();
        assert_eq!(got, want);
    }
}
