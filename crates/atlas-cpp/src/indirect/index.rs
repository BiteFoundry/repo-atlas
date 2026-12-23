use super::*;
use std::sync::Arc;

/// (USR, file, line) → the definitions there.
type Exact<'a> = FxHashMap<(&'a str, &'a str, u32), Vec<usize>>;

/// The definitions' lookups, shared by the passes, and the units a pass reads.
pub(super) struct Index<'a> {
    pub(super) g: &'a Graph<'a>,
    exact: Arc<Exact<'a>>,
    by_file: Arc<FxHashMap<(&'a str, &'a str), Vec<usize>>>,
    pub(super) by_usr: Arc<FxHashMap<&'a str, Vec<usize>>>,
    /// method → the methods overriding it, directly or through others, sorted
    overrides: Arc<FxHashMap<&'a str, Vec<&'a str>>>,
    /// per unit: this pass reads its facts and resolves its sites
    reads: Vec<bool>,
}

impl<'a> Index<'a> {
    pub(super) fn new(g: &'a Graph<'a>, reads: Vec<bool>) -> Self {
        let n = g.defs.len();
        let mut exact = Exact::with_capacity_and_hasher(n, FxBuild::default());
        let mut by_file: FxHashMap<(&str, &str), Vec<usize>> =
            FxHashMap::with_capacity_and_hasher(n, FxBuild::default());
        let mut by_usr: FxHashMap<&str, Vec<usize>> =
            FxHashMap::with_capacity_and_hasher(n, FxBuild::default());
        for (i, &(u, f, l, _)) in g.defs.iter().enumerate() {
            exact.entry((u, f, l)).or_default().push(i);
            by_file.entry((u, f)).or_default().push(i);
            by_usr.entry(u).or_default().push(i);
        }
        let mut overriders: FxHashMap<&str, Vec<&str>> = FxHashMap::default();
        for (m, list) in g.bases {
            for b in list {
                overriders.entry(b.as_str()).or_default().push(m.as_str());
            }
        }
        for v in overriders.values_mut() {
            v.sort_unstable();
            v.dedup();
        }
        let overrides: FxHashMap<_, _> = (overriders.keys())
            .map(|&usr| (usr, overrides_of(&overriders, usr)))
            .collect();
        Self {
            g,
            exact: Arc::new(exact),
            by_file: Arc::new(by_file),
            by_usr: Arc::new(by_usr),
            overrides: Arc::new(overrides),
            reads,
        }
    }

    /// The same lookups, for a pass that reads the units `reads`.
    pub(super) fn with_reads(&self, reads: Vec<bool>) -> Self {
        Self {
            g: self.g,
            exact: Arc::clone(&self.exact),
            by_file: Arc::clone(&self.by_file),
            by_usr: Arc::clone(&self.by_usr),
            overrides: Arc::clone(&self.overrides),
            reads,
        }
    }

    /// The units this pass reads, with their indices.
    pub(super) fn units<'t>(
        &self,
        tus: &'t [crate::parse::Tu],
    ) -> impl Iterator<Item = (usize, &'t crate::parse::Tu)> {
        tus.iter().enumerate().filter(|&(u, _)| self.reads[u])
    }

    fn select(&self, list: &[usize], unit: usize) -> Option<usize> {
        if let [one] = list {
            return Some(*one);
        }
        let target = self.g.unit_targets.get(unit).copied().flatten();
        list.iter()
            .copied()
            .find(|&i| self.g.def_units.get(i).is_some_and(|u| u.contains(&unit)))
            .or_else(|| target.and_then(|t| list.iter().copied().find(|&i| self.g.defs[i].3 == t)))
            .or_else(|| list.first().copied())
    }

    pub(super) fn owner(&self, o: &Owner, unit: usize) -> Option<usize> {
        let list = self.exact.get(&(o.usr.as_str(), o.file.as_str(), o.line))?;
        self.select(list, unit)
    }

    /// `assemble`'s pick, using the definitions' units when available.
    fn pick(&self, usr: &str, from: Option<usize>, unit: usize) -> Option<usize> {
        let defs = &self.g.defs;
        let near = crate::Near {
            file: from.map(|f| defs[f].1),
            unit: Some(unit),
            target: self.g.unit_targets.get(unit).copied().flatten(),
        };
        let (file, owners) = (|i: usize| defs[i].1, |i: usize| [defs[i].3]);
        let units = |i: usize| self.g.def_units.get(i).copied().unwrap_or(&[]);
        let list = self.by_usr.get(usr)?;
        crate::pick_definition(list, &near, self.g.linked, file, units, owners)
    }

    /// A function value's definition, and its overrides when the value dispatches (a virtual
    /// method's address) or has none (a pure virtual method).
    pub(super) fn function(
        &self,
        usr: &str,
        def: &Option<(String, u32)>,
        dynamic: bool,
        from: Option<usize>,
        unit: usize,
    ) -> impl Iterator<Item = usize> {
        let defined = def.as_ref().and_then(|(f, l)| {
            self.exact
                .get(&(usr, f.as_str(), *l))
                .and_then(|list| self.select(list, unit))
                .or_else(|| {
                    self.by_file
                        .get(&(usr, f.as_str()))
                        .and_then(|list| self.select(list, unit))
                })
        });
        // `pick` finds none only for a method without a definition
        let own = defined.or_else(|| self.pick(usr, from, unit));
        self.with_overrides(own, usr, dynamic || own.is_none(), from, unit)
    }

    /// The definition `own`, then those of the methods overriding `usr` when `dynamic`.
    fn with_overrides(
        &self,
        own: Option<usize>,
        usr: &str,
        dynamic: bool,
        from: Option<usize>,
        unit: usize,
    ) -> impl Iterator<Item = usize> {
        let overrides = if dynamic { self.overrides(usr) } else { &[] };
        let picks = overrides
            .iter()
            .filter_map(move |o| self.pick(o, from, unit));
        own.into_iter().chain(picks)
    }

    pub(super) fn overrides(&self, usr: &str) -> &[&'a str] {
        self.overrides.get(usr).map_or(&[], Vec::as_slice)
    }

    /// A call's targets: the function and, when dynamic, its overrides.
    pub(super) fn targets(
        &self,
        usr: &str,
        dynamic: bool,
        from: Option<usize>,
        unit: usize,
    ) -> impl Iterator<Item = usize> {
        self.with_overrides(self.pick(usr, from, unit), usr, dynamic, from, unit)
    }
}

/// The methods overriding `usr`, directly or through others, sorted.
fn overrides_of<'a>(overriders: &FxHashMap<&'a str, Vec<&'a str>>, usr: &'a str) -> Vec<&'a str> {
    let mut out: Vec<&'a str> = Vec::new();
    let mut stack: Vec<&str> = vec![usr];
    let mut seen: FxHashSet<&str> = FxHashSet::from_iter([usr]);
    while let Some(u) = stack.pop() {
        for &o in overriders.get(u).into_iter().flatten() {
            if seen.insert(o) {
                out.push(o);
                stack.push(o);
            }
        }
    }
    out.sort_unstable();
    out
}
