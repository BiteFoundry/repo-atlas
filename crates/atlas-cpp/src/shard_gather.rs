//! Serializable contiguous shard partial-gather (`SG01`) for distributed merge (Phase 1, Lane 2).
//!
//! A shard gathers its run of units as a build's runs are gathered (M3-D) and writes what
//! [`Gather::merge_from`] reads of a run; the merge takes the shards' runs in order, and gathers
//! again those that are missing or no longer what the cache would give.
//!
//! A file is `b"SG01"`, `[u32 version]`, then LZ4 frames as a cache entry's
//! (`[u32 raw_len][u32 lz4_len][lz4]`, little-endian): the [`Header`], then the
//! [`ShardGatherDisk`] in pieces of [`PIECE`] bytes, both postcard.

use crate::cache::{self, GatheredTu, ParseRun, PchPlan, Session};
use crate::gather::{self, Gather, Shown, Witnesses, members};
use crate::merge::{Firsts, Merged};
use crate::parse::{RawRefSymbol, Scope, Sites, Tu, Unit};
use crate::report::ShardReport;
use crate::worker::Out;
use anyhow::{Context, bail, ensure};
use atlas_model::fx::FxHashMap;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};

const MAGIC: &[u8; 4] = b"SG01";
const FORMAT_VERSION: u32 = 1;
/// A frame's lengths are `u32`s, and a large shard's gather may be longer.
const PIECE: usize = 64 * 1024 * 1024;

/// What a build's shards share, and what each has to hold.
pub(crate) struct ShardContext {
    pub cdb_context_hash: [u8; 32],
    /// Normalized checkout root (and optional CMake build dir) that produced absolute paths in
    /// diagnostics/errors; a shard from another checkout is regathered from the cross-checkout
    /// `.r28` cache so diagnostic paths match a single build byte-for-byte.
    pub source_root: String,
    pub total_units: usize,
    pub file_api: bool,
    pub has_coverage: bool,
    pub has_diagnostics: bool,
}

/// The cached result a unit was gathered from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct UnitStamp {
    pub global_idx: usize,
    pub cache_key_hash: [u8; 32],
    /// none when the cache does not have it: the shard is gathered again
    pub variant_id: Option<[u8; 32]>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Header {
    cdb_context_hash: [u8; 32],
    source_root: String,
    range: (usize, usize),
    has_coverage: bool,
    has_diagnostics: bool,
    unit_stamps: Vec<UnitStamp>,
}

/// The fields of [`Gather`] that [`Gather::merge_from`] reads.
#[derive(Serialize, Deserialize)]
pub(crate) struct ShardGatherDisk {
    pub(super) report: ShardReport,
    pub(super) sites: Sites,
    pub(super) unresolved_at: Vec<(String, usize)>,
    pub(super) merged: Vec<Merged>,
    pub(super) bases: FxHashMap<String, (Vec<String>, Vec<u64>)>,
    pub(super) tus: Vec<Tu>,
    pub(super) unit_bad_slice: Vec<bool>,
    pub(super) witnesses: Witnesses,
    pub(super) shown: Shown,
    pub(super) ref_symbols: Vec<RawRefSymbol>,
    pub(super) firsts: FxHashMap<u32, Firsts>,
    pub(super) diagnostics_lines: Vec<u8>,
}

/// A hash of what decides how the units of a build are gathered, whichever shard has them.
pub(crate) fn context_hash(
    unit_owners: &[Vec<usize>],
    groups: &[usize],
    multi_variant_files: &HashSet<String>,
    file_api: bool,
    skip_ir: &[bool],
    no_code: bool,
    cache_salt_hash: [u8; 32],
) -> [u8; 32] {
    let mut variants: Vec<&String> = multi_variant_files.iter().collect();
    variants.sort_unstable();
    let owners = (unit_owners, groups, variants);
    let context = (owners, file_api, skip_ir, no_code, cache_salt_hash);
    let bytes = postcard::to_stdvec(&context).expect("numbers and strings");
    Sha256::digest(bytes).into()
}

/// Gathers units `lo..hi` of `units`, the build's, into `gather` (an empty one of all the units):
/// the run, its units' stamps and what the parse tells. The PCHs are planned over all the units.
#[allow(dead_code)]
pub(crate) fn gather_slice(
    session: &mut Session,
    scope: &Scope,
    units_and_skip: (&[Unit], &[bool]),
    exec: (usize, Option<&crate::WorkerCommand>, Option<u64>),
    range: (usize, usize),
    gather: Gather,
) -> anyhow::Result<(Gather, Vec<UnitStamp>, ParseRun)> {
    gather_slice_with_progress(session, scope, units_and_skip, exec, range, gather, None)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn gather_slice_with_progress(
    session: &mut Session,
    scope: &Scope,
    (units, skip_ir): (&[Unit], &[bool]),
    (jobs, worker, max_rss): (usize, Option<&crate::WorkerCommand>, Option<u64>),
    (lo, hi): (usize, usize),
    gather: Gather,
    progress: Option<&crate::progress::ProgressSink>,
) -> anyhow::Result<(Gather, Vec<UnitStamp>, ParseRun)> {
    let to_plan: Vec<usize> = (lo..hi).collect();
    let coverage = session.collect_coverage;
    let parse = |take: cache::Done<'_, GatheredTu>| {
        let mut order = cache::InOrder::new(take);
        order.collect_coverage = coverage;
        cache::parse_cached_with_plan_with_progress(
            Some(&mut *session),
            scope,
            &units[lo..hi],
            skip_ir.get(lo..hi).unwrap_or_default(),
            jobs,
            worker,
            Some(PchPlan {
                units,
                to_plan: &to_plan,
            }),
            max_rss,
            Out::InOrder(&mut order),
            progress,
        )
    };
    let (gathered, run, _) = gather::one_run(gather.starting_at(lo), parse)?;
    let stamps = (lo..hi).map(|i| UnitStamp {
        global_idx: i,
        cache_key_hash: (session.key_hash(&units[i], skip_ir.get(i) == Some(&true)))
            .unwrap_or_default(),
        variant_id: run.hit_variants[i].or(run.stored_variants[i]),
    });
    let stamps = stamps.collect();
    Ok((gathered, stamps, run))
}

/// Writes `gathered`, the run of the units `range` (`Gather::starting_at` its start), to `path`.
pub(crate) fn write_shard_gather(
    path: &Path,
    ctx: &ShardContext,
    range: (usize, usize),
    unit_stamps: Vec<UnitStamp>,
    gathered: Gather,
) -> anyhow::Result<()> {
    let header = Header {
        cdb_context_hash: ctx.cdb_context_hash,
        source_root: ctx.source_root.clone(),
        range,
        has_coverage: ctx.has_coverage,
        has_diagnostics: ctx.has_diagnostics,
        unit_stamps,
    };
    write_disk(path, &header, &gathered.into_disk())
        .with_context(|| format!("샤드 {} 쓰기 실패", path.display()))
}

fn write_disk(path: &Path, header: &Header, disk: &ShardGatherDisk) -> anyhow::Result<()> {
    let mut out = std::fs::File::create(path)?;
    out.write_all(MAGIC)?;
    out.write_all(&FORMAT_VERSION.to_le_bytes())?;
    let (header, body) = (postcard::to_stdvec(header)?, postcard::to_stdvec(disk)?);
    let mut packed = Vec::new();
    for piece in std::iter::once(&header[..]).chain(body.chunks(PIECE)) {
        let ((raw_len, lz4_len), lz4) = cache::pack(piece, &mut packed).context("LZ4")?;
        out.write_all(&cache::frame_head(raw_len, lz4_len))?;
        out.write_all(lz4)?;
    }
    Ok(())
}

/// The next frame of `rest`, unpacked into `raw`.
fn next_frame<'b>(rest: &mut &[u8], raw: &'b mut Vec<u8>) -> Option<&'b [u8]> {
    let (head, after) = rest.split_first_chunk()?;
    let (raw_len, lz4_len) = cache::lens(*head);
    let (packed, after) = after.split_at_checked(lz4_len as usize)?;
    *rest = after;
    cache::unpack_read(raw_len, packed, raw)
}

/// A shard whose every index is in its bounds.
pub(crate) struct ValidatedShard {
    header: Header,
    disk: ShardGatherDisk,
}

/// Reads the shard at `path` of the build of `total_units` units with this context
/// ([`context_hash`]): an error when it is another build's, or damaged.
pub(crate) fn read_and_validate_shard(
    path: &Path,
    expected_context_hash: [u8; 32],
    total_units: usize,
) -> anyhow::Result<ValidatedShard> {
    let read = || {
        let bytes = std::fs::read(path)?;
        let rest = bytes.strip_prefix(MAGIC).context("SG01 파일이 아님")?;
        let (version, mut rest) = rest.split_first_chunk().context("잘린 파일")?;
        let version = u32::from_le_bytes(*version);
        ensure!(version == FORMAT_VERSION, "모르는 형식 버전 {version}");
        let mut raw = Vec::new();
        let header = next_frame(&mut rest, &mut raw).context("깨진 헤더")?;
        let header: Header = postcard::from_bytes(header).context("깨진 헤더")?;
        check_header(&header, expected_context_hash, total_units)?;
        let mut body = Vec::new();
        while !rest.is_empty() {
            body.extend_from_slice(next_frame(&mut rest, &mut raw).context("깨진 본문")?);
        }
        drop((bytes, raw));
        let disk: ShardGatherDisk = postcard::from_bytes(&body).context("깨진 본문")?;
        check_indexes(header.range, &disk)?;
        Ok(ValidatedShard { header, disk })
    };
    read().with_context(|| format!("샤드 {}", path.display()))
}

fn check_header(h: &Header, context: [u8; 32], total: usize) -> anyhow::Result<()> {
    ensure!(
        h.cdb_context_hash == context,
        "컴파일 명령, 옵션이나 도구가 다른 빌드의 샤드"
    );
    let (lo, hi) = h.range;
    ensure!(
        lo <= hi && hi <= total,
        "범위 {lo}..{hi}가 번역 단위 {total}개를 벗어남"
    );
    let in_order = h.unit_stamps.iter().map(|s| s.global_idx).eq(lo..hi);
    ensure!(in_order, "번역 단위 기록이 범위 {lo}..{hi}와 다름");
    Ok(())
}

/// Verifies that every owner index inside `tu` stays within its owner table (shared between
/// `SG01` shard validation and `.r28` queue payload verification).
pub(crate) fn check_tu_owners(tu: &Tu) -> bool {
    let cli_n = tu.cli.owners.len();
    let ind_n = tu.indirect.owners.len();
    tu.cli.calls.iter().all(|c| (c.func as usize) < cli_n)
        && tu.indirect.calls.iter().all(|c| (c.owner as usize) < ind_n)
        && tu.indirect.sites.iter().all(|s| (s.owner as usize) < ind_n)
}

/// Checks the indices [`Gather::merge_from`] follows.
fn check_indexes((lo, hi): (usize, usize), d: &ShardGatherDisk) -> anyhow::Result<()> {
    let n = hi - lo;
    ensure!(
        d.tus.len() == n && d.unit_bad_slice.len() == n,
        "번역 단위 수가 범위 {lo}..{hi}와 다름"
    );
    ensure!(
        d.tus.iter().all(check_tu_owners),
        "번역 단위의 호출자 인덱스가 범위 밖"
    );
    let within = |u: usize| (lo..hi).contains(&u);
    for m in &d.merged {
        let mut facts = (m.calls.iter().map(|x| x.1))
            .chain(m.implicit_dtors.iter().map(|x| x.1))
            .chain(m.template_bindings.iter().map(|x| x.1));
        ensure!(
            !m.units.is_empty() && m.units.iter().all(|&u| within(u)) && facts.all(within),
            "{}의 번역 단위가 범위 밖",
            m.def.usr
        );
        let mut refs = m.refs.iter();
        ensure!(
            refs.all(|r| (r.0 as usize) < d.ref_symbols.len()),
            "{}의 참조 심볼이 범위 밖",
            m.def.usr
        );
    }
    let mut shown = d.shown.iter();
    ensure!(
        shown.all(|(key, bits)| within(key.1) && members(bits).all(within)),
        "반복된 사실의 번역 단위가 범위 밖"
    );
    ensure!(
        d.firsts.keys().all(|&i| (i as usize) < d.merged.len()),
        "첫 선언의 함수가 범위 밖"
    );
    let mut witnesses = d.witnesses.keys();
    let facts = |i: usize, list: u8| {
        d.merged.get(i).map_or(0, |m| match list {
            0 => m.calls.len(),
            1 => m.implicit_dtors.len(),
            2 => m.template_bindings.len(),
            _ => 0,
        })
    };
    ensure!(
        witnesses.all(|&(i, list, k)| k < facts(i, list)),
        "사실의 증인이 범위 밖"
    );
    Ok(())
}

impl Header {
    /// Whether this shard holds what `ctx` asks for (including matching checkout root so absolute
    /// diagnostic paths match a single build).
    fn holds(&self, ctx: &ShardContext) -> bool {
        self.source_root == ctx.source_root
            && (self.has_coverage || !ctx.has_coverage)
            && (self.has_diagnostics || !ctx.has_diagnostics)
    }
}

impl ValidatedShard {
    /// Whether it holds what `ctx` asks for.
    fn holds(&self, ctx: &ShardContext) -> bool {
        self.header.holds(ctx)
    }

    /// The run of units, for [`Gather::merge_from`], without a coverage `ctx` does not ask for.
    fn into_donor(mut self, ctx: &ShardContext) -> Gather {
        if !ctx.has_coverage {
            self.disk.report.unit_coverage = Vec::new();
        }
        Gather::from_disk(self.disk, self.header.range.0)
    }
}

/// The units of a build, as their shards are merged.
pub(crate) struct MergeUnits<'a> {
    pub units: &'a [Unit],
    pub skip_ir: &'a [bool],
    /// threads that look the units up in the cache
    pub jobs: usize,
}

/// Gathers a run of units again, with what the build asks for ([`gather_slice`]).
pub(crate) type Regather<'r, 's> =
    dyn FnMut(&mut Session<'s>, (usize, usize)) -> anyhow::Result<Gather> + 'r;

/// Merges `shards` into `receiver`, an empty gather of all the units (with its
/// `Gather::with_diagnostics`), in the units' order: the result is what one build gathers. A run of
/// units no shard has, or whose shard lacks what `ctx` asks for or has a unit the cache in
/// `session` now gives another result of, or none, comes from `regather`, with those next to it.
pub(crate) fn merge_validated_shards<'s>(
    receiver: Gather,
    ctx: &ShardContext,
    mut shards: Vec<ValidatedShard>,
    session: &mut Session<'s>,
    of: &MergeUnits,
    regather: &mut Regather<'_, 's>,
) -> anyhow::Result<Gather> {
    shards.retain(|s| s.header.range.0 < s.header.range.1);
    shards.sort_by_key(|s| s.header.range);
    for pair in shards.windows(2) {
        let (a, b) = (pair[0].header.range, pair[1].header.range);
        if b.0 < a.1 {
            bail!("샤드 {}..{}와 {}..{}가 겹침", a.0, a.1, b.0, b.1);
        }
    }
    let mut stamps: Vec<Option<&UnitStamp>> = vec![None; ctx.total_units];
    for s in shards.iter().filter(|s| s.holds(ctx)) {
        for stamp in &s.header.unit_stamps {
            stamps[stamp.global_idx] = Some(stamp);
        }
    }
    let current = |i: usize, unit: &Unit| {
        let Some((stamp, id)) = stamps[i].and_then(|s| Some((s, s.variant_id?))) else {
            return false;
        };
        let now = session.probe_unit_meta(unit, of.skip_ir.get(i) == Some(&true));
        now.is_some_and(|p| (p.key_hash, p.variant_id) == (stamp.cache_key_hash, id))
    };
    let mut fresh = vec![false; ctx.total_units];
    cache::lookup_units(of.units, of.jobs, current, |i, yes| fresh[i] = yes);

    let mut receiver = receiver.with_file_api(ctx.file_api);
    let mut merged = 0;
    for shard in shards {
        let (lo, hi) = shard.header.range;
        if !fresh[lo..hi].iter().all(|&f| f) {
            continue;
        }
        if merged < lo {
            receiver.merge_from(regather(session, (merged, lo))?);
        }
        receiver.merge_from(shard.into_donor(ctx));
        merged = hi;
    }
    if merged < ctx.total_units {
        receiver.merge_from(regather(session, (merged, ctx.total_units))?);
    }
    Ok(receiver)
}

/// Streaming variant of [`merge_validated_shards`] for on-disk shard files: validates every file up
/// front one at a time (retaining only its tiny header), checks overlap and cache freshness, and
/// then loads and merges each fresh shard donor one by one so peak RSS stays bounded at one donor
/// plus the receiver.
pub(crate) fn merge_shard_files<'s>(
    receiver: Gather,
    ctx: &ShardContext,
    paths: &[PathBuf],
    session: &mut Session<'s>,
    of: &MergeUnits,
    regather: &mut Regather<'_, 's>,
) -> anyhow::Result<Gather> {
    let mut meta: Vec<(PathBuf, Header)> = Vec::with_capacity(paths.len());
    for path in paths {
        let validated = read_and_validate_shard(path, ctx.cdb_context_hash, ctx.total_units)?;
        if validated.header.range.0 < validated.header.range.1 {
            meta.push((path.clone(), validated.header));
        }
    }
    meta.sort_by_key(|(_, h)| h.range);
    for pair in meta.windows(2) {
        let (a, b) = (pair[0].1.range, pair[1].1.range);
        if b.0 < a.1 {
            bail!("샤드 {}..{}와 {}..{}가 겹침", a.0, a.1, b.0, b.1);
        }
    }
    let mut stamps: Vec<Option<&UnitStamp>> = vec![None; ctx.total_units];
    for (_, h) in meta.iter().filter(|(_, h)| h.holds(ctx)) {
        for stamp in &h.unit_stamps {
            stamps[stamp.global_idx] = Some(stamp);
        }
    }
    let current = |i: usize, unit: &Unit| {
        let Some((stamp, id)) = stamps[i].and_then(|s| Some((s, s.variant_id?))) else {
            return false;
        };
        let now = session.probe_unit_meta(unit, of.skip_ir.get(i) == Some(&true));
        now.is_some_and(|p| (p.key_hash, p.variant_id) == (stamp.cache_key_hash, id))
    };
    let mut fresh = vec![false; ctx.total_units];
    cache::lookup_units(of.units, of.jobs, current, |i, yes| fresh[i] = yes);

    let mut receiver = receiver.with_file_api(ctx.file_api);
    let mut merged = 0;
    for (path, expected_header) in meta {
        let (lo, hi) = expected_header.range;
        if !fresh[lo..hi].iter().all(|&f| f) {
            continue;
        }
        if merged < lo {
            receiver.merge_from(regather(session, (merged, lo))?);
        }
        let shard = read_and_validate_shard(&path, ctx.cdb_context_hash, ctx.total_units)?;
        ensure!(
            shard.header == expected_header,
            "샤드 {}가 병합 중 변경됨",
            path.display()
        );
        receiver.merge_from(shard.into_donor(ctx));
        merged = hi;
    }
    if merged < ctx.total_units {
        receiver.merge_from(regather(session, (merged, ctx.total_units))?);
    }
    Ok(receiver)
}

/// Shards of a project written and merged without a build's options, for `tests/shard_gather.rs`
/// (reexported by `cache`).
pub mod probe {
    use super::*;
    use crate::report::{CoverageScope, Diagnostics};
    use crate::{UnitCoverage, WorkerCommand, cache::Cache};

    pub struct Project<'a> {
        pub cache: &'a Cache,
        pub scope: &'a Scope,
        pub units: &'a [Unit],
        pub worker: Option<&'a WorkerCommand>,
        pub jobs: usize,
        pub coverage: bool,
        pub diagnostics: bool,
    }

    /// What was gathered, and the runs of units gathered at the merge.
    #[derive(Debug, PartialEq)]
    pub struct Gathered {
        pub functions: Vec<String>,
        pub tus: Vec<Tu>,
        pub coverage: Vec<UnitCoverage>,
        pub failed: Vec<String>,
        pub diagnostics: String,
        pub regathered: Vec<(usize, usize)>,
    }

    impl Project<'_> {
        /// Two targets take the units in turn.
        fn gather(&self) -> Gather {
            let groups: Vec<usize> = (0..self.units.len()).map(|i| i % 2).collect();
            let owners = groups.iter().map(|&g| vec![g]).collect();
            Gather::new(owners, groups, HashSet::new())
                .with_file_api(true)
                .with_coverage(self.coverage.then(|| CoverageScope::of(self.scope)))
                .with_diagnostics(self.diagnostics.then(Diagnostics::default))
        }

        fn context(&self) -> ShardContext {
            let groups: Vec<usize> = (0..self.units.len()).map(|i| i % 2).collect();
            let owners: Vec<Vec<usize>> = groups.iter().map(|&g| vec![g]).collect();
            let salt = self.cache.salt_hash();
            let none = HashSet::new();
            ShardContext {
                cdb_context_hash: context_hash(&owners, &groups, &none, true, &[], false, salt),
                source_root: crate::paths::normalize(&self.scope.root.to_string_lossy()),
                total_units: self.units.len(),
                file_api: true,
                has_coverage: self.coverage,
                has_diagnostics: self.diagnostics,
            }
        }

        fn session(&self) -> Session<'_> {
            let mut session = self.cache.session(self.scope, None);
            session.collect_coverage = self.coverage;
            session
        }

        fn slice(
            &self,
            session: &mut Session,
            range: (usize, usize),
        ) -> anyhow::Result<(Gather, Vec<UnitStamp>, ParseRun)> {
            let how = (self.jobs, self.worker, None);
            let units = (self.units, &[][..]);
            gather_slice(session, self.scope, units, how, range, self.gather())
        }

        /// Writes the shard of the units `range` to `path`.
        pub fn write(&self, range: (usize, usize), path: &Path) -> anyhow::Result<()> {
            let (gathered, stamps, _) = self.slice(&mut self.session(), range)?;
            write_shard_gather(path, &self.context(), range, stamps, gathered)
        }

        /// Merges the shards at `paths`; with none, every unit is gathered as one run.
        pub fn merge(&self, paths: &[&Path]) -> anyhow::Result<Gathered> {
            let ctx = self.context();
            let shards = (paths.iter())
                .map(|p| read_and_validate_shard(p, ctx.cdb_context_hash, ctx.total_units))
                .collect::<anyhow::Result<Vec<_>>>()?;
            let mut regathered = Vec::new();
            let of = MergeUnits {
                units: self.units,
                skip_ir: &[],
                jobs: self.jobs,
            };
            let mut again = |session: &mut Session<'_>, range: (usize, usize)| {
                regathered.push(range);
                Ok(self.slice(session, range)?.0)
            };
            let session = &mut self.session();
            let mut g =
                merge_validated_shards(self.gather(), &ctx, shards, session, &of, &mut again)?;
            let diagnostics = g.diagnostics.take().map_or_else(Vec::new, |d| d.lines);
            let g = g.into_parts();
            let function = |m: &Merged| {
                let facts = (&m.calls, &m.implicit_dtors, &m.template_bindings, &m.refs);
                format!("{:?} {:?} {facts:?}", m.def, m.units)
            };
            Ok(Gathered {
                functions: g.merged.iter().map(function).collect(),
                tus: g.tus,
                coverage: g.report.unit_coverage,
                failed: g.report.failed_units,
                diagnostics: String::from_utf8(diagnostics)?,
                regathered,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gather::tests::{dump, new, random_units, units};
    use crate::report::CoverageScope;

    const CONTEXT: [u8; 32] = [7; 32];

    fn context(total_units: usize, file_api: bool) -> ShardContext {
        ShardContext {
            cdb_context_hash: CONTEXT,
            source_root: "/co/b".into(),
            total_units,
            file_api,
            has_coverage: true,
            has_diagnostics: true,
        }
    }

    fn stamps((lo, hi): (usize, usize)) -> Vec<UnitStamp> {
        let stamp = |global_idx| UnitStamp {
            global_idx,
            cache_key_hash: [1; 32],
            variant_id: None,
        };
        (lo..hi).map(stamp).collect()
    }

    fn temp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("atlas-sg01-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        dir
    }

    /// Shards written, read back and merged in order give what one run gives, whatever a unit shows.
    #[test]
    fn shards_read_back_merge_to_what_one_run_gives() {
        let dir = temp("roundtrip");
        let path = dir.join("shard");
        let groups = [0, 1, 0, 2, 3, 0];
        let coverage = || {
            Some(CoverageScope::of(&Scope {
                root: "/co/b".into(),
                ..Scope::default()
            }))
        };
        let sets = std::iter::once(units()).chain((0..8).map(|seed| random_units(seed, 6)));
        for (set, tus) in sets.enumerate() {
            for file_api in [false, true] {
                let empty = || {
                    new(6, &groups, &["src/m.cc", "m.cc"])
                        .with_file_api(file_api)
                        .with_coverage(coverage())
                };
                let mut one = empty();
                tus.iter().for_each(|tu| one.add(tu.clone()));
                let one = dump(one);
                for bounds in [&[0, 6][..], &[0, 3, 6], &[0, 1, 1, 4, 6]] {
                    let mut receiver = empty();
                    for w in bounds.windows(2) {
                        let range = (w[0], w[1]);
                        let mut g = empty().starting_at(range.0);
                        tus[range.0..range.1].iter().for_each(|t| g.add(t.clone()));
                        let ctx = context(6, file_api);
                        write_shard_gather(&path, &ctx, range, stamps(range), g).expect("written");
                        let shard = read_and_validate_shard(&path, CONTEXT, 6).expect("read");
                        receiver.merge_from(shard.into_donor(&ctx));
                    }
                    let got = dump(receiver);
                    let case = format!("set {set}, {bounds:?}, File API {file_api}");
                    assert_eq!(got.0, one.0, "{case}");
                    assert!(got.1 == one.1, "{case}: the units' facts");
                }
            }
        }
        std::fs::remove_dir_all(dir).expect("rm");
    }

    /// What is wrong with a shard is an error before any of it is merged.
    #[test]
    fn a_shard_of_another_build_or_with_an_index_out_of_bounds_is_an_error() {
        type Spoil = fn(&mut Header, &mut ShardGatherDisk);
        let dir = temp("damaged");
        let path = dir.join("shard");
        let read = |spoil: Spoil| {
            let mut g = new(6, &[0, 1, 0, 2, 3, 0], &[]).starting_at(1);
            units()[1..5].iter().for_each(|t| g.add(t.clone()));
            let mut disk = g.into_disk();
            let mut header = Header {
                cdb_context_hash: CONTEXT,
                source_root: "/co/b".into(),
                range: (1, 5),
                has_coverage: false,
                has_diagnostics: true,
                unit_stamps: stamps((1, 5)),
            };
            spoil(&mut header, &mut disk);
            write_disk(&path, &header, &disk).expect("written");
            read_and_validate_shard(&path, CONTEXT, 6).map(drop)
        };
        read(|_, _| {}).expect("whole");
        let spoiled: [(&str, Spoil); 20] = [
            ("context", |h, _| h.cdb_context_hash[0] = 0),
            ("range reversed", |h, _| h.range = (5, 1)),
            ("range past the units", |h, _| h.range = (1, 7)),
            ("a stamp less", |h, _| h.unit_stamps.truncate(3)),
            ("stamps out of order", |h, _| h.unit_stamps.swap(0, 1)),
            ("a unit less", |_, d| d.tus.truncate(3)),
            ("a unit's state less", |_, d| d.unit_bad_slice.truncate(3)),
            ("cli call func out of bounds", |_, d| {
                let func = d.tus[0].cli.owners.len() as u32;
                d.tus[0].cli.calls.push(crate::cli::WordCall {
                    func,
                    callee: "f".into(),
                    arg: 0,
                    word: crate::cli::Word::Argv,
                    branch: None,
                });
            }),
            ("indirect call owner out of bounds", |_, d| {
                let owner = d.tus[0].indirect.owners.len() as u32;
                d.tus[0].indirect.calls.push(crate::indirect::CallFact {
                    owner,
                    usr: "u".into(),
                    dynamic: false,
                    fwd: false,
                    actuals: Vec::new(),
                    in_lambda: false,
                    obj: None,
                    obj_t: None,
                });
            }),
            ("indirect site owner out of bounds", |_, d| {
                let owner = d.tus[0].indirect.owners.len() as u32;
                let site: crate::indirect::Site = serde_json::from_value(serde_json::json!({
                    "owner": owner,
                    "at": {"line": 1, "col": 1},
                    "kind": "Dyn",
                    "from": [],
                    "moved": [],
                    "lambda": false,
                    "inline_timer": false,
                    "elem": null,
                    "name": null,
                    "callback": false,
                    "what": ""
                }))
                .unwrap();
                d.tus[0].indirect.sites.push(site);
            }),
            ("no units", |_, d| d.merged[0].units.clear()),
            ("a unit before", |_, d| d.merged[0].units[0] = 0),
            ("a call's unit", |_, d| {
                d.merged[0].calls.push((Default::default(), 5));
            }),
            ("a destructor's unit", |_, d| {
                d.merged[0].implicit_dtors.push((Default::default(), 5));
            }),
            ("a binding's unit", |_, d| {
                d.merged[0].template_bindings.push((Default::default(), 0));
            }),
            ("a symbol", |_, d| {
                let past = d.ref_symbols.len() as u32;
                d.merged[0].refs.push((past, 1, 1));
            }),
            ("a repeat's keeper", |_, d| {
                d.shown.insert((0, 0, 0), vec![0b10]);
            }),
            ("a repeat's unit", |_, d| {
                d.shown.insert((0, 1, 0), vec![1 << 5]);
            }),
            ("a first's function", |_, d| {
                let past = d.merged.len() as u32;
                d.firsts.insert(past, Firsts::default());
            }),
            ("a witnessed fact", |_, d| {
                let past = d.merged[0].calls.len();
                d.witnesses.insert((0, 0, past), vec![1]);
            }),
        ];
        for (what, spoil) in spoiled {
            assert!(read(spoil).is_err(), "{what}");
        }
        read(|_, _| {}).expect("whole");
        let whole = std::fs::read(&path).expect("read");
        let mut version = whole.clone();
        version[4] = 2;
        let mut magic = whole.clone();
        magic[3] = b'2';
        for bytes in [&version[..], &magic, &whole[..whole.len() - 1], &whole[..9]] {
            std::fs::write(&path, bytes).expect("write");
            assert!(read_and_validate_shard(&path, CONTEXT, 6).is_err());
        }
        std::fs::remove_dir_all(dir).expect("rm");
    }

    #[test]
    fn the_context_hash_does_not_depend_on_the_order_of_a_set() {
        let hash = |files: &[&str], no_code| {
            let files = files.iter().map(|f| f.to_string()).collect();
            context_hash(&[vec![0]], &[0], &files, false, &[false], no_code, [0; 32])
        };
        let names = ["a.cc", "b.cc", "c.cc", "d.cc"];
        let mut reversed = names;
        reversed.reverse();
        assert_eq!(hash(&names, false), hash(&reversed, false));
        assert_ne!(hash(&names, false), hash(&names, true));
        assert_ne!(hash(&names, false), hash(&names[1..], false));
    }
}
