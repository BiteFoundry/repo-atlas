use super::origins::{Key, SlotKey, SlotRef, Val};
use super::{Origin, Origins, Slot, THIS, facts::Flow};
use crate::parse::Tu;
use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

type Flows<'a> = HashSet<(Cow<'a, Slot>, &'a Origin)>;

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
        out.propagate(flows, overrides);
        out
    }

    fn collect_flows(&mut self, tus: &'a [Tu], test_units: &[bool]) -> Flows<'a> {
        let mut flows = Flows::new();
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
        self.respecialized = (self.methods.values())
            .filter_map(|m| self.specs.get(m.class.as_str()).copied())
            .collect();
        for &class in self.bases.keys() {
            let mut ancestors = HashSet::new();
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
        let pure: HashSet<_> = (self.methods.values())
            .filter_map(|m| m.pure.then_some(m.class.as_str()))
            .collect();
        for (&class, ancestors) in &self.ancestors {
            for &a in ancestors.iter().filter(|_| !pure.contains(class)) {
                (self.below.entry(a))
                    .or_insert_with(|| Val::Set(BTreeSet::new()))
                    .extend(Val::Set(BTreeSet::from([class])));
            }
        }
    }

    fn propagate<'o>(&mut self, flows: Flows<'a>, overrides: &impl Fn(&str) -> &'o [&'o str]) {
        for (to, _) in &flows {
            self.values
                .insert(Key(to.clone()), Val::Set(BTreeSet::new()));
        }
        let flows: Vec<_> = flows.into_iter().collect();
        let mut readers: HashMap<Slot, Vec<usize>> = HashMap::new();
        for (i, (_, from)) in flows.iter().enumerate() {
            self.source_slots(from, overrides, &mut |slot| {
                readers.entry(slot.to_slot()).or_default().push(i)
            });
        }
        let mut queue: VecDeque<_> = (0..flows.len()).collect();
        let mut queued = vec![true; flows.len()];
        while let Some(i) = queue.pop_front() {
            queued[i] = false;
            let (to, from) = &flows[i];
            let key: &dyn SlotKey = to.as_ref();
            // a destination that may hold any class stays so
            if self.values[key] == Val::Top {
                continue;
            }
            let value = self.eval(from, overrides);
            if self
                .values
                .get_mut(key)
                .expect("flow destination")
                .extend(value)
            {
                for &j in readers.get(to.as_ref()).into_iter().flatten() {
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
            Origin::Either(a, b) => {
                self.source_slots(a, overrides, visit);
                self.source_slots(b, overrides, visit);
            }
            Origin::Cast(value, _) => self.source_slots(value, overrides, visit),
            _ => {}
        }
    }
}
