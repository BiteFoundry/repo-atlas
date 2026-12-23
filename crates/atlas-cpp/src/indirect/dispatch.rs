use super::*;

impl<'a> Bindings<'a> {
    /// Narrow a direct C field invocation only if every call supplies a known receiver, up through
    /// callers that pass their own parameter on.
    /// Keep the edges at the invocation, including its explicit default when a store was null.
    pub(super) fn field_dispatch<'h>(
        &self,
        ix: &Index,
        held: &'h Slots,
        f: usize,
        u: usize,
        v: &Val,
    ) -> Option<Vec<Reach<'h>>> {
        let (member, fallback) = match v {
            Val::Slot(k)
                if let Some(Some(flow)) = self.aliases.get(k.as_str())
                    && flow.field_default =>
            {
                let vals = &flow.from;
                let member = vals.iter().find(|v| matches!(v, Val::Member { .. }))?;
                let default = vals.iter().find(|v| matches!(v, Val::Fn { .. }))?;
                if vals.len() != 2 {
                    return None;
                }
                (member, Some(default))
            }
            _ => (self.origin(v), None),
        };
        let Val::Member { object, field } = member else {
            return None;
        };
        let i = formal(object)?;
        let usr = ix.g.defs[f].0;
        if self.open.contains(usr) {
            return Some(held_of(ix, held, v, f, u));
        }
        let narrow = self.narrow_field(ix, held, (f, u), i, field, fallback);
        Some(narrow.unwrap_or_else(|| held_of(ix, held, v, f, u)))
    }

    fn narrow_field<'h>(
        &self,
        ix: &Index,
        held: &'h Slots,
        (f, u): (usize, usize),
        i: usize,
        field: &str,
        fallback: Option<&Val>,
    ) -> Option<Vec<Reach<'h>>> {
        let mut reach = Vec::new();
        let mut work = vec![(f, i)];
        let mut visited = FxHashSet::from_iter([(f, i)]);
        while let Some((g, j)) = work.pop() {
            for &(caller, _, call) in self.calls_once(ix, g)? {
                let obj = call.actuals.iter().find(|a| a.0 == j)?.1.as_deref()?;
                // A caller passing its own parameter on: the record comes from its callers.
                let caller = caller as usize;
                let usr = ix.g.defs[caller].0;
                let own = (obj.strip_prefix("p:").and_then(|o| o.strip_prefix(usr)))
                    .is_some_and(|o| o.starts_with('#'));
                if let Some(k) = formal(obj).filter(|_| own) {
                    if self.open.contains(usr) {
                        return None;
                    }
                    if visited.insert((caller, k)) {
                        work.push((caller, k));
                    }
                    continue;
                }
                let key = Self::field_key(obj, field);
                if self.opaque.contains(&key) || self.opaque.contains(&Self::field_key(obj, "")) {
                    return None;
                }
                let targets = held.get(&key)?;
                reach.extend(targets.iter().map(|(i, t)| (*i, t.as_deref(), false)));
                if self.nullable.contains(&key)
                    && let Some(default) = fallback
                {
                    reach.extend(held_of(ix, held, default, f, u));
                }
            }
        }
        Some(reach)
    }

    /// A destructor calling its own field that only its constructors set, each from a parameter
    /// (a scope guard, `Defer d([&] { … })`): those parameters.
    fn guarded(&self, ix: &Index, f: usize, v: &Val) -> Option<Vec<&'a str>> {
        let Val::Slot(field) = v else { return None };
        let (class, name) = ix.g.defs[f].0.split_once("@F@~")?;
        let name = name.split('#').next()?;
        let ctor = format!("p:{class}@F@{name}");
        if !field
            .strip_prefix("v:")?
            .strip_prefix(class)?
            .starts_with("@FI@")
        {
            return None;
        }
        let mut params = self.fed.get(field.as_str())?.clone()?;
        dedup(&mut params);
        params
            .iter()
            .all(|p| {
                p.strip_prefix(&ctor)
                    .is_some_and(|r| r.starts_with(['#', '<']))
            })
            .then_some(params)
    }

    pub(super) fn attributed(
        &self,
        ix: &Index,
        held: &Slots,
        f: usize,
        u: usize,
        v: &Val,
    ) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        // A scope guard's destructor runs what each constructor call passed: start from the
        // constructors' parameters. Without a caller the targets stay at the destructor.
        let guarded = self.guarded(ix, f, v);
        let starts: Vec<(usize, Cow<Val>)> = match &guarded {
            Some(params) => params
                .iter()
                .filter_map(|p| Some((p.strip_prefix("p:")?.rsplit_once('#')?.0, p)))
                .flat_map(|(ctor, p)| {
                    let defs = ix.by_usr.get(ctor).into_iter().flatten();
                    defs.map(|&c| (c, Cow::Owned(Val::Slot(p.to_string()))))
                })
                .collect(),
            None => vec![(f, Cow::Borrowed(v))],
        };
        let expanded = starts.iter().flat_map(|(start, v)| {
            self.expand(ix, (*start, u), None, Some(v)).into_iter().map(
                move |(caller, unit, obj, v)| {
                    (if caller == *start { f } else { caller }, unit, obj, v)
                },
            )
        });
        for (caller, unit, _, v) in expanded {
            let Some(v) = v else { continue };
            let mut resolved = false;
            let mut unknown = BTreeSet::new();
            if let Val::Member { object, field } = v {
                for (consumer, _, obj, _) in self.expand(ix, (caller, unit), Some(object), None) {
                    // A record that holds an unknown value or went to an outside function may
                    // hold any of the field's functions (as in `field_dispatch`): pooled ones.
                    if obj.as_deref().is_some_and(|obj| {
                        self.opaque.contains(&Self::field_key(obj, field))
                            || self.opaque.contains(&Self::field_key(obj, ""))
                    }) {
                        unknown.insert(consumer);
                        continue;
                    }
                    let targets = obj.as_deref().and_then(|obj| {
                        held.get(&format!("{obj}|{field}")).or_else(|| {
                            obj.rsplit_once('|')
                                .and_then(|(_, last)| held.get(&format!("f:{last}|{field}")))
                        })
                    });
                    if let Some(targets) = targets {
                        resolved = true;
                        out.extend(targets.iter().map(|(t, _)| (consumer, *t)));
                    } else {
                        unknown.insert(consumer);
                    }
                }
            }
            // Keep an unbound worker's edge at the worker. In a mixed set of callers,
            // limit pooled targets to the callers whose receiver is unknown.
            if !resolved {
                unknown = BTreeSet::from([caller]);
            }
            for source in unknown {
                out.extend(
                    held_of(ix, held, v, caller, unit)
                        .into_iter()
                        .map(|r| (source, r.0)),
                );
            }
        }
        // what no constructor call is known to pass stays at the destructor
        if guarded.is_some() {
            let passed: FxHashSet<usize> = out.iter().map(|p| p.1).collect();
            let pooled = held_of(ix, held, v, f, u).into_iter().map(|r| r.0);
            out.extend(pooled.filter(|t| !passed.contains(t)).map(|t| (f, t)));
        }
        out
    }
}
