//! Forward calls through compiler-generated impls and their local helper bodies.
use super::mir_base::{CalleePath, matches_path, path_base, qualified};
use super::*;

use std::collections::BTreeSet;

type Target = (usize, usize);
type Call<'a> = &'a MirCall<'a>;

fn calls<'a, H>(body: &'a ParsedMirFn<H>) -> impl Iterator<Item = Call<'a>> {
    body.blocks
        .values()
        .filter_map(|block| Some(block.assigned_call()?.1))
}

#[derive(Default)]
pub(crate) struct Evidence {
    pub(crate) derives: HashMap<(usize, Pos), bool>,
    pub(crate) serde_callbacks: HashMap<usize, bool>,
}

impl Evidence {
    pub(super) fn extend(&mut self, other: Self) {
        self.derives.extend(other.derives);
        for (def, serialize) in other.serde_callbacks {
            self.mark_serde(def, serialize);
        }
    }

    fn mark_serde(&mut self, def: usize, serialize: bool) {
        self.serde_callbacks
            .entry(def)
            .and_modify(|old| *old |= serialize)
            .or_insert(serialize);
    }

    pub(super) fn record_derive(
        &mut self,
        ctx: &Ctx,
        from: usize,
        block: &MirBasicBlock,
        method: &str,
        linked: bool,
    ) {
        if let Some(at) = named_call_in_span(ctx, from, block, method) {
            self.derives
                .entry((from, at))
                .and_modify(|old| *old |= linked)
                .or_insert(linked);
        }
    }
}

/// The printed prefix common to a serde derive and its visitor and adapter impls.
pub(super) fn serde_helper(head: &str) -> Option<(&str, &str)> {
    let (owner, _) = head.split_once("_::<impl at ")?;
    let suffix = &head[owner.len()..];
    let (root, nested) = suffix.split_once(">::")?;
    let (method, _) = nested.split_once("::")?;
    matches!(method, "serialize" | "deserialize")
        .then_some((root.strip_prefix("_::<impl at ")?, method))
}

struct Body<'a> {
    owner: Target,
    path: String,
    ty: &'a str,
    trait_: &'a str,
    arity: usize,
    calls: Vec<Call<'a>>,
}

fn result_value(ty: &str) -> Option<&str> {
    let (path, args) = parse_mir_type_base_and_args(ty)?;
    (path.segments.last()?.as_str() == "Result")
        .then(|| args.first().copied())
        .flatten()
}

fn receiver(ty: &str) -> &str {
    ty.trim_start_matches('&').trim_start_matches("mut ")
}

fn body_trait<'a>(
    index: &'a DropIndex,
    owner: Target,
    span: &ImplSpan,
    method: &str,
) -> Option<&'a str> {
    let ctx = index.ctx;
    let doc = find_doc_for_mir_file(ctx, &index.docs_by_path, owner.0, owner.1, &span.file)?;
    let start = mir_pos_to_scip(ctx, doc, span.start_line, span.start_col);
    let end = mir_pos_to_scip(ctx, doc, span.end_line, span.end_col);
    let written = ctx
        .line(doc, start.line)?
        .get(start.col as usize..end.col as usize)?;
    let trait_ = crate::trait_name(written.trim());
    (start.line == end.line
        && (crate::STD_DERIVE_TRAITS.contains(&trait_)
            || matches!(
                (trait_, method),
                ("Serialize", "serialize") | ("Deserialize", "deserialize")
            )))
    .then_some(trait_)
}

#[derive(Default)]
pub(super) struct Bodies<'a> {
    values: Vec<Body<'a>>,
    by_call: HashMap<(&'a str, &'a str), HashMap<String, Vec<usize>>>,
}

impl<'a> Bodies<'a> {
    pub(super) fn add(
        &mut self,
        index: &'a DropIndex,
        owner: Target,
        roots: &'a [ParsedMirFn],
        nested: &'a [ParsedMirFn<super::mir_base::NestedBody>],
    ) {
        let mut helpers = HashMap::<_, Vec<_>>::new();
        for body in nested {
            if let super::mir_base::NestedBody::Generated(span, method) = &body.header {
                helpers
                    .entry((span, method.as_str()))
                    .or_default()
                    .extend(calls(body));
            }
        }
        for root in roots.iter().filter(|root| root.lexical_caller.is_none()) {
            let MirFnHeader::ImplMethod {
                module_prefix,
                impl_span,
                method,
            } = &root.header
            else {
                continue;
            };
            let Some(trait_) = body_trait(index, owner, impl_span, method) else {
                continue;
            };
            let ty = match method.as_str() {
                "deserialize" => root.return_ty.as_deref().and_then(result_value),
                "default" => root.return_ty.as_deref(),
                _ => root.params.first().map(|(_, ty)| receiver(ty)),
            };
            let Some((ty, path)) = ty.and_then(|ty| Some((ty, path_base(ty)?))) else {
                continue;
            };
            let krate = index.ctx.ws.packages[owner.0].targets[owner.1]
                .name
                .replace('-', "_");
            let mut body_calls: Vec<_> = calls(root).collect();
            if module_prefix.last().is_some_and(|part| part == "_") {
                body_calls.extend(
                    helpers
                        .remove(&(impl_span, method.as_str()))
                        .into_iter()
                        .flatten(),
                );
            }
            body_calls.sort_unstable_by_key(|c| (c.callee, c.args.len()));
            body_calls.dedup_by_key(|c| (c.callee, c.args.len()));
            self.by_call
                .entry((trait_, method))
                .or_default()
                .entry(path.rsplit("::").next().unwrap().into())
                .or_default()
                .push(self.values.len());
            self.values.push(Body {
                owner,
                path: format!("{krate}::{path}"),
                ty,
                trait_,
                arity: root.params.len(),
                calls: body_calls,
            });
        }
    }

    fn matching(&self, index: &DropIndex, target: Target, call: Dispatch<'_>) -> Option<usize> {
        let names = self.by_call.get(&(call.trait_, call.method))?;
        let path = path_base(receiver(call.ty))?;
        let leaf = path.rsplit("::").next()?;
        let mut found = names.get(leaf)?.iter().copied().filter(|&id| {
            let body = &self.values[id];
            let same_crate = body.path.split("::").next() == path.split("::").next();
            // A public re-export can omit the defining module in an external call.
            (target == body.owner || same_crate && index.impl_visible(target, body.owner))
                && body.arity == call.arity
                && matches_path(&body.path, &path)
        });
        let first = found.next()?;
        found.next().is_none().then_some(first)
    }

    pub(super) fn mark_callbacks(
        &self,
        target: Target,
        mut resolve: impl FnMut(CalleePath<'_>, usize) -> Option<usize>,
        evidence: &mut Evidence,
    ) {
        for body in self.values.iter().filter(|body| {
            body.owner == target && matches!(body.trait_, "Serialize" | "Deserialize")
        }) {
            for &call in &body.calls {
                if let Some(def) = resolve(call.into(), call.args.len()) {
                    evidence.mark_serde(def, body.trait_ == "Serialize");
                }
            }
        }
    }

    pub(super) fn trace<'c>(
        &self,
        index: &DropIndex,
        target: Target,
        operand: &MirCall<'c>,
        mut resolve: impl FnMut(Target, CalleePath<'_>, usize) -> Option<usize>,
    ) -> Option<Trace<'c>> {
        let call = dispatch(operand)?;
        let root = self.matching(index, target, call);
        if root.is_none() && call.via.is_empty() {
            return None;
        }
        let mut pending = vec![(target, call, root)];
        let mut visited = HashSet::new();
        let mut reached = BTreeSet::new();
        let mut generated = false;
        while let Some((target, call, body_id)) = pending.pop() {
            if let Some(id) = body_id {
                generated = true;
                if !visited.insert((id, call.ty)) {
                    continue;
                }
                let body = &self.values[id];
                let (_, formal) = parse_mir_type_base_and_args(body.ty)?;
                let (_, actual) = parse_mir_type_base_and_args(receiver(call.ty))?;
                for &operand in &body.calls {
                    if let Some(to) = resolve(body.owner, operand.into(), operand.args.len()) {
                        reached.insert(to);
                    } else if let Some(child) = dispatch(operand) {
                        let ty = formal
                            .iter()
                            .position(|param| *param == child.ty)
                            .and_then(|i| actual.get(i))
                            .copied()
                            .unwrap_or(child.ty);
                        let child = Dispatch { ty, ..child };
                        pending.push((body.owner, child, self.matching(index, body.owner, child)));
                    }
                }
            } else if let Some(to) =
                resolve(target, CalleePath::printed(&call.callee()), call.arity)
            {
                reached.insert(to);
            } else {
                for ty in forwarded_types(call) {
                    let child = Dispatch { ty, ..call };
                    pending.push((target, child, self.matching(index, target, child)));
                }
            }
        }
        finish_trace(call, generated, reached)
    }
}

fn finish_trace<'a>(
    call: Dispatch<'a>,
    generated: bool,
    reached: BTreeSet<usize>,
) -> Option<Trace<'a>> {
    // Direct trait calls to manual impls belong to the ordinary MIR resolver.
    if !generated && (call.via.is_empty() || reached.is_empty()) {
        return None;
    }
    let path = path_base(receiver(call.ty));
    let ty = path
        .as_deref()
        .and_then(|path| path.rsplit("::").next())
        .unwrap_or(call.ty);
    let via = if !call.via.is_empty() {
        format!("{}({}) {ty}", call.via, call.trait_)
    } else if matches!(call.trait_, "Serialize" | "Deserialize") {
        format!("serde({}) {ty}", call.trait_)
    } else {
        format!("derive({}) {ty}", call.trait_)
    };
    Some(Trace {
        reached,
        via,
        derive: (call.via.is_empty() && !matches!(call.trait_, "Serialize" | "Deserialize"))
            .then_some(call.method),
    })
}

pub(super) struct Trace<'a> {
    pub(super) reached: BTreeSet<usize>,
    pub(super) via: String,
    pub(super) derive: Option<&'a str>,
}

#[derive(Clone, Copy)]
struct Dispatch<'a> {
    ty: &'a str,
    trait_: &'a str,
    method: &'a str,
    arity: usize,
    via: &'a str,
}

impl Dispatch<'_> {
    fn callee(self) -> String {
        let trait_ = match self.trait_ {
            "Serialize" | "Deserialize" => format!(
                "serde_core::{}::{}",
                if self.trait_ == "Serialize" {
                    "ser"
                } else {
                    "de"
                },
                self.trait_
            ),
            name => name.to_owned(),
        };
        format!("<{} as {trait_}>::{}", self.ty, self.method)
    }
}

fn dispatch<'a>(operand: &MirCall<'a>) -> Option<Dispatch<'a>> {
    let base = operand.base;
    let args = operand.generics.as_deref();
    let arity = operand.args.len();
    let (owner, method) = split_last_mir_segment(base)?;
    let mut args = args
        .into_iter()
        .flatten()
        .copied()
        .filter(|a| !a.starts_with('\''));
    if let Some((ty, path)) = qualified(owner) {
        return qualified_dispatch(ty, path, method, arity, args.next());
    }
    // Workspace MIR names these external calls and their instantiated type arguments.
    // Their library bodies are outside the workspace dump.
    if std_path(owner) {
        return default_dispatch(owner, method, args.next());
    }
    if !matches!(
        owner.split("::").next()?,
        "serde_json"
            | "toml"
            | "serde_yaml"
            | "serde_yaml_ng"
            | "ron"
            | "json5"
            | "serde_urlencoded"
            | "serde_qs"
            | "serde_cbor"
            | "rmp_serde"
            | "postcard"
            | "bincode"
            | "ciborium"
    ) {
        return None;
    }
    match method {
        "from_str" | "from_slice" | "from_value" | "from_bytes" => {
            Some(serde_dispatch(args.next()?, false, "serde"))
        }
        "from_reader" => Some(serde_dispatch(args.next_back()?, false, "serde")),
        "to_string" | "to_string_pretty" | "to_value" | "to_vec" | "to_vec_pretty" => {
            Some(serde_dispatch(args.next()?, true, "serde"))
        }
        "to_writer" | "to_writer_pretty" => Some(serde_dispatch(args.nth(1)?, true, "serde")),
        _ => None,
    }
}

fn default_dispatch<'a>(
    owner: &'a str,
    method: &'a str,
    first: Option<&'a str>,
) -> Option<Dispatch<'a>> {
    let default = |ty, via| Dispatch {
        ty,
        trait_: "Default",
        method: "default",
        arity: 0,
        via,
    };
    if owner.ends_with("::mem") && method == "take" {
        return Some(default(first?, method));
    }
    let (owner, args) = strip_mir_turbofish(owner);
    let mut args = args?.into_iter().filter(|a| !a.starts_with('\''));
    match (owner.split_once("::")?.1, method) {
        ("option::Option" | "result::Result", "unwrap_or_default") => {
            Some(default(args.next()?, method))
        }
        (
            "collections::hash_map::Entry"
            | "collections::btree_map::Entry"
            | "collections::btree::map::entry::Entry",
            "or_default",
        ) => Some(default(args.nth(1)?, method)),
        _ => None,
    }
}

fn serde_dispatch<'a>(ty: &'a str, serialize: bool, via: &'a str) -> Dispatch<'a> {
    Dispatch {
        ty,
        trait_: if serialize {
            "Serialize"
        } else {
            "Deserialize"
        },
        method: if serialize {
            "serialize"
        } else {
            "deserialize"
        },
        arity: if serialize { 2 } else { 1 },
        via,
    }
}

fn qualified_dispatch<'a>(
    ty: &'a str,
    path: &'a str,
    method: &'a str,
    arity: usize,
    first: Option<&'a str>,
) -> Option<Dispatch<'a>> {
    let name = crate::trait_name(path);
    if crate::STD_DERIVE_TRAITS.contains(&name) && std_path(path)
        || matches!(name, "Serialize" | "Deserialize") && serde_path(path)
    {
        return Some(Dispatch {
            ty,
            trait_: name,
            method,
            arity,
            via: "",
        });
    }
    if serde_path(path)
        || matches!(
            name,
            "SerializeStruct"
                | "SerializeTuple"
                | "SerializeStructVariant"
                | "SerializeTupleVariant"
        ) && path.contains("::_serde::")
    {
        let serialize = match (name, method) {
            ("SeqAccess", "next_element")
            | ("MapAccess", "next_value" | "next_key")
            | ("VariantAccess", "newtype_variant") => false,
            ("SerializeStruct" | "SerializeStructVariant", "serialize_field")
            | (
                "SerializeTuple" | "SerializeTupleVariant",
                "serialize_element" | "serialize_field",
            )
            | (
                "Serializer",
                "serialize_some" | "serialize_newtype_struct" | "serialize_newtype_variant",
            ) => true,
            _ => return None,
        };
        return Some(serde_dispatch(first?, serialize, "serde"));
    }
    None
}

fn std_path(path: &str) -> bool {
    matches!(
        path.split_once("::").map(|(root, _)| root),
        Some("core" | "std" | "alloc")
    )
}

fn serde_path(path: &str) -> bool {
    matches!(
        path.split_once("::").map(|(root, _)| root),
        Some("serde" | "serde_core")
    ) || path.contains("::_serde::")
}

fn forwarded_types(call: Dispatch<'_>) -> Vec<&str> {
    let ty = receiver(call.ty);
    if let Some(fields) = ty.strip_prefix('(').and_then(|ty| ty.strip_suffix(')')) {
        return split_top_level_commas(fields)
            .into_iter()
            .filter(|field| !field.is_empty())
            .collect();
    }
    let Some((path, args)) = parse_mir_type_base_and_args(ty) else {
        return Vec::new();
    };
    let [root, module, name] = path.segments.as_slice() else {
        return Vec::new();
    };
    if !matches!(root.as_str(), "core" | "std" | "alloc") {
        return Vec::new();
    }
    match (module.as_str(), name.as_str(), call.trait_) {
        ("option", "Option", "Clone" | "Serialize" | "Deserialize")
        | ("boxed", "Box", "Default" | "Clone" | "Serialize" | "Deserialize")
        | ("vec", "Vec", "Clone" | "Serialize" | "Deserialize") => {
            args.into_iter().take(1).collect()
        }
        _ => Vec::new(),
    }
}
