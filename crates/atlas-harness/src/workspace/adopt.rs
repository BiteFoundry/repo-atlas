//! How a supplied `--atlas` compares with S0, and what each `cpp.atlas_mode` does with it.
use crate::{
    baseline::{Manifest, matches_path_prefix},
    cdb_remap::{self, Coverage},
    config::AtlasMode,
    cpp,
    p4::slash,
    triage::{Candidate, metric},
};
use anyhow::{Result, ensure};
use atlas_engine::{CoverageSidecar, MetricsSidecar};
use atlas_model::{Atlas, schema::Function};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
    path::Path,
};

const SAMPLE: usize = 5;

/// The folder that the atlas's paths have in front of S0's, and where it came from.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StripPrefix {
    pub prefix: Option<String>,
    /// `explicit`, `source_subdir` or `common`.
    pub source: Option<&'static str>,
    /// Why no prefix was chosen.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}
impl StripPrefix {
    pub(crate) fn strip(&self, path: &str) -> String {
        let Some(prefix) = &self.prefix else {
            return path.to_owned();
        };
        let path = slash(path);
        if path.len() > prefix.len() && matches_path_prefix(&path, prefix) {
            path[prefix.len()..].trim_start_matches('/').to_owned()
        } else {
            path
        }
    }
}

/// S0's analyzed files by the path an atlas gives them, with their hashes.
fn s0_files(m: &Manifest) -> BTreeMap<&str, &str> {
    (m.files.iter())
        .filter(|e| !m.symlinks.contains_key(&e.workspace_rel))
        .filter_map(|e| Some((e.analysis_rel.as_deref()?, e.sha256.as_str())))
        .collect()
}

/// The prefix to strip from the atlas's paths. `strict` compares them as they are. An explicit prefix
/// is taken as given. `source_subdir` and then the folders that all paths share are taken only when
/// more paths are S0's without them, and of the shared folders only a single one that does this.
pub(crate) fn resolve_strip_prefix(
    mode: AtlasMode,
    explicit: Option<&str>,
    source_subdir: &Path,
    atlas: &Atlas,
    m: &Manifest,
) -> StripPrefix {
    if mode == AtlasMode::Strict {
        return StripPrefix::default();
    }
    let clean = |p: &str| {
        let p = slash(p);
        let p = p.strip_prefix("./").unwrap_or(&p).trim_end_matches('/');
        (!p.is_empty() && p != ".").then(|| p.to_owned())
    };
    let with = |prefix: String, source| StripPrefix {
        prefix: Some(prefix),
        source: Some(source),
        note: None,
    };
    if let Some(prefix) = explicit.and_then(clean) {
        return with(prefix, "explicit");
    }
    let mut paths: BTreeSet<&str> = cpp::base_units(atlas).iter().map(String::as_str).collect();
    paths.extend(atlas.file_hashes.iter().flatten().map(|(p, _)| p.as_str()));
    if paths.is_empty() {
        paths.extend(atlas.base.functions.iter().map(|f| f.file.as_str()));
    }
    // Files outside the indexed root say nothing about it.
    paths.retain(|p| {
        !p.starts_with('/') && !p.starts_with("../") && p.as_bytes().get(1) != Some(&b':')
    });
    let files = s0_files(m);
    let raw = paths.iter().filter(|p| files.contains_key(**p)).count();
    let aligns = |prefix: &str| {
        let strip = with(prefix.into(), "");
        let hits = paths.iter().filter(|p| {
            matches_path_prefix(p, prefix) && files.contains_key(strip.strip(p).as_str())
        });
        hits.count() > raw
    };
    if let Some(prefix) = clean(&source_subdir.to_string_lossy())
        && aligns(&prefix)
    {
        return with(prefix, "source_subdir");
    }
    let mut shared: Option<Vec<&str>> = None;
    for path in &paths {
        let mut dirs: Vec<_> = path.split('/').collect();
        dirs.pop();
        shared = Some(match shared {
            None => dirs,
            Some(s) => {
                let same = s.iter().zip(&dirs).take_while(|(a, b)| a == b).count();
                s[..same].to_vec()
            }
        });
    }
    let shared = shared.unwrap_or_default();
    let mut found: Vec<_> = (1..=shared.len())
        .map(|n| shared[..n].join("/"))
        .filter(|p| aligns(p))
        .collect();
    match found.len() {
        1 => with(found.remove(0), "common"),
        0 if raw > 0 || paths.is_empty() => StripPrefix::default(),
        0 => StripPrefix {
            note: Some("no common folder of the atlas paths leads to S0 files".into()),
            ..Default::default()
        },
        _ => StripPrefix {
            note: Some(format!(
                "ambiguous path prefix, one of {found:?}: set --atlas-strip-prefix"
            )),
            ..Default::default()
        },
    }
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UnitDiff {
    pub s0_total: usize,
    pub matched: usize,
    pub missing: usize,
    pub missing_sample: Vec<String>,
    pub extra: usize,
    pub extra_sample: Vec<String>,
}
#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HashDiff {
    pub compared: usize,
    pub matched: usize,
    pub mismatched: usize,
    pub mismatch_sample: Vec<String>,
    /// C and C++ files of S0 without a hash in the atlas, which has those of files with functions.
    pub missing_from_atlas: usize,
}
/// Every difference between a supplied atlas and S0, for stderr and
/// `baseline-summary.json["atlasAdopt"]`.
#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AdoptDiff {
    pub snapshot_id_match: bool,
    pub expected_snapshot_id: String,
    pub actual_snapshot_id: Option<String>,
    pub units: UnitDiff,
    pub file_hashes: HashDiff,
    pub strip_prefix: StripPrefix,
    /// The build report of an atlas without units could not be read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub report_error: Option<String>,
    /// From that report: the coverage and the sorted `compileConfig.units` for the adopted atlas.
    #[serde(skip)]
    pub legacy: Option<(Coverage, Vec<String>)>,
}

/// Compares everything, whatever differs first. `s0_units` is what `repo-atlas cdb units` prints for S0
/// and is not used for an atlas of another language. An atlas from 0.5.3 has no units, so they come
/// from its build report.
pub(crate) fn analyze_adopt_diff(
    base: &Atlas,
    report: Option<&Path>,
    m: &Manifest,
    s0_units: &[String],
    strip_prefix: StripPrefix,
) -> AdoptDiff {
    let actual = base.snapshot.as_ref().map(|s| s.id.clone());
    let mut d = AdoptDiff {
        snapshot_id_match: actual.as_ref() == Some(&m.snapshot_id),
        expected_snapshot_id: m.snapshot_id.clone(),
        actual_snapshot_id: actual,
        strip_prefix,
        ..Default::default()
    };
    if cpp::is_cpp(base) {
        let mut units = cpp::base_units(base);
        if units.is_empty()
            && let Some(path) = report
        {
            match cdb_remap::load_full_report_legacy(path, base) {
                Ok((coverage, mut found)) => {
                    found.sort();
                    units = &d.legacy.insert((coverage, found)).1;
                }
                Err(e) => d.report_error = Some(format!("{e:#}")),
            }
        }
        // A file can be compiled more than once.
        let mut counts = BTreeMap::<String, i64>::new();
        for unit in s0_units {
            *counts.entry(unit.clone()).or_default() += 1;
        }
        for unit in units {
            *counts.entry(d.strip_prefix.strip(unit)).or_default() -= 1;
        }
        let side = |sign: i64| {
            let odd = || counts.iter().filter(move |(_, n)| n.signum() == sign);
            let total = odd().map(|(_, n)| n.unsigned_abs() as usize).sum::<usize>();
            let sample = odd().map(|(unit, _)| unit.clone()).take(SAMPLE).collect();
            (total, sample)
        };
        let ((missing, missing_sample), (extra, extra_sample)) = (side(1), side(-1));
        d.units = UnitDiff {
            s0_total: s0_units.len(),
            matched: s0_units.len() - missing,
            missing,
            missing_sample,
            extra,
            extra_sample,
        };
    }
    let files = s0_files(m);
    let mut hashed = BTreeSet::new();
    let h = &mut d.file_hashes;
    for (path, hash) in base.file_hashes.iter().flatten() {
        let rel = d.strip_prefix.strip(path);
        if let Some((rel, sha)) = files.get_key_value(rel.as_str()) {
            hashed.insert(*rel);
            h.compared += 1;
            if hash.len() == 32 && sha.get(..32) == Some(hash) {
                h.matched += 1;
            } else {
                h.mismatched += 1;
                if h.mismatch_sample.len() < SAMPLE {
                    h.mismatch_sample.push((*rel).into());
                }
            }
        }
    }
    let sources = files.keys().filter(|f| cpp::is_c_file(f));
    h.missing_from_atlas = sources.filter(|f| !hashed.contains(*f)).count();
    d
}

impl AdoptDiff {
    /// What `strict` refuses, one line each.
    pub(crate) fn problems(&self) -> Vec<String> {
        let (u, h) = (&self.units, &self.file_hashes);
        let mut out = Vec::new();
        if !self.snapshot_id_match {
            out.push(format!(
                "S0 snapshot.id mismatch: name this S0 with repo-atlas migrate --snapshot-id {} or omit --atlas",
                self.expected_snapshot_id
            ));
        }
        out.extend(self.report_error.clone());
        if u.missing + u.extra > 0 {
            out.push(format!(
                "S0 compileConfig.units mismatch: missing {:?}, extra {:?}",
                u.missing_sample, u.extra_sample
            ));
        }
        if h.mismatched > 0 {
            let sample = h.mismatch_sample.join(", ");
            out.push(format!("S0 atlas file hash mismatch: {sample}"));
        }
        out
    }
}

pub(crate) fn format_adopt_diff_table(d: &AdoptDiff) -> String {
    let (u, h) = (&d.units, &d.file_hashes);
    let mut s = String::from("--atlas compared with S0\n");
    let mut row = |name: &str, text: String| writeln!(s, "  {name:<14} {text}").unwrap();
    let actual = d.actual_snapshot_id.as_deref().unwrap_or("none");
    row(
        "snapshot.id",
        if d.snapshot_id_match {
            format!("match ({actual})")
        } else {
            format!("mismatch: S0 {}, atlas {actual}", d.expected_snapshot_id)
        },
    );
    row(
        "compile units",
        format!(
            "{}/{} matched, {} missing {:?}, {} extra {:?}",
            u.matched, u.s0_total, u.missing, u.missing_sample, u.extra, u.extra_sample
        ),
    );
    row(
        "file hashes",
        format!(
            "{}/{} matched, {} mismatched {:?}, {} S0 sources not in the atlas",
            h.matched, h.compared, h.mismatched, h.mismatch_sample, h.missing_from_atlas
        ),
    );
    if let (Some(prefix), Some(source)) = (&d.strip_prefix.prefix, d.strip_prefix.source) {
        row("path prefix", format!("{prefix} stripped ({source})"));
    }
    if let Some(note) = &d.strip_prefix.note {
        row("path prefix", note.clone());
    }
    if let Some(e) = &d.report_error {
        row("build report", e.clone());
    }
    s
}

/// What S0 does with the supplied atlas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AtlasUse {
    /// It is S0's base.json. Nothing is parsed.
    Adopt,
    /// Index all of S0, with what the shared cache has.
    IndexS0,
    /// Index all of S0 and choose candidates from the atlas, saved as s0/triage-atlas.json.
    IndexS0AndTriage,
}
impl AtlasUse {
    /// `cpp.cache_errors` for this index: `partial` takes no failed parse from the cache.
    pub(crate) fn cache_errors(self, configured: bool) -> bool {
        configured && self != Self::IndexS0
    }
}

/// What to do about an atlas that `strict` refuses.
pub(crate) const MODE_HINT: &str = "hint: --atlas-mode partial indexes S0 with the shared cache, --atlas-mode candidates-only also picks candidates from this atlas";

/// Only `strict` fails on a difference. The caller has printed the table.
pub(crate) fn decide_atlas_use(mode: AtlasMode, d: &AdoptDiff) -> Result<AtlasUse> {
    Ok(match mode {
        AtlasMode::Partial => AtlasUse::IndexS0,
        AtlasMode::CandidatesOnly => AtlasUse::IndexS0AndTriage,
        AtlasMode::Strict => {
            let problems = d.problems();
            ensure!(problems.is_empty(), "{}\n{MODE_HINT}", problems.join("\n"));
            AtlasUse::Adopt
        }
    })
}

/// The atlas to save as s0/triage-atlas.json, with S0's paths so that the queue's path filters hold.
pub(crate) fn normalize_triage_atlas(mut atlas: Atlas, strip: &StripPrefix) -> Result<Atlas> {
    ensure!(
        cpp::is_cpp(&atlas) && !atlas.base.functions.is_empty(),
        "--atlas-mode candidates-only needs a C/C++ atlas with functions"
    );
    for f in &mut atlas.base.functions {
        f.file = strip.strip(&f.file);
        if let Some(site) = f.meta.as_mut().and_then(|m| m.decl_site.as_mut()) {
            site.file = strip.strip(&site.file);
        }
    }
    if let Some(config) = &mut atlas.compile_config {
        for unit in &mut config.units {
            *unit = strip.strip(unit);
        }
        config.units.sort();
    }
    for symbol in atlas.refs.iter_mut().flat_map(|r| &mut r.symbols) {
        symbol.file = strip.strip(&symbol.file);
    }
    if let Some(hashes) = &mut atlas.file_hashes {
        let n = hashes.len();
        *hashes = (std::mem::take(hashes).into_iter())
            .map(|(path, hash)| (strip.strip(&path), hash))
            .collect();
        ensure!(
            hashes.len() == n,
            "the path prefix {:?} makes two atlas files one",
            strip.prefix
        );
    }
    Ok(atlas)
}

/// Functions by file and one of their names. None when several share it.
type Names<'a> = BTreeMap<(&'a str, &'a str), Option<&'a Function>>;
fn names<'a>(atlas: &'a Atlas, name: impl Fn(&'a Function) -> Option<&'a str>) -> Names<'a> {
    let mut out = Names::new();
    for f in &atlas.base.functions {
        if let Some(name) = name(f) {
            out.entry((f.file.as_str(), name))
                .and_modify(|v| *v = None)
                .or_insert(Some(f));
        }
    }
    out
}

/// The functions of a triage atlas that `normalize_triage_atlas` made and their counterparts in the
/// parent's base.json, one to one: the one with the same file and symbol, or else the same file and
/// name. A function with no counterpart or several is left out.
pub(crate) struct ParentMap<'a> {
    functions: BTreeMap<&'a str, &'a Function>,
    parent: &'a Atlas,
}
impl<'a> ParentMap<'a> {
    pub(crate) fn new(triage: &'a Atlas, parent: &'a Atlas) -> Self {
        let symbols = [triage, parent].map(|a| names(a, |f| f.symbol.as_deref()));
        let plain = [triage, parent].map(|a| names(a, |f| Some(&f.name)));
        let find = |f: &'a Function| {
            let file = f.file.as_str();
            if let Some(symbol) = &f.symbol {
                let key = (file, symbol.as_str());
                if let Some(found) = symbols[1].get(&key) {
                    return symbols[0][&key].and(*found);
                }
            }
            let key = (file, f.name.as_str());
            let found = plain[0][&key].and(*plain[1].get(&key)?)?;
            // Its symbol makes it the counterpart of another function.
            let taken = |s: &String| symbols[0].contains_key(&(file, s.as_str()));
            (!found.symbol.as_ref().is_some_and(taken)).then_some(found)
        };
        let functions = triage.base.functions.iter();
        Self {
            functions: functions
                .filter_map(|f| Some((f.id.as_str(), find(f)?)))
                .collect(),
            parent,
        }
    }
    pub(crate) fn has(&self, id: &str) -> bool {
        self.functions.contains_key(id)
    }
    /// The parent's id of a function that is named by its id in either atlas. An id that both have
    /// is the parent's. Anything else, such as a command or a symbol, stays.
    pub(crate) fn to_parent<'s>(&'s self, id: &'s str) -> &'s str {
        if self.to_triage(id) != id {
            return id;
        }
        self.functions.get(id).map_or(id, |f| &f.id)
    }
    /// The reverse of `to_parent`.
    pub(crate) fn to_triage<'s>(&'s self, id: &'s str) -> &'s str {
        let mut functions = self.functions.iter();
        let own = functions.find(|(_, f)| f.id == id);
        own.map_or(id, |(triage, _)| triage)
    }
    /// Gives the parent's measurements to the counterparts. An entry that names no function of the
    /// parent, as in a `--metrics` file for the triage atlas, stays.
    pub(crate) fn metrics(&self, s: MetricsSidecar) -> MetricsSidecar {
        MetricsSidecar {
            profile: self.project(&s.profile),
            memory: self.project(&s.memory),
            ..s
        }
    }
    /// Gives the parent's coverage to the counterparts, as [`Self::metrics`] does. The tests name
    /// their symbols by position, so one without a counterpart is blanked, not removed.
    pub(crate) fn coverage(&self, mut s: CoverageSidecar) -> CoverageSidecar {
        let mut own: BTreeMap<&str, &str> = (self.parent.base.functions.iter())
            .map(|f| (f.id.as_str(), ""))
            .collect();
        own.extend(self.functions.iter().map(|(id, f)| (f.id.as_str(), *id)));
        for id in s.symbols.iter_mut().chain(&mut s.measured_zero_symbols) {
            if let Some(triage) = own.get(id.as_str()) {
                *id = (*triage).to_owned();
            }
        }
        s.measured_zero_symbols.retain(|id| !id.is_empty());
        s
    }
    fn project<T: Clone>(&self, of: &BTreeMap<String, T>) -> BTreeMap<String, T> {
        let functions = &self.parent.base.functions;
        let ids: BTreeSet<&str> = functions.iter().map(|f| f.id.as_str()).collect();
        let mut out = of.clone();
        out.retain(|id, _| !ids.contains(id.as_str()));
        for (id, f) in &self.functions {
            if let Some(m) = metric(of, f) {
                out.insert((*id).to_owned(), m.clone());
            }
        }
        out
    }
    /// The file and line of the type that a cluster shares. None for another candidate.
    fn type_site(&self, id: &str) -> Option<Option<(String, u32)>> {
        let symbol = id.strip_prefix("macro:type:")?;
        let mut symbols = self.parent.refs.iter().flat_map(|r| &r.symbols);
        let found = symbols.find(|s| s.symbol == symbol);
        Some(found.map(|s| (s.file.clone(), s.line)))
    }
    /// The parent's id of a candidate. None when one of its functions, or the type that a cluster
    /// shares, has no counterpart.
    pub(crate) fn candidate_id(&self, id: &str, members: &[String]) -> Option<String> {
        let Some(first) = members.first() else {
            return Some(self.functions.get(id)?.id.clone());
        };
        if !members.iter().all(|m| self.has(m)) {
            return None;
        }
        if let Some(site) = self.type_site(id) {
            return site.map(|_| id.to_owned());
        }
        // macro:<pattern>:<id of the first member>
        let head = id.strip_suffix(first.as_str())?;
        Some(format!("{head}{}", self.functions[first.as_str()].id))
    }
    /// The candidate with the parent's functions, if it has a `candidate_id`.
    pub(crate) fn candidate(&self, mut c: Candidate) -> Option<Candidate> {
        let id = self.candidate_id(&c.id, &c.members)?;
        if let Some(site) = self.type_site(&c.id) {
            c.type_def = site;
            (c.file, c.line) = c.type_def.clone()?;
        } else {
            let f = self.functions[c.members.first().unwrap_or(&c.id).as_str()];
            (c.file, c.line) = (f.file.clone(), f.line);
        }
        c.id = id;
        for m in &mut c.members {
            *m = self.functions[m.as_str()].id.clone();
        }
        Some(c)
    }
    /// The id and hash that the log has for the parent's function, as `ledger::exhausted` gives them.
    pub(crate) fn parent_fn_key(&self, triage_id: &str) -> Option<(String, String)> {
        let f = self.functions.get(triage_id)?;
        Some((f.id.clone(), f.hash.clone()))
    }
    /// `parent_fn_key` of a candidate: a cluster's hash is that of all its parent functions.
    pub(crate) fn parent_candidate_key(&self, c: &Candidate) -> Option<(String, String)> {
        let c = self.candidate(c.clone())?;
        let r = crate::triage::resolve_candidate(self.parent, &c)?;
        Some((r.id, r.fn_hash))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{baseline::ManifestEntry, fixture::temp};
    use serde_json::{Value, json};
    use std::fs;

    fn sha(c: char) -> String {
        c.to_string().repeat(64)
    }
    fn manifest(files: &[(&str, char)]) -> Manifest {
        Manifest {
            snapshot_id: "S0".into(),
            files: (files.iter())
                .map(|(path, c)| ManifestEntry {
                    workspace_rel: format!("product/{path}"),
                    analysis_rel: Some((*path).into()),
                    sha256: sha(*c),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }
    /// Functions are (id, symbol, name, file, line).
    fn atlas(
        snapshot: &str,
        units: &[&str],
        hashes: &[(&str, char)],
        functions: &[(&str, &str, &str, &str, u32)],
    ) -> Atlas {
        let functions: Vec<Value> = (functions.iter())
            .map(|(id, symbol, name, file, line)| {
                let mut f = json!({"id": id, "crate": "t", "name": name, "file": file,
                    "line": line, "code": "", "hash": id});
                if !symbol.is_empty() {
                    f["symbol"] = json!(symbol);
                }
                f
            })
            .collect();
        let hashes: BTreeMap<_, _> = (hashes.iter())
            .map(|(path, c)| (*path, c.to_string().repeat(32)))
            .collect();
        Atlas::from_value(json!({
            "schema": atlas_model::SCHEMA, "repo": {"name": "t", "lang": "cpp"},
            "snapshot": {"id": snapshot}, "compileConfig": {"units": units},
            "fileHashes": hashes, "crates": [{"id": "t", "name": "t"}],
            "base": {"commit": {"sha": "0"}, "functions": functions, "edges": [], "commands": []},
        }))
        .unwrap()
    }
    fn units(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).into()).collect()
    }
    fn explicit(prefix: &str) -> StripPrefix {
        StripPrefix {
            prefix: Some(prefix.into()),
            source: Some("explicit"),
            note: None,
        }
    }

    #[test]
    fn reports_every_difference_even_under_another_snapshot() {
        let m = manifest(&[("a.c", 'a'), ("b.c", 'b'), ("c.h", 'c'), ("README", 'd')]);
        let base = atlas(
            "other",
            &["a.c", "a.c", "x.c"],
            &[("a.c", 'a'), ("b.c", 'f'), ("/usr/include/z.h", 'e')],
            &[],
        );
        let s0 = units(&["a.c", "b.c", "b.c"]);
        let d = analyze_adopt_diff(&base, None, &m, &s0, StripPrefix::default());
        let v = json!(d);
        assert_eq!(v["snapshotIdMatch"], false);
        assert_eq!(v["expectedSnapshotId"], "S0");
        assert_eq!(v["actualSnapshotId"], "other");
        assert_eq!(
            v["units"],
            json!({"s0Total": 3, "matched": 1, "missing": 2, "missingSample": ["b.c"],
                "extra": 2, "extraSample": ["a.c", "x.c"]})
        );
        assert_eq!(
            v["fileHashes"],
            json!({"compared": 2, "matched": 1, "mismatched": 1, "mismatchSample": ["b.c"],
                "missingFromAtlas": 1})
        );
        let table = format_adopt_diff_table(&d);
        for text in [
            "S0 S0, atlas other",
            "1/3 matched, 2 missing",
            "1/2 matched",
        ] {
            assert!(table.contains(text), "{table}");
        }
        let e = decide_atlas_use(AtlasMode::Strict, &d)
            .unwrap_err()
            .to_string();
        for text in [
            "S0 snapshot.id mismatch: name this S0 with repo-atlas migrate --snapshot-id S0 ",
            "S0 compileConfig.units mismatch: missing [\"b.c\"], extra [\"a.c\", \"x.c\"]",
            "S0 atlas file hash mismatch: b.c",
            "--atlas-mode partial",
            "--atlas-mode candidates-only",
        ] {
            assert!(e.contains(text), "{text}: {e}");
        }
        assert!(!e.contains("--atlas compared with S0"), "{e}");
        let partial = decide_atlas_use(AtlasMode::Partial, &d).unwrap();
        assert_eq!(partial, AtlasUse::IndexS0);
        assert!(!partial.cache_errors(true));
        let triage = decide_atlas_use(AtlasMode::CandidatesOnly, &d).unwrap();
        assert_eq!(triage, AtlasUse::IndexS0AndTriage);
        assert!(triage.cache_errors(true) && !triage.cache_errors(false));
    }

    #[test]
    fn a_matching_atlas_is_adopted_only_by_strict() {
        let m = manifest(&[("a.c", 'a')]);
        let base = atlas("S0", &["a.c"], &[("a.c", 'a')], &[]);
        let d = analyze_adopt_diff(&base, None, &m, &units(&["a.c"]), StripPrefix::default());
        assert_eq!(
            decide_atlas_use(AtlasMode::Strict, &d).unwrap(),
            AtlasUse::Adopt
        );
        assert_eq!(
            decide_atlas_use(AtlasMode::Partial, &d).unwrap(),
            AtlasUse::IndexS0
        );
        // A hash of another length is no match.
        let mut short = base.clone();
        short.file_hashes = Some([("a.c".into(), "a".repeat(16))].into());
        let d = analyze_adopt_diff(&short, None, &m, &units(&["a.c"]), StripPrefix::default());
        assert!(decide_atlas_use(AtlasMode::Strict, &d).is_err());
    }

    #[test]
    fn units_of_an_old_atlas_come_from_its_report() {
        let dir = temp("adopt-legacy");
        let path = dir.join("report.json");
        let m = manifest(&[("a.c", 'a'), ("b.c", 'b')]);
        let base = atlas("S0", &[], &[("a.c", 'a')], &[]);
        let unit = |name: &str| json!({"unit": name, "status": "ok", "includes": []});
        let mut report = json!({"lang": "cpp", "targetsFrom": "cdb", "translationUnits": 2,
            "functions": 1, "unitCoverage": [unit("b.c"), unit("a.c")]});
        fs::write(&path, report.to_string()).unwrap();
        let s0 = units(&["a.c", "b.c"]);
        let run = || analyze_adopt_diff(&base, Some(&path), &m, &s0, StripPrefix::default());
        let d = run();
        assert_eq!(
            decide_atlas_use(AtlasMode::Strict, &d).unwrap(),
            AtlasUse::Adopt
        );
        let (coverage, found) = d.legacy.unwrap();
        assert_eq!((coverage.unit_coverage.len(), found), (2, s0.clone()));
        report["translationUnits"] = json!(3);
        fs::write(&path, report.to_string()).unwrap();
        let e = decide_atlas_use(AtlasMode::Strict, &run()).unwrap_err();
        assert!(e.to_string().contains("not the report of a complete"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_prefix_is_stripped_outside_strict_only() {
        let m = manifest(&[("core/a.c", 'a'), ("lib/b.c", 'b')]);
        let base = atlas(
            "S0",
            &["product/core/a.c", "product/lib/b.c"],
            &[("product/core/a.c", 'a')],
            &[],
        );
        let s0 = units(&["core/a.c", "lib/b.c"]);
        let subdir = Path::new("./product/");
        let resolve = |mode, explicit| resolve_strip_prefix(mode, explicit, subdir, &base, &m);
        let raw = resolve(AtlasMode::Strict, Some("product"));
        assert_eq!(raw, StripPrefix::default());
        let d = analyze_adopt_diff(&base, None, &m, &s0, raw);
        assert_eq!((d.units.matched, d.file_hashes.compared), (0, 0));
        for mode in [AtlasMode::Partial, AtlasMode::CandidatesOnly] {
            let strip = resolve(mode, None);
            assert_eq!(strip.source, Some("source_subdir"));
            let d = analyze_adopt_diff(&base, None, &m, &s0, strip);
            assert_eq!((d.units.matched, d.file_hashes.matched), (2, 1));
            assert!(format_adopt_diff_table(&d).contains("product stripped (source_subdir)"));
            // Taken as given, although it aligns nothing.
            assert_eq!(resolve(mode, Some("else/")), explicit("else"));
        }
        assert_eq!(explicit("product").strip("product2/a.c"), "product2/a.c");
        assert_eq!(explicit("product").strip("product"), "product");
    }

    #[test]
    fn a_common_prefix_is_taken_only_when_one_fits() {
        let partial = |m: &Manifest, base: &Atlas| {
            resolve_strip_prefix(AtlasMode::Partial, None, Path::new("."), base, m)
        };
        let m = manifest(&[("core/a.c", 'a'), ("lib/b.c", 'b')]);
        let base = atlas(
            "S0",
            &["w/x/core/a.c", "w/x/lib/b.c"],
            &[("/usr/z.h", 'z')],
            &[],
        );
        let strip = partial(&m, &base);
        assert_eq!(strip.prefix.as_deref(), Some("w/x"));
        assert_eq!(strip.source, Some("common"));

        // Both x/a.c and a.c are in S0.
        let m = manifest(&[("x/a.c", 'a'), ("a.c", 'b')]);
        let base = atlas("S0", &["w/x/a.c"], &[], &[]);
        let strip = partial(&m, &base);
        assert_eq!(strip.prefix, None);
        assert!(strip.note.as_ref().unwrap().contains("ambiguous"));
        let d = analyze_adopt_diff(&base, None, &m, &[], strip);
        assert!(format_adopt_diff_table(&d).contains("--atlas-strip-prefix"));

        // The paths are S0's already, although they share a folder.
        let m = manifest(&[("core/a.c", 'a')]);
        let base = atlas("S0", &["core/a.c"], &[], &[]);
        assert_eq!(partial(&m, &base), StripPrefix::default());
        let base = atlas("S0", &["q/r.c"], &[], &[]);
        assert!(partial(&m, &base).note.unwrap().contains("no common"));
    }

    fn candidate(id: &str, members: &[&str]) -> Candidate {
        Candidate {
            id: id.into(),
            kind: "nested_loop".into(),
            file: "old".into(),
            line: 1,
            score: 1.0,
            reason: String::new(),
            commands: 0,
            tests: 0,
            members: units(members),
            type_def: None,
            brief: None,
        }
    }

    #[test]
    fn candidates_move_to_unique_parent_functions() {
        let triage = atlas(
            "T",
            &[],
            &[("p/a.c", 'a')],
            &[
                ("t1", "c:@F@f", "f", "p/a.c", 1),
                ("t2", "c:@F@old", "g", "p/a.c", 2),
                ("t3", "", "twice", "p/a.c", 3),
                ("t4", "c:@F@gone", "gone", "p/a.c", 4),
                ("t5", "c:@F@o#I#", "over", "p/a.c", 5),
                ("t6", "c:@F@o#d#", "over", "p/a.c", 6),
            ],
        );
        let mut parent = atlas(
            "S0",
            &[],
            &[],
            &[
                ("s1", "c:@F@f", "f", "a.c", 11),
                ("s2", "c:@F@new", "g", "a.c", 12),
                ("s3", "", "twice", "a.c", 13),
                ("s4", "", "twice", "a.c", 14),
                ("s5", "c:@F@o#I#", "over", "a.c", 15),
                ("s6", "c:@F@f", "f", "b.c", 16),
            ],
        );
        parent.refs = serde_json::from_value(json!({
            "symbols": [{"symbol": "c:@S@T", "name": "T", "kind": "type", "file": "t.h", "line": 7}],
            "byFn": {}
        }))
        .unwrap();
        let list = || {
            vec![
                candidate("t1", &[]),
                candidate("t2", &[]),
                candidate("t3", &[]),
                candidate("t4", &[]),
                candidate("t5", &[]),
                candidate("t6", &[]),
                candidate("unknown", &[]),
                candidate("macro:chain:t2", &["t2", "t1"]),
                candidate("macro:struct:t1", &["t1", "t3"]),
                candidate("macro:type:c:@S@T", &["t1", "t5"]),
                candidate("macro:type:c:@S@Gone", &["t1", "t5"]),
            ]
        };
        let check = |found: Vec<Candidate>| {
            let rows: Vec<_> = (found.iter())
                .map(|c| (c.id.as_str(), c.file.as_str(), c.line, c.members.join(" ")))
                .collect();
            assert_eq!(
                rows,
                [
                    ("s1", "a.c", 11, String::new()),
                    ("s2", "a.c", 12, String::new()),
                    ("s5", "a.c", 15, String::new()),
                    ("macro:chain:s2", "a.c", 12, "s2 s1".into()),
                    ("macro:type:c:@S@T", "t.h", 7, "s1 s5".into()),
                ]
            );
            assert_eq!(found[4].type_def, Some(("t.h".into(), 7)));
            for c in &found {
                assert!(crate::triage::resolve_candidate(&parent, c).is_some());
            }
        };
        let normal = normalize_triage_atlas(triage, &explicit("p")).unwrap();
        assert_eq!(normal.base.functions[0].file, "a.c");
        assert!(normal.file_hashes.as_ref().unwrap().contains_key("a.c"));
        let map = ParentMap::new(&normal, &parent);
        check(
            list()
                .into_iter()
                .filter_map(|c| map.candidate(c))
                .collect(),
        );

        // The parent's function belongs to t1, whose symbol it has, and not to another name's.
        let twins = [
            ("t1", "s:f", "f", "a.c", 1),
            ("t2", "s:gone", "g", "a.c", 2),
        ];
        let twins = atlas("T", &[], &[], &twins);
        let one = atlas("S0", &[], &[], &[("s1", "s:f", "g", "a.c", 1)]);
        let map = ParentMap::new(&twins, &one);
        assert!(map.has("t1") && !map.has("t2"));
    }

    /// a calls b and gone, which the parent does not have.
    #[test]
    fn measurements_follow_the_functions_and_clusters_leave_unknown_ones_out() {
        use crate::config::{Objective, Scope};
        let code = "fn f() {}";
        let functions = ["a", "b", "gone"].map(|id| (id, 1, code));
        let edges = [("a", "b", 0), ("a", "gone", 0)];
        let triage = crate::fixture::atlas(&functions, &edges, &[], &["a"]);
        let mut parent = crate::fixture::atlas(&functions[..2], &[], &[], &[]);
        for f in &mut parent.base.functions {
            f.id = format!("core::{}", f.id);
        }
        let sidecar = MetricsSidecar::from_json(
            r#"{"schema":"repo-atlas-metrics/1",
            "profile":{"core::a":{"selfPct":60},"core::b":{"selfPct":10},"gone":{"selfPct":30}},
            "memory":{"core::b":{"allocPct":7}}}"#,
        );
        let map = ParentMap::new(&triage, &parent);
        let sidecar = map.metrics(sidecar.unwrap());
        assert_eq!(
            sidecar.profile.keys().collect::<Vec<_>>(),
            ["a", "b", "gone"]
        );
        assert_eq!(sidecar.profile["a"].self_pct, 60.0);
        assert_eq!(sidecar.memory["b"].alloc_pct, 7.0);
        let pick = |parent: Option<&ParentMap>| {
            crate::triage::rsi_candidates_scoped_with_memory(
                &triage,
                &crate::fixture::run_args(&[]).queue,
                Objective::Runtime,
                Some(&sidecar),
                &[],
                &Default::default(),
                &Default::default(),
                None,
                Scope::Macro,
                Path::new("."),
                &Default::default(),
                None,
                parent,
            )
            .unwrap()
        };
        assert_eq!(pick(None)[0].members, ["a", "gone", "b"]);
        let found: Vec<_> = (pick(Some(&map)).into_iter())
            .filter_map(|c| map.candidate(c))
            .collect();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "macro:chain:core::a");
        assert_eq!(found[0].members, ["core::a", "core::b"]);
    }

    /// The chains of a and f have the same functions, so only one of them is chosen.
    #[test]
    fn a_failed_cluster_displaces_no_other_whatever_the_ids_of_the_atlas() {
        use crate::{
            config::{Objective, Scope},
            memory::{MemoryHint, MemoryView},
        };
        let functions = ["a", "f"].map(|id| (id, 1, "fn f() {}"));
        let triage = crate::fixture::atlas(&functions, &[("a", "f", 0)], &[], &["a"]);
        let mut parent = triage.clone();
        for f in &mut parent.base.functions {
            f.id = format!("core::{}", f.id);
        }
        let map = ParentMap::new(&triage, &parent);
        for (id, own, theirs) in [
            ("a", "a", "core::a"),
            ("core::a", "a", "core::a"),
            ("other", "other", "other"),
        ] {
            assert_eq!((map.to_triage(id), map.to_parent(id)), (own, theirs));
        }
        let sidecar = MetricsSidecar::from_json(
            r#"{"schema":"repo-atlas-metrics/1","profile":{"a":{"selfPct":9},"f":{"selfPct":9}}}"#,
        )
        .unwrap();
        let mut memory = MemoryView::default();
        let hint = MemoryHint {
            demote: true,
            ..Default::default()
        };
        (memory.by_candidate).insert("macro:chain:core::a".into(), hint);
        let pick = |memory: &MemoryView| {
            let found = crate::triage::rsi_candidates_scoped_with_memory(
                &triage,
                &crate::fixture::run_args(&[]).queue,
                Objective::Runtime,
                Some(&sidecar),
                &[],
                &Default::default(),
                &Default::default(),
                None,
                Scope::Macro,
                Path::new("."),
                &Default::default(),
                Some(memory),
                Some(&map),
            );
            let found = found.unwrap().into_iter();
            found
                .map(|c| map.candidate(c).unwrap().id)
                .collect::<Vec<_>>()
        };
        assert_eq!(pick(&memory), ["macro:chain:core::f"]);
        memory.policy.retry_memory = true;
        assert_eq!(pick(&memory), ["macro:chain:core::a"]);
    }

    #[test]
    fn a_triage_atlas_needs_functions_and_distinct_files() {
        let one = [("t1", "", "f", "p/a.c", 1)];
        let strip = explicit("p");
        assert!(normalize_triage_atlas(atlas("T", &[], &[], &[]), &strip).is_err());
        let clash = atlas("T", &[], &[("a.c", 'a'), ("p/a.c", 'b')], &one);
        assert!(normalize_triage_atlas(clash, &strip).is_err());
    }
}
