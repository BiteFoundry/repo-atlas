//! Per-TU cost profiles (`--cost-profile`), the shards cut from them (`--shard-by cost|block`) and the
//! estimate of a build before it parses (`--estimate`).
use crate::parse::Unit;
use crate::records::hex16;
use crate::{UnitCostRecord, paths};
use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const SCHEMA: &str = "repo-atlas-cost/1";

/// What each unit of a build cost to parse, by [`UnitId::key`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CostProfile {
    schema: String,
    pub units: BTreeMap<String, UnitCost>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UnitCost {
    pub rel: String,
    pub dir: String,
    pub args_hash: String,
    /// none when the unit was not parsed: read from the cache, or only estimated
    pub parse_ms: Option<u64>,
    pub cache_hit: bool,
    pub def_count: Option<u32>,
    /// [`heuristic_cost_for_source`]
    pub heuristic_cost: u64,
}

/// Dedicated checkout-root placeholder distinct from real relative paths like `./inc`.
const ROOT_TOKEN: &str = "<ROOT>";

/// Compiler option prefixes that may directly precede a path argument without a space or `=`,
/// aligned with `history::PATH_OPTS` plus framework/dependency/response-file prefixes.
const PATH_PREFIXES: &[&str] = &[
    "-isystem-after",
    "-isystem",
    "-iquote",
    "-idirafter",
    "--sysroot",
    "-resource-dir",
    "-isysroot",
    "-ivfsoverlay",
    "-include-pch",
    "-include",
    "-imacros",
    "-iframework",
    "-imsvc",
    "/imsvc",
    "/external:I",
    "-I",
    "/I",
    "-F",
    "/FI",
    "-FI",
    "-B",
    "-L",
    "-o",
    "-MF",
    "-MT",
    "-MQ",
    "/Fo",
    "/Fd",
    "/Fe",
    "/Fi",
    "/Fp",
    "@",
];

/// Replaces checkout root `root` in normalized path/flag string `s` ONLY when `root` starts the
/// argument or immediately follows `=` or a known path-taking compiler option prefix, and ends at
/// the end of the string or `/`. Relative paths like `-I../src/include` or `-I./inc` are never
/// rewritten.
fn replace_root(s: &str, root: &str) -> String {
    let replace_tail = |prefix: &str, tail: &str| -> Option<String> {
        let rest = tail.strip_prefix(root)?;
        if rest.is_empty() || rest.starts_with('/') {
            Some(format!("{prefix}{ROOT_TOKEN}{rest}"))
        } else {
            None
        }
    };
    if let Some(out) = replace_tail("", s) {
        return out;
    }
    if let Some(eq) = s.find('=')
        && let Some(out) = replace_tail(&s[..=eq], &s[eq + 1..])
    {
        return out;
    }
    for &prefix in PATH_PREFIXES {
        if let Some(tail) = s.strip_prefix(prefix)
            && let Some(out) = replace_tail(prefix, tail)
        {
            return out;
        }
    }
    s.to_string()
}

/// What names one variant of a unit in every checkout: the checkout's own path is left out.
struct UnitId {
    dir: String,
    args: Vec<String>,
}

impl UnitId {
    fn of(rel: &str, unit: &Unit) -> Self {
        let file = paths::normalize(&unit.file.to_string_lossy());
        let root = (file.strip_suffix(rel))
            .map(|r| r.trim_end_matches('/'))
            .filter(|r| !r.is_empty());
        let generic = |s: &str| match root {
            Some(root) => replace_root(s, root),
            None => s.to_string(),
        };
        Self {
            dir: generic(&paths::normalize(&unit.dir.to_string_lossy())),
            args: (unit.args.iter())
                .map(|a| generic(&a.replace('\\', "/")))
                .collect(),
        }
    }

    fn args_hash(&self) -> String {
        hex16(self.args.iter().map(String::as_str))
    }

    fn key(&self, rel: &str) -> String {
        format!("{rel}\0{}\0{}", self.dir, self.args_hash())
    }
}

/// The profile key of a unit.
pub(crate) fn unit_key(rel: &str, unit: &Unit) -> String {
    UnitId::of(rel, unit).key(rel)
}

impl Default for CostProfile {
    fn default() -> Self {
        Self {
            schema: SCHEMA.into(),
            units: BTreeMap::new(),
        }
    }
}

impl CostProfile {
    /// The profiles at `files` in one: a later one's units win ([`Self::merge`]).
    pub fn read(files: &[PathBuf]) -> anyhow::Result<Self> {
        let mut all = Self::default();
        for path in files {
            let text = std::fs::read(path)
                .with_context(|| format!("비용 프로파일 {} 읽기 실패", path.display()))?;
            let one: Self = serde_json::from_slice(&text)
                .with_context(|| format!("비용 프로파일 {} 형식 오류", path.display()))?;
            if one.schema != SCHEMA {
                bail!(
                    "비용 프로파일 {}의 schema가 {SCHEMA}가 아님: {}",
                    path.display(),
                    one.schema
                );
            }
            all.merge(one);
        }
        Ok(all)
    }

    /// Adds `later`'s units over these; a measured time stays when the later one has none.
    pub fn merge(&mut self, later: Self) {
        for (key, mut cost) in later.units {
            if let Some(old) = self.units.get(&key) {
                cost.parse_ms = cost.parse_ms.or(old.parse_ms);
            }
            self.units.insert(key, cost);
        }
    }

    /// Adds one unit: what its parse told (`record`), and what its source on disk weighs.
    pub fn add(&mut self, rel: &str, unit: &Unit, source: &Path, record: Option<&UnitCostRecord>) {
        let id = UnitId::of(rel, unit);
        let record = record.cloned().unwrap_or_default();
        let cost = UnitCost {
            rel: rel.into(),
            args_hash: id.args_hash(),
            parse_ms: record.parse_ms,
            cache_hit: record.cache_hit,
            def_count: record.def_count,
            heuristic_cost: heuristic_cost_for_source(source),
            dir: id.dir.clone(),
        };
        self.units.insert(id.key(rel), cost);
    }

    pub fn write(&self, path: &Path) -> anyhow::Result<()> {
        std::fs::write(path, serde_json::to_vec(self)?)
            .with_context(|| format!("비용 프로파일 {} 쓰기 실패", path.display()))
    }

    /// What each unit weighs when shards are cut, from the compile commands and this profile
    /// alone: every machine gives the same, whatever its sources and cache hold by then.
    pub fn weights(&self, units: &[(String, Unit)]) -> Vec<u64> {
        (units.iter())
            .map(|(rel, unit)| {
                let id = UnitId::of(rel, unit);
                match self.units.get(&id.key(rel)) {
                    Some(c) => c.parse_ms.unwrap_or(c.heuristic_cost).max(1),
                    None => 1 + id.args.len() as u64,
                }
            })
            .collect()
    }
}

/// A weight for the source at `path` from one pass over its bytes: its size, its `#include` lines
/// and the lines with `template`. 1 when it cannot be read.
pub(crate) fn heuristic_cost_for_source(path: &Path) -> u64 {
    let text = std::fs::read(path).unwrap_or_default();
    let (mut includes, mut templates) = (0, 0);
    for line in text.split(|&b| b == b'\n') {
        let directive = line.trim_ascii_start().strip_prefix(b"#");
        if directive.is_some_and(|d| d.trim_ascii_start().starts_with(b"include")) {
            includes += 1;
        }
        if line.windows(8).any(|w| w == b"template") {
            templates += 1;
        }
    }
    1 + text.len() as u64 / 256 + 20 * includes + 2 * templates
}

/// The units' indices, the costliest first, then by index.
pub(crate) fn costliest_first(weights: &[u64]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..weights.len()).collect();
    order.sort_by_key(|&i| (Reverse(weights[i]), i));
    order
}

/// Each unit's shard of `n` (`--shard-by cost`): the costliest first, each to the shard with the
/// least cost so far, then the lowest.
pub(crate) fn cost_shards(weights: &[u64], n: usize) -> Vec<usize> {
    let (mut load, mut shard) = (vec![0; n], vec![0; weights.len()]);
    for i in costliest_first(weights) {
        let s = (0..n).min_by_key(|&s| (load[s], s)).unwrap_or(0);
        load[s] += weights[i];
        shard[i] = s;
    }
    shard
}

/// The units `[lo, hi)` of shard `k` of `n` (`--shard-by block`): runs of units with the least cost
/// the costliest run can have. With fewer units than shards the last shards are empty.
pub(crate) fn block_range(
    units: &[(String, Unit)],
    profile: &CostProfile,
    k: usize,
    n: usize,
) -> (usize, usize) {
    blocks(&profile.weights(units), n)[k]
}

fn blocks(weights: &[u64], n: usize) -> Vec<(usize, usize)> {
    let len = weights.len();
    if len <= n {
        return (0..n).map(|k| (k.min(len), (k + 1).min(len))).collect();
    }
    // the cost of the units before each
    let mut before = vec![0];
    for w in weights {
        before.push(before[before.len() - 1] + w);
    }
    // where the run from `lo` ends when it may cost `cap`
    let end = |lo: usize, cap: u64| before.partition_point(|&b| b <= before[lo] + cap) - 1;
    let fits = |cap: u64| (0..n).fold(0, |lo, _| end(lo, cap)) == len;
    let mut low = weights.iter().copied().max().unwrap_or(0);
    let mut high = before[len];
    while low < high {
        let mid = low + (high - low) / 2;
        if fits(mid) {
            high = mid;
        } else {
            low = mid + 1;
        }
    }
    let mut lo = 0;
    (0..n)
        .map(|k| {
            // a unit at least is left for each shard after this one
            let hi = end(lo, low).min(len - (n - 1 - k));
            (std::mem::replace(&mut lo, hi), hi)
        })
        .collect()
}

/// What a build would take, before it parses anything (`--estimate`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EstimateReport {
    pub total_units: usize,
    pub skipped_units: usize,
    /// the units a `--cost-profile` has a measured time of
    pub measured_units: usize,
    /// the sum of the units' `heuristicCost`
    pub heuristic_cost: u64,
    /// the time to parse every unit, one after another and none from the cache: the measured
    /// times, and for the other units their heuristic cost at the measured ones' rate. None
    /// without a measured time
    pub estimated_parse_ms: Option<u64>,
    /// `probed`, or `unprobed` without a cache to look in
    pub cache_probe: &'static str,
    /// the units whose cache entry lists a result that still holds; the results are not read
    pub meta_hits: Option<usize>,
    pub meta_misses: Option<usize>,
    /// the size of those results as the cache keeps them, compressed
    pub cached_payload_bytes: Option<u64>,
    /// always none: no build measures memory by unit yet
    pub estimated_peak_rss_bytes: Option<u64>,
}

impl EstimateReport {
    pub(crate) fn new(profile: &CostProfile, total_units: usize, skipped_units: usize) -> Self {
        let costs = || profile.units.values();
        let measured = || costs().filter_map(|c| Some((c.parse_ms?, c.heuristic_cost)));
        let heuristic_cost = costs().map(|c| c.heuristic_cost).sum();
        let (ms, weight) = measured().fold((0, 0), |(ms, w), (m, h)| (ms + m, w + h));
        let scaled = u128::from(ms) * u128::from(heuristic_cost) / u128::from(weight.max(1));
        Self {
            total_units,
            skipped_units,
            measured_units: measured().count(),
            heuristic_cost,
            estimated_parse_ms: (weight > 0).then(|| u64::try_from(scaled).unwrap_or(u64::MAX)),
            cache_probe: "unprobed",
            ..Self::default()
        }
    }

    /// The report for people.
    pub fn text(&self) -> String {
        let mut s = format!(
            "번역 단위 {} (건너뜀 {}), 추정 비용 {}\n",
            self.total_units, self.skipped_units, self.heuristic_cost
        );
        if let Some(ms) = self.estimated_parse_ms {
            s.push_str(&format!(
                "파싱 시간 합계 약 {:.1}초 (실측 {}/{}, 캐시 없이 하나씩)\n",
                ms as f64 / 1000.0,
                self.measured_units,
                self.total_units
            ));
        }
        if let (Some(hits), Some(misses), Some(bytes)) =
            (self.meta_hits, self.meta_misses, self.cached_payload_bytes)
        {
            s.push_str(&format!(
                "캐시 메타데이터 적중 {hits}, 없음 {misses}, 압축 결과 {:.1} MiB\n",
                bytes as f64 / (1024.0 * 1024.0)
            ));
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(root: &str, rel: &str, args: &[&str]) -> (String, Unit) {
        let unit = Unit {
            file: format!("{root}/{rel}").into(),
            dir: format!("{root}/build").into(),
            args: args.iter().map(|a| a.replace("ROOT", root)).collect(),
            outputs: Vec::new(),
        };
        (rel.into(), unit)
    }

    fn profile(units: &[(&(String, Unit), Option<u64>, u64)]) -> CostProfile {
        let mut p = CostProfile::default();
        for ((rel, unit), parse_ms, heuristic_cost) in units {
            let cost = UnitCost {
                rel: rel.clone(),
                parse_ms: *parse_ms,
                heuristic_cost: *heuristic_cost,
                ..UnitCost::default()
            };
            p.units.insert(unit_key(rel, unit), cost);
        }
        p
    }

    #[test]
    fn a_key_tells_variants_apart_but_not_checkouts() {
        let debug = ["clang++", "-IROOT/inc", "-DD"];
        let here = unit("/home/a/repo", "src/a.cpp", &debug);
        let there = unit("/mnt/b", "src/a.cpp", &debug);
        let relative = unit("/home/a/repo", "src/a.cpp", &["clang++", "-I./inc", "-DD"]);
        let release = unit("/mnt/b", "src/a.cpp", &["clang++", "-IROOT/inc"]);
        let key = |(rel, u): &(String, Unit)| unit_key(rel, u);
        assert_eq!(key(&here), key(&there));
        assert!(key(&here).starts_with("src/a.cpp\0<ROOT>/build\0"));
        assert_ne!(
            key(&here),
            key(&relative),
            "-I/repo/inc must not collide with -I./inc"
        );
        // A relative path whose segment matches the root name (`/src` vs `-I../src/include`)
        // must stay identical across checkouts, while attached path options like `-o/src/out/a.o`,
        // `-MF/src/out/a.d`, and `-isystem-after/src/sys` normalize consistently across checkouts.
        let rel_src_a = unit("/src", "a.cpp", &["clang++", "-I../src/include"]);
        let rel_src_b = unit("/work/b", "a.cpp", &["clang++", "-I../src/include"]);
        assert_eq!(key(&rel_src_a), key(&rel_src_b));
        let attached_a = unit(
            "/src",
            "a.cpp",
            &[
                "clang++",
                "-c",
                "a.cpp",
                "-o/src/out/a.o",
                "-MF/src/out/a.d",
                "-isystem-after/src/sys",
            ],
        );
        let attached_b = unit(
            "/work/b",
            "a.cpp",
            &[
                "clang++",
                "-c",
                "a.cpp",
                "-o/work/b/out/a.o",
                "-MF/work/b/out/a.d",
                "-isystem-after/work/b/sys",
            ],
        );
        assert_eq!(key(&attached_a), key(&attached_b));
        assert_ne!(key(&here), key(&release));
    }

    #[test]
    fn a_later_profile_wins_but_keeps_an_earlier_measured_time() {
        let (a, b) = (unit("/r", "a.c", &["cc"]), unit("/r", "b.c", &["cc"]));
        let mut all = profile(&[(&a, Some(70), 1), (&b, Some(5), 1)]);
        all.merge(profile(&[(&a, None, 9), (&b, Some(6), 2)]));
        assert_eq!(all, profile(&[(&a, Some(70), 9), (&b, Some(6), 2)]));
    }

    #[test]
    fn weights_come_from_the_profile_or_the_command() {
        let args = ["cc", "-c", "x"];
        let [a, b, c, d] = ["a.c", "b.c", "c.c", "d.c"].map(|r| unit("/r", r, &args));
        let p = profile(&[(&a, Some(70), 3), (&b, None, 9), (&c, Some(0), 4)]);
        // none of these files exist
        assert_eq!(p.weights(&[a, b, c, d]), [70, 9, 1, 4]);
    }

    #[test]
    fn cost_shards_are_the_longest_first_on_the_least_loaded() {
        assert_eq!(cost_shards(&[1, 9, 5, 5, 9], 2), [0, 0, 0, 1, 1]);
        assert_eq!(cost_shards(&[4, 4], 3), [0, 1]);
        assert_eq!(cost_shards(&[], 2), Vec::<usize>::new());
    }

    /// Every cut of up to seven units is as good as the best of all cuts, contiguous and whole.
    #[test]
    fn blocks_cut_the_costliest_run_as_low_as_it_goes() {
        fn best(weights: &[u64], n: usize) -> u64 {
            if n == 1 {
                return weights.iter().sum();
            }
            (0..=weights.len())
                .map(|i| best(&weights[i..], n - 1).max(weights[..i].iter().sum()))
                .min()
                .unwrap()
        }
        for weights in [
            &[1, 1, 1, 1, 1, 1, 9][..],
            &[9, 1, 1, 1, 1],
            &[3, 1, 4, 1, 5, 9, 2],
            &[7, 7, 7],
            &[5],
        ] {
            for n in 1..=weights.len() + 2 {
                let cuts = blocks(weights, n);
                assert_eq!(cuts.len(), n);
                assert_eq!((cuts[0].0, cuts[n - 1].1), (0, weights.len()));
                assert!(cuts.windows(2).all(|w| w[0].1 == w[1].0), "{cuts:?}");
                let filled = cuts.iter().filter(|(lo, hi)| lo < hi).count();
                assert_eq!(filled, n.min(weights.len()), "{weights:?} {cuts:?}");
                let cost = |&(lo, hi): &(usize, usize)| weights[lo..hi].iter().sum::<u64>();
                let most = cuts.iter().map(cost).max().unwrap();
                assert_eq!(most, best(weights, n), "{weights:?} {cuts:?}");
            }
        }
        assert_eq!(blocks(&[5, 5], 4), [(0, 1), (1, 2), (2, 2), (2, 2)]);
        let units = ["a.c", "b.c", "c.c"].map(|r| unit("/r", r, &["cc"]));
        let p = profile(&[(&units[0], Some(50), 1)]);
        assert_eq!(block_range(&units, &p, 1, 2), (1, 3));
    }

    #[test]
    fn an_estimate_scales_the_unmeasured_units() {
        let (a, b) = (unit("/r", "a.c", &["cc"]), unit("/r", "b.c", &["cc"]));
        let some = EstimateReport::new(&profile(&[(&a, Some(100), 10), (&b, None, 30)]), 2, 1);
        assert_eq!(
            (some.measured_units, some.estimated_parse_ms),
            (1, Some(400))
        );
        assert!(some.text().contains("0.4초 (실측 1/2"), "{}", some.text());
        let none = EstimateReport::new(&profile(&[(&a, None, 10)]), 1, 0);
        assert_eq!((none.heuristic_cost, none.estimated_parse_ms), (10, None));
        let json = serde_json::to_value(&none).unwrap();
        assert_eq!(json["cacheProbe"], "unprobed");
        assert!(json["metaHits"].is_null());
    }
}
