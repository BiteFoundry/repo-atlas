//! Telemetry sidecars (C7, C9): `ingest-coverage`, `ingest-profile` and `ingest-history` match
//! the coverage, profile and change-history reports of outside tools to the atlas's functions and
//! files, and write them as `repo-atlas-coverage/1` / `repo-atlas-metrics/1` files, so that
//! telemetry stays out of `atlas-data.json`.

use crate::{
    Failure,
    output_guard::{StagedSet, same_file},
};
use anyhow::{Context, anyhow};
use atlas_common::history::unquote_git_path;
use atlas_engine::{
    COVERAGE_SCHEMA, CoverageIngestStats, CoverageSidecar, CoverageTestEntry, ExternalCallee,
    HistoryFileMetric, METRICS_SCHEMA, MetricsIngestStats, MetricsSidecar, ProfileMetric,
};
use atlas_model::{Atlas, binary::ReadSections, schema::Function};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(clap::Args)]
pub(crate) struct IngestCoverageArgs {
    /// atlas-data JSON 파일
    pub atlas: PathBuf,
    /// 테스트 하나의 커버리지 파일 (여러 번 쓸 수 있음)
    #[arg(long = "test", value_name = "ID=PATH")]
    pub tests: Vec<String>,
    /// 커버리지 입력: 일반 JSON, llvm-cov JSON이나 lcov 파일, 또는 테스트별 파일(*.json, *.info, *.lcov) 폴더
    #[arg(long)]
    pub input: Option<PathBuf>,
    /// 입력 형식: auto, json, llvm-cov, lcov
    #[arg(long, default_value = "auto")]
    pub format: String,
    /// 입력의 경로에서 떼어 내 저장소 기준 경로로 만들 앞부분 (여러 번 쓸 수 있음)
    #[arg(long, value_name = "PREFIX")]
    pub strip_prefix: Vec<String>,
    /// 쓸 사이드카 파일
    #[arg(short, long)]
    pub out: PathBuf,
}

#[derive(clap::Args)]
pub(crate) struct IngestProfileArgs {
    /// atlas-data JSON 파일
    pub atlas: PathBuf,
    /// 프로파일 입력 파일 (gzip 지원, 같은 채널의 여러 파일은 같은 비중으로 평균)
    #[arg(long = "input", required = true, value_name = "INPUT")]
    pub inputs: Vec<PathBuf>,
    /// 입력 형식: auto, json, perf, perf-script, folded, dhat, firefox (samply)
    #[arg(long, default_value = "auto")]
    pub format: String,
    /// 이 함수나 커맨드 아래의 스택만 집계 (함수 id·symbol·이름, 커맨드 id·label, 여러 번 쓸 수 있음)
    #[arg(long, value_name = "ID")]
    pub root: Vec<String>,
    /// --root와 같지만 콜스택이 없는 입력에서는 무시 (여러 번 쓸 수 있음)
    #[arg(long, value_name = "ID", conflicts_with = "root")]
    pub root_if_stacks: Vec<String>,
    /// 입력의 경로에서 떼어 내 저장소 기준 경로로 만들 앞부분 (여러 번 쓸 수 있음)
    #[arg(long, value_name = "PREFIX")]
    pub strip_prefix: Vec<String>,
    /// 이 지표 사이드카에 합쳐 쓴다 (history는 그대로 둠)
    #[arg(long)]
    pub merge: Option<PathBuf>,
    /// 쓸 사이드카 파일
    #[arg(short, long)]
    pub out: PathBuf,
}

#[derive(clap::Args)]
pub(crate) struct IngestHistoryArgs {
    /// atlas-data JSON 파일
    pub atlas: PathBuf,
    /// 이력 입력 파일 (JSON, git log --numstat, p4 filelog)
    #[arg(long)]
    pub input: PathBuf,
    /// 입력 형식: auto, json, git, p4
    #[arg(long, default_value = "auto")]
    pub format: String,
    /// 입력의 경로에서 떼어 내 저장소 기준 경로로 만들 앞부분 (여러 번 쓸 수 있음)
    #[arg(long, value_name = "PREFIX")]
    pub strip_prefix: Vec<String>,
    /// 폴더마다 OWNERS 파일을 찾을 저장소 루트
    #[arg(long)]
    pub owners_root: Option<PathBuf>,
    /// 이 지표 사이드카에 합쳐 쓴다 (profile은 그대로 둠)
    #[arg(long)]
    pub merge: Option<PathBuf>,
    /// 쓸 사이드카 파일
    #[arg(short, long)]
    pub out: PathBuf,
}

fn coverage_inputs(args: &IngestCoverageArgs) -> Result<Vec<(Option<&str>, PathBuf)>, Failure> {
    // (test id from the command line, file)
    let mut inputs: Vec<(Option<&str>, PathBuf)> = Vec::new();
    let both = |(id, file): &(&str, &str)| !id.is_empty() && !file.is_empty();
    for spec in &args.tests {
        let pair = spec.split_once('=').filter(both);
        let (id, file) = pair.with_context(|| format!("--test {spec}: 아이디=파일 형식이 아님"))?;
        inputs.push((Some(id), file.into()));
    }
    if let Some(input) = &args.input {
        let known = |p: &PathBuf| is_lcov_file(p) || p.extension().is_some_and(|x| x == "json");
        let mut files: Vec<PathBuf> = match std::fs::read_dir(input) {
            Ok(dir) => dir.flatten().map(|e| e.path()).filter(known).collect(),
            Err(_) => vec![input.clone()],
        };
        files.sort();
        inputs.extend(files.into_iter().map(|p| (None, p)));
    }
    if inputs.is_empty() {
        return Err(anyhow!("커버리지 입력 없음: --test 아이디=파일 또는 --input을 주세요").into());
    }
    Ok(inputs)
}

/// An error when `out` is one of the files read, however it is spelled.
fn keep_inputs<'p>(
    out: &Path,
    mut inputs: impl Iterator<Item = &'p PathBuf>,
) -> anyhow::Result<()> {
    if let Some(input) = inputs.find(|input| same_file(out, input)) {
        let (out, input) = (out.display(), input.display());
        return Err(anyhow!("--out {out}이 입력 {input}과 같음"));
    }
    Ok(())
}

fn is_lcov_file(path: &Path) -> bool {
    path.extension().is_some_and(|x| x == "info" || x == "lcov")
}

/// What one test recorded in one input, whatever the format. Paths are as the input writes them.
#[derive(Default)]
struct CovRecords {
    id: Option<String>,
    name: Option<String>,
    kind: Option<String>,
    functions: Vec<Locator>,
    /// the instrumented files
    observed: Vec<String>,
    /// the files the test is mapped to as a whole
    files: Vec<String>,
}

/// The files that the functions of an `llvm-cov export` among `functions` are in.
fn llvm_files(functions: &[CovFunction]) -> impl Iterator<Item = String> {
    let files = |f: &CovFunction| match f {
        CovFunction::Llvm { filenames, .. } => filenames.clone(),
        _ => Vec::new(),
    };
    functions.iter().flat_map(files)
}

impl From<LlvmExport> for CovRecords {
    fn from(export: LlvmExport) -> Self {
        let functions = export.functions.unwrap_or_default();
        let files = export.files.into_iter().map(|f| f.filename);
        let observed = files.chain(llvm_files(&functions)).collect();
        Self {
            functions: functions.into_iter().map(CovFunction::locator).collect(),
            observed,
            ..Self::default()
        }
    }
}

impl From<GenericCovDoc> for CovRecords {
    fn from(doc: GenericCovDoc) -> Self {
        let functions = doc.functions.unwrap_or_default();
        Self {
            id: doc.id,
            name: doc.name,
            kind: doc.kind,
            observed: llvm_files(&functions).collect(),
            functions: functions.into_iter().map(CovFunction::locator).collect(),
            files: doc.files.unwrap_or_default(),
        }
    }
}

/// The sections of an lcov tracefile, one per `SF:`. A `TN:` names the test of those after it.
fn lcov_records(text: &str, ix: &AtlasIndex<'_>, strip: &[String]) -> Vec<CovRecords> {
    #[derive(Default)]
    struct Section<'t> {
        file: &'t str,
        starts: HashMap<&'t str, u32>,
        calls: Vec<(&'t str, u64)>,
        lines: Vec<(u32, u64)>,
    }
    let (mut records, mut test, mut open) = (Vec::new(), None, None::<Section>);
    let close = |section: Section<'_>, test: &Option<String>| {
        let mut functions: Vec<Locator> = Vec::new();
        for (name, count) in &section.calls {
            functions.push(Locator {
                file: Some(section.file.into()),
                line: section.starts.get(name).copied(),
                function: Some((*name).into()),
                count: Some(*count),
                ..Locator::default()
            });
        }
        if section.calls.is_empty() {
            // only lines were counted: a function ran when one of its lines did
            let fns = ix.by_file.get(&norm_path(section.file, strip));
            for f in fns.into_iter().flatten() {
                let span = f.line..=f.end_line.unwrap_or(f.line);
                let inside = section.lines.iter().filter(|(line, _)| span.contains(line));
                if let Some(count) = inside.map(|(_, count)| *count).max() {
                    functions.push(Locator {
                        id: Some(f.id.clone()),
                        file: Some(section.file.into()),
                        count: Some(count),
                        ..Locator::default()
                    });
                }
            }
        }
        CovRecords {
            id: test.clone(),
            functions,
            observed: vec![section.file.into()],
            ..CovRecords::default()
        }
    };
    for line in text.lines().map(str::trim) {
        let (key, value) = line.split_once(':').unwrap_or((line, ""));
        match key {
            "TN" => test = (!value.is_empty()).then(|| value.to_string()),
            "SF" => {
                let next = Section {
                    file: value,
                    ..Section::default()
                };
                records.extend(open.replace(next).map(|s| close(s, &test)));
            }
            "end_of_record" => records.extend(open.take().map(|s| close(s, &test))),
            _ => {
                let (Some(section), Some((first, rest))) = (&mut open, value.split_once(','))
                else {
                    continue;
                };
                match key {
                    "FN" => {
                        // lcov 2 can write the last line before the name
                        let named = rest
                            .split_once(',')
                            .filter(|(end, _)| end.parse::<u32>().is_ok());
                        if let Ok(line) = first.parse() {
                            section
                                .starts
                                .insert(named.map_or(rest, |(_, name)| name), line);
                        }
                    }
                    "FNDA" => section.calls.extend(first.parse().ok().map(|n| (rest, n))),
                    "DA" => {
                        // a checksum may follow the count
                        let count = rest.split(',').next().unwrap_or(rest).parse();
                        section.lines.extend(first.parse().ok().zip(count.ok()));
                    }
                    _ => {}
                }
            }
        }
    }
    records.extend(open.map(|s| close(s, &test)));
    records
}

fn coverage_records(
    path: &Path,
    forced: Option<&str>,
    ix: &AtlasIndex<'_>,
    strip: &[String],
) -> Result<(&'static str, Vec<CovRecords>), Failure> {
    #[derive(Deserialize)]
    struct Probe {
        data: Option<serde::de::IgnoredAny>,
    }
    let shown = path.display();
    let text = read_text(path)?;
    let mut lines = text.lines().map(str::trim);
    let first = lines.find(|l| !l.is_empty() && !l.starts_with('#'));
    let traced = first.is_some_and(|l| l.starts_with("TN:") || l.starts_with("SF:"));
    if forced.map_or(traced || is_lcov_file(path), |f| f == "lcov") {
        let list = lcov_records(&text, ix, strip);
        if list.is_empty() {
            return Err(anyhow!("{shown}: lcov의 SF 레코드가 없음").into());
        }
        return Ok(("lcov", list));
    }
    let bad = || format!("{shown}: 커버리지 JSON 형식 오류");
    let llvm = match forced {
        Some(f) => f == "llvm-cov",
        None => (serde_json::from_str::<Probe>(&text).with_context(bad)?.data).is_some(),
    };
    if llvm {
        let doc: LlvmExportDoc = serde_json::from_str(&text).with_context(bad)?;
        let data = (doc.data).with_context(|| format!("{shown}: llvm-cov export(data)가 아님"))?;
        return Ok(("llvm-cov", data.into_iter().map(Into::into).collect()));
    }
    let mut doc: GenericCovDoc = serde_json::from_str(&text).with_context(bad)?;
    let list = match doc.tests.take() {
        Some(list) => list,
        None if doc.functions.is_some() || doc.files.is_some() => vec![doc],
        None => return Err(anyhow!("{shown}: tests, functions, files가 모두 없음").into()),
    };
    Ok(("json", list.into_iter().map(Into::into).collect()))
}

/// Which atlas functions each test ran, from `llvm-cov export` JSON, lcov or the generic JSON: the
/// `--test id=file` files, and `--input`, a file or a folder of files named by test.
pub(crate) fn run_ingest_coverage(args: IngestCoverageArgs) -> Result<String, Failure> {
    let atlas = crate::read_checked_sections(&args.atlas, ReadSections::GRAPH)?;
    let forced = match args.format.as_str() {
        "" | "auto" => None,
        f @ ("json" | "llvm-cov" | "lcov") => Some(f),
        f => return Err(anyhow!("--format {f}: auto, json, llvm-cov, lcov 중 하나").into()),
    };
    let inputs = coverage_inputs(&args)?;
    let read = std::iter::once(&args.atlas).chain(inputs.iter().map(|(_, path)| path));
    keep_inputs(&args.out, read)?;
    let ix = AtlasIndex::build(&atlas);
    let strip = &args.strip_prefix;
    let atlas_file = |raw: &str| ix.atlas_files.get(&norm_path(raw, strip));
    let (mut stats, mut sources) = (CoverageIngestStats::default(), BTreeSet::new());
    let mut tests: BTreeMap<String, (CoverageTestEntry, BTreeSet<&str>)> = BTreeMap::new();
    let (mut observed, mut unmapped) = (BTreeSet::<&String>::new(), BTreeSet::<&String>::new());
    let mut zero_candidates: BTreeSet<&str> = BTreeSet::new();
    // the functions of one file each
    let mut alone: HashMap<String, AtlasIndex> = HashMap::new();
    for (cli_id, path) in inputs {
        let (source, list) = coverage_records(&path, forced, &ix, strip)?;
        sources.insert(source);
        let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned());
        for t in list {
            let id =
                t.id.or_else(|| cli_id.map(String::from))
                    .or_else(|| stem.clone());
            let (test, covered) = tests.entry(id.unwrap_or_default()).or_default();
            test.name = t.name.or(test.name.take());
            test.kind = t.kind.or(test.kind.take());
            observed.extend(t.observed.iter().filter_map(|raw| atlas_file(raw)));
            for file in t.files.iter().filter_map(|raw| atlas_file(raw)) {
                observed.insert(file);
                test.mapped_files.push(file.clone());
            }
            for at in t.functions {
                let fns = match &at.file {
                    // lcov says which file a function is in: one of its name elsewhere is another,
                    // also when the atlas does not have that file
                    Some(raw) if source == "lcov" => {
                        let file = norm_path(raw, strip);
                        ix.by_file.get(&file).map_or_else(Vec::new, |fns| {
                            let of = || AtlasIndex::of(fns.iter().copied());
                            alone.entry(file).or_insert_with(of).find(&at, strip)
                        })
                    }
                    _ => ix.find(&at, strip),
                };
                let hit = match fns[..] {
                    [f] => Some(f),
                    _ => None,
                };
                match hit {
                    Some(f) if source == "json" => {
                        observed.insert(&f.file);
                    }
                    Some(_) => {}
                    None => {
                        let file = at.file.as_deref().and_then(atlas_file);
                        observed.extend(file);
                        unmapped.extend(file);
                    }
                }
                let hit = hit.map(|f| f.id.as_str());
                // a function that never ran is no record of the test
                if at.count == Some(0) {
                    zero_candidates.extend(hit);
                    continue;
                }
                tally_coverage(&mut stats, fns.len(), || at.label());
                covered.extend(hit);
            }
        }
    }
    let symbols: BTreeSet<&str> = tests.values().flat_map(|t| t.1.iter().copied()).collect();
    let index: HashMap<&str, u32> = symbols.iter().copied().zip(0..).collect();
    let mut entries = Vec::new();
    for (id, (mut test, covered)) in tests {
        test.symbol_indices = covered.iter().map(|s| index[s]).collect();
        test.mapped_files.sort_unstable();
        test.mapped_files.dedup();
        entries.push(CoverageTestEntry { id, ..test });
    }
    let zero = zero_candidates.difference(&symbols);
    let sidecar = CoverageSidecar {
        schema: COVERAGE_SCHEMA.into(),
        source: Some(sources.into_iter().collect::<Vec<_>>().join("+")),
        measured_zero_symbols: zero.map(|s| s.to_string()).collect(),
        symbols: symbols.into_iter().map(String::from).collect(),
        tests: entries,
        observed_files: observed.into_iter().cloned().collect(),
        unmapped_files: unmapped.into_iter().cloned().collect(),
        stats: Some(stats),
    };
    let summary = json!({"source": sidecar.source, "tests": sidecar.tests.len(),
                         "symbols": sidecar.symbols.len(),
                         "observedFiles": sidecar.observed_files.len(), "stats": sidecar.stats});
    finish(&args.out, &sidecar, summary)
}

fn profile_format<'a>(format: &'a str, text: &str) -> Result<(&'a str, Value), Failure> {
    let auto = matches!(format, "" | "auto");
    let doc = if matches!(format, "json" | "dhat" | "firefox")
        || auto && text.trim_start().starts_with(['{', '['])
    {
        serde_json::from_str(text).context("프로파일 JSON 형식 오류")?
    } else {
        Value::Null
    };
    let stacked = |l: &str| folded_row(l).is_some_and(|(frames, _, _)| frames.len() > 1);
    let format = match format {
        "" | "auto" if doc.get("dhatFileVersion").is_some() => "dhat",
        "" | "auto" if doc.get("meta").is_some() && doc.get("threads").is_some() => "firefox",
        "" | "auto" if !doc.is_null() => "json",
        "" | "auto" if text.lines().any(stacked) => "folded",
        "" | "auto" if text.lines().any(|l| perf_header(l).is_some()) => "perf-script",
        "" | "auto" => "perf",
        "perf" if !text.lines().any(|l| perf_row(l).is_some()) => "perf-script",
        f @ ("json" | "perf" | "perf-script" | "folded" | "dhat" | "firefox") => f,
        f => {
            return Err(anyhow!(
                "--format {f}: auto, json, perf, perf-script, folded, dhat, firefox 중 하나"
            )
            .into());
        }
    };
    Ok((format, doc))
}

type Cpu = BTreeMap<String, ProfileMetric>;

fn add_cpu(sum: &mut ProfileMetric, m: &ProfileMetric) {
    sum.self_pct += m.self_pct;
    if let Some(external) = m.external_self_pct {
        *sum.external_self_pct.get_or_insert(0.0) += external;
    }
    if let Some(total) = m.total_pct {
        *sum.total_pct.get_or_insert(0.0) += total;
    }
    if let Some(n) = m.samples {
        *sum.samples.get_or_insert(0) += n;
    }
    sum.ambiguous |= m.ambiguous;
    for c in &m.external_callees {
        match (sum.external_callees.iter_mut()).find(|s| s.symbol == c.symbol) {
            Some(s) => s.pct += c.pct,
            None => sum.external_callees.push(c.clone()),
        }
    }
}

/// A record that names several functions counts for none of them.
fn cpu_rows(rows: Vec<Row<'_>>, stats: &mut MetricsIngestStats) -> Cpu {
    let mut profile = Cpu::new();
    for (fns, what, m) in rows {
        tally_outcome(stats, MatchOutcome::of(&fns), || what);
        if let [f] = fns[..] {
            add_cpu(profile.entry(f.id.clone()).or_default(), &m);
        }
    }
    profile
}

/// A sum with what its additions rounded off (Neumaier), so that many small weights add up to the
/// same whole in any grouping.
#[derive(Clone, Copy, Default)]
struct Sum {
    sum: f64,
    lost: f64,
}

impl Sum {
    fn add(&mut self, x: f64) {
        let sum = self.sum + x;
        self.lost += if self.sum.abs() >= x.abs() {
            (self.sum - sum) + x
        } else {
            (x - sum) + self.sum
        };
        self.sum = sum;
    }

    fn get(self) -> f64 {
        self.sum + self.lost
    }
}

/// The sample weights of a function: its own, and those of the stacks it is on.
#[derive(Default)]
struct Weights {
    own: Sum,
    /// of the leaves outside the atlas that it is the nearest caller of
    ext_own: Sum,
    /// `ext_own` by the name of the leaf
    ext_callees: BTreeMap<String, Sum>,
    total: Sum,
    samples: Option<u64>,
}

/// Takes what rounding each share on its own put above 100% off the largest one, the first of
/// equals, until they add up to no more, both plainly in this order and without rounding. A share
/// can have a second part, which counts with it.
fn trim_overshoot<'m>(shares: impl Iterator<Item = (&'m mut f64, Option<&'m mut f64>)>) {
    let mut shares: Vec<_> = shares.collect();
    loop {
        let (mut exact, mut plain) = (Sum::default(), 0.0);
        for (own, extra) in &shares {
            let extra = extra.as_ref().map_or(0.0, |x| **x);
            exact.add(**own);
            exact.add(extra);
            plain += **own + extra;
        }
        let over = exact.get().max(plain) - 100.0;
        let parts = shares.iter_mut().flat_map(|(own, extra)| {
            std::iter::once(&mut **own).chain(extra.as_mut().map(|x| &mut **x))
        });
        // the last of the largest in reverse is the first
        let largest = parts.rev().max_by(|a, b| a.total_cmp(b));
        let Some(largest) = largest.filter(|_| over > 0.0) else {
            return;
        };
        *largest = (*largest - over).min(largest.next_down());
    }
}

/// The parts of a CPU share that add up to at most 100% over all functions.
fn cpu_parts(m: &mut ProfileMetric) -> (&mut f64, Option<&mut f64>) {
    (&mut m.self_pct, m.external_self_pct.as_mut())
}

/// Scales the shares of a workload that add up to more than 100% to that: `perf` and `json` round
/// each percentage on their own, or have more than one whole.
fn scale_to_whole(cpu: &mut Cpu) {
    let parts = |m: &ProfileMetric| m.self_pct + m.external_self_pct.unwrap_or(0.0);
    let whole: f64 = cpu.values().map(parts).sum();
    if whole > 100.0 + 1e-6 {
        for m in cpu.values_mut() {
            m.self_pct *= 100.0 / whole;
            m.external_self_pct = m.external_self_pct.map(|p| p * (100.0 / whole));
            for c in &mut m.external_callees {
                c.pct *= 100.0 / whole;
            }
        }
    }
}

/// The most external leaves that a function names, and the longest name of one.
const MAX_EXTERNAL_CALLEES: usize = 3;
const MAX_EXTERNAL_SYMBOL_BYTES: usize = 120;

/// Keeps the largest external leaves of each function, the first by name of equals, none above
/// the external share they are part of. A function without that share names none.
fn finalize_external_callees(cpu: &mut Cpu) {
    for m in cpu.values_mut() {
        let ext = m.external_self_pct.unwrap_or(0.0);
        let callees = &mut m.external_callees;
        callees.retain(|c| ext > 0.0 && c.pct > 0.0);
        callees.sort_by(|a, b| {
            b.pct
                .total_cmp(&a.pct)
                .then_with(|| a.symbol.cmp(&b.symbol))
        });
        callees.truncate(MAX_EXTERNAL_CALLEES);
        callees.iter_mut().for_each(|c| c.pct = c.pct.min(ext));
    }
}

/// Summed sample weights as percentages of `whole`, divided once. The external leaves are all
/// here: which of them are the largest is known only after the average over the inputs.
fn shares(sums: BTreeMap<&str, Weights>, whole: Sum) -> Cpu {
    let pct = |w: Sum| w.get() / whole.get() * 100.0;
    let share = |(id, w): (&str, Weights)| {
        let callee = |(symbol, w): (String, Sum)| ExternalCallee {
            symbol,
            pct: pct(w),
        };
        let callees = w.ext_callees.into_iter().map(callee);
        let metric = ProfileMetric {
            self_pct: pct(w.own),
            external_self_pct: Some(pct(w.ext_own)).filter(|p| *p > 0.0),
            external_callees: callees.filter(|c| c.pct > 0.0).collect(),
            total_pct: Some(pct(w.total)),
            samples: w.samples,
            ambiguous: false,
        };
        (id.into(), metric)
    };
    let mut cpu: Cpu = sums.into_iter().map(share).collect();
    trim_overshoot(cpu.values_mut().map(cpu_parts));
    cpu
}

/// The functions that stacks are cut to: `--root`, or `--root-if-stacks`, which is looked up only
/// for an input that has call stacks.
struct Roots<'a> {
    atlas: &'a Atlas,
    ids: BTreeSet<&'a str>,
    if_stacks: &'a [String],
}

impl<'a> Roots<'a> {
    fn new(atlas: &'a Atlas, root: &[String], if_stacks: &'a [String]) -> anyhow::Result<Self> {
        let ids = root.iter().map(|key| root_function(atlas, key));
        Ok(Self {
            atlas,
            ids: ids.collect::<Result<_, _>>()?,
            if_stacks,
        })
    }

    fn of_input(&self, stacked: bool) -> anyhow::Result<BTreeSet<&'a str>> {
        if !stacked || self.if_stacks.is_empty() {
            return Ok(self.ids.clone());
        }
        let ids = self.if_stacks.iter();
        ids.map(|key| root_function(self.atlas, key)).collect()
    }
}

fn root_list(roots: &BTreeSet<&str>) -> String {
    roots.iter().copied().collect::<Vec<_>>().join(", ")
}

/// The function `--root` names: a function id, a command id or label, a symbol, or a name.
fn root_function<'a>(atlas: &'a Atlas, key: &str) -> anyhow::Result<&'a str> {
    let fns = &atlas.base.functions;
    let commands = &atlas.base.commands;
    let by_id = fns.iter().filter(|f| f.id == key).map(|f| f.id.as_str());
    let command = commands.iter().filter(|c| c.id == key);
    let label = commands.iter().filter(|c| c.label == key);
    let symbol = fns.iter().filter(|f| f.symbol.as_deref() == Some(key));
    let name = fns.iter().filter(|f| f.name == key);
    let tiers: [BTreeSet<&str>; 5] = [
        by_id.collect(),
        command.map(|c| c.root.as_str()).collect(),
        label.map(|c| c.root.as_str()).collect(),
        symbol.map(|f| f.id.as_str()).collect(),
        name.map(|f| f.id.as_str()).collect(),
    ];
    let found = tiers.into_iter().find(|ids| !ids.is_empty());
    let found = found.with_context(|| format!("--root {key}: 맞는 함수나 커맨드 없음"))?;
    unique(found.iter().copied()).with_context(|| {
        let ids = found.iter().copied().collect::<Vec<_>>().join(", ");
        format!("--root {key}: 여러 함수에 맞음, id로 지정해 주세요 ({ids})")
    })
}

/// An input without records, or without any under `--root`, is an error, so that it does not
/// replace the profile of a sidecar with nothing.
fn need_records(path: &Path, records: usize, roots: &BTreeSet<&str>) -> anyhow::Result<()> {
    if records > 0 {
        return Ok(());
    }
    if roots.is_empty() {
        return Err(anyhow!(
            "{}: 읽은 프로파일 레코드 0건. 입력 내용과 --format을 확인해 주세요",
            path.display()
        ));
    }
    Err(anyhow!(
        "{}: 레코드는 있지만 --root {}에 맞는 스택 0건",
        path.display(),
        root_list(roots)
    ))
}

fn need_stacks(path: &Path, roots: &BTreeSet<&str>) -> anyhow::Result<()> {
    if roots.is_empty() {
        return Ok(());
    }
    Err(anyhow!(
        "{}: --root {}에는 콜스택이 있는 입력이 필요 (folded, perf record -g로 기록한 perf script, dhat, firefox)",
        path.display(),
        root_list(roots)
    ))
}

/// Each input contributes one workload, regardless of its sample or allocation count.
pub(crate) fn run_ingest_profile(args: IngestProfileArgs) -> Result<String, Failure> {
    // `--merge` may be written in place, but not when it is an input too.
    keep_inputs(&args.out, std::iter::once(&args.atlas).chain(&args.inputs))?;
    let atlas = crate::read_checked_sections(&args.atlas, ReadSections::GRAPH)?;
    let ix = AtlasIndex::build(&atlas);
    let strip = &args.strip_prefix;
    let roots = Roots::new(&atlas, &args.root, &args.root_if_stacks)?;
    let none = BTreeSet::new();
    let mut sidecar = load_metrics(args.merge.as_deref())?;
    let mut sums = MetricsSidecar::default();
    let mut sources = BTreeSet::new();
    let mut peaks = 0;
    for input in &args.inputs {
        let text = read_profile_text(input)?;
        let (format, doc) = profile_format(&args.format, &text)?;
        sources.insert(format);
        if sources.len() > 1 && sources.contains("dhat") {
            return Err(anyhow!(
                "--input: dhat와 CPU 프로파일은 따로 실행하고 --merge로 합쳐 주세요"
            )
            .into());
        }
        if format == "dhat" {
            peaks += usize::from(merge_dhat(&mut sums, input, &ix, strip, &roots, doc)?);
            continue;
        }
        let stats = sums.profile_stats.get_or_insert_default();
        let mut cpu = match format {
            "firefox" => firefox(&doc, input, &ix, strip, &roots, stats)?,
            "perf" => {
                let row = |(at, m): (Locator, _)| (ix.find(&at, strip), at.label(), m);
                let rows: Vec<Row> = text.lines().filter_map(perf_row).map(row).collect();
                need_records(input, rows.len(), &none)?;
                need_stacks(input, &roots.ids)?;
                cpu_rows(rows, stats)
            }
            "folded" | "perf-script" => {
                let mut stacks = if format == "folded" {
                    text.lines().filter_map(folded_row).collect()
                } else {
                    perf_script(&text)
                };
                let weighted = |stacks: &[Stack]| stacks.iter().filter(|s| s.1 > 0.0).count();
                need_records(input, weighted(&stacks), &none)?;
                let stacked = stacks.iter().any(|s| s.0.len() > 1);
                if format == "perf-script" && !stacked {
                    need_stacks(input, &roots.ids)?;
                }
                let roots = roots.of_input(stacked)?;
                if !roots.is_empty() {
                    cut_to_roots(&mut stacks, &ix, strip, &roots);
                    need_records(input, weighted(&stacks), &roots)?;
                }
                stack_shares(&ix, strip, &stacks, stats)
            }
            _ => {
                let entries: Vec<ProfileEntry> = json_list(doc, "entries")?;
                need_records(input, entries.len(), &none)?;
                need_stacks(input, &roots.ids)?;
                let row = |e: ProfileEntry| (ix.find(&e.at, strip), e.at.label(), e.metric);
                cpu_rows(entries.into_iter().map(row).collect(), stats)
            }
        };
        // before the average, so that each workload weighs the same in it
        scale_to_whole(&mut cpu);
        for (id, m) in cpu {
            add_cpu(sums.profile.entry(id).or_default(), &m);
        }
    }
    let n = args.inputs.len() as f64;
    let source = sources.into_iter().collect::<Vec<_>>().join("+");
    let (functions, stats) = if source == "dhat" {
        for m in sums.memory.values_mut() {
            m.alloc_pct /= n;
            m.total_alloc_pct = m.total_alloc_pct.map(|p| p / n);
            if peaks > 0 {
                m.peak_live_pct = Some(m.peak_live_pct.unwrap_or_default() / peaks as f64);
                m.peak_live_bytes.get_or_insert(0);
            }
        }
        trim_overshoot(sums.memory.values_mut().map(|m| (&mut m.alloc_pct, None)));
        sidecar.memory = sums.memory;
        sidecar.memory_source = Some(source.clone());
        sidecar.memory_stats = sums.memory_stats;
        if sidecar.profile.is_empty() || sidecar.profile_source.as_deref() == Some("dhat") {
            sidecar.profile.clear();
            for (id, m) in &sidecar.memory {
                sidecar.profile.insert(
                    id.clone(),
                    ProfileMetric {
                        self_pct: m.alloc_pct,
                        external_self_pct: None,
                        external_callees: Vec::new(),
                        total_pct: m.total_alloc_pct,
                        samples: m.blocks,
                        ambiguous: m.ambiguous,
                    },
                );
            }
            sidecar.profile_source = Some(source.clone());
            sidecar.profile_stats = sidecar.memory_stats.clone();
        }
        (sidecar.memory.len(), &sidecar.memory_stats)
    } else {
        for m in sums.profile.values_mut() {
            m.self_pct /= n;
            m.external_self_pct = m.external_self_pct.map(|p| p / n).filter(|p| *p > 0.0);
            m.external_callees.iter_mut().for_each(|c| c.pct /= n);
            m.total_pct = m.total_pct.map(|p| p / n);
        }
        trim_overshoot(sums.profile.values_mut().map(cpu_parts));
        finalize_external_callees(&mut sums.profile);
        sidecar.profile = sums.profile;
        sidecar.profile_source = Some(source.clone());
        sidecar.profile_stats = sums.profile_stats;
        (sidecar.profile.len(), &sidecar.profile_stats)
    };
    let summary = json!({"source": source, "functions": functions, "stats": stats});
    finish(&args.out, &sidecar, summary)
}

/// Per-file churn from `git log --numstat`, `p4 filelog` or the generic JSON, with the owners
/// in `OWNERS` files under `--owners-root`, into the metrics sidecar; a `--merge` file keeps its
/// profile part.
pub(crate) fn run_ingest_history(args: IngestHistoryArgs) -> Result<String, Failure> {
    let atlas = crate::read_checked_sections(&args.atlas, ReadSections::GRAPH)?;
    let mut sidecar = load_metrics(args.merge.as_deref())?;
    let text = read_text(&args.input)?;
    let has = |start: &str| text.lines().any(|l| l.starts_with(start));
    let format = match args.format.as_str() {
        "" | "auto" if text.trim_start().starts_with(['{', '[']) => "json",
        "" | "auto" if has("//") && has("... #") => "p4",
        "" | "auto" => "git",
        f @ ("json" | "git" | "p4") => f,
        f => return Err(anyhow!("--format {f}: auto, json, git, p4 중 하나").into()),
    };
    let strip = &args.strip_prefix;
    let files: Files = match format {
        "json" => {
            let doc = serde_json::from_str(&text).context("JSON 형식 오류")?;
            json_list::<HistoryEntry>(doc, "files")?
                .into_iter()
                .map(|e| (norm_path(&e.file, strip), (e.metric, BTreeSet::new())))
                .collect()
        }
        "p4" => history_p4(&text, strip),
        _ => history_git(&text, strip),
    };
    let ix = AtlasIndex::build(&atlas);
    let mut stats = MetricsIngestStats::default();
    sidecar.history.clear();
    for (path, (mut metric, mut authors)) in files {
        let file = ix.atlas_files.get(&path);
        tally(&mut stats, file.is_some(), || path);
        if let Some(file) = file {
            authors.remove("");
            let seen = u32::try_from(authors.len()).unwrap_or(u32::MAX);
            metric.authors = metric.authors.max(seen);
            sidecar.history.insert(file.clone(), metric);
        }
    }
    if let Some(root) = &args.owners_root {
        attach_owners(root, &ix.atlas_files, &mut sidecar.history);
    }
    let owned = sidecar.history.values().filter(|m| !m.owners.is_empty());
    let summary = json!({"source": format, "files": sidecar.history.len(),
                         "withOwners": owned.count(), "stats": stats});
    sidecar.history_source = Some(format.into());
    sidecar.history_granularity = Some("file".into());
    sidecar.history_stats = Some(stats);
    finish(&args.out, &sidecar, summary)
}

/// An `llvm-cov export`.
#[derive(Deserialize)]
struct LlvmExportDoc {
    data: Option<Vec<LlvmExport>>,
}

#[derive(Deserialize)]
struct LlvmExport {
    #[serde(default)]
    files: Vec<LlvmFileEntry>,
    functions: Option<Vec<CovFunction>>,
}

#[derive(Deserialize)]
struct LlvmFileEntry {
    filename: String,
}

/// The generic coverage JSON, or a test in one: several tests (`tests`), or one with the functions
/// it ran, the files it is mapped to as a whole, or both.
#[derive(Deserialize)]
struct GenericCovDoc {
    tests: Option<Vec<GenericCovDoc>>,
    id: Option<String>,
    name: Option<String>,
    kind: Option<String>,
    functions: Option<Vec<CovFunction>>,
    files: Option<Vec<String>>,
}

/// A function a test ran: a key (an id, a symbol or a name), a function of an `llvm-cov export`,
/// or a record.
#[derive(Deserialize)]
#[serde(untagged)]
enum CovFunction {
    Key(String),
    Llvm {
        name: String,
        count: u64,
        /// `[line, col, end line, end col, count, file, expanded file, kind]`
        regions: Option<Vec<Vec<u64>>>,
        filenames: Vec<String>,
    },
    At(Locator),
}

impl CovFunction {
    fn locator(self) -> Locator {
        match self {
            Self::Key(key) => Locator {
                function: Some(key),
                ..Locator::default()
            },
            Self::At(at) => at,
            // its first region is the body
            Self::Llvm {
                name,
                count,
                regions,
                filenames,
            } => Locator {
                file: filenames.into_iter().next(),
                line: regions.and_then(|r| u32::try_from(*r.first()?.first()?).ok()),
                function: Some(name),
                count: Some(count),
                ..Locator::default()
            },
        }
    }
}

/// How a coverage or profile record names its function.
#[derive(Default, Deserialize)]
struct Locator {
    id: Option<String>,
    symbol: Option<String>,
    file: Option<String>,
    line: Option<u32>,
    function: Option<String>,
    count: Option<u64>,
    /// The executable or library that a `perf` row or frame lies in.
    #[serde(skip)]
    object: Option<String>,
}

/// What tells the frames of a stack apart: function, file, line and object.
type FrameKey = (Option<String>, Option<String>, Option<u32>, Option<String>);

impl Locator {
    fn key(&self) -> FrameKey {
        let (function, file) = (self.function.clone(), self.file.clone());
        (function, file, self.line, self.object.clone())
    }

    /// What the record named, for the examples of records that matched nothing.
    fn label(&self) -> String {
        let at = (self.file.as_ref()).map(|f| format!("{f}:{}", self.line.unwrap_or(0)));
        let parts = [&self.id, &self.symbol, &at, &self.function];
        parts
            .into_iter()
            .flatten()
            .cloned()
            .collect::<Vec<_>>()
            .join(" ")
    }
}

#[derive(Deserialize)]
struct ProfileEntry {
    #[serde(flatten)]
    at: Locator,
    #[serde(flatten)]
    metric: ProfileMetric,
}

#[derive(Deserialize)]
struct HistoryEntry {
    file: String,
    #[serde(flatten)]
    metric: HistoryFileMetric,
}

/// Normalized path -> its history, and the authors seen for it.
type Files = BTreeMap<String, (HistoryFileMetric, BTreeSet<String>)>;

/// A `perf report --stdio` row, `[children%] self% [samples] command object [.] symbol`: the
/// symbol in its object, and its share. Headers, blank lines and call-graph lines give nothing.
fn perf_row(line: &str) -> Option<(Locator, ProfileMetric)> {
    let marks = ["[.]", "[k]", "[g]", "[u]"].map(|m| line.find(m));
    let at = marks.into_iter().flatten().min()?;
    let pct = |w: &str| w.strip_suffix('%')?.parse::<f64>().ok();
    let head = line[..at].trim_end();
    let mut cols = head.split_whitespace().peekable();
    let first = pct(cols.next()?)?;
    let own = cols.next_if(|w| pct(w).is_some()).and_then(pct);
    let mut m = ProfileMetric::default();
    (m.self_pct, m.total_pct) = own.map_or((first, None), |own| (own, Some(first)));
    m.samples = cols.next().and_then(|w| w.parse().ok());
    // perf pads its columns with two spaces, so an object keeps the single spaces in its name.
    let object = head
        .rsplit_once("  ")
        .or_else(|| head.rsplit_once(' '))
        .map(|(_, object)| object.trim().to_owned());
    let at = Locator {
        function: Some(line[at + 3..].trim().into()),
        object,
        ..Locator::default()
    };
    Some((at, m))
}

/// A profile record: the functions it names, what it named, its share.
type Row<'a> = (Vec<&'a Function>, String, ProfileMetric);

/// A sampled stack: its frames from the outermost to the innermost, its weight, its samples.
type Stack = (Vec<Locator>, f64, u64);

/// A folded-stacks line, `outer;inner;leaf count`.
fn folded_row(line: &str) -> Option<Stack> {
    let (frames, count) = line.trim().rsplit_once(char::is_whitespace)?;
    let count: u64 = count.parse().ok()?;
    let frame = |name: &str| Locator {
        function: Some(name.trim().into()),
        ..Locator::default()
    };
    Some((frames.split(';').map(frame).collect(), count as f64, count))
}

/// The first word of `s` and what follows it.
fn next_word(s: &str) -> Option<(&str, &str)> {
    let s = s.trim_start();
    let end = s.find(char::is_whitespace).unwrap_or(s.len());
    (end > 0).then(|| s.split_at(end))
}

/// A `perf script` sample header, `comm tid [cpu] secs.usecs: [period] event:`: its period, and
/// the text after the event, which holds the frame of a sample without a callchain.
fn perf_header(line: &str) -> Option<(f64, &str)> {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let mut rest = line;
    while let Some((word, tail)) = next_word(rest) {
        rest = tail;
        let time = word.strip_suffix(':').and_then(|w| w.split_once('.'));
        if !time.is_some_and(|(secs, part)| digits(secs) && digits(part)) {
            continue;
        }
        let (mut event, mut after) = next_word(tail)?;
        let mut period = 1.0;
        if digits(event) {
            period = event.parse().ok()?;
            (event, after) = next_word(after)?;
        }
        if event.len() > 1 && event.ends_with(':') {
            return Some((period, after));
        }
    }
    None
}

/// A `perf script` frame, `ip symbol[+0xoffset] (dso)` or `ip symbol (inlined)`.
fn perf_frame(text: &str) -> Option<Locator> {
    let hex = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit());
    let (_, named) = next_word(text).filter(|(ip, _)| hex(ip))?;
    let named = named.trim();
    let (name, object) = dhat_location(named).map_or((named, None), |(name, dso)| {
        (name, (dso != "inlined").then(|| dso.into()))
    });
    let offset = name.rsplit_once("+0x").filter(|(_, offset)| hex(offset));
    let name = offset.map_or(name, |(name, _)| name);
    (!name.is_empty()).then(|| Locator {
        function: Some(name.into()),
        object,
        ..Locator::default()
    })
}

/// The `file:line` that `perf script -F +srcline` writes on the line after a frame.
fn perf_srcline(text: &str) -> Option<(&str, u32)> {
    let at = text.trim();
    let at = at.strip_suffix(" (inlined)").unwrap_or(at);
    let at = at.split(" (discriminator ").next()?;
    parse_dhat_file_line(at).filter(|(file, _)| *file != "??")
}

/// The samples of `perf script` that have frames. A header can start with spaces, as perf
/// right-aligns the command, so a line is a frame only when it is not a header.
fn perf_script(text: &str) -> Vec<Stack> {
    let mut stacks: Vec<Stack> = Vec::new();
    for line in text.lines().filter(|l| !l.starts_with('#')) {
        if let Some((period, frame)) = perf_header(line) {
            stacks.push((perf_frame(frame).into_iter().collect(), period, 1));
        } else if line.starts_with([' ', '\t'])
            && let Some((frames, ..)) = stacks.last_mut()
        {
            if let Some(at) = perf_frame(line) {
                frames.push(at);
            } else if let Some((file, line)) = perf_srcline(line)
                && let Some(at) = frames.last_mut()
            {
                (at.file, at.line) = (Some(file.into()), Some(line));
            }
        }
    }
    stacks.retain(|(frames, ..)| !frames.is_empty());
    // perf writes the innermost frame first
    stacks.iter_mut().for_each(|(frames, ..)| frames.reverse());
    stacks
}

/// Keeps the stacks that pass through one of `roots`, from its outermost frame inwards.
fn cut_to_roots(
    stacks: &mut Vec<Stack>,
    ix: &AtlasIndex<'_>,
    strip: &[String],
    roots: &BTreeSet<&str>,
) {
    let mut known = HashMap::new();
    stacks.retain_mut(|(frames, ..)| {
        let start = frames.iter().position(|at| {
            let is_root = || matches!(ix.find(at, strip)[..], [f] if roots.contains(&*f.id));
            *known.entry(at.key()).or_insert_with(is_root)
        });
        frames.drain(..start.unwrap_or(0));
        start.is_some()
    });
}

#[derive(PartialEq)]
enum NormId {
    Absent,
    Valid(String, u32),
    Invalid,
}

fn id_text(raw: &Value) -> Option<&str> {
    match raw {
        Value::Null => Some(""),
        _ => raw.as_str().map(str::trim),
    }
}

fn debug_id(raw: &Value) -> NormId {
    let Some(s) = id_text(raw) else {
        return NormId::Invalid;
    };
    if s.is_empty() {
        return NormId::Absent;
    }
    let id = s.replace('-', "").to_ascii_lowercase();
    if id.len() < 32 || !id.bytes().all(|c| c.is_ascii_hexdigit()) {
        return NormId::Invalid;
    }
    let (uuid, age) = id.split_at(32);
    match u32::from_str_radix(if age.is_empty() { "0" } else { age }, 16) {
        Ok(age) => NormId::Valid(uuid.into(), age),
        Err(_) => NormId::Invalid,
    }
}

fn array(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}

fn index(v: &Value) -> Option<usize> {
    v.as_u64()?.try_into().ok()
}

struct Symbols<'a> {
    strings: &'a Value,
    table: &'a Value,
    addresses: HashMap<u32, usize>,
}

fn symbol_tables<'a>(doc: &Value, precog: &'a Value) -> HashMap<usize, Symbols<'a>> {
    let libs = array(&doc["libs"]);
    let data = array(&precog["data"]);
    let mut tables = HashMap::new();
    for (i, lib) in libs.iter().enumerate() {
        let name = lib["debugName"].as_str().unwrap_or_default();
        let id = debug_id(&lib["breakpadId"]);
        let matches = data.iter().filter(|other| {
            let other_name = other["debug_name"].as_str().unwrap_or_default();
            let other_id = debug_id(&other["debug_id"]);
            match (&id, &other_id) {
                (NormId::Valid(..), NormId::Valid(..)) => {
                    id == other_id
                        && (name.is_empty() || other_name.is_empty() || name == other_name)
                }
                (NormId::Absent, NormId::Absent) => {
                    let (Some(a), Some(b)) = (id_text(&lib["codeId"]), id_text(&other["code_id"]))
                    else {
                        return false;
                    };
                    if !a.is_empty() || !b.is_empty() {
                        return a.eq_ignore_ascii_case(b);
                    }
                    !name.is_empty()
                        && name == other_name
                        && unique(libs.iter().filter(|l| l["debugName"] == name)).is_some()
                        && unique(data.iter().filter(|l| l["debug_name"] == name)).is_some()
                }
                _ => false,
            }
        });
        if let Some(other) = unique(matches) {
            let addresses = array(&other["known_addresses"])
                .iter()
                .filter_map(|pair| Some((pair[0].as_u64()?.try_into().ok()?, index(&pair[1])?)))
                .collect();
            tables.insert(
                i,
                Symbols {
                    strings: &precog["string_table"],
                    table: &other["symbol_table"],
                    addresses,
                },
            );
        }
    }
    tables
}

impl Symbols<'_> {
    fn frames(&self, rva: u32) -> Option<Vec<Locator>> {
        let symbol = self.table.get(*self.addresses.get(&rva)?)?;
        let string = |v: &Value| Some(self.strings[index(v)?].as_str()?.to_owned());
        let name = string(&symbol["symbol"]);
        // samply stores the inlined callee first.
        let mut frames: Vec<_> = array(&symbol["frames"])
            .iter()
            .map(|f| Locator {
                function: string(&f["function"]),
                file: string(&f["file"]),
                line: f["line"].as_u64().and_then(|n| n.try_into().ok()),
                ..Locator::default()
            })
            .collect();
        if let Some(outer) = frames.last_mut() {
            outer.function = outer.function.take().or(name);
        } else {
            frames.push(Locator {
                function: Some(name?),
                ..Locator::default()
            });
        }
        Some(frames)
    }
}

/// Strings and tables moved into shared at different times. A flagged column
/// uses zero both for a valid index and for a missing value.
fn firefox_frame(
    doc: &Value,
    thread: &Value,
    frame: usize,
    symbols: &HashMap<usize, Symbols>,
) -> Vec<Locator> {
    let shared = &doc["shared"];
    let table = |key: &str| shared.get(key).unwrap_or(&thread[key]);
    let frames = table("frameTable");
    let funcs = table("funcTable");
    let Some(func) = index(&frames["func"][frame]) else {
        return vec![];
    };
    let field = |t: &Value, i: usize, key: &str, flag: u64| {
        if let Some(flags) = t.get("flags")
            && flags[i].as_u64()? & flag == 0
        {
            return None;
        }
        index(&t[key][i])
    };
    let address = |key| field(frames, frame, key, 1 << 1);
    let library = || {
        let res = field(funcs, func, "resource", 1 << 2)?;
        index(&table("resourceTable")["lib"][res])
    };
    if let Some(rva) = address("address").and_then(|n| n.try_into().ok())
        && let Some(lib) = address("lib").or_else(library)
        && let Some(inline) = symbols.get(&lib).and_then(|s| s.frames(rva))
    {
        return inline;
    }
    let string = |i: usize| Some(table("stringArray")[i].as_str()?.to_owned());
    let file = if funcs.get("source").is_some() {
        field(funcs, func, "source", 1 << 3).and_then(|i| index(&shared["sources"]["filename"][i]))
    } else {
        index(&funcs["fileName"][func])
    };
    let line = field(frames, frame, "line", 1 << 4)
        .or_else(|| field(funcs, func, "lineNumber", 1 << 4))
        .or_else(|| field(funcs, func, "startLine", 1 << 4));
    vec![Locator {
        function: index(&funcs["name"][func]).and_then(string),
        file: file.and_then(string),
        line: line.and_then(|n| n.try_into().ok()),
        ..Locator::default()
    }]
}

fn firefox<'a>(
    doc: &Value,
    path: &Path,
    ix: &AtlasIndex<'a>,
    strip: &[String],
    roots: &Roots<'_>,
    stats: &mut MetricsIngestStats,
) -> anyhow::Result<Cpu> {
    let companion = path.with_extension("syms.json");
    let mut precog = Value::Null;
    if companion.exists() {
        let text = read_profile_text(&companion)?;
        if !text.trim().is_empty() {
            precog = serde_json::from_str(&text)
                .with_context(|| format!("{} JSON 형식 오류", companion.display()))?;
        }
    }
    let symbols = symbol_tables(doc, &precog);
    let mut sums: BTreeMap<&str, Weights> = BTreeMap::new();
    // each resolved frame: its label, what it matched, whether a kept sample has it
    let mut found: Vec<(String, Matched, bool)> = Vec::new();
    let mut symbolic = false;
    let mut whole = Sum::default();
    let (mut records, mut kept) = (0, 0);
    // counts a sample: its frames innermost first, as indices into `found`, and its weight
    let mut count = |chain: &[usize],
                     weight,
                     found: &mut [(String, Matched<'a>, bool)],
                     roots: &BTreeSet<&str>| {
        let mut chain = chain;
        if !roots.is_empty() {
            let is_root = |&n: &usize| found[n].1.0.is_some_and(|id| roots.contains(id));
            let Some(k) = chain.iter().rposition(is_root) else {
                return;
            };
            chain = &chain[..=k];
        }
        kept += 1;
        whole.add(weight);
        let mut on = BTreeSet::new();
        for &n in chain {
            found[n].2 = true;
            if let Some(id) = found[n].1.0
                && on.insert(id)
            {
                let w = sums.entry(id).or_default();
                w.total.add(weight);
                if on.len() == 1 {
                    w.own.add(weight);
                    *w.samples.get_or_insert(0) += 1;
                }
            }
        }
    };
    // `--root-if-stacks` is looked up once a sample is known to have a stack: only then do the
    // samples wait
    let deferred = !roots.if_stacks.is_empty();
    let mut chains: Vec<(Vec<usize>, f64)> = Vec::new();
    let mut chain = Vec::new();
    for thread in array(&doc["threads"]) {
        let samples = &thread["samples"];
        let stacks = doc["shared"]
            .get("stackTable")
            .unwrap_or(&thread["stackTable"]);
        let mut resolved = HashMap::new();
        for (i, leaf) in array(&samples["stack"]).iter().enumerate() {
            let weight = samples["weight"][i].as_f64().unwrap_or(1.0);
            if !weight.is_finite() || weight <= 0.0 {
                continue;
            }
            chain.clear();
            let mut stack = index(leaf);
            while let Some(k) = stack {
                let Some(frame) = index(&stacks["frame"][k]) else {
                    break;
                };
                let frames = resolved.entry(frame).or_insert_with(|| {
                    let first = found.len();
                    for at in firefox_frame(doc, thread, frame, &symbols) {
                        let name = at.function.as_deref().unwrap_or_default().trim();
                        let raw = name
                            .strip_prefix("0x")
                            .or_else(|| name.strip_prefix("0X"))
                            .is_some_and(|s| s.bytes().all(|c| c.is_ascii_hexdigit()));
                        symbolic |=
                            !name.is_empty() && !raw || at.file.is_some() && at.line.is_some();
                        found.push((at.label(), matched(&ix.strict_matches(&at, strip)), false));
                    }
                    first..found.len()
                });
                chain.extend(frames.clone());
                stack = if let Some(offsets) = stacks.get("prefixOffset") {
                    index(&offsets[k]).and_then(|n| k.checked_sub(n))
                } else {
                    index(&stacks["prefix"][k])
                }
                .filter(|&parent| parent < k);
            }
            records += 1;
            if deferred {
                chains.push((chain.clone(), weight));
            } else {
                count(&chain, weight, &mut found, &roots.ids);
            }
        }
    }
    need_records(path, records, &BTreeSet::new())?;
    if !symbolic {
        anyhow::bail!(
            "{}: Firefox 심볼 없음. samply record --unstable-presymbolicate 또는 --presymbolicate로 다시 기록해 주세요",
            path.display()
        );
    }
    let roots = roots.of_input(chains.iter().any(|(chain, _)| chain.len() > 1))?;
    for (chain, weight) in chains {
        count(&chain, weight, &mut found, &roots);
    }
    need_records(path, kept, &roots)?;
    let used = found.into_iter().filter(|f| f.2);
    let labels: BTreeMap<_, _> = used
        .map(|(label, (_, outcome), _)| (label, outcome))
        .collect();
    for (label, outcome) in labels {
        tally_outcome(stats, outcome, || label);
    }
    Ok(shares(sums, whole))
}

/// Valgrind writes file:line, Rust DHAT adds a column. A drive letter may precede either.
fn parse_dhat_file_line(loc: &str) -> Option<(&str, u32)> {
    let (rest, last) = loc.rsplit_once(':')?;
    let last_num = last.parse().ok()?;
    if let Some((file, mid)) = rest.rsplit_once(':')
        && !file.is_empty()
        && let Ok(line) = mid.parse::<u32>()
    {
        return (line > 0 && file != "???").then_some((file, line));
    }
    (!rest.is_empty() && last_num > 0 && rest != "???").then_some((rest, last_num))
}

/// Match the final pair around the location, including any parentheses in the path.
fn dhat_location(named: &str) -> Option<(&str, &str)> {
    let body = named.strip_suffix(')')?;
    let mut depth = 0;
    for (open, c) in body.char_indices().rev() {
        match c {
            ')' => depth += 1,
            '(' if depth == 0 => return Some((body[..open].strip_suffix(' ')?, &body[open + 1..])),
            '(' => depth -= 1,
            _ => {}
        }
    }
    None
}

fn dhat_frame(raw: &str) -> Locator {
    let named = raw
        .strip_prefix("0x")
        .or_else(|| raw.strip_prefix("0X"))
        .and_then(|s| s.split_once(": "))
        .filter(|(addr, _)| !addr.is_empty() && addr.bytes().all(|b| b.is_ascii_hexdigit()))
        .map_or(raw, |(_, name)| name);
    let mut at = Locator::default();
    let mut name = named;
    if let Some((head, loc)) = dhat_location(named) {
        if loc.starts_with("in ")
            || loc.starts_with("within ")
            || matches!(loc, "???" | "???:0" | "???:0:0")
        {
            name = head;
        } else if let Some((file, line)) = parse_dhat_file_line(loc) {
            name = head;
            at.file = Some(file.into());
            at.line = Some(line);
        }
    }
    at.function = Some(name.into());
    at
}

/// The allocation points of a DHAT heap profile: `pps` with the bytes (`tb`), the blocks (`tbk`)
/// and the frames (`fs`, innermost first, into `ftbl`).
fn merge_dhat(
    sidecar: &mut MetricsSidecar,
    path: &Path,
    ix: &AtlasIndex<'_>,
    strip: &[String],
    roots: &Roots<'_>,
    doc: Value,
) -> anyhow::Result<bool> {
    #[derive(Deserialize)]
    struct Dhat {
        /// `aps` in DHAT v1 (Valgrind 3.16)
        #[serde(alias = "aps")]
        pps: Vec<Point>,
        ftbl: Vec<String>,
    }
    #[derive(Deserialize)]
    struct Point {
        tb: u64,
        tbk: u64,
        #[serde(default)]
        gb: Option<u64>,
        fs: Vec<usize>,
    }
    #[derive(Default)]
    struct Bytes {
        own: u128,
        inclusive: u128,
        live: u128,
        blocks: Option<u128>,
    }
    let doc: Dhat = serde_json::from_value(doc)
        .context("dhat JSON 형식 오류 (valgrind DHAT v1 'aps' 또는 v2 'pps' 형식 필요)")?;
    need_records(path, doc.pps.len(), &BTreeSet::new())?;
    let roots = roots.of_input(doc.pps.iter().any(|p| p.fs.len() > 1))?;
    // Resolve each table entry once. As with folded stacks, stats count distinct frame labels.
    let mut resolved = HashMap::new();
    let mut used = BTreeSet::new();
    let mut kept = 0;
    let mut sums: BTreeMap<&str, Bytes> = BTreeMap::new();
    let mut allocated = 0u128;
    let mut peak = None;
    for mut p in doc.pps {
        for &k in &p.fs {
            resolved.entry(k).or_insert_with(|| {
                let at = dhat_frame(doc.ftbl.get(k).map_or("", String::as_str));
                (at.label(), matched(&ix.strict_matches(&at, strip)))
            });
        }
        if !roots.is_empty() {
            let is_root = |k: &usize| resolved[k].1.0.is_some_and(|id| roots.contains(id));
            let Some(k) = p.fs.iter().rposition(is_root) else {
                continue;
            };
            p.fs.truncate(k + 1);
        }
        kept += 1;
        let bytes = u128::from(p.tb);
        allocated += bytes;
        if let Some(live) = p.gb {
            *peak.get_or_insert(0u128) += u128::from(live);
        }
        // Climb through unresolved frames. Recursion counts once towards the inclusive share.
        let mut on = BTreeSet::new();
        for k in p.fs {
            used.insert(k);
            let Some(id) = resolved[&k].1.0 else {
                continue;
            };
            if !on.insert(id) {
                continue;
            }
            let sum = sums.entry(id).or_default();
            sum.inclusive += bytes;
            if on.len() == 1 {
                sum.own += bytes;
                sum.live += u128::from(p.gb.unwrap_or(0));
                *sum.blocks.get_or_insert(0) += u128::from(p.tbk);
            }
        }
    }
    need_records(path, kept, &roots)?;
    let stats = sidecar.memory_stats.get_or_insert_default();
    let labels: BTreeMap<_, _> = used
        .iter()
        .map(|k| (&resolved[k].0, resolved[k].1.1))
        .collect();
    for (label, outcome) in labels {
        tally_outcome(stats, outcome, || label.clone());
    }
    let pct = |n: u128, total: u128| n as f64 / total.max(1) as f64 * 100.0;
    for (id, sum) in sums {
        let m = sidecar.memory.entry(id.into()).or_default();
        m.alloc_bytes = (u128::from(m.alloc_bytes) + sum.own).try_into()?;
        m.alloc_pct += pct(sum.own, allocated);
        *m.total_alloc_pct.get_or_insert(0.0) += pct(sum.inclusive, allocated);
        if let Some(total) = peak {
            m.peak_live_bytes = m.peak_live_bytes.max(Some(sum.live.try_into()?));
            *m.peak_live_pct.get_or_insert(0.0) += pct(sum.live, total);
        }
        if let Some(blocks) = sum.blocks {
            m.blocks = Some((u128::from(m.blocks.unwrap_or_default()) + blocks).try_into()?);
        }
    }
    Ok(peak.is_some())
}

/// Each function's share of the stacks it is on anywhere (once per stack, however many of its
/// frames and closures are there). A stack's own share and samples go to its innermost frame. When
/// that one is outside the atlas, the share is the external one of its nearest caller in the atlas,
/// under the leaf's [`external_symbol`], unless a frame that matches several functions comes
/// before it.
/// Frames that match no one function count for none, but their stacks stay in the whole.
fn stack_shares(
    ix: &AtlasIndex<'_>,
    strip: &[String],
    stacks: &[Stack],
    stats: &mut MetricsIngestStats,
) -> Cpu {
    let mut whole = Sum::default();
    let mut frames: BTreeMap<FrameKey, (String, Matched)> = BTreeMap::new();
    let mut sums: BTreeMap<&str, Weights> = BTreeMap::new();
    for (stack, weight, samples) in stacks {
        whole.add(*weight);
        let mut on = BTreeSet::new();
        let mut external_leaf = None;
        for (depth, at) in stack.iter().rev().enumerate() {
            let find = || (at.label(), matched(&ix.find(at, strip)));
            let (_, (hit, outcome)) = frames.entry(at.key()).or_insert_with(find);
            match outcome {
                MatchOutcome::Unmapped if depth == 0 => external_leaf = Some(at),
                MatchOutcome::Ambiguous => external_leaf = None,
                MatchOutcome::Unmapped | MatchOutcome::Mapped => {}
            }
            let Some(id) = *hit else { continue };
            let w = sums.entry(id).or_default();
            if depth == 0 {
                w.own.add(*weight);
                *w.samples.get_or_insert(0) += samples;
            }
            if let Some(leaf) = external_leaf.take() {
                w.ext_own.add(*weight);
                let callee = w.ext_callees.entry(external_symbol(leaf)).or_default();
                callee.add(*weight);
            }
            if on.insert(id) {
                w.total.add(*weight);
            }
        }
    }
    for (label, (_, outcome)) in frames.into_values() {
        tally_outcome(stats, outcome, || label);
    }
    shares(sums, whole)
}

/// The name a leaf outside the atlas goes by in its caller's external share: the bare qualified
/// name of its function ([`skeleton`]), so that the instantiations and clones of one function add
/// up, and never the `file:line` of the frame, which `perf script -F +srcline` gives per sample.
/// At most [`MAX_EXTERNAL_SYMBOL_BYTES`] long.
fn external_symbol(at: &Locator) -> String {
    let function = at.function.as_deref().map(str::trim);
    let label;
    let raw = match function.filter(|f| !f.is_empty()) {
        Some(function) => function,
        None => {
            label = at.label();
            label.trim()
        }
    };
    let raw = raw.split(" [clone ").next().unwrap_or(raw).trim();
    let mut name = skeleton(raw);
    if name.is_empty() {
        name = raw.into();
    }
    if name.len() > MAX_EXTERNAL_SYMBOL_BYTES {
        name.truncate(name.floor_char_boundary(MAX_EXTERNAL_SYMBOL_BYTES - 3));
        name.push_str("...");
    }
    name
}

/// `git log --numstat`, headed by `Author:`/`Date:` lines or by `COMMIT|author|date` lines
/// (`--format=COMMIT|%an|%ad`). A rename counts for its new path, a binary file (`-`) for no lines.
fn history_git(text: &str, strip: &[String]) -> Files {
    let (mut files, mut author, mut date) = (Files::new(), "", "");
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("COMMIT|") {
            (author, date) = rest.split_once('|').unwrap_or((rest, ""));
        } else if let Some(name) = line.strip_prefix("Author:") {
            author = name.split('<').next().unwrap_or(name);
        } else if let Some(when) = line.strip_prefix("Date:") {
            date = when;
        } else if let Some((added, deleted, path)) = numstat(line) {
            let file = norm_path(&unquote_git_path(&rename_target(path)), strip);
            let (metric, authors) = files.entry(file).or_default();
            metric.commits += 1;
            metric.lines_added += added;
            metric.lines_deleted += deleted;
            authors.insert(author.trim().into());
            later(&mut metric.last_changed, date.trim());
        }
    }
    files
}

/// A `--numstat` line, `added\tdeleted\tpath`, with `-` for the lines of a binary file.
fn numstat(line: &str) -> Option<(u64, u64, &str)> {
    let count = |s: &str| (s == "-").then_some(0).or_else(|| s.parse().ok());
    let mut cols = line.splitn(3, '\t');
    Some((count(cols.next()?)?, count(cols.next()?)?, cols.next()?))
}

/// The path a `git log --numstat` rename (`a/{b => c}/d` or `a => b`) ends at. Git quotes each side
/// of `a => b` on its own and never shortens quoted paths with braces.
fn rename_target(path: &str) -> String {
    if !path.starts_with('"')
        && !path.ends_with('"')
        && let (Some(open), Some(close)) = (path.find('{'), path.rfind('}'))
        && let Some((_, to)) = path.get(open + 1..close).and_then(|s| s.split_once(" => "))
    {
        return format!("{}{to}{}", &path[..open], &path[close + 1..]).replace("//", "/");
    }
    path.split_once(" => ").map_or(path, |(_, to)| to).into()
}

/// `p4 filelog`: a `//depot/...` line names a file, and each `... #rev change N action on
/// YYYY/MM/DD [time] by user@client` line under it is one change.
fn history_p4(text: &str, strip: &[String]) -> Files {
    let (mut files, mut current) = (Files::new(), None);
    for line in text.lines() {
        if line.starts_with("//") {
            current = Some(norm_path(line, strip));
        } else if let (Some(rev), Some(file)) = (line.strip_prefix("... #"), &current) {
            let (metric, authors) = files.entry(file.clone()).or_default();
            metric.commits += 1;
            let mut words = rev
                .split_once(" on ")
                .map_or("", |p| p.1)
                .split_whitespace();
            let date = words.next().unwrap_or("").replace('/', "-");
            later(&mut metric.last_changed, &date);
            let user = words.skip_while(|w| *w != "by").nth(1).unwrap_or("");
            authors.insert(user.split('@').next().unwrap_or(user).into());
        }
    }
    files
}

/// Keeps the later date. Dates that start with the year compare as text; otherwise the first one
/// seen stays, as logs list the newest change first.
fn later(slot: &mut Option<String>, date: &str) {
    let dated = |d: &str| d.starts_with(|c: char| c.is_ascii_digit());
    let old = slot.as_deref().unwrap_or("");
    if !date.is_empty() && (old.is_empty() || dated(old) && dated(date) && date > old) {
        *slot = Some(date.into());
    }
}

/// Gives each atlas file the owners of its folder (see [`owners_of`]). A file the log never
/// touched gets an entry without commits, so its owners still show.
fn attach_owners(
    root: &Path,
    atlas_files: &HashMap<String, String>,
    history: &mut BTreeMap<String, HistoryFileMetric>,
) {
    let mut memo = HashMap::new();
    for (path, file) in atlas_files {
        let dir = path.rsplit_once('/').map_or("", |(dir, _)| dir);
        let owners = owners_of(root, dir, &mut memo);
        if !owners.is_empty() {
            let metric = history.entry(file.clone()).or_default();
            if metric.owners.is_empty() {
                metric.owners = owners;
            }
        }
    }
}

/// The owners of a folder, nearest first: the first word of each line of its `OWNERS` file
/// (comments and `per-file`, `set`, `include` and `file:` lines left out), then its
/// parent's, unless the file says `set noparent`.
fn owners_of(root: &Path, dir: &str, memo: &mut HashMap<String, Vec<String>>) -> Vec<String> {
    if let Some(owners) = memo.get(dir) {
        return owners.clone();
    }
    let text = std::fs::read_to_string(root.join(dir).join("OWNERS")).unwrap_or_default();
    let directive = |w: &&str| matches!(*w, "per-file" | "set" | "include") || w.contains(':');
    let words = text.lines().filter_map(|l| l.split_whitespace().next());
    let mut owners: Vec<String> = Vec::new();
    for word in words.filter(|w| !w.starts_with('#') && !directive(w)) {
        if !owners.iter().any(|o| o == word) {
            owners.push(word.into());
        }
    }
    if !dir.is_empty() && !text.lines().any(|l| l.trim() == "set noparent") {
        let parent = dir.rsplit_once('/').map_or("", |(parent, _)| parent);
        for owner in owners_of(root, parent, memo) {
            if !owners.contains(&owner) {
                owners.push(owner);
            }
        }
    }
    memo.insert(dir.into(), owners.clone());
    owners
}

/// The atlas's functions by id, symbol, file and line, and name.
#[derive(Default)]
struct AtlasIndex<'a> {
    by_id: HashMap<&'a str, &'a Function>,
    by_symbol: HashMap<&'a str, Vec<&'a Function>>,
    /// normalized file -> its functions by first line
    by_file: HashMap<String, Vec<&'a Function>>,
    /// the [`skeleton`] of each name without `::`
    by_bare_free: HashMap<String, Vec<&'a Function>>,
    /// the last `::` part of each other name
    by_tail: HashMap<String, Vec<&'a Function>>,
    by_qualified: HashMap<String, Vec<&'a Function>>,
    /// normalized file -> the file as the atlas writes it
    atlas_files: HashMap<String, String>,
}

impl<'a> AtlasIndex<'a> {
    fn build(atlas: &'a Atlas) -> Self {
        Self::of(atlas.base.functions.iter())
    }

    fn of(functions: impl Iterator<Item = &'a Function>) -> Self {
        let mut ix = Self::default();
        for f in functions {
            ix.by_id.insert(&f.id, f);
            if let Some(symbol) = &f.symbol {
                ix.by_symbol.entry(symbol).or_default().push(f);
            }
            let file = norm_path(&f.file, &[]);
            ix.atlas_files
                .entry(file.clone())
                .or_insert_with(|| f.file.clone());
            ix.by_file.entry(file).or_default().push(f);
            let name = skeleton(&f.name);
            let stripped = f.id.strip_prefix(&format!("{}::", f.krate));
            for key in [name.clone(), skeleton(&f.id)]
                .into_iter()
                .chain(stripped.map(skeleton))
            {
                let matches = ix.by_qualified.entry(key).or_default();
                if !matches.iter().any(|other| other.id == f.id) {
                    matches.push(f);
                }
            }
            let (names, key) = match name.rsplit_once("::") {
                Some((_, tail)) => (&mut ix.by_tail, tail.into()),
                None => (&mut ix.by_bare_free, name),
            };
            names.entry(key).or_default().push(f);
        }
        ix.by_file
            .values_mut()
            .for_each(|fns| fns.sort_by_key(|f| f.line));
        ix
    }

    /// The functions of `file` that hold `line` most narrowly, all of them when they tie; else the
    /// nearest without an end line that start at most two lines away.
    fn resolve_file_line(&self, file: &str, line: u32) -> Vec<&'a Function> {
        let Some(fns) = self.by_file.get(file) else {
            return vec![];
        };
        let holding = innermost(fns, line);
        if !holding.is_empty() {
            return holding;
        }
        let away = |f: &Function| f.line.abs_diff(line);
        let near = fns.iter().filter(|f| f.end_line.is_none() && away(f) <= 2);
        let nearest = near.clone().map(|f| away(f)).min();
        near.filter(|f| Some(away(f)) == nearest).copied().collect()
    }

    /// The functions a record names: by id, by symbol, or by file and line, else by its function.
    /// More than one is a tie that nothing else in the record breaks.
    fn find(&self, at: &Locator, strip: &[String]) -> Vec<&'a Function> {
        let by_id = at.id.as_deref().and_then(|k| self.by_id.get(k));
        let by_symbol = || at.symbol.as_deref().and_then(|k| self.by_symbol.get(k));
        let file = at.file.as_deref().map(|file| norm_path(file, strip));
        let mut fns = match by_id {
            Some(f) => vec![*f],
            None => by_symbol().cloned().unwrap_or_default(),
        };
        if fns.is_empty()
            && let (Some(file), Some(line)) = (&file, at.line)
        {
            fns = self.resolve_file_line(file, line);
        }
        if fns.is_empty()
            && let Some(function) = &at.function
        {
            fns = self.resolve(function);
        }
        if fns.len() > 1
            && let Some(function) = &at.function
        {
            let (name, scoped) = scoped_skeleton(function);
            if name.contains("::") {
                narrow(&mut fns, |f| is_scoped(f, &name));
            } else {
                // by the name alone: an id says more than a bare name does (`app::clamp@a.c`). As in
                // [`Self::named`], one that only lost its scope here is never a method.
                narrow(&mut fns, |f| {
                    let own = skeleton(&f.name);
                    let method = own.rsplit_once("::");
                    method.map_or(own == name, |(_, tail)| !scoped && tail == name)
                });
            }
        }
        if fns.len() > 1
            && let Some(file) = &file
        {
            let path = |f: &Function| norm_path(&f.file, &[]);
            narrow(&mut fns, |f| path(f) == *file);
            let near: BTreeSet<_> = fns.iter().map(|f| path(f)).collect();
            if let Some(only) = unique(near.iter().filter(|p| same_tail(p, file))) {
                narrow(&mut fns, |f| path(f) == *only);
            }
        }
        if fns.len() > 1
            && let Some(object) = at.object.as_deref().and_then(object_stem)
        {
            narrow(&mut fns, |f| f.krate.replace('-', "_") == object);
        }
        fns
    }

    #[cfg(test)]
    fn find_strict(&self, at: &Locator, strip: &[String]) -> Option<&'a Function> {
        unique(self.strict_matches(at, strip).into_iter())
    }

    /// The functions of a dhat or Firefox frame, which only one match resolves. dhat shortens
    /// paths, while DWARF often has the whole build path.
    fn strict_matches(&self, at: &Locator, strip: &[String]) -> Vec<&'a Function> {
        if let (Some(file), Some(line)) = (&at.file, at.line) {
            let file = norm_path(file, strip);
            let files = self.by_file.get(&file).or_else(|| {
                let near = self
                    .by_file
                    .iter()
                    .filter(|(path, _)| same_tail(path, &file));
                unique(near.map(|(_, fns)| fns))
            });
            let holding = files.map_or_else(Vec::new, |fns| innermost(fns, line));
            if !holding.is_empty() {
                return holding;
            }
        }
        let name = at.function.as_deref().map(skeleton).unwrap_or_default();
        if !name.contains("::") {
            return vec![];
        }
        self.by_qualified.get(&name).cloned().unwrap_or_default()
    }

    /// The functions a key names: an id, a symbol, else a (demangled) name.
    fn resolve(&self, key: &str) -> Vec<&'a Function> {
        if let Some(f) = self.by_id.get(key) {
            return vec![*f];
        }
        let symbol = self.by_symbol.get(key).cloned();
        symbol.unwrap_or_else(|| self.named(key))
    }

    /// The functions with a name. A qualified one never falls back to its last `::` part, as
    /// `std::map::find` is not `app::Index::find`; it can leave out the outer scopes of an id
    /// (`gfx::Widget::draw` is `app::gfx::Widget::draw(int)`). A bare one is a free function
    /// when there is one, else a method; one that only lost its scope here
    /// (`(anonymous namespace)::find`) is never a method.
    fn named(&self, raw: &str) -> Vec<&'a Function> {
        let (name, scoped) = scoped_skeleton(raw);
        let Some((_, tail)) = name.rsplit_once("::") else {
            let free = self.by_bare_free.get(&name);
            return free
                .or_else(|| self.by_tail.get(&name).filter(|_| !scoped))
                .cloned()
                .unwrap_or_default();
        };
        if let Some(fns) = self.by_qualified.get(&name) {
            return fns.clone();
        }
        let tails = [self.by_bare_free.get(tail), self.by_tail.get(tail)];
        let fns = tails.into_iter().flatten().flatten().copied();
        fns.filter(|f| is_scoped(f, &name)).collect()
    }
}

/// Whether the id of `f` is `name` or ends with it after a `::`, apart from the `@file` or `#2`
/// that tells functions of one name apart.
fn is_scoped(f: &Function, name: &str) -> bool {
    let id = f.id.split('@').next().unwrap_or_default();
    let numbered = id
        .rsplit_once('#')
        .filter(|(_, n)| n.bytes().all(|b| b.is_ascii_digit()));
    let id = skeleton(numbered.map_or(id, |(id, _)| id));
    id.strip_suffix(name)
        .is_some_and(|outer| outer.is_empty() || outer.ends_with("::"))
}

/// Keeps the functions that pass `keep`, when that is some of them.
fn narrow(fns: &mut Vec<&Function>, keep: impl Fn(&Function) -> bool) {
    if fns.iter().any(|f| keep(f)) {
        fns.retain(|f| keep(f));
    }
}

/// Whether one path ends with the other, by whole folder names.
fn same_tail(a: &str, b: &str) -> bool {
    let ends = |a: &str, b: &str| a.strip_suffix(b).is_some_and(|p| p.ends_with('/'));
    a == b || ends(a, b) || ends(b, a)
}

/// The functions that span exactly the lines shared by all that hold `line`; all that hold it when
/// they overlap without one inside the others.
fn innermost<'a>(fns: &[&'a Function], line: u32) -> Vec<&'a Function> {
    let end = |f: &Function| f.end_line.unwrap_or(f.line);
    let mut holding: Vec<_> = fns.to_vec();
    holding.retain(|f| f.line <= line && line <= end(f));
    let first = holding.iter().map(|f| f.line).max();
    let last = holding.iter().map(|f| end(f)).min();
    narrow(&mut holding, |f| {
        (Some(f.line), Some(end(f))) == (first, last)
    });
    holding
}

/// The crate or target an object file is named after: `/usr/lib/libfoo.so.1` -> `foo`. The kernel
/// and the C library have none.
fn object_stem(object: &str) -> Option<String> {
    let path = object.strip_suffix(" (deleted)").unwrap_or(object);
    let name = path.rsplit(['/', '\\']).next()?;
    let so = name
        .match_indices(".so")
        .find(|(i, _)| matches!(name.as_bytes().get(i + 3), None | Some(b'.')));
    let stem = so.map_or(name, |(i, _)| &name[..i]);
    let stem = [".dylib", ".dll", ".exe"]
        .iter()
        .find_map(|ext| stem.strip_suffix(ext))
        .unwrap_or(stem);
    let stem = stem.strip_prefix("lib").unwrap_or(stem);
    (!name.starts_with('[') && !(so.is_some() && stem == "c")).then(|| stem.replace('-', "_"))
}

fn unique<T>(mut matches: impl Iterator<Item = T>) -> Option<T> {
    let first = matches.next()?;
    matches.next().is_none().then_some(first)
}

/// A demangled name or signature as a bare qualified name, without return type, template
/// arguments, parameters, qualifiers or GCC ABI tags (`void ns::A<int>::f[abi:cxx11](int) const`
/// -> `ns::A::f`); operator names stay whole (`ns::A::operator()`, `operator<`).
fn skeleton(sig: &str) -> String {
    scoped_skeleton(sig).0
}

/// The [`skeleton`] of `sig`, and whether a scope was written before the name, also one the
/// skeleton leaves out (`(anonymous namespace)::f`).
fn scoped_skeleton(sig: &str) -> (String, bool) {
    let sig = rust_path(sig.split(" [clone ").next().unwrap_or(sig).trim());
    let sig = sig.as_str();
    let (mut out, mut depth, mut rest) = (String::new(), 0usize, sig);
    while let Some(c) = rest.chars().next() {
        let mut step = c.len_utf8();
        let in_word = out.ends_with(|p: char| p.is_alphanumeric() || p == '_');
        if let Some(op) = rest
            .strip_prefix("operator")
            .filter(|_| depth == 0 && !in_word)
        {
            let spelled = op.trim_start_matches(|p: char| "<>=!+-*/%^&|~,".contains(p));
            let called = op.starts_with("()") || op.starts_with("[]");
            step = 8 + if called { 2 } else { op.len() - spelled.len() };
            out.push_str(&rest[..step]);
        } else if depth == 0
            && let Some(tag) = rest.strip_prefix("[abi:")
            && let Some(end) = tag.find(']')
        {
            // GCC's ABI tag, after the name that has it: `name[abi:cxx11]()`.
            step = "[abi:".len() + end + 1;
        } else if matches!(c, '<' | '(') {
            depth += 1;
        } else if matches!(c, '>' | ')') {
            depth = depth.saturating_sub(1);
        } else if depth == 0 {
            out.push(c);
        }
        rest = &rest[step..];
    }
    let mut s = out.trim_end();
    let qualifiers = [" const", " volatile", " noexcept", " &&", " &"];
    while let Some(t) = qualifiers.iter().find_map(|q| s.strip_suffix(q)) {
        s = t.trim_end();
    }
    let start = match s.rfind(' ') {
        Some(i) if s[..i].ends_with("operator") => s[..i].rfind(' ').map_or(0, |j| j + 1),
        Some(i) => i + 1,
        None => 0,
    };
    let name = s[start..]
        .trim_start_matches(['*', '&', ':'])
        .trim_end_matches(':')
        .replace("::::", "::");
    (name, s[start..].contains("::"))
}

fn rust_function_name(sig: &str) -> &str {
    let hashed = sig.rsplit_once("::h").filter(|(_, hash)| {
        hash.len() == 16
            && hash
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    });
    let mut s = hashed.map_or(sig, |(path, _)| path);
    while let Some((path, last)) = s.rsplit_once("::")
        && (last == "{{closure}}" || last.starts_with("{closure#"))
    {
        s = path;
    }
    s
}

/// A demangled Rust symbol as the path of its function: without the hash at its end
/// (`::h0123456789abcdef`) or the closures inside the function (`::{{closure}}`, `::{closure#0}`),
/// and with a qualified method on its type (`<T as Trait>::f` or `<T>::f` -> `T::f`).
fn rust_path(sig: &str) -> String {
    let mut s = rust_function_name(sig).to_string();
    let mut from = 0;
    while let Some(open) = s[from..].find('<').map(|k| from + k) {
        from = open + 1;
        if !(open == 0 || s[..open].ends_with("::")) {
            continue;
        }
        // the `>` that closes it, and the ` as ` right inside it
        let (mut depth, mut cast, mut close) = (0, None, None);
        for (k, c) in s[open..].char_indices() {
            match c {
                '<' => depth += 1,
                '>' if depth == 1 => {
                    close = Some(open + k);
                    break;
                }
                '>' => depth -= 1,
                ' ' if depth == 1 && s[open + k..].starts_with(" as ") => cast = Some(open + k),
                _ => {}
            }
        }
        if let Some(close) = close
            && (cast.is_some() || open == 0 && s[close + 1..].starts_with("::"))
        {
            s.replace_range(cast.unwrap_or(close)..=close, "");
            s.remove(open);
            from = open;
        }
    }
    s
}

/// Profile paths can come from a different OS or a build tree that no longer exists.
fn lexical_path(raw: &str) -> String {
    let path = raw.replace('\\', "/");
    let (root, rest) = path.split_at(match path.as_bytes() {
        [drive, b':', b'/', ..] if drive.is_ascii_alphabetic() => 3,
        [b'/', ..] => 1,
        _ => 0,
    });
    let mut parts = Vec::new();
    for part in rest.split('/') {
        match part {
            "" | "." => {}
            ".." if parts.last().is_some_and(|p| *p != "..") => {
                parts.pop();
            }
            ".." if !root.is_empty() => {}
            _ => parts.push(part),
        }
    }
    format!("{root}{}", parts.join("/"))
}

/// A path as the atlas writes it: `/` separators, without the first `strip` prefix it starts with
/// (whole folder names only) or leading `./` and `/`.
fn norm_path(raw: &str, strip: &[String]) -> String {
    let path = lexical_path(raw.trim());
    let stripped = strip.iter().find_map(|p| {
        let p = lexical_path(p);
        let rest = path.strip_prefix(p.trim_end_matches('/'))?;
        (!p.is_empty() && (rest.is_empty() || rest.starts_with('/'))).then_some(rest)
    });
    stripped.unwrap_or(&path).trim_start_matches('/').into()
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum MatchOutcome {
    Mapped,
    Unmapped,
    Ambiguous,
}

impl MatchOutcome {
    fn of(fns: &[&Function]) -> Self {
        match fns.len() {
            0 => Self::Unmapped,
            1 => Self::Mapped,
            _ => Self::Ambiguous,
        }
    }
}

/// The id of the one function a frame matched, and how it matched.
type Matched<'a> = (Option<&'a str>, MatchOutcome);

fn matched<'a>(fns: &[&'a Function]) -> Matched<'a> {
    let only = unique(fns.iter()).map(|f| f.id.as_str());
    (only, MatchOutcome::of(fns))
}

/// Counts a record once, keeping the first different ones that matched nothing (20) or several
/// functions (10) as examples.
fn tally_outcome(
    stats: &mut MetricsIngestStats,
    outcome: MatchOutcome,
    what: impl FnOnce() -> String,
) {
    stats.total_records += 1;
    let (count, sample, limit) = match outcome {
        MatchOutcome::Mapped => {
            stats.mapped_records += 1;
            return;
        }
        MatchOutcome::Unmapped => (&mut stats.unmapped_records, &mut stats.unmapped_sample, 20),
        MatchOutcome::Ambiguous => (
            &mut stats.ambiguous_records,
            &mut stats.ambiguous_sample,
            10,
        ),
    };
    *count += 1;
    if sample.len() < limit {
        let what = what();
        if !sample.contains(&what) {
            sample.push(what);
        }
    }
}

/// Counts a coverage record that matched `matches` functions. One that matched several is unmapped
/// and counts as ambiguous too. Each list keeps the first 20 different examples.
fn tally_coverage(stats: &mut CoverageIngestStats, matches: usize, what: impl FnOnce() -> String) {
    stats.total_records += 1;
    if matches == 1 {
        stats.mapped_records += 1;
        return;
    }
    let what = what();
    let miss = |count: &mut usize, sample: &mut Vec<String>| {
        *count += 1;
        if sample.len() < 20 && !sample.contains(&what) {
            sample.push(what.clone());
        }
    };
    miss(&mut stats.unmapped_records, &mut stats.unmapped_sample);
    if matches > 1 {
        miss(&mut stats.ambiguous_records, &mut stats.ambiguous_sample);
    }
}

fn tally(stats: &mut MetricsIngestStats, mapped: bool, what: impl FnOnce() -> String) {
    let outcome = if mapped {
        MatchOutcome::Mapped
    } else {
        MatchOutcome::Unmapped
    };
    tally_outcome(stats, outcome, what);
}

/// The text of `path`: UTF-8, with or without a byte order mark, or UTF-16 with its mark, as
/// Windows PowerShell's `>` writes it.
fn read_text(path: &Path) -> anyhow::Result<String> {
    let bytes = std::fs::read(path).with_context(|| format!("{} 읽기 실패", path.display()))?;
    Ok(decode_text(&bytes))
}

fn read_profile_text(path: &Path) -> anyhow::Result<String> {
    let bytes = std::fs::read(path).with_context(|| format!("{} 읽기 실패", path.display()))?;
    let mut plain = Vec::new();
    if bytes.starts_with(&[0x1f, 0x8b]) {
        flate2::read::GzDecoder::new(&bytes[..])
            .read_to_end(&mut plain)
            .with_context(|| format!("{} gzip 압축 해제 실패", path.display()))?;
    } else {
        plain = bytes;
    }
    if plain.starts_with(b"PERFILE2") || plain.starts_with(b"PERFFILE") {
        anyhow::bail!(
            "{}: 바이너리 perf.data는 읽을 수 없음. `perf script -i perf.data`나 `perf report --stdio -i perf.data`의 출력을 주세요",
            path.display()
        );
    }
    Ok(decode_text(&plain))
}

fn decode_text(bytes: &[u8]) -> String {
    if let Some(utf16) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let units = utf16.as_chunks().0.iter().map(|p| u16::from_le_bytes(*p));
        return String::from_utf16_lossy(&units.collect::<Vec<_>>());
    }
    let utf8 = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    String::from_utf8_lossy(utf8).into_owned()
}

/// `[...]` or `{"<key>": [...]}`.
fn json_list<T: DeserializeOwned>(mut doc: Value, key: &str) -> anyhow::Result<Vec<T>> {
    let list = doc.get_mut(key).map(Value::take).unwrap_or(doc);
    serde_json::from_value(list).with_context(|| format!("[...] 또는 {{\"{key}\": [...]}}가 아님"))
}

/// The metrics sidecar of `--merge` when it exists, else a new one.
fn load_metrics(merge: Option<&Path>) -> anyhow::Result<MetricsSidecar> {
    let text = match merge.filter(|p| p.exists()) {
        Some(path) => read_text(path)?,
        None => json!({"schema": METRICS_SCHEMA}).to_string(),
    };
    MetricsSidecar::from_json(&text)
        .map_err(|e| anyhow!("--merge {}: {e}", merge.unwrap_or(Path::new("")).display()))
}

/// Writes `sidecar` to `out`; the summary says where.
fn finish(out: &Path, sidecar: &impl Serialize, mut summary: Value) -> Result<String, Failure> {
    write_atomic(out, &serde_json::to_vec(sidecar).context("JSON 직렬화")?)?;
    summary["out"] = out.display().to_string().into();
    Ok(summary.to_string())
}

/// Writes beside `out` (making its folder) and renames over it, so a reader never sees half a
/// file. A destination some reader holds open cannot be replaced on Windows: remove, retry.
fn write_atomic(out: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    if let Some(dir) = out.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).with_context(|| format!("{} 만들기 실패", dir.display()))?;
    }
    // a new file, never one that is there: it may be an input. Dropped, it is removed
    let mut staged = StagedSet::default();
    staged.bytes(out, bytes)?;
    staged.commit_with(|tmp, out| {
        let rename = || std::fs::rename(tmp, out);
        rename().or_else(|_| std::fs::remove_file(out).and_then(|()| rename()))
    })
}

#[cfg(test)]
#[path = "ingest_tests.rs"]
mod tests;
