use super::contract::{contract, contract_cpp};
use super::graph::{CppOrdCallSite, Target, graph, graph_cpp};
use super::project::{Module, SymTable, project_unit};
use super::{CallLine, CppCallSite, DebugIndex, Lang, UnitIr, parse_unit_ir};
use atlas_model::fx::{FxHashMap, FxHashSet};
use serde::Serialize;
use serde::ser::SerializeStruct;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufReader};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Scan {
    pub pairs: Vec<Pair>,
    #[serde(skip)]
    pub defined_ids: HashSet<String>,
    #[serde(skip)]
    pub registrations: BTreeSet<(String, String)>,
    pub vtable_targets: BTreeSet<String>,
    /// ABI vtable symbol (including MSVC aliases) to its projected method IDs.
    #[serde(skip)]
    pub vtable_owners: BTreeMap<String, BTreeSet<String>>,
    #[serde(skip)]
    pub dead_nrvo: HashMap<String, HashSet<String>>,
    /// Mapped targets and remaining uncertainty for each requested C++ call line.
    #[serde(skip)]
    pub call_sites: HashMap<String, HashMap<u32, CppCallSite>>,
    pub mono_targets: BTreeSet<String>,
    pub unresolved_targets: BTreeSet<String>,
    pub ambiguous_debug_map: usize,
    pub indirect_ssa_calls: usize,
    pub ir_bytes: u64,
    pub parse_ms: f64,
    pub contract_ms: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_definitions: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unmapped_workspace_definitions: Option<usize>,
    #[serde(skip)]
    mapped_units: usize,
    #[serde(skip)]
    trait_calls: FxHashMap<CallLine, TraitCalls>,
}

impl Scan {
    /// [`contract_units`], dropping each unit once it is projected.
    pub fn contract_units_owned(units: Vec<UnitIr>, index: &DebugIndex, lang: Lang) -> Self {
        let start = Instant::now();
        let table = SymTable::default();
        let modules = consume(units, UnitIr::weight, |_, unit| {
            project_unit(&unit, index, lang, Some(&table), |_| true)
        });
        finish_scan(modules, table, index, lang, start)
    }

    pub fn mapped_units(&self) -> usize {
        self.mapped_units
    }

    pub fn trait_calls(&self, line: CallLine) -> Option<(bool, &FxHashSet<usize>)> {
        self.trait_calls
            .get(&line)
            .map(|calls| (calls.dynamic, &calls.targets))
    }

    pub fn may_have_target(&self, id: &str) -> bool {
        self.vtable_targets.contains(id)
            || self.mono_targets.contains(id)
            || self.unresolved_targets.contains(id)
    }

    pub fn contains_pair(&self, from: &str, to: &str) -> bool {
        self.pairs
            .binary_search_by(|pair| (pair.from.as_str(), pair.to.as_str()).cmp(&(from, to)))
            .is_ok()
    }
}

/// What a scan of C++ units shows, each function by its ordinal in the [`DebugIndex`].
#[derive(Debug, Default)]
pub struct CppScan {
    /// (from, to, direct): those of one `from` in order of the ids of `to`, unit after unit when
    /// the units are contracted apart.
    pub pairs: Vec<(usize, usize, bool)>,
    pub defined: FxHashSet<usize>,
    /// Mapped targets and remaining uncertainty for each requested call line.
    pub call_sites: FxHashMap<usize, FxHashMap<u32, CppOrdCallSite>>,
    pub dead_nrvo: FxHashMap<usize, FxHashSet<usize>>,
}

impl CppScan {
    fn new(modules: Vec<Module>, bound: usize, index: &DebugIndex) -> Self {
        let (nodes, totals, cpp) = graph_cpp(modules, bound, index);
        let pairs = contract_cpp(&nodes, &index.ids);
        let mut dead_nrvo = FxHashMap::default();
        for (from, (_, mut dead)) in cpp.dead {
            let first = pairs.partition_point(|pair| pair.0 < from);
            for (_, to, direct) in pairs[first..].iter().take_while(|pair| pair.0 == from) {
                if !direct {
                    dead.remove(to);
                }
            }
            if !dead.is_empty() {
                dead_nrvo.insert(from, dead);
            }
        }
        Self {
            pairs,
            defined: totals.defined,
            call_sites: cpp.sites,
            dead_nrvo,
        }
    }

    /// Adds the scan of the next unit, contracted apart from the others.
    fn fold(&mut self, part: Self) {
        self.pairs.extend(part.pairs);
        for (from, lines) in part.call_sites {
            let known = self.call_sites.entry(from).or_default();
            for (line, site) in lines {
                let old = known.entry(line).or_default();
                old.targets.extend(site.targets);
                old.incomplete |= site.incomplete;
            }
        }
        // a cleanup is dead when it is in every unit that defines the function
        let mut dead_nrvo = part.dead_nrvo;
        for from in part.defined {
            let dead = dead_nrvo.remove(&from).unwrap_or_default();
            if self.defined.insert(from) {
                self.dead_nrvo.insert(from, dead);
            } else if let Some(old) = self.dead_nrvo.get_mut(&from) {
                old.retain(|to| dead.contains(to));
            }
        }
    }
}

/// Contracts the C++ `units`, each of which `load` turns into its IR on the thread that projects
/// it, so a thread holds one at a time. With `allow`, each unit is contracted apart, on only the
/// functions for which `allow(unit_idx, fn_ord)` holds.
pub fn contract_units_cpp<U: Send>(
    units: Vec<U>,
    weight: impl Fn(&U) -> usize,
    load: impl Fn(U) -> UnitIr + Sync,
    index: &DebugIndex,
    allow: Option<&(dyn Fn(usize, usize) -> bool + Sync)>,
) -> CppScan {
    let Some(allow) = allow else {
        let table = SymTable::default();
        let modules = consume(units, weight, |_, unit| {
            project_unit(&load(unit), index, Lang::Cpp, Some(&table), |_| true)
        });
        return CppScan::new(modules, table.into_names().bound(), index);
    };
    let parts = consume(units, weight, |i, unit| {
        let module = project_unit(&load(unit), index, Lang::Cpp, None, |id| allow(i, id));
        let bound = module.symbols.len();
        CppScan::new(vec![module], bound, index)
    });
    let mut scan = CppScan::default();
    parts.into_iter().for_each(|part| scan.fold(part));
    scan
}

impl UnitIr {
    /// How much work the unit is, next to others.
    pub fn weight(&self) -> usize {
        self.definitions.len()
    }
}

#[derive(Debug, Default)]
pub(super) struct TraitCalls {
    pub(super) targets: FxHashSet<usize>,
    pub(super) dynamic: bool,
}

#[derive(Debug)]
pub struct Pair {
    pub from: String,
    pub to: String,
    pub sample_ir_chain: Vec<Step>,
    pub direct: bool,
    lang: Lang,
}

impl Serialize for Pair {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let cpp = self.lang == Lang::Cpp;
        let mut s = serializer.serialize_struct("Pair", 3 + usize::from(cpp))?;
        s.serialize_field("from", &self.from)?;
        s.serialize_field("to", &self.to)?;
        s.serialize_field("sampleIrChain", &self.sample_ir_chain)?;
        if cpp {
            s.serialize_field("direct", &self.direct)?;
        }
        s.end()
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Step {
    pub file: PathBuf,
    pub line: usize,
    pub symbol: String,
}

/// Parse in parallel, then contract each concrete call graph up to the next Atlas function.
/// SSA calls are counted and can carry an inlined boundary, but have no inferred receiver.
pub fn scan_ir_files(workspace: &Path, files: &[PathBuf], index: &DebugIndex) -> io::Result<Scan> {
    let start = Instant::now();
    let sizes = files
        .iter()
        .map(|file| fs::metadata(file).map(|meta| meta.len()))
        .collect::<io::Result<Vec<_>>>()?;
    let units = crate::par::map(
        files.len(),
        |i| sizes[i] as usize,
        |i| {
            let file = &files[i];
            let read = || {
                let reader = BufReader::with_capacity(256 * 1024, File::open(file)?);
                let mut unit = parse_unit_ir(reader, workspace, index.lang)?;
                unit.file = file.clone();
                Ok::<_, io::Error>(unit)
            };
            read().map_err(|err| io::Error::new(err.kind(), format!("{}: {err}", file.display())))
        },
    )
    .into_iter()
    .collect::<io::Result<Vec<_>>>()?;
    let parse_ms = start.elapsed().as_secs_f64() * 1000.0;
    let mut scan = Scan::contract_units_owned(units, index, index.lang);
    scan.ir_bytes = sizes.iter().sum();
    scan.parse_ms = parse_ms;
    Ok(scan)
}

/// Projects each unit onto the merged Atlas function index and contracts the combined call graph.
pub fn contract_units(units: &[UnitIr], index: &DebugIndex, lang: Lang) -> Scan {
    let start = Instant::now();
    let table = SymTable::default();
    let modules = crate::par::map(
        units.len(),
        |i| units[i].weight(),
        |i| project_unit(&units[i], index, lang, Some(&table), |_| true),
    );
    finish_scan(modules, table, index, lang, start)
}

/// Projects and contracts each unit independently in parallel against one shared [`DebugIndex`],
/// keeping only functions for which `allow(unit_idx, fn_ord)` holds. Returns results in `units` order.
pub fn contract_units_filtered(
    units: &[UnitIr],
    index: &DebugIndex,
    lang: Lang,
    allow: impl Fn(usize, usize) -> bool + Sync,
) -> Vec<Scan> {
    crate::par::map(
        units.len(),
        |i| units[i].weight(),
        |i| contract_unit(&units[i], index, lang, |id| allow(i, id)),
    )
}

/// `f` of every unit by value, in parallel; the results are in `units` order.
pub(super) fn consume<U: Send, T: Send>(
    units: Vec<U>,
    weight: impl Fn(&U) -> usize,
    f: impl Fn(usize, U) -> T + Sync,
) -> Vec<T> {
    let weights: Vec<usize> = units.iter().map(weight).collect();
    let units: Vec<_> = units.into_iter().map(|u| Mutex::new(Some(u))).collect();
    crate::par::map(
        units.len(),
        |i| weights[i],
        |i| {
            let unit = units[i].lock().unwrap().take();
            f(i, unit.expect("each unit is taken once"))
        },
    )
}

fn contract_unit(
    unit: &UnitIr,
    index: &DebugIndex,
    lang: Lang,
    allow: impl Fn(usize) -> bool,
) -> Scan {
    let start = Instant::now();
    let table = SymTable::default();
    let module = project_unit(unit, index, lang, Some(&table), allow);
    finish_scan(vec![module], table, index, lang, start)
}

fn finish_scan(
    modules: Vec<Module>,
    table: SymTable,
    index: &DebugIndex,
    lang: Lang,
    start: Instant,
) -> Scan {
    let names = table.into_names();
    let (nodes, totals, mut cpp) = graph(modules, names.bound(), index, lang);
    let id = |i: usize| index.ids[i].clone();
    let paths = contract(&nodes, lang);
    for (&from, (_, dead)) in &mut cpp.dead {
        dead.retain(|&to| !paths.contains_key(&(from, to, false)));
    }
    // Two functions can share an id, so order the pairs by ordinal before sorting them by id.
    let mut paths: Vec<_> = paths.into_iter().collect();
    paths.sort_unstable_by_key(|&(key, _)| key);
    let mut pairs: Vec<_> = paths
        .into_iter()
        .map(|((from, to, direct), chain)| Pair {
            from: id(from),
            to: id(to),
            direct,
            lang,
            sample_ir_chain: chain
                .into_iter()
                .map(|arc| Step {
                    file: totals.files[arc.module].clone(),
                    line: arc.line,
                    symbol: match arc.to {
                        Target::Node(i) => names.name(nodes[i].symbol).into(),
                        Target::Boundary(i) => id(i),
                    },
                })
                .collect(),
        })
        .collect();
    pairs.sort_unstable_by(|a, b| (&a.from, &a.to, a.direct).cmp(&(&b.from, &b.to, b.direct)));
    Scan {
        pairs,
        registrations: totals
            .registrations
            .into_iter()
            .map(|(from, to)| (id(from), id(to)))
            .collect(),
        defined_ids: totals.defined.into_iter().map(id).collect(),
        mono_targets: totals.mono.into_iter().map(id).collect(),
        vtable_owners: totals
            .owners
            .into_iter()
            .map(|(owner, slots)| {
                let slots = slots.into_iter().map(id).collect();
                (names.name(owner).to_owned(), slots)
            })
            .collect(),
        call_sites: cpp
            .sites
            .into_iter()
            .map(|(from, sites)| {
                let sites = sites.into_iter().map(|(line, site)| {
                    let site = CppCallSite {
                        targets: site.targets.into_iter().map(id).collect(),
                        indirect_ssa: site.indirect_ssa,
                        incomplete: site.incomplete,
                    };
                    (line, site)
                });
                (id(from), sites.collect())
            })
            .collect(),
        dead_nrvo: cpp
            .dead
            .into_iter()
            .filter(|(_, (_, targets))| !targets.is_empty())
            .map(|(from, (_, targets))| (id(from), targets.into_iter().map(id).collect()))
            .collect(),
        vtable_targets: totals.vtable.into_iter().map(id).collect(),
        unresolved_targets: totals.unresolved.into_iter().map(id).collect(),
        ambiguous_debug_map: totals.ambiguous,
        indirect_ssa_calls: totals.ssa,
        ir_bytes: 0,
        parse_ms: 0.0,
        contract_ms: start.elapsed().as_secs_f64() * 1000.0,
        workspace_definitions: (lang == Lang::Cpp).then_some(totals.workspace_definitions),
        unmapped_workspace_definitions: (lang == Lang::Cpp)
            .then_some(totals.unmapped_workspace_definitions),
        mapped_units: totals.mapped_units,
        trait_calls: totals.trait_calls,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn unit(file: &str, defs: &[(&str, u32, &[&str])]) -> UnitIr {
        let definitions: Vec<_> = (defs.iter().zip(1..))
            .map(|((symbol, _, calls), debug)| {
                let calls: Vec<_> = (calls.iter().zip(1..))
                    .map(|(callee, line)| json!({"symbol": callee, "debug": 50 + debug, "line": line}))
                    .collect();
                json!({"symbol": symbol, "local": false, "debug": debug, "calls": calls})
            })
            .collect();
        let subprograms: Vec<_> = (defs.iter().zip(1..))
            .map(|((symbol, line, _), id)| json!([id, 100, line, symbol]))
            .collect();
        let locations: BTreeMap<_, _> = (1..=defs.len())
            .map(|id| {
                (
                    (50 + id).to_string(),
                    json!({"scope": id, "parent": null, "line": 7}),
                )
            })
            .collect();
        serde_json::from_value(json!({
            "file": file, "definitions": definitions, "vtable": [], "ssa": 1,
            "metadata": {"files": {"100": "src/a.cc"}, "unit": 100, "subprograms": subprograms,
                         "scopes": {}, "locations": locations},
        }))
        .unwrap()
    }

    /// `run` calls an adapter of the other unit, which reaches `leaf` and a cycle without targets.
    #[test]
    fn owned_units_scan_as_borrowed_ones() {
        let mut index = DebugIndex::new_cpp([
            ("src/a.cc", 10, "run", "run", ""),
            ("src/a.cc", 20, "leaf", "leaf", ""),
        ]);
        index.track_trait_lines([(0, 7)]);
        let units = vec![
            unit("a.ll", &[("run", 10, &["adapter"]), ("leaf", 20, &[])]),
            unit(
                "b.ll",
                &[
                    ("adapter", 90, &["idle", "leaf"]),
                    ("idle", 91, &["spin"]),
                    ("spin", 92, &["idle"]),
                ],
            ),
        ];
        let borrowed = contract_units(&units, &index, Lang::Cpp);
        let filtered = contract_units_filtered(&units, &index, Lang::Cpp, |_, id| id == 0);
        let owned = Scan::contract_units_owned(units, &index, Lang::Cpp);
        for scan in [&borrowed, &owned] {
            let [pair] = &scan.pairs[..] else {
                panic!("{:?}", scan.pairs)
            };
            assert_eq!(
                (&*pair.from, &*pair.to, pair.direct),
                ("run", "leaf", false)
            );
            let chain: Vec<_> = (pair.sample_ir_chain.iter())
                .map(|s| (s.file.to_str().unwrap(), s.line, &*s.symbol))
                .collect();
            assert_eq!(chain, [("a.ll", 1, "adapter"), ("b.ll", 2, "leaf")]);
            let site = &scan.call_sites["run"][&7];
            assert_eq!(site.targets, HashSet::from(["leaf".to_string()]));
            assert!(!site.incomplete);
            assert_eq!((scan.mapped_units(), scan.indirect_ssa_calls), (2, 2));
        }
        let defined: Vec<_> = filtered.iter().map(|s| s.defined_ids.len()).collect();
        assert_eq!(defined, [1, 0]);
    }

    type Dead = HashMap<String, HashSet<String>>;
    type Sites = BTreeMap<(String, u32), (BTreeSet<String>, bool)>;

    /// Random units over shared and local functions, a third of the definitions outside the index,
    /// with indirect calls, dead cleanups and calls inlined from other functions.
    fn random_units(seed: u64) -> Vec<UnitIr> {
        let mut state = seed;
        let mut below = |n: u64| {
            state = (state.wrapping_mul(6_364_136_223_846_793_005))
                .wrapping_add(1_442_695_040_888_963_407);
            (state >> 33) % n
        };
        let mut unit = |u: u64| {
            let (mut definitions, mut subprograms) = (Vec::new(), Vec::new());
            let (mut locations, mut dead) = (serde_json::Map::new(), Vec::new());
            for f in (0..12).filter(|_| below(3) > 0).collect::<Vec<u64>>() {
                // f10 and f11 are lambdas on lines of f0; "main" is another function in each unit
                let (line, symbol) = match f {
                    9 => (10 * (1 + u % 3), "main".to_string()),
                    10.. => (11 + f % 2, format!("_ZZ2f0vENK3$_{f}clEv")),
                    _ => (10 * (f + 1), format!("f{f}")),
                };
                let name = match f {
                    9 => format!("f{}", u % 3),
                    10.. => "operator()".to_string(),
                    _ => format!("f{f}"),
                };
                subprograms.push(json!([f + 1, 100, line, name]));
                let calls: Vec<_> = (0..below(6))
                    .map(|_| {
                        let at = 1000 + locations.len() as u64;
                        let parent = (below(4) == 0).then(|| {
                            let outer = json!({"scope": 500 + f, "parent": null, "line": 7});
                            locations.insert((at + 5000).to_string(), outer);
                            at + 5000
                        });
                        let inlined = below(12) + 1;
                        let scope = if parent.is_some() { inlined } else { 500 + f };
                        locations.insert(
                            at.to_string(),
                            json!({"scope": scope, "parent": parent, "line": 5 + below(4)}),
                        );
                        if below(3) == 0 {
                            dead.push(at);
                        }
                        let callee = (below(8) > 0).then(|| match below(13) {
                            9 => "main".to_string(),
                            n @ 10..=11 => format!("_ZZ2f0vENK3$_{n}clEv"),
                            n => format!("f{n}"),
                        });
                        json!({"symbol": callee, "debug": at, "line": at})
                    })
                    .collect();
                definitions.push(json!({"symbol": symbol, "local": f == 8, "debug": f + 1,
                    "calls": calls}));
            }
            let scopes: BTreeMap<_, _> = (0..12).map(|f| ((500 + f).to_string(), f + 1)).collect();
            serde_json::from_value(json!({
                "file": format!("{u}.ll"), "definitions": definitions, "vtable": [], "ssa": 0,
                "dead_cleanups": dead,
                "metadata": {"files": {"100": "src/a.cc"}, "unit": 100, "subprograms": subprograms,
                             "scopes": scopes, "locations": locations},
            }))
            .unwrap()
        };
        (0..6).map(&mut unit).collect()
    }

    fn sites_of(scans: &[Scan]) -> Sites {
        let mut all = Sites::new();
        for (id, lines) in scans.iter().flat_map(|s| &s.call_sites) {
            for (&line, site) in lines {
                let old = all.entry((id.clone(), line)).or_default();
                old.0.extend(site.targets.iter().cloned());
                old.1 |= site.incomplete;
            }
        }
        all
    }

    /// The cleanups dead in every one of `scans` that defines their function.
    fn dead_of(scans: &[Scan]) -> Dead {
        let defined: HashSet<_> = scans.iter().flat_map(|s| &s.defined_ids).collect();
        let dead = defined.into_iter().map(|id| {
            let mut sets = (scans.iter())
                .filter(|s| s.defined_ids.contains(id))
                .map(|s| s.dead_nrvo.get(id).cloned().unwrap_or_default());
            let first = sets.next().unwrap();
            (id.clone(), sets.fold(first, |a, b| &a & &b))
        });
        dead.filter(|(_, targets)| !targets.is_empty()).collect()
    }

    #[test]
    fn ordinal_scans_show_what_scans_by_id_do() {
        // ids in another order than the ordinals; f2, f5 and f8 are no functions of the index
        let kept = [0, 1, 3, 4, 6, 7];
        let names: Vec<_> = kept.iter().map(|f| format!("f{f}")).collect();
        let ids: Vec<_> = kept.iter().map(|f| format!("{}::f{f}", 9 - f)).collect();
        let mut index = DebugIndex::new_cpp_lines((0..kept.len()).map(|k| {
            let line = 10 * (kept[k] + 1);
            ("src/a.cc", (line, line + 5), &*ids[k], &*names[k], "")
        }));
        index.track_trait_lines((0..kept.len()).flat_map(|k| (5..8).map(move |line| (k, line))));
        let (mut sites, mut pairs, mut dead) = (0, 0, 0);
        for seed in 0..400 {
            let units = random_units(seed);
            let allow = |unit: usize, id: usize| !(unit + id).is_multiple_of(4);
            let whole = [contract_units(&units, &index, Lang::Cpp)];
            let apart = contract_units_filtered(&units, &index, Lang::Cpp, allow);
            for (scans, allow) in [
                (&whole[..], None),
                (
                    &apart[..],
                    Some(&allow as &(dyn Fn(usize, usize) -> bool + Sync)),
                ),
            ] {
                let got =
                    contract_units_cpp(units.clone(), UnitIr::weight, |unit| unit, &index, allow);
                for from in 0..kept.len() {
                    let want: Vec<_> = (scans.iter().flat_map(|s| &s.pairs))
                        .filter(|p| p.from == ids[from])
                        .map(|p| (&p.to, p.direct))
                        .collect();
                    let got: Vec<_> = (got.pairs.iter().filter(|p| p.0 == from))
                        .map(|&(_, to, direct)| (&ids[to], direct))
                        .collect();
                    assert_eq!(got, want, "seed {seed}");
                    pairs += got.len();
                }
                let id = |&i: &usize| ids[i].clone();
                let defined: HashSet<_> = got.defined.iter().map(id).collect();
                let want = scans.iter().flat_map(|s| s.defined_ids.clone()).collect();
                assert_eq!(defined, want, "seed {seed}");
                let mut got_sites = Sites::new();
                for (from, lines) in &got.call_sites {
                    for (&line, site) in lines {
                        let targets = site.targets.iter().map(id).collect();
                        got_sites.insert((id(from), line), (targets, site.incomplete));
                    }
                }
                assert_eq!(got_sites, sites_of(scans), "seed {seed}");
                sites += got_sites.values().filter(|site| !site.1).count();
                let got_dead: Dead = (got.dead_nrvo.iter())
                    .filter(|(_, targets)| !targets.is_empty())
                    .map(|(from, targets)| (id(from), targets.iter().map(id).collect()))
                    .collect();
                assert_eq!(got_dead, dead_of(scans), "seed {seed}");
                dead += got_dead.len();
            }
        }
        assert!(
            sites > 100 && pairs > 1000 && dead > 20,
            "{sites} {pairs} {dead}"
        );
    }
}
