use super::*;
use std::sync::OnceLock;

/// A function's calls: (caller, unit, call).
type Calls<'a> = Vec<(u32, u32, &'a CallFact)>;

/// Resolve a setter's receiver and callback against the same call, including forwarding wrappers.
#[derive(Default)]
pub(super) struct Bindings<'a> {
    /// Function → its calls, and those calls each once ([`Self::calls_once`]).
    incoming: FxHashMap<usize, (Calls<'a>, OnceLock<Calls<'a>>)>,
    /// The stores are applied: what is read from here on changes no slot.
    settled: bool,
    pub(super) aliases: FxHashMap<&'a str, Option<&'a Flow>>,
    pub(super) open: FxHashSet<&'a str>,
    pub(super) opaque: FxHashSet<String>,
    pub(super) nullable: FxHashSet<String>,
    /// Local callable → `Some(may be null)` while every value written to it is a function or null.
    locals: FxHashMap<&'a str, Option<bool>>,
    /// Field → `Some(parameters)` while every value written to it is one parameter.
    pub(super) fed: FxHashMap<&'a str, Option<Vec<&'a str>>>,
}

pub(super) fn formal(slot: &str) -> Option<usize> {
    slot.strip_prefix("p:")?.rsplit_once('#')?.1.parse().ok()
}

/// (function, unit, object, value), borrowed from the units' facts but for the objects' new paths.
type Bound<'v> = (usize, usize, Option<Cow<'v, str>>, Option<&'v Val>);

impl<'a> Bindings<'a> {
    pub(super) fn new(tus: &'a [crate::parse::Tu], ix: &Index, held: &mut Slots) -> Self {
        let mut b = Self::default();
        for (unit, tu) in ix.units(tus) {
            b.open
                .extend(tu.indirect.open_functions.iter().map(String::as_str));
            b.open.extend(
                tu.tests_api
                    .decls
                    .iter()
                    .filter(|d| matches!(d.vis.as_deref(), Some("default" | "dllexport")))
                    .map(|d| d.usr.as_str()),
            );
            for flow in &tu.indirect.flows {
                b.note_flow(flow, held);
            }
            // a function's calls are next to each other: its owner is looked up once
            let mut last = None;
            for call in &tu.indirect.calls {
                let caller = match last {
                    Some((owner, caller)) if owner == call.owner => caller,
                    _ => ix.owner(tu.indirect.owner(call.owner), unit),
                };
                last = Some((call.owner, caller));
                let Some(caller) = caller else { continue };
                for target in ix.targets(&call.usr, call.dynamic, Some(caller), unit) {
                    b.incoming.entry(target).or_default().0.push((
                        caller as u32,
                        unit as u32,
                        call,
                    ));
                }
            }
        }
        b.apply_stores(tus, ix, held);
        b.settled = true;
        b
    }

    /// The calls of `f`, each once however many units show it; one that passes a function its unit
    /// picks ([`Index::unit_bound`]) stays for every unit. Not for the stores: a repeated one
    /// reads what those before it wrote.
    pub(super) fn calls_once(&self, ix: &Index, f: usize) -> Option<&[(u32, u32, &'a CallFact)]> {
        let (calls, once) = self.incoming.get(&f)?;
        Some(once.get_or_init(|| {
            let mut seen = FxHashSet::default();
            let mut calls = calls.clone();
            calls.retain(|&(caller, unit, call)| {
                let bound = (call.actuals.iter().flat_map(|a| &a.2))
                    .any(|v| ix.unit_bound(self.origin(v)))
                    .then_some(unit);
                seen.insert((caller, bound, call.in_lambda, call.actuals.as_slice()))
            });
            calls
        }))
    }

    fn note_flow(&mut self, flow: &'a Flow, held: &mut Slots) {
        if flow.to.contains("@FI@") {
            let fed = self.fed.entry(&flow.to).or_insert(Some(Vec::new()));
            match (fed.as_mut(), flow.from.as_slice()) {
                (Some(params), [Val::Slot(p)]) if p.starts_with("p:") => params.push(p),
                _ => *fed = None,
            }
        }
        if let Some((obj, field)) = flow.to.rsplit_once('|')
            && field.starts_with("v:")
        {
            // Aggregate initializers and setter calls contribute to the same embedded field.
            let key = if obj.contains('|') {
                Cow::Owned(Self::field_key(obj, field))
            } else {
                Cow::Borrowed(flow.to.as_str())
            };
            if key != flow.to
                && let Some(targets) = held.get(&flow.to).cloned()
            {
                held.entry(key.to_string()).or_default().extend(targets);
            }
            for v in flow
                .from
                .iter()
                .map(Some)
                .chain(flow.from.is_empty().then_some(None))
            {
                self.note_store(&key, v);
            }
        }
        if !flow.local {
            return;
        }
        let known = !flow.from.is_empty()
            && flow
                .from
                .iter()
                .all(|v| matches!(v, Val::Fn { .. } | Val::Null));
        let local = self.locals.entry(&flow.to).or_insert(Some(false));
        *local = local
            .filter(|_| known)
            .map(|null| null || flow.from.contains(&Val::Null));
        let alias = self.aliases.entry(&flow.to).or_insert(Some(flow));
        if alias.is_some_and(|f| f.from != flow.from || f.field_default != flow.field_default) {
            *alias = None;
        }
    }

    fn apply_stores(&mut self, tus: &'a [crate::parse::Tu], ix: &Index, held: &mut Slots) {
        // A header's function writes the same object in every unit; what it reaches is the same.
        let mut written = FxHashSet::default();
        for (unit, tu) in ix.units(tus) {
            for (owner, obj, callee) in &tu.indirect.record_writes {
                if callee
                    .as_ref()
                    .is_some_and(|u| ix.by_usr.contains_key(u.as_str()))
                {
                    continue;
                }
                if let Some(f) = ix.owner(owner, unit)
                    && written.insert((f, obj.as_str()))
                {
                    for (_, _, obj, _) in self.expand(ix, (f, unit), Some(obj), None) {
                        if let Some(obj) = obj {
                            self.opaque.insert(Self::field_key(&obj, ""));
                        }
                    }
                }
            }
            for (owner, object, field, vals) in &tu.indirect.stores {
                let Some(f) = ix.owner(owner, unit) else {
                    continue;
                };
                for val in vals.iter().map(Some).chain(vals.is_empty().then_some(None)) {
                    for bound in self.expand(ix, (f, unit), Some(object), val) {
                        self.store_bound(ix, held, field, bound);
                    }
                }
            }
        }
    }

    fn store_bound(
        &mut self,
        ix: &Index,
        held: &mut Slots,
        field: &str,
        (caller, u, obj, v): Bound,
    ) {
        let Some(obj) = obj else { return };
        let key = Self::field_key(&obj, field);
        self.note_store(&key, v);
        if let Some(v) = v {
            let targets = held_of(ix, held, v, caller, u).into_iter();
            let items: Vec<_> = targets.map(|(i, t, _)| (i, t.map(str::to_owned))).collect();
            if !items.is_empty() || matches!(v, Val::Null) {
                // an embedded field is held pooled (`key`) and by its whole path
                if obj.contains('|') {
                    held.entry(format!("{obj}|{field}"))
                        .or_default()
                        .extend(items.iter().cloned());
                }
                held.entry(key).or_default().extend(items);
            }
        }
    }

    pub(super) fn origin<'v>(&self, mut v: &'v Val) -> &'v Val
    where
        'a: 'v,
    {
        let mut seen = FxHashSet::default();
        while let Val::Slot(k) = v
            && let Some(Some(flow)) = self.aliases.get(k.as_str())
            && let [next] = flow.from.as_slice()
            && seen.insert(k)
        {
            v = next;
        }
        v
    }

    pub(super) fn expand<'v>(
        &self,
        ix: &Index,
        (f, unit): (usize, usize),
        object: Option<&'v str>,
        value: Option<&'v Val>,
    ) -> Vec<Bound<'v>>
    where
        'a: 'v,
    {
        let mut work: Vec<Bound<'v>> = vec![(f, unit, object.map(Cow::Borrowed), value)];
        let mut seen = FxHashSet::default();
        let mut out = Vec::new();
        while let Some((f, u, object, value)) = work.pop() {
            let value = value.map(|v| self.origin(v));
            let obj = object.as_deref().unwrap_or_default();
            let (root, path) = obj.split_once('|').unwrap_or((obj, ""));
            let receiver = formal(root);
            let callback = match value {
                Some(Val::Slot(k)) => formal(k),
                _ => None,
            };
            let incoming = if receiver.is_none() && callback.is_none() {
                None
            } else if self.settled && !value.is_some_and(|v| ix.unit_bound(v)) {
                self.calls_once(ix, f)
            } else {
                self.incoming.get(&f).map(|(calls, _)| calls.as_slice())
            };
            // most start where they end: nothing seen, nothing else waiting
            if incoming.is_none() && seen.is_empty() {
                return vec![(f, u, object, value)];
            }
            if !seen.insert((f, u, object.clone(), value)) {
                continue;
            }
            let Some(calls) = incoming else {
                out.push((f, u, object, value));
                continue;
            };
            for &(caller, unit, call) in calls {
                let (caller, unit) = (caller as usize, unit as usize);
                let arg = |i| call.actuals.iter().find(|a| a.0 == i);
                let obj = Self::receiver(call, receiver, &object, path);
                let next = if call.in_lambda { &mut out } else { &mut work };
                if let Some(i) = callback {
                    let actuals = arg(i).map_or(&[][..], |a| a.2.as_slice());
                    if actuals.is_empty() {
                        next.push((caller, unit, obj.clone(), None));
                    }
                    for actual in actuals {
                        next.push((caller, unit, obj.clone(), Some(actual)));
                    }
                } else {
                    next.push((caller, unit, obj, value));
                }
            }
        }
        out
    }

    fn receiver<'v>(
        call: &'v CallFact,
        receiver: Option<usize>,
        object: &Option<Cow<'v, str>>,
        path: &str,
    ) -> Option<Cow<'v, str>> {
        let arg = |i| call.actuals.iter().find(|a| a.0 == i);
        match receiver {
            None => object.clone(),
            Some(i) => match arg(i).and_then(|a| a.1.as_deref()) {
                Some(obj) if path.is_empty() => Some(Cow::Borrowed(obj)),
                Some(obj) => Some(Cow::Owned(format!("{obj}|{path}"))),
                None if !path.is_empty() => {
                    let last = path.rsplit_once('|').map_or(path, |(_, last)| last);
                    Some(Cow::Owned(format!("f:{last}")))
                }
                None => None,
            },
        }
    }

    fn note_store(&mut self, key: &str, v: Option<&Val>) {
        let note = |set: &mut FxHashSet<String>| {
            if !set.contains(key) {
                set.insert(key.to_owned());
            }
        };
        match v {
            Some(Val::Fn { .. }) => {}
            Some(Val::Null) => note(&mut self.nullable),
            // A local holding only functions or null: its functions are already held.
            Some(Val::Slot(k)) if let Some(&Some(null)) = self.locals.get(k.as_str()) => {
                if null {
                    note(&mut self.nullable);
                }
            }
            _ => note(&mut self.opaque),
        }
    }

    pub(super) fn field_key(obj: &str, field: &str) -> String {
        match obj.rsplit_once('|') {
            Some((_, last)) => format!("f:{last}|{field}"),
            None => format!("{obj}|{field}"),
        }
    }
}
