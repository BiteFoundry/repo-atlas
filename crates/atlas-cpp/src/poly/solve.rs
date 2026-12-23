use super::origins::{Key, SlotKey, SlotRef, Val};
use super::{Origin, Origins, Slot, THIS, facts::Flow};
use crate::parse::Tu;
use atlas_model::fx::{FxHashMap, FxHashSet};
use std::borrow::Cow;
use std::collections::VecDeque;
use std::collections::hash_map::Entry;

type Flows<'a> = FxHashSet<(Cow<'a, Slot>, &'a Origin)>;

impl<'a> Origins<'a> {
    pub(crate) fn solve<'o>(
        tus: &'a [Tu],
        test_units: &[bool],
        defined: impl Iterator<Item = &'a str>,
        overrides: &impl Fn(&str) -> &'o [&'o str],
    ) -> Self {
        let mut out = Self {
            defined: defined.collect(),
            ..Self::default()
        };

        let mut flows = out.collect_flows(tus, test_units);
        // What a call passes a virtual method reaches the overrides it may dispatch to.
        let passed: Vec<_> = flows
            .iter()
            .filter_map(|(to, from)| match to.as_ref() {
                Slot::Param(m, i) if *i != THIS => Some((overrides(m), *i, *from)),
                _ => None,
            })
            .flat_map(|(methods, i, from)| {
                methods
                    .iter()
                    .map(move |o| (Cow::Owned(Slot::Param((*o).to_owned(), i)), from))
            })
            .collect();
        flows.extend(passed);

        out.index_classes();
        out.lines = out.bases.keys().map(|&c| (c, out.line(c))).collect();
        out.propagate(flows, overrides);
        out
    }

    fn collect_flows(&mut self, tus: &'a [Tu], test_units: &[bool]) -> Flows<'a> {
        let mut flows = Flows::default();
        for (i, t) in tus.iter().enumerate() {
            if test_units.get(i).copied().unwrap_or(false) {
                continue;
            }
            let facts = t
                .poly
                .flows
                .iter()
                .chain(t.poly.bindings.values().flatten());
            flows.extend(facts.map(|Flow(to, from)| (Cow::Borrowed(to), from)));
            self.bases
                .extend(t.poly.bases.iter().map(|(u, b)| (u.as_str(), b.as_slice())));
            self.virtual_bases.extend(
                t.poly
                    .virtual_bases
                    .iter()
                    .map(|(u, b)| (u.as_str(), b.as_slice())),
            );
            self.specs
                .extend(t.poly.specs.iter().map(|(s, p)| (s.as_str(), p.as_str())));
            self.methods
                .extend(t.poly.methods.iter().map(|(u, m)| (u.as_str(), m)));
        }

        flows
    }

    fn index_classes(&mut self) {
        for (&spec, &primary) in &self.specs {
            self.by_primary.entry(primary).or_default().push(spec);
        }
        self.pure = (self.methods.iter())
            .filter_map(|(&u, m)| m.pure.then_some(u))
            .collect();
        self.respecialized = (self.methods.values())
            .filter_map(|m| self.specs.get(m.class.as_str()).copied())
            .collect();
        for &class in self.bases.keys() {
            let mut ancestors = FxHashSet::default();
            let mut stack = vec![class];
            while let Some(c) = stack.pop() {
                if ancestors.insert(c)
                    && let Some(bases) = self.bases.get(c)
                {
                    stack.extend(bases.iter().map(String::as_str));
                }
            }
            self.derived
                .extend(ancestors.iter().filter(|&&a| a != class));
            self.ancestors.insert(class, ancestors);
        }
        let kept_abstract: FxHashSet<_> = (self.methods.values())
            .filter_map(|m| m.pure.then_some(m.class.as_str()))
            .collect();
        for (&class, ancestors) in &self.ancestors {
            if kept_abstract.contains(class) {
                continue;
            }
            let class = Val::Set(vec![class]);
            for &a in ancestors {
                (self.below.entry(a))
                    .or_insert_with(|| Val::Set(Vec::new()))
                    .extend_from(&class);
            }
        }
    }

    fn propagate<'o>(&mut self, flows: Flows<'a>, overrides: &impl Fn(&str) -> &'o [&'o str]) {
        let flows: Vec<_> = flows.into_iter().collect();
        // Each destination and the flows that read it: no other slot's value changes.
        let mut readers: FxHashMap<Key, Vec<usize>> = FxHashMap::default();
        for (to, _) in &flows {
            if let Entry::Vacant(new) = readers.entry(Key(Cow::Borrowed(to.as_ref()))) {
                new.insert(Vec::new());
                self.values.insert(Key(to.clone()), Val::Set(Vec::new()));
            }
        }
        for (i, (_, from)) in flows.iter().enumerate() {
            self.source_slots(from, overrides, &mut |slot| {
                if let Some(readers) = readers.get_mut(&slot as &dyn SlotKey) {
                    readers.push(i);
                }
            });
        }
        let mut queue: VecDeque<_> = (0..flows.len()).collect();
        let mut queued = vec![true; flows.len()];
        while let Some(i) = queue.pop_front() {
            queued[i] = false;
            let (to, from) = &flows[i];
            let key: &dyn SlotKey = to.as_ref();
            // a destination that may hold any class stays so
            let Val::Set(held) = &self.values[key] else {
                continue;
            };
            let value = match from {
                // one slot read whole: copied only when it holds a class the destination lacks
                Origin::Slot(slot) => match self.value(slot.key()) {
                    Val::Set(set) if set.iter().all(|c| held.binary_search(c).is_ok()) => continue,
                    value => value.clone(),
                },
                _ => self.eval(from, overrides),
            };
            if self
                .values
                .get_mut(key)
                .expect("flow destination")
                .extend(value)
            {
                for &j in &readers[key] {
                    if !queued[j] {
                        queue.push_back(j);
                        queued[j] = true;
                    }
                }
            }
        }
    }

    pub(super) fn source_slots<'o>(
        &self,
        from: &Origin,
        overrides: &impl Fn(&str) -> &'o [&'o str],
        visit: &mut impl FnMut(SlotRef),
    ) {
        match from {
            Origin::Slot(slot) => visit(slot.key()),
            Origin::Ret { usr, dynamic, .. }
            | Origin::Out { usr, dynamic, .. }
            | Origin::Written { usr, dynamic, .. } => {
                for method in self.runs(usr, *dynamic, overrides(usr)) {
                    visit(match from {
                        Origin::Out { index, .. } => SlotRef::Param(method, *index),
                        Origin::Written { index, .. } => SlotRef::Written(method, *index),
                        _ => SlotRef::Return(method),
                    });
                }
            }
            Origin::Any(items) => {
                for item in items {
                    self.source_slots(item, overrides, visit);
                }
            }
            Origin::Cast(value, _) => self.source_slots(value, overrides, visit),
            _ => {}
        }
    }
}
