use super::*;

pub(super) struct Owners<'a> {
    pub tus: &'a [Tu],
    pub test_units: &'a [bool],
    /// each function's targets, sorted, each once
    pub owners: Vec<Vec<usize>>,
    pub all_owners: Vec<Vec<usize>>,
    pub makers: Vec<BTreeSet<&'a String>>,
    pub by_usr: HashMap<&'a str, Vec<usize>>,
    pub contents: HashMap<&'a String, BTreeSet<&'a String>>,
    pub methods: HashMap<&'a String, &'a poly::Method>,
    pub universe: BTreeSet<&'a String>,
}

impl<'a> Owners<'a> {
    pub(super) fn new(p: &'a Placed, tus: &'a [Tu], test_units: &'a [bool]) -> Self {
        let prod = |unit: usize| !test_units.get(unit).copied().unwrap_or(false);
        let unit_owners: Vec<&[usize]> = p.unit_owners.iter().map(Vec::as_slice).collect();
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
            let mut made = BTreeSet::new();
            for &unit in def.units.iter().filter(|&&unit| prod(unit)) {
                made.extend(tus[unit].poly.made_in(&def.def.usr));
            }
            makers.push(made);
        }
        let mut contents: HashMap<_, BTreeSet<_>> = HashMap::new();
        let mut methods = HashMap::new();
        let mut universe = BTreeSet::new();
        let mut witnessed = Vec::new();
        for (_, tu) in tus.iter().enumerate().filter(|&(i, _)| prod(i)) {
            for (u, xs) in &tu.poly.contains {
                contents.entry(u).or_default().extend(xs);
            }
            methods.extend(&tu.poly.methods);
            witnessed.extend(tu.poly.makers.values().flatten());
        }
        let children =
            |u, stack: &mut Vec<_>| stack.extend(contents.get(u).into_iter().flatten().copied());
        expand(&mut universe, witnessed, children);

        Self {
            tus,
            test_units,
            owners,
            all_owners,
            makers,
            by_usr,
            contents,
            methods,
            universe,
        }
    }

    pub(super) fn children(&self, u: &'a String, stack: &mut Vec<&'a String>) {
        stack.extend(self.contents.get(u).into_iter().flatten().copied());
    }
}

/// The targets of units, sorted, each once.
fn targets_of<'u>(units: impl Iterator<Item = &'u [usize]>) -> Vec<usize> {
    let mut of: Vec<usize> = units.flatten().copied().collect();
    of.sort_unstable();
    of.dedup();
    of
}
