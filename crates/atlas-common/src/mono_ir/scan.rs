use super::contract::contract;
use super::graph::{Target, graph};
use super::project::{Module, SymTable, project_unit};
use super::{CallLine, CppCallSite, DebugIndex, Lang, UnitIr, parse_unit_ir};
use atlas_model::fx::{FxHashMap, FxHashSet};
use serde::Serialize;
use serde::ser::SerializeStruct;
use std::borrow::Borrow;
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
        let table = Mutex::default();
        let modules = consume(units, |_, unit| {
            project_unit(&unit, index, lang, &table, |_| true)
        });
        finish_scan(modules, table, index, lang, start)
    }

    /// [`contract_units_filtered`], dropping each unit once it is contracted and handing its scan
    /// to `each` on the same thread. Returns the results of `each` in `units` order.
    pub fn contract_units_filtered_owned<T: Send>(
        units: Vec<UnitIr>,
        index: &DebugIndex,
        lang: Lang,
        allow: impl Fn(usize, usize) -> bool + Sync,
        each: impl Fn(Self) -> T + Sync,
    ) -> Vec<T> {
        consume(units, |i, unit| {
            each(contract_unit(unit, index, lang, |id| allow(i, id)))
        })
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
    let table = Mutex::default();
    let modules = crate::par::map(
        units.len(),
        |i| units[i].definitions.len(),
        |i| project_unit(&units[i], index, lang, &table, |_| true),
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
        |i| units[i].definitions.len(),
        |i| contract_unit(&units[i], index, lang, |id| allow(i, id)),
    )
}

/// `f` of every unit by value, in parallel; the results are in `units` order.
fn consume<T: Send>(units: Vec<UnitIr>, f: impl Fn(usize, UnitIr) -> T + Sync) -> Vec<T> {
    let weights: Vec<usize> = units.iter().map(|u| u.definitions.len()).collect();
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
    unit: impl Borrow<UnitIr>,
    index: &DebugIndex,
    lang: Lang,
    allow: impl Fn(usize) -> bool,
) -> Scan {
    let start = Instant::now();
    let table = Mutex::default();
    let module = project_unit(unit.borrow(), index, lang, &table, allow);
    drop(unit);
    finish_scan(vec![module], table, index, lang, start)
}

fn finish_scan(
    modules: Vec<Module>,
    table: Mutex<SymTable>,
    index: &DebugIndex,
    lang: Lang,
    start: Instant,
) -> Scan {
    let table = table.into_inner().unwrap();
    let (nodes, totals, mut cpp) = graph(modules, index, lang);
    let unresolved = &totals.unresolved;
    let id = |i: usize| index.ids[i].clone();
    for (from, sites) in &mut cpp.sites {
        for site in sites.values_mut() {
            site.incomplete |= site.indirect_ssa
                || site.targets.is_empty()
                || site.bodies != cpp.bodies[from]
                || unresolved.contains(from);
        }
    }
    let paths = contract(&nodes, lang);
    for (&from, dead) in &mut cpp.dead {
        dead.retain(|&to| !unresolved.contains(&from) && !paths.contains_key(&(from, to, false)));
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
                        Target::Node(i) => table.name(nodes[i].symbol).into(),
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
                (table.name(owner).to_owned(), slots)
            })
            .collect(),
        call_sites: cpp
            .sites
            .into_iter()
            .filter(|(_, s)| !s.is_empty())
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
            .filter(|(_, targets)| !targets.is_empty())
            .map(|(from, targets)| (id(from), targets.into_iter().map(id).collect()))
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
        let owned = Scan::contract_units_owned(units.clone(), &index, Lang::Cpp);
        let allow = |_, id| id == 0;
        let each =
            Scan::contract_units_filtered_owned(units, &index, Lang::Cpp, allow, |scan| scan);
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
        for scans in [&filtered, &each] {
            let defined: Vec<_> = scans.iter().map(|s| s.defined_ids.len()).collect();
            assert_eq!(defined, [1, 0]);
        }
    }
}
