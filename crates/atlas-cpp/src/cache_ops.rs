//! Read-only C/C++ parse cache inspection, statistics, and integrity verification (Lane 1).
//!
//! Nothing here makes a folder or writes to one. A symlink where the cache has its own folder or
//! file, and a file that cannot be read, is an error; a file that can be read but not used is
//! counted, or listed as corrupt. [`cache_stats`] and [`verify_cache`] load no libclang.
use crate::cache::{self, Cache, Files, Kind, MatchReason, there};
use crate::pch::Store;
use anyhow::Context;
use atlas_common::config::Config;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// How many missed units [`CacheInspectReport::miss_samples`] shows.
const MISS_SAMPLES: usize = 20;

/// What `cache stats` tells.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheStatsReport {
    pub cache_dir: PathBuf,
    pub exists: bool,
    pub meta: MetaStats,
    pub entries: EntriesStats,
    pub pch: PchStoreStats,
}

/// What the cache says of itself (`.cache-meta.json`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MetaStats {
    pub extract_version: u32,
    pub format: String,
    pub salt16: String,
    pub obsolete_salts: BTreeSet<String>,
    /// the file is there and ours
    pub valid: bool,
}

/// The files of the cache folder other than its metadata.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntriesStats {
    pub total_files: usize,
    pub total_bytes: u64,
    /// entries whose list cannot be read
    pub corrupt_files: usize,
    /// `live`, `temporary`, `legacyFormat`, `legacyKey`, `obsoleteSalt`, `unknown`
    pub by_kind: BTreeMap<&'static str, KindStats>,
    /// the entries of this format by their `salt16`
    pub by_salt: BTreeMap<String, SaltStats>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KindStats {
    pub files: usize,
    pub bytes: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SaltStats {
    pub files: usize,
    pub bytes: u64,
    pub variants: usize,
    /// failed, with errors or without an `#include`
    pub error_variants: usize,
    pub raw_payload_bytes: u64,
    pub compressed_payload_bytes: u64,
}

/// The files of the PCH folder beside the cache.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PchStoreStats {
    pub total_files: usize,
    pub total_bytes: u64,
    pub manifests: ManifestCounts,
    pub pch_files: usize,
    /// PCHs no live manifest names
    pub orphan_pch_files: usize,
    pub orphan_pch_bytes: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManifestCounts {
    pub live: usize,
    pub obsolete: usize,
    pub corrupt: usize,
}

/// What `cache verify` found.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheVerifyReport {
    pub cache_dir: PathBuf,
    pub exists: bool,
    pub deep: bool,
    pub entries: usize,
    /// results that were read whole
    pub variants: usize,
    pub manifests: usize,
    /// PCHs the manifests name
    pub pch_files: usize,
    pub corrupt_entries: Vec<CorruptEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CorruptEntry {
    pub path: PathBuf,
    pub reason: String,
}

/// What a build would find in the cache (`cache inspect`).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheInspectReport {
    pub cache_dir: PathBuf,
    pub exists: bool,
    pub total_units: usize,
    pub hits: usize,
    pub misses: usize,
    pub hit_rate_pct: f64,
    /// the hits' results as they are packed
    pub cached_payload_bytes: u64,
    pub miss_reasons: BTreeMap<&'static str, usize>,
    /// the first misses in the units' order
    pub miss_samples: Vec<MissSample>,
    pub cache_overview: CacheOverview,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MissSample {
    pub unit: String,
    pub reason: &'static str,
    /// the file the reason is about
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Whose entries the cache has: a unit's key holds the salt, so one with no entry may have one of
/// another libclang or extraction.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheOverview {
    pub active_salt16: String,
    pub obsolete_salt_files: usize,
    pub other_salt_files: usize,
    pub legacy_format_files: usize,
    pub legacy_key_files: usize,
}

/// The files of the cache in `dir`, sorted; an error when one the cache names so is no
/// regular file.
fn listed(dir: &Path) -> anyhow::Result<Files> {
    let failed = || format!("{} 읽기 실패", dir.display());
    let obsolete = cache::obsolete_salts(dir).with_context(failed)?;
    let mut files = cache::scan(dir, &obsolete).with_context(failed)?;
    cache::refuse_irregular(&files, |name| {
        cache::is_hex(name, 2) || cache::entry_kind(name, &obsolete) != Kind::Unknown
    })?;
    files.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(files)
}

/// The `salt16` in the name of an entry of this format.
fn salt_of(path: &Path) -> Option<&str> {
    let name = path.file_name()?.to_str()?;
    cache::split_salt(name).0.filter(|_| cache::is_entry(path))
}

/// What the cache in `cache_dir` (none: the default one) and its PCH folder hold.
pub fn cache_stats(cache_dir: Option<&Path>) -> anyhow::Result<CacheStatsReport> {
    let (dir, exists, _) = cache::cache_dirs(cache_dir)?;
    let mut report = CacheStatsReport {
        exists,
        pch: Store::scan_stats(&dir)?,
        ..CacheStatsReport::default()
    };
    if exists {
        let meta = there(cache::read_meta_result(&dir))
            .with_context(|| format!("{} 읽기 실패", dir.join(cache::META_NAME).display()))?;
        if let Some(meta) = meta.flatten() {
            report.meta = MetaStats {
                extract_version: meta.extract_version,
                format: meta.format,
                salt16: meta.salt16,
                obsolete_salts: meta.obsolete_salts,
                valid: true,
            };
        }
        for (path, kind) in listed(&dir)? {
            if path == dir.join(cache::META_NAME) {
                continue;
            }
            count_file(&path, kind, &mut report.entries)
                .with_context(|| format!("{} 읽기 실패", path.display()))?;
        }
    }
    report.cache_dir = dir;
    Ok(report)
}

fn count_file(path: &Path, kind: Kind, stats: &mut EntriesStats) -> std::io::Result<()> {
    let Some(meta) = there(std::fs::symlink_metadata(path))? else {
        return Ok(());
    };
    stats.total_files += 1;
    stats.total_bytes += meta.len();
    let name = match kind {
        Kind::Live if cache::is_entry(path) => "live",
        Kind::Live => "temporary",
        Kind::LegacyFormat => "legacyFormat",
        Kind::LegacyKey => "legacyKey",
        Kind::ObsoleteSalt => "obsoleteSalt",
        Kind::Unknown => "unknown",
    };
    let of_kind = stats.by_kind.entry(name).or_default();
    of_kind.files += 1;
    of_kind.bytes += meta.len();
    let Some(salt) = salt_of(path).filter(|_| kind != Kind::Unknown) else {
        return Ok(());
    };
    let Some(entry) = there(cache::entry_stats(path))? else {
        return Ok(());
    };
    stats.corrupt_files += usize::from(entry.corrupt);
    let of_salt = stats.by_salt.entry(salt.to_owned()).or_default();
    of_salt.files += 1;
    of_salt.bytes += meta.len();
    of_salt.variants += entry.variants;
    of_salt.error_variants += entry.error_variants;
    of_salt.raw_payload_bytes += entry.raw_payload_bytes;
    of_salt.compressed_payload_bytes += entry.compressed_payload_bytes;
    Ok(())
}

/// Reads every result a build may take from the cache in `cache_dir` (none: the default one) and
/// looks for the PCHs its manifests name; with `deep` the results' IR too.
pub fn verify_cache(cache_dir: Option<&Path>, deep: bool) -> anyhow::Result<CacheVerifyReport> {
    let (dir, exists, _) = cache::cache_dirs(cache_dir)?;
    let store = Store::verify_dir(&dir)?;
    let mut report = CacheVerifyReport {
        exists,
        deep,
        manifests: store.manifests,
        pch_files: store.pch_files,
        ..CacheVerifyReport::default()
    };
    if exists {
        let path = dir.join(cache::META_NAME);
        let meta = there(cache::read_meta_result(&dir))
            .with_context(|| format!("{} 읽기 실패", path.display()))?;
        if matches!(meta, Some(None)) {
            let reason = "badMeta".into();
            report.corrupt_entries.push(CorruptEntry { path, reason });
        }
        let mut files = listed(&dir)?;
        files.retain(|(path, kind)| *kind == Kind::Live && cache::is_entry(path));
        let checked = atlas_common::par::map(
            files.len(),
            |i| std::fs::metadata(&files[i].0).map_or(0, |m| m.len() as usize),
            |i| there(cache::verify_entry_file(&files[i].0, deep)),
        );
        for ((path, _), checked) in files.into_iter().zip(checked) {
            let Some(found) = checked.with_context(|| format!("{} 읽기 실패", path.display()))?
            else {
                continue;
            };
            report.entries += 1;
            report.variants += found.variants;
            let corrupt = found.corrupt.map(|reason| CorruptEntry { path, reason });
            report.corrupt_entries.extend(corrupt);
        }
    }
    report.corrupt_entries.extend(store.corrupt);
    report.cache_dir = dir;
    Ok(report)
}

/// What a build of `dir` with these compile commands and options would find in the cache in
/// `cache_dir` (none: the default one). Nothing is parsed and CMake is not run.
pub fn inspect_cache(
    dir: &Path,
    compile_commands: &Path,
    cache_dir: Option<&Path>,
    config: &Config,
    extra: &crate::Extra,
    repo_name: &str,
) -> anyhow::Result<CacheInspectReport> {
    let (cache_dir, exists, _) = cache::cache_dirs(cache_dir)?;
    // a build reads the PCHs too: what stats and verify refuse there is refused here
    Store::verify_dir(&cache_dir)?;
    let inputs =
        crate::build::select_existing_for_inspect(dir, compile_commands, config, extra, repo_name)?;
    let cache = Cache::open_readonly(&cache_dir)?;
    // no build folder: a build given its compile commands has none in its keys either
    let mut session = cache.session(&inputs.scope, None);
    session.cache_errors = extra.cache_errors;
    let session = &session;
    let (names, units): (Vec<_>, Vec<_>) = inputs.units.into_iter().unzip();
    let mut found: Vec<_> = units.iter().map(|_| None).collect();
    cache::lookup_units(
        &units,
        std::thread::available_parallelism().map_or(1, |n| n.get().min(16)),
        |i, unit| session.inspect_unit(unit, inputs.skip_ir.get(i) == Some(&true)),
        |i, outcome| found[i] = Some(outcome),
    );
    let mut report = CacheInspectReport {
        exists,
        total_units: units.len(),
        cache_overview: overview(&cache_dir, exists, cache.salt16())?,
        ..CacheInspectReport::default()
    };
    for (unit, outcome) in names.into_iter().zip(found.into_iter().flatten()) {
        let outcome = outcome.with_context(|| format!("{unit}: 캐시 확인 실패"))?;
        let (reason, detail) = match outcome.reason {
            MatchReason::Hit => {
                report.hits += 1;
                report.cached_payload_bytes += outcome.payload_bytes;
                continue;
            }
            MatchReason::NoEntry => ("noEntry", None),
            MatchReason::SourceUnreadable => ("sourceUnreadable", None),
            MatchReason::CorruptEntry => ("corruptEntry", None),
            MatchReason::ErrorCachedExcluded => ("errorCachedExcluded", None),
            MatchReason::ExcludedDepChanged(p) => ("excludedDepChanged", Some(p)),
            MatchReason::DepMissing(p) => ("depMissing", Some(p)),
            MatchReason::DepModified(p) => ("depModified", Some(p)),
            MatchReason::Shadowed(p) => ("shadowed", Some(p)),
        };
        report.misses += 1;
        *report.miss_reasons.entry(reason).or_default() += 1;
        if report.miss_samples.len() < MISS_SAMPLES {
            report.miss_samples.push(MissSample {
                unit,
                reason,
                detail,
            });
        }
    }
    let rate = report.hits as f64 * 1000.0 / report.total_units.max(1) as f64;
    report.hit_rate_pct = rate.round() / 10.0;
    report.cache_dir = cache_dir;
    Ok(report)
}

fn overview(dir: &Path, exists: bool, active: &str) -> anyhow::Result<CacheOverview> {
    let mut found = CacheOverview {
        active_salt16: active.into(),
        ..CacheOverview::default()
    };
    let files = if exists { listed(dir)? } else { Vec::new() };
    for (path, kind) in &files {
        let salt = salt_of(path);
        let count = match kind {
            Kind::Live | Kind::ObsoleteSalt if salt == Some(active) => continue,
            Kind::Live if salt.is_some() => &mut found.other_salt_files,
            Kind::ObsoleteSalt => &mut found.obsolete_salt_files,
            Kind::LegacyFormat => &mut found.legacy_format_files,
            Kind::LegacyKey => &mut found.legacy_key_files,
            Kind::Live | Kind::Unknown => continue,
        };
        *count += 1;
    }
    Ok(found)
}
