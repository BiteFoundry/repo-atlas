use super::*;
use atlas_model::fx::FxBuild;

pub(super) struct Owners<'a> {
    pub tus: &'a [Tu],
    pub test_units: &'a [bool],
    /// each function's targets, sorted, each once
    pub owners: Vec<Vec<usize>>,
    pub all_owners: Vec<Vec<usize>>,
    /// each target's functions: by `owners`, and by `all_owners`
    owned: [Lists; 2],
    /// the classes, by the index a program's made set holds
    pub class_ids: FxIndexSet<&'a String>,
    /// the classes each function makes
    pub makers: Vec<Vec<usize>>,
    /// the classes each production unit makes at namespace scope
    pub made_first: Vec<Vec<usize>>,
    pub by_usr: FxHashMap<&'a str, Vec<usize>>,
    /// each class's contents
    contents: Lists,
    pub methods: FxHashMap<&'a String, &'a poly::Method>,
    /// the classes production makes, with their contents
    pub universe: Nodes,
}

impl<'a> Owners<'a> {
    pub(super) fn new(p: &'a Placed, tus: &'a [Tu], test_units: &'a [bool]) -> Self {
        let prod = |unit: usize| !test_units.get(unit).copied().unwrap_or(false);
        let unit_owners: Vec<&[usize]> = p.unit_owners.iter().map(Vec::as_slice).collect();
        let mut class_ids = FxIndexSet::default();
        let n = p.merged.len();
        let mut owners = Vec::with_capacity(n);
        let mut all_owners = Vec::with_capacity(n);
        let mut by_usr: FxHashMap<&str, Vec<usize>> =
            FxHashMap::with_capacity_and_hasher(n, FxBuild::default());
        let mut buf = Vec::new();
        for (i, def) in p.merged.iter().enumerate() {
            by_usr.entry(&def.def.usr).or_default().push(i);
            // A test function keeps its test targets, which no program links.
            let tested = def.units.iter().all(|&unit| !prod(unit));
            let kept = def.units.iter().filter(|&&unit| tested || prod(unit));
            owners.push(targets_of(kept.map(|&unit| unit_owners[unit]), &mut buf));
            // A test target also links what its own units compile: a helper it shares with a program.
            let all = def.units.iter().map(|&unit| unit_owners[unit]);
            all_owners.push(targets_of(all, &mut buf));
        }
        let mut pairs = Vec::new();
        let mut methods = FxHashMap::default();
        let mut witnessed = Nodes::new();
        let mut makers = vec![Vec::new(); n];
        let mut made_first = vec![Vec::new(); tus.len()];
        for (i, tu) in tus.iter().enumerate().filter(|&(i, _)| prod(i)) {
            for (u, xs) in &tu.poly.contains {
                let u = class_ids.insert_full(u).0;
                for x in xs {
                    pairs.push((u, class_ids.insert_full(x).0));
                }
            }
            methods.extend(&tu.poly.methods);
            for m in tu.poly.methods.values() {
                class_ids.insert(&m.class);
            }
            // from the units' side (a function's `units` are sorted): few functions make a class
            for (usr, made) in &tu.poly.makers {
                let made: Vec<usize> = made.iter().map(|c| class_ids.insert_full(c).0).collect();
                witnessed.extend(made.iter().copied());
                for &f in by_usr.get(usr.as_str()).into_iter().flatten() {
                    if p.merged[f].units.binary_search(&i).is_ok() {
                        makers[f].extend_from_slice(&made);
                    }
                }
            }
            made_first[i] = (tu.poly.made_in("").map(|c| class_ids.insert_full(c).0)).collect();
        }
        for made in &mut makers {
            made.sort_unstable();
            made.dedup();
        }
        // a header's class comes from every unit that reads it
        pairs.sort_unstable();
        pairs.dedup();
        let contents = Lists::new(class_ids.len(), pairs.iter().copied());
        let mut universe = Nodes::new();
        expand(&mut universe, witnessed.iter(), |u, stack| {
            stack.extend_from_slice(&contents[u])
        });
        let owned = [&owners, &all_owners].map(|of| owned_by(of, p.targets.list.len()));

        Self {
            tus,
            test_units,
            owners,
            all_owners,
            owned,
            class_ids,
            makers,
            made_first,
            by_usr,
            contents,
            methods,
            universe,
        }
    }

    pub(super) fn children(&self, u: usize, stack: &mut Vec<usize>) {
        stack.extend_from_slice(&self.contents[u]);
    }

    /// Whether each function is outside the targets `linked`: it has targets (of `all_owners`
    /// with `all`, else of `owners`) and none of them is linked.
    pub(super) fn outside(&self, linked: &Nodes, all: bool) -> Vec<bool> {
        let of = if all { &self.all_owners } else { &self.owners };
        let mut outside: Vec<bool> = of.iter().map(|t| !t.is_empty()).collect();
        for t in linked.iter() {
            for &f in &self.owned[usize::from(all)][t] {
                outside[f] = false;
            }
        }
        outside
    }
}

/// Each of `targets` targets' functions, by the functions' targets `of`.
fn owned_by(of: &[Vec<usize>], targets: usize) -> Lists {
    let pairs = (of.iter().enumerate()).flat_map(|(f, ts)| ts.iter().map(move |&t| (t, f)));
    Lists::new(targets, pairs)
}

/// The targets of units, sorted, each once: gathered in `buf`, as a header's function has many
/// units of few targets.
fn targets_of<'u>(units: impl Iterator<Item = &'u [usize]>, buf: &mut Vec<usize>) -> Vec<usize> {
    buf.clear();
    buf.extend(units.flatten());
    buf.sort_unstable();
    buf.dedup();
    buf.to_vec()
}
