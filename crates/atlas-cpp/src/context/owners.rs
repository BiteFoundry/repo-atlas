use super::*;
use atlas_model::fx::FxIndexSet;

pub(super) struct Owners<'a> {
    pub tus: &'a [Tu],
    pub test_units: &'a [bool],
    /// each function's targets, sorted, each once
    pub owners: Vec<Vec<usize>>,
    pub all_owners: Vec<Vec<usize>>,
    /// each target's functions: by `owners`, and by `all_owners`
    owned: [Vec<Vec<usize>>; 2],
    /// the classes, by the index a program's made set holds
    pub class_ids: FxIndexSet<&'a String>,
    /// the classes each function makes
    pub makers: Vec<Vec<usize>>,
    /// the classes each production unit makes at namespace scope
    pub made_first: Vec<Vec<usize>>,
    pub by_usr: HashMap<&'a str, Vec<usize>>,
    /// each class's contents
    contents: Vec<Vec<usize>>,
    pub methods: HashMap<&'a String, &'a poly::Method>,
    pub universe: BTreeSet<&'a String>,
}

impl<'a> Owners<'a> {
    pub(super) fn new(p: &'a Placed, tus: &'a [Tu], test_units: &'a [bool]) -> Self {
        let prod = |unit: usize| !test_units.get(unit).copied().unwrap_or(false);
        let unit_owners: Vec<&[usize]> = p.unit_owners.iter().map(Vec::as_slice).collect();
        let mut class_ids = FxIndexSet::default();
        let mut owners = Vec::new();
        let mut all_owners = Vec::new();
        let mut makers = Vec::new();
        let mut by_usr: HashMap<&str, Vec<usize>> = HashMap::new();
        for (i, def) in p.merged.iter().enumerate() {
            by_usr.entry(&def.def.usr).or_default().push(i);
            // A test function keeps its test targets, which no program links.
            let tested = def.units.iter().all(|&unit| !prod(unit));
            let kept = def.units.iter().filter(|&&unit| tested || prod(unit));
            owners.push(targets_of(kept.map(|&unit| unit_owners[unit])));
            // A test target also links what its own units compile: a helper it shares with a program.
            all_owners.push(targets_of(def.units.iter().map(|&unit| unit_owners[unit])));
            let mut made: Vec<usize> = (def.units.iter().filter(|&&unit| prod(unit)))
                .flat_map(|&unit| tus[unit].poly.made_in(&def.def.usr))
                .map(|c| class_ids.insert_full(c).0)
                .collect();
            made.sort_unstable();
            made.dedup();
            makers.push(made);
        }
        let mut pairs = Vec::new();
        let mut methods = HashMap::new();
        let mut witnessed = Vec::new();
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
            witnessed.extend(tu.poly.makers.values().flatten());
            made_first[i] = (tu.poly.made_in("").map(|c| class_ids.insert_full(c).0)).collect();
        }
        let witnessed: Vec<usize> = (witnessed.into_iter())
            .map(|c| class_ids.insert_full(c).0)
            .collect();
        let mut contents = vec![Vec::new(); class_ids.len()];
        for (u, x) in pairs {
            contents[u].push(x);
        }
        let mut universe = Nodes::new();
        expand(&mut universe, witnessed, |u, stack| {
            stack.extend(contents[u].iter().copied())
        });
        let universe = universe.iter().map(|c| class_ids[c]).collect();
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
        stack.extend(self.contents[u].iter().copied());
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
fn owned_by(of: &[Vec<usize>], targets: usize) -> Vec<Vec<usize>> {
    let mut owned = vec![Vec::new(); targets];
    for (f, ts) in of.iter().enumerate() {
        for &t in ts {
            owned[t].push(f);
        }
    }
    owned
}

/// The targets of units, sorted, each once.
fn targets_of<'u>(units: impl Iterator<Item = &'u [usize]>) -> Vec<usize> {
    let mut of: Vec<usize> = units.flatten().copied().collect();
    of.sort_unstable();
    of.dedup();
    of
}
