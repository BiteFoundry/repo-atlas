use super::*;

type UnitBodies<'a, 'mir> = (
    Target,
    Vec<(usize, &'a ParsedMirFn<'mir>)>,
    Vec<ParsedMirFn<'mir, NestedBody>>,
);
type GenericSources<'a, 'mir> =
    HashMap<usize, Vec<(Target, &'a crate::syntax::FnSig, &'a ParsedMirFn<'mir>)>>;
type BlockSites = Vec<(usize, u32, Site)>;

#[derive(Default)]
struct Sources<'a, 'mir> {
    compiled: HashMap<usize, HashSet<Target>>,
    generated: generated::Bodies<'a>,
    generic_sources: GenericSources<'a, 'mir>,
}

fn unit_bodies<'a, 'mir>(
    index: &DropIndex,
    unit: &'a ParsedUnit<'mir>,
    raw: &'mir MirUnit,
) -> Option<UnitBodies<'a, 'mir>> {
    let (target, _, funcs) = unit;
    let target = (*target)?;
    let mapped: Vec<_> = funcs
        .iter()
        .filter_map(|f| f.lexical_caller.map(|def| (def, f)))
        .collect();
    let owners = mapped.iter().map(|&(def, f)| (&f.header, def)).collect();
    let nested = parse_mir_functions_as(&raw.text, false, |head| {
        if parse_fn_header(head).is_some() {
            return None;
        }
        if let Some((span, method)) = generated::serde_helper(head) {
            return Some(NestedBody::Generated(parse_impl_span(span)?, method.into()));
        }
        let (_, name) = split_last_mir_segment(head)?;
        let owner = body_owner(index.ctx, &owners, head)?;
        Some(NestedBody::Source(owner, !name.starts_with('{')))
    });
    Some((target, mapped, nested))
}

fn sources<'a, 'mir>(
    index: &'a DropIndex,
    units: &'a [ParsedUnit<'mir>],
    bodies: &'a [Option<UnitBodies<'_, 'mir>>],
) -> Sources<'a, 'mir> {
    let mut compiled = HashMap::<usize, HashSet<Target>>::new();
    let mut generated = generated::Bodies::default();
    let mut generic_sources = HashMap::<_, Vec<_>>::new();
    for (i, body) in bodies.iter().enumerate() {
        let Some((target, mapped, nested)) = body else {
            continue;
        };
        generated.add(index, *target, &units[i].2, nested);
        for &(def, body) in mapped {
            if let Some(sig) = index.ctx.syntax[index.defs[def].doc]
                .as_ref()
                .and_then(|syntax| syntax.fn_sig_at(index.defs[def].at))
                && !sig.generics.is_empty()
            {
                generic_sources
                    .entry(def)
                    .or_default()
                    .push((*target, sig, body));
            }
        }
        for i in mapped
            .iter()
            .map(|&(i, _)| i)
            .filter(|&i| index.defs[i].role == Role::Graph)
            .chain(nested.iter().filter_map(|f| match f.header {
                NestedBody::Source(from, true) => Some(from),
                _ => None,
            }))
        {
            compiled.entry(i).or_default().insert(*target);
        }
    }
    Sources {
        compiled,
        generated,
        generic_sources,
    }
}

fn trait_references<'a>(
    index: &DropIndex<'a>,
    by_name: &HashMap<String, Vec<Candidate>>,
) -> Vec<HashSet<&'a str>> {
    let workspace_traits: HashSet<_> = by_name
        .values()
        .flatten()
        .filter_map(|c| c.workspace_trait)
        .collect();
    index
        .ctx
        .ix
        .documents
        .iter()
        .map(|doc| {
            doc.refs
                .iter()
                .map(|r| r.symbol.as_ref())
                .filter(|r| workspace_traits.contains(r))
                .collect()
        })
        .collect()
}

fn unit_lookup<'a, 'c>(
    index: &DropIndex,
    target: Target,
    by_name: &'a HashMap<String, Vec<Candidate<'c>>>,
    trait_refs: &'a [HashSet<&'c str>],
    type_paths: &'a TypePathsByName<'c>,
) -> CalleeLookup<'a, 'c> {
    let mut names = NamedCallees::new();
    for (name, candidates) in by_name {
        for c in candidates
            .iter()
            .filter(|c| index.impl_visible(target, c.owner))
        {
            names.entry((name.as_str(), c.arity)).or_default().push(c);
        }
    }
    CalleeLookup {
        names,
        types: type_paths,
        trait_refs,
    }
}

fn unit_rules<'a>(
    index: &DropIndex,
    body: &'a Option<UnitBodies>,
    lookup: &Option<CalleeLookup>,
) -> Vec<CallbackRule<'a>> {
    let mut rules = Vec::new();
    if let (Some((target, mapped, nested)), Some(lookup)) = (body, lookup)
        && index.ctx.ws.packages[target.0].targets[target.1]
            .kind
            .iter()
            .any(|kind| kind == "bin" || LIB_KINDS.contains(&kind.as_str()))
    {
        for &(from, f) in mapped {
            if index.defs[from].role == Role::Graph {
                callback_rules(index, lookup, *target, from, f, None, &mut rules);
            }
        }
        for f in nested {
            if let NestedBody::Source(from, named) = f.header
                && index.defs[from].role == Role::Graph
                && (named || closure_key(f).is_some())
            {
                callback_rules(index, lookup, *target, from, f, closure_key(f), &mut rules);
            }
        }
    }
    rules
}

pub(in crate::implicit_drop) fn direct_calls<'mir>(
    index: &DropIndex,
    units: &[ParsedUnit<'mir>],
    raw: &'mir [MirUnit],
    type_paths: &TypePathsByName<'_>,
    exec: &ExecEvidence,
) -> (Vec<(usize, Site)>, generated::Evidence) {
    let weight = |i: usize| raw[i].text.len();
    let bodies = atlas_common::par::map(units.len(), weight, |i| {
        unit_bodies(index, &units[i], &raw[i])
    });
    let sources = sources(index, units, &bodies);
    let by_name = candidates(index.ctx, index, &sources.compiled);
    let trait_refs = trait_references(index, &by_name);
    let lookups = atlas_common::par::map(bodies.len(), weight, |i| {
        let (target, _, _) = bodies[i].as_ref()?;
        Some(unit_lookup(
            index,
            *target,
            &by_name,
            &trait_refs,
            type_paths,
        ))
    });
    let rules = atlas_common::par::map(bodies.len(), weight, |i| {
        unit_rules(index, &bodies[i], &lookups[i])
    });
    let invoked = solve_callbacks(&rules);
    let per_unit = atlas_common::par::map(bodies.len(), weight, |i| {
        let (Some(body), Some(lookup)) = (&bodies[i], &lookups[i]) else {
            return Default::default();
        };
        let mut unit = Projection {
            index,
            lookup,
            target: body.0,
            sources: &sources,
            sites: Vec::new(),
            evidence: generated::Evidence::default(),
            ambiguous: HashMap::new(),
        };
        unit.project(body, exec, &invoked);
        unit.sites
            .sort_by_key(|(from, id, site)| (*from, site.to, *id));
        (unit.sites, unit.evidence)
    });
    let mut sites = Vec::new();
    let mut evidence = generated::Evidence::default();
    for (unit_sites, unit_evidence) in per_unit {
        sites.extend(unit_sites.into_iter().map(|(from, _, site)| (from, site)));
        evidence.extend(unit_evidence);
    }
    sites.sort_by_key(|(from, site)| (*from, site.to));
    (sites, evidence)
}

struct Projection<'a, 'c, 'mir> {
    index: &'a DropIndex<'c>,
    lookup: &'a CalleeLookup<'a, 'c>,
    target: Target,
    sources: &'a Sources<'a, 'mir>,
    sites: BlockSites,
    evidence: generated::Evidence,
    ambiguous: HashMap<&'a str, bool>,
}

impl<'a, 'mir> Projection<'a, '_, 'mir> {
    fn project(
        &mut self,
        body: &'a UnitBodies<'_, 'mir>,
        exec: &ExecEvidence,
        invoked: &HashMap<Callback, bool>,
    ) {
        let (target, mapped, nested) = body;
        let index = self.index;
        let lookup = self.lookup;
        let callers = mapped
            .iter()
            .map(|&(from, f)| (from, &f.blocks, ClosureExecution::Confirmed, false))
            .chain(nested.iter().filter_map(|f| {
                let NestedBody::Source(from, named) = f.header else {
                    return None;
                };
                let execution = match (named, f.params.first()) {
                    (false, Some((_, receiver))) => {
                        closure_execution(index.ctx, exec, from, receiver)
                    }
                    _ => ClosureExecution::Confirmed,
                };
                let key = closure_key(f);
                let proof = key.and_then(|key| invoked.get(&Callback::Closure(*target, key)));
                if proof.is_none()
                    && key.is_some_and(|key| {
                        invoked.contains_key(&Callback::DynArgument(*target, key))
                    })
                {
                    return None;
                }
                let dynamic = proof == Some(&true);
                Some((from, &f.blocks, execution, dynamic))
            }));
        if let Some(&(source, _)) = mapped.first() {
            self.sources.generated.mark_callbacks(
                *target,
                |callee, arity| resolve(index, lookup, *target, source, callee, arity, false),
                &mut self.evidence,
            );
        }
        for (from, blocks, execution, dynamic) in callers {
            let inferred = match execution {
                _ if dynamic => true,
                ClosureExecution::Discarded => continue,
                ClosureExecution::Dormant | ClosureExecution::Inferred => true,
                ClosureExecution::Confirmed => false,
            };
            for (block, (_, call)) in blocks
                .values()
                .filter_map(|b| Some((b, b.assigned_call()?)))
            {
                self.project_call(from, block, call, inferred, dynamic);
            }
        }
    }

    fn project_call(
        &mut self,
        from: usize,
        block: &MirBasicBlock,
        call: &'a MirCall<'a>,
        inferred: bool,
        dynamic: bool,
    ) {
        let index = self.index;
        let lookup = self.lookup;
        let target = self.target;
        let callee = call.callee;
        let arity = call.args.len();
        let formatting = format_argument(callee, call.base, call.generics.as_deref())
            .map(|(ty, tr)| (ty, tr, "fmt"))
            .or_else(|| {
                to_string_receiver(index.ctx, from, callee).map(|ty| (ty, "Display", "to_string"))
            });
        let (to, via, inferred) = if let Some((ty, trait_, bridge)) = formatting {
            let Some(to) =
                resolve_format(index, lookup, target, from, ty, trait_, &mut self.ambiguous)
            else {
                return;
            };
            let ty = index.defs[to].sym.impl_of().map_or(ty, |(ty, _)| ty);
            (to, format!("{bridge}({trait_}) {ty}"), true)
        } else {
            let Some(to) = resolve(index, lookup, target, from, call.into(), arity, false) else {
                self.trace_generated(from, block, call);
                return;
            };
            self.project_bounds(from, block.id, to, call);
            let lowered = is_lowered_call(callee);
            let via = if dynamic {
                "MIR dyn closure"
            } else {
                "MIR call"
            };
            (to, via.into(), inferred || lowered)
        };
        self.sites.push((
            from,
            block.id,
            Site {
                to,
                kind: EdgeKind::Call,
                cond: call_condition(index.ctx, from, block),
                via: Some(via),
                inferred,
                site: None,
            },
        ));
    }

    fn project_bounds(&mut self, from: usize, block: u32, to: usize, call: &MirCall) {
        let (Some(sources), Some(args)) = (self.sources.generic_sources.get(&to), &call.generics)
        else {
            return;
        };
        for &(owner, sig, body) in sources {
            if self.index.impl_visible(self.target, owner) {
                append_generic_bounds(
                    self.index,
                    (self.lookup, self.target),
                    (from, body, block),
                    to,
                    sig,
                    args,
                    &mut self.sites,
                );
            }
        }
    }

    fn trace_generated(&mut self, from: usize, block: &MirBasicBlock, call: &MirCall) {
        let index = self.index;
        let lookup = self.lookup;
        if let Some(trace) =
            self.sources
                .generated
                .trace(index, self.target, call, |owner, callee, arity| {
                    resolve(index, lookup, owner, from, callee, arity, false)
                })
        {
            if let Some(method) = trace.derive {
                self.evidence.record_derive(
                    index.ctx,
                    from,
                    block,
                    method,
                    !trace.reached.is_empty(),
                );
            }
            let cond = call_condition(index.ctx, from, block);
            self.sites.extend(
                trace
                    .reached
                    .into_iter()
                    .filter(|&to| to != from)
                    .map(|to| {
                        (
                            from,
                            block.id,
                            Site {
                                to,
                                kind: EdgeKind::Call,
                                cond: cond.clone(),
                                via: Some(trace.via.clone()),
                                inferred: true,
                                site: None,
                            },
                        )
                    }),
            );
        }
    }
}

fn is_lowered_call(callee: &str) -> bool {
    split_last_mir_segment(callee).is_some_and(|(owner, method)| {
        qualified(owner).is_some_and(|(_, tr)| {
            matches!(tr.split("::").next(), Some("std" | "core"))
                && matches!(
                    (tr.rsplit("::").next().unwrap_or(tr), method),
                    ("Iterator", "next")
                        | ("IntoIterator", "into_iter")
                        | ("Deref", "deref")
                        | ("DerefMut", "deref_mut")
                )
        })
    })
}
