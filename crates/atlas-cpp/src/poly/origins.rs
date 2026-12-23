use super::{Origin, SET_MAX, Slot, THIS, facts::Method};
use atlas_model::fx::{FxHashMap, FxHashSet};
use std::borrow::{Borrow, Cow};
use std::collections::BTreeSet;
use std::hash::{Hash, Hasher};

#[derive(Default)]
pub(crate) struct Origins<'a> {
    pub(super) values: FxHashMap<Key<'a>, Val<'a>>,
    pub(super) bases: FxHashMap<&'a str, &'a [String]>,
    pub(super) virtual_bases: FxHashMap<&'a str, &'a [String]>,
    pub(super) specs: FxHashMap<&'a str, &'a str>,
    pub(super) by_primary: FxHashMap<&'a str, Vec<&'a str>>,
    pub(super) ancestors: FxHashMap<&'a str, FxHashSet<&'a str>>,
    pub(super) methods: FxHashMap<&'a str, &'a Method>,
    // The pure ones of `methods`: a dispatch never runs them.
    pub(super) pure: FxHashSet<&'a str>,
    pub(super) defined: FxHashSet<&'a str>,
    pub(super) derived: FxHashSet<&'a str>,
    // Each class and its repository subclasses, without those a pure method of their own keeps
    // abstract: the objects `this` may be in its virtual methods.
    pub(super) below: FxHashMap<&'a str, Val<'a>>,
    // Class templates a specialization declaring methods of its own replaces for some arguments.
    pub(super) respecialized: FxHashSet<&'a str>,
    // Each class's [`Origins::line`].
    pub(super) lines: FxHashMap<&'a str, Option<Vec<&'a str>>>,
}

/// A slot by borrowed parts: a call's method is a slot without building a [`Slot`].
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum SlotRef<'s> {
    Local(&'s str),
    Field(&'s str),
    Param(&'s str, usize),
    Return(&'s str),
    Written(&'s str, usize),
}

/// What [`Origins::values`] is looked up by: a [`Slot`] or a [`SlotRef`].
pub(super) trait SlotKey {
    fn key(&self) -> SlotRef<'_>;
}

impl SlotKey for Slot {
    fn key(&self) -> SlotRef<'_> {
        match self {
            Self::Local(u) => SlotRef::Local(u),
            Self::Field(u) => SlotRef::Field(u),
            Self::Param(m, i) => SlotRef::Param(m, *i),
            Self::Return(m) => SlotRef::Return(m),
            Self::Written(m, i) => SlotRef::Written(m, *i),
        }
    }
}

impl SlotKey for SlotRef<'_> {
    fn key(&self) -> SlotRef<'_> {
        *self
    }
}

impl Hash for dyn SlotKey + '_ {
    fn hash<H: Hasher>(&self, h: &mut H) {
        self.key().hash(h);
    }
}

impl PartialEq for dyn SlotKey + '_ {
    fn eq(&self, other: &Self) -> bool {
        self.key() == other.key()
    }
}

impl Eq for dyn SlotKey + '_ {}

/// A key of [`Origins::values`], hashed as its [`SlotRef`].
pub(super) struct Key<'a>(pub(super) Cow<'a, Slot>);

impl Hash for Key<'_> {
    fn hash<H: Hasher>(&self, h: &mut H) {
        self.0.key().hash(h);
    }
}

impl PartialEq for Key<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.0.key() == other.0.key()
    }
}

impl Eq for Key<'_> {}

impl<'a: 'b, 'b> Borrow<dyn SlotKey + 'b> for Key<'a> {
    fn borrow(&self) -> &(dyn SlotKey + 'b) {
        self.0.as_ref()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) enum Val<'a> {
    /// sorted, each once
    Set(Vec<&'a str>),
    Top,
}

impl<'a> Val<'a> {
    pub(super) fn extend(&mut self, other: Self) -> bool {
        self.extend_from(&other)
    }

    pub(super) fn extend_from(&mut self, other: &Self) -> bool {
        let Self::Set(set) = self else { return false };
        if let Self::Set(other) = other {
            let before = set.len();
            for class in other {
                if let Err(at) = set.binary_search(class) {
                    set.insert(at, class);
                }
            }
            if set.len() <= SET_MAX {
                return set.len() != before;
            }
        }
        *self = Self::Top;
        true
    }
}

impl<'a> Origins<'a> {
    // The methods a call of `usr` runs: when dispatched, also its overrides but pure ones.
    pub(super) fn runs<'s>(
        &'s self,
        usr: &'s str,
        dynamic: bool,
        overrides: &'s [&'s str],
    ) -> impl Iterator<Item = &'s str> {
        let overrides = if dynamic { overrides } else { &[] };
        std::iter::once(usr)
            .chain(overrides.iter().copied())
            .filter(move |m| !(dynamic && self.pure.contains(m)))
    }

    pub(super) fn value(&self, slot: SlotRef) -> &Val<'a> {
        const TOP: &Val = &Val::Top;
        if let Some(value) = self.values.get(&slot as &dyn SlotKey) {
            return value;
        }
        match slot {
            // Only dispatch calls a virtual method code outside may not call.
            SlotRef::Param(m, THIS) => (self.methods.get(m))
                .and_then(|m| self.below.get(m.class.as_str()))
                .unwrap_or(TOP),
            _ => TOP,
        }
    }

    pub(super) fn eval<'o>(
        &self,
        from: &'a Origin,
        overrides: &impl Fn(&str) -> &'o [&'o str],
    ) -> Val<'a> {
        match from {
            Origin::Top | Origin::OpenEntry => Val::Top,
            Origin::Empty => Val::Set(Vec::new()),
            Origin::Concrete(class) => Val::Set(vec![class.as_str()]),
            Origin::Slot(slot) => self.value(slot.key()).clone(),
            Origin::Out { usr, dynamic, .. } | Origin::Written { usr, dynamic, .. }
                if (self.runs(usr, *dynamic, overrides(usr)))
                    .any(|m| !self.defined.contains(m)) =>
            {
                Val::Top
            }
            // Nothing derives from an internal concrete class: the call returns exactly it.
            Origin::Ret { class: Some(c), .. } if !self.derived.contains(c.as_str()) => {
                Val::Set(vec![c.as_str()])
            }
            Origin::Any(items) => {
                let mut value = Val::Set(Vec::new());
                for item in items {
                    value.extend(self.eval(item, overrides));
                    if value == Val::Top {
                        break;
                    }
                }
                value
            }
            Origin::Cast(value, class) => match self.eval(value, overrides) {
                Val::Set(set) => Val::Set(
                    (set.into_iter())
                        .filter(|c| {
                            self.ancestors
                                .get(c)
                                .is_none_or(|a| a.contains(class.as_str()))
                        })
                        .collect(),
                ),
                top => top,
            },
            _ => {
                let mut value = Val::Set(Vec::new());
                self.source_slots(from, overrides, &mut |slot| {
                    if value != Val::Top {
                        value.extend_from(self.value(slot));
                    }
                });
                // Keep the call's subclasses and those that may hide their bases (`Mixin<T> : T`).
                if let (Origin::Ret { class: Some(c), .. }, Val::Set(set)) = (from, &mut value)
                    && let Some(bound) = self.ancestors.get(c.as_str())
                {
                    set.retain(|x| {
                        self.ancestors
                            .get(x)
                            .is_none_or(|a| a.contains(c.as_str()) || a.is_disjoint(bound))
                    });
                }
                value
            }
        }
    }

    pub(crate) fn compatible(&self, class: &str, method: &str, overrides: &[&str]) -> bool {
        let (Some(ancestors), Some(m)) = (self.ancestors.get(class), self.methods.get(method))
        else {
            return true;
        };
        let owner = m.class.as_str();
        let owner_derives = self.ancestors.get(owner).is_some_and(|bases| {
            bases.contains(class)
                || self.specs.get(class).is_some_and(|&primary| {
                    bases.contains(primary)
                        && !self.by_primary.get(primary).is_some_and(|sibs| {
                            sibs.iter().any(|&s| s != class && bases.contains(s))
                        })
                })
        });
        owner_derives
            || (ancestors.contains(owner)
                && !overrides.iter().any(|o| {
                    self.methods
                        .get(o)
                        .is_some_and(|m| ancestors.contains(m.class.as_str()))
                }))
    }

    pub(crate) fn targets<'o>(
        &self,
        recv: &'a Origin,
        method: &'a str,
        children: &[&'a str],
        overrides: &impl Fn(&str) -> &'o [&'o str],
    ) -> Option<BTreeSet<&'a str>> {
        if children.is_empty() {
            return None;
        }
        self.class_targets(self.eval(recv, overrides), method, children, overrides)
    }

    /// The classes an object of `class` is, itself and its bases, when each is known and gives
    /// it one subobject and no specialization replaces `class`.
    pub(super) fn line(&self, class: &'a str) -> Option<Vec<&'a str>> {
        if self.respecialized.contains(class) {
            return None;
        }
        // Each base reached, and whether through a virtual base edge.
        let mut seen: Vec<(&str, bool)> = Vec::new();
        let mut stack = vec![(class, false)];
        while let Some((c, shared)) = stack.pop() {
            if let Some(&(_, before)) = seen.iter().find(|s| s.0 == c) {
                // Virtual bases share one subobject; any other repeated base gives the call
                // two, either of which it may name.
                if before && shared {
                    continue;
                }
                return None;
            }
            seen.push((c, shared));
            let virtuals = self.virtual_bases.get(c).copied().unwrap_or_default();
            let bases = self.bases.get(c)?.iter();
            stack.extend(bases.map(|b| (b.as_str(), virtuals.contains(b))));
        }
        Some(seen.into_iter().map(|s| s.0).collect())
    }

    pub(super) fn class_targets<'o>(
        &self,
        value: Val<'a>,
        method: &'a str,
        children: &[&'a str],
        overrides: &impl Fn(&str) -> &'o [&'o str],
    ) -> Option<BTreeSet<&'a str>> {
        if children.is_empty() {
            return None;
        }
        let Val::Set(classes) = value else {
            return None;
        };
        let methods = std::iter::once(method).chain(children.iter().copied());
        let methods: Vec<(&'a str, &str)> = methods
            .map(|u| Some((u, self.methods.get(u)?.class.as_str())))
            .collect::<Option<_>>()?;
        let mut targets = BTreeSet::new();
        let mut matches = Vec::new();
        for class in classes {
            let unsolved;
            let line = match self.lines.get(class) {
                Some(line) => line,
                None => {
                    unsolved = self.line(class);
                    &unsolved
                }
            };
            let line = line.as_ref()?;
            matches.clear();
            matches.extend(methods.iter().filter(|m| line.contains(&m.1)).map(|m| m.0));
            if matches.is_empty() {
                return None;
            }
            targets.extend(
                matches
                    .iter()
                    .copied()
                    .filter(|u| !overrides(u).iter().any(|o| matches.contains(o))),
            );
        }
        (!targets.is_empty()
            && targets
                .iter()
                .all(|u| self.defined.contains(u) && !self.methods.get(u).is_some_and(|m| m.pure)))
        .then_some(targets)
    }
}
