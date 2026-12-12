use super::contract::contract;
use super::graph::{Target, graph};
use super::project::{Frame, Module, project_unit, project_unit_with};
use super::{CallLine, CppCallSite, DebugIndex, Lang, UnitIr, parse_unit_ir};
use serde::Serialize;
use serde::ser::SerializeStruct;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufReader};
use std::path::{Path, PathBuf};
use std::time::Instant;

#[derive(Debug, Serialize)]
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
    trait_calls: HashMap<CallLine, TraitCalls>,
}

impl Scan {
    pub fn mapped_units(&self) -> usize {
        self.mapped_units
    }

    pub fn trait_calls(&self, line: CallLine) -> Option<(bool, &HashSet<usize>)> {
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
    pub(super) targets: HashSet<usize>,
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
    let mut scan = contract_units(&units, index, index.lang);
    scan.ir_bytes = sizes.iter().sum();
    scan.parse_ms = parse_ms;
    Ok(scan)
}

/// Projects each unit onto the merged Atlas function index and contracts the combined call graph.
pub fn contract_units(units: &[UnitIr], index: &DebugIndex, lang: Lang) -> Scan {
    let start = Instant::now();
    let modules = crate::par::map(
        units.len(),
        |i| units[i].definitions.len(),
        |i| project_unit(&units[i], index, lang),
    );
    finish_scan(units, modules, index, lang, start)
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
        |i| {
            let start = Instant::now();
            let unit = std::slice::from_ref(&units[i]);
            let module = project_unit_with(&units[i], index, lang, |id| allow(i, id));
            finish_scan(unit, vec![module], index, lang, start)
        },
    )
}

fn finish_scan(
    units: &[UnitIr],
    modules: Vec<Module<'_>>,
    index: &DebugIndex,
    lang: Lang,
    start: Instant,
) -> Scan {
    let mut trait_calls = HashMap::new();
    let mut registrations = BTreeSet::new();
    let (nodes, vtable, mut cpp) = graph(
        units,
        &modules,
        index,
        lang,
        &mut trait_calls,
        &mut registrations,
    );
    let id = |i: usize| index.ids[i].clone();
    let unresolved: HashSet<_> = modules
        .iter()
        .flat_map(|m| m.unresolved.iter().copied())
        .collect();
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
                    file: units[arc.module].file.clone(),
                    line: arc.line,
                    symbol: match arc.to {
                        Target::Node(i) => nodes[i].symbol.into(),
                        Target::Boundary(i) => id(i),
                    },
                })
                .collect(),
        })
        .collect();
    pairs.sort_unstable_by(|a, b| (&a.from, &a.to, a.direct).cmp(&(&b.from, &b.to, b.direct)));
    Scan {
        pairs,
        registrations: registrations
            .into_iter()
            .map(|(from, to)| (id(from), id(to)))
            .collect(),
        defined_ids: modules
            .iter()
            .flat_map(|m| &m.definitions)
            .filter_map(|d| match d.frame {
                Frame::Workspace(i) => Some(id(i)),
                _ => None,
            })
            .collect(),
        mono_targets: modules
            .iter()
            .flat_map(|m| m.mono.iter().copied())
            .map(id)
            .collect(),
        vtable_owners: cpp.owners,
        call_sites: cpp
            .sites
            .into_iter()
            .filter(|(_, s)| !s.is_empty())
            .map(|(from, s)| (id(from), s))
            .collect(),
        dead_nrvo: cpp
            .dead
            .into_iter()
            .filter(|(_, targets)| !targets.is_empty())
            .map(|(from, targets)| (id(from), targets.into_iter().map(id).collect()))
            .collect(),
        vtable_targets: vtable.into_iter().map(id).collect(),
        unresolved_targets: unresolved.into_iter().map(id).collect(),
        ambiguous_debug_map: modules.iter().map(|m| m.ambiguous).sum(),
        indirect_ssa_calls: units.iter().map(|u| u.ssa).sum(),
        ir_bytes: 0,
        parse_ms: 0.0,
        contract_ms: start.elapsed().as_secs_f64() * 1000.0,
        workspace_definitions: (lang == Lang::Cpp)
            .then(|| modules.iter().map(|m| m.workspace_definitions).sum()),
        unmapped_workspace_definitions: (lang == Lang::Cpp).then(|| {
            modules
                .iter()
                .map(|m| m.unmapped_workspace_definitions)
                .sum()
        }),
        mapped_units: units.iter().filter(|u| u.metadata.unit.is_some()).count(),
        trait_calls,
    }
}
