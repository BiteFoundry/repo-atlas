use super::*;

/// Resolve a setter's receiver and callback against the same call, including forwarding wrappers.
#[derive(Default)]
pub(super) struct Bindings<'a> {
    pub(super) incoming: HashMap<usize, Vec<(usize, usize, &'a CallFact)>>,
    pub(super) aliases: HashMap<&'a str, Option<&'a Flow>>,
    pub(super) open: HashSet<&'a str>,
    pub(super) opaque: HashSet<String>,
    pub(super) nullable: HashSet<String>,
    /// Local callable → `Some(may be null)` while every value written to it is a function or null.
    locals: HashMap<&'a str, Option<bool>>,
    /// Field → `Some(parameters)` while every value written to it is one parameter.
    pub(super) fed: HashMap<&'a str, Option<Vec<&'a str>>>,
}

pub(super) fn formal(slot: &str) -> Option<usize> {
    slot.strip_prefix("p:")?.rsplit_once('#')?.1.parse().ok()
}

type Bound = (usize, usize, Option<String>, Option<Val>);

impl<'a> Bindings<'a> {
    pub(super) fn new(
        tus: &'a [crate::parse::Tu],
        ix: &Index,
        held: &mut HashMap<String, Held>,
    ) -> Self {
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
            for call in &tu.indirect.calls {
                let Some(caller) = ix.owner(tu.indirect.owner(call.owner), unit) else {
                    continue;
                };
                for target in ix.targets(&call.usr, call.dynamic, Some(caller), unit) {
                    b.incoming
                        .entry(target)
                        .or_default()
                        .push((caller, unit, call));
                }
            }
        }
        b.apply_stores(tus, ix, held);
        b
    }

    fn note_flow(&mut self, flow: &'a Flow, held: &mut HashMap<String, Held>) {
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
            let key = Self::field_key(obj, field);
            if key != flow.to
                && let Some(targets) = held.get(&flow.to).cloned()
            {
                held.entry(key.clone()).or_default().extend(targets);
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

    fn apply_stores(
        &mut self,
        tus: &'a [crate::parse::Tu],
        ix: &Index,
        held: &mut HashMap<String, Held>,
    ) {
        // A header's function writes the same object in every unit; what it reaches is the same.
        let mut written = HashSet::new();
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
                    for (_, _, obj, _) in self.expand(f, unit, Some(obj), None) {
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
                    for bound in self.expand(f, unit, Some(object), val) {
                        self.store_bound(ix, held, field, bound);
                    }
                }
            }
        }
    }

    fn store_bound(
        &mut self,
        ix: &Index,
        held: &mut HashMap<String, Held>,
        field: &str,
        (caller, u, obj, v): Bound,
    ) {
        let Some(obj) = obj else { return };
        let key = Self::field_key(&obj, field);
        self.note_store(&key, v.as_ref());
        if let Some(v) = v {
            let targets = held_of(ix, held, &v, caller, u);
            if !targets.is_empty() || matches!(v, Val::Null) {
                let items: Vec<_> = targets.into_iter().map(|(i, t, _)| (i, t)).collect();
                if let Some((_, last)) = obj.rsplit_once('|') {
                    held.entry(format!("f:{last}|{field}"))
                        .or_default()
                        .extend(items.iter().cloned());
                }
                held.entry(format!("{obj}|{field}"))
                    .or_default()
                    .extend(items);
            }
        }
    }

    pub(super) fn origin<'v>(&'v self, mut v: &'v Val) -> &'v Val {
        let mut seen = HashSet::new();
        while let Val::Slot(k) = v
            && let Some(Some(flow)) = self.aliases.get(k.as_str())
            && let [next] = flow.from.as_slice()
            && seen.insert(k)
        {
            v = next;
        }
        v
    }

    pub(super) fn expand(
        &self,
        f: usize,
        unit: usize,
        object: Option<&str>,
        value: Option<&Val>,
    ) -> Vec<Bound> {
        let mut work = vec![(f, unit, object.map(str::to_owned), value.cloned())];
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        while let Some((f, u, object, value)) = work.pop() {
            let value = value.as_ref().map(|v| self.origin(v).clone());
            if !seen.insert((f, u, object.clone(), value.clone())) {
                continue;
            }
            let obj = object.as_deref().unwrap_or_default();
            let (root, path) = obj.split_once('|').unwrap_or((obj, ""));
            let receiver = formal(root);
            let callback = match &value {
                Some(Val::Slot(k)) => formal(k),
                _ => None,
            };
            let incoming = self
                .incoming
                .get(&f)
                .filter(|_| receiver.is_some() || callback.is_some());
            let Some(calls) = incoming else {
                out.push((f, u, object, value));
                continue;
            };
            for &(caller, unit, call) in calls {
                let arg = |i| call.actuals.iter().find(|a| a.0 == i);
                let obj = Self::receiver(call, receiver, &object, path);
                let next = if call.in_lambda { &mut out } else { &mut work };
                if let Some(i) = callback {
                    let actuals = arg(i).map_or(&[][..], |a| a.2.as_slice());
                    if actuals.is_empty() {
                        next.push((caller, unit, obj.clone(), None));
                    }
                    for actual in actuals {
                        next.push((caller, unit, obj.clone(), Some(actual.clone())));
                    }
                } else {
                    next.push((caller, unit, obj, value.clone()));
                }
            }
        }
        out
    }

    fn receiver(
        call: &CallFact,
        receiver: Option<usize>,
        object: &Option<String>,
        path: &str,
    ) -> Option<String> {
        let arg = |i| call.actuals.iter().find(|a| a.0 == i);
        match receiver {
            None => object.clone(),
            Some(i) => match arg(i).and_then(|a| a.1.clone()) {
                Some(obj) if path.is_empty() => Some(obj),
                Some(obj) => Some(format!("{obj}|{path}")),
                None if !path.is_empty() => {
                    let last = path.rsplit_once('|').map_or(path, |(_, last)| last);
                    Some(format!("f:{last}"))
                }
                None => None,
            },
        }
    }

    fn note_store(&mut self, key: &str, v: Option<&Val>) {
        match v {
            Some(Val::Fn { .. }) => {}
            Some(Val::Null) => {
                self.nullable.insert(key.to_owned());
            }
            // A local holding only functions or null: its functions are already held.
            Some(Val::Slot(k)) if let Some(&Some(null)) = self.locals.get(k.as_str()) => {
                if null {
                    self.nullable.insert(key.to_owned());
                }
            }
            _ => {
                self.opaque.insert(key.to_owned());
            }
        }
    }

    pub(super) fn field_key(obj: &str, field: &str) -> String {
        match obj.rsplit_once('|') {
            Some((_, last)) => format!("f:{last}|{field}"),
            None => format!("{obj}|{field}"),
        }
    }
}
