//! atlas-harness: picks refactoring or optimization candidates from atlas data, hands each one to
//! an agent command inside a git worktree, and commits only what passes the gates.
//!
//! - [`triage`]: the candidate queue
//! - [`agent`]: the agent's command, `--agent-cmd` or a preset wired to the atlas over MCP
//! - [`context`]: one candidate's context pack, the body of the agent's prompt
//! - [`gate`]: the four gates of a change
//! - [`cpp`]: what the gates and the pack do for a C or C++ repository (`repo.lang` of the atlas)
//! - [`ratchet`]: the worktree loop that commits or rolls back
//! - [`prepare`]: a self-contained copy of a workspace for version 2 runs
//! - [`report`]: a run of the log as Markdown
#![forbid(unsafe_code)]

#[cfg(not(target_arch = "wasm32"))]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

mod agent;
pub mod baseline;
mod beam;
pub mod cdb_remap;
pub mod config;
// Every caller passes a coverage sidecar or none; only tests still use the variants without.
#[cfg_attr(not(test), allow(dead_code))]
mod context;
mod cost_plan;
mod cpp;
pub mod export;
mod gate;
mod init;
mod ledger;
mod macro_plan;
mod measure;
mod memory;
pub mod p4;
pub mod patch;
pub mod prepare;
mod progress;
mod ratchet;
mod report;
pub mod sandbox;
mod status;
pub mod test_runner;
#[cfg_attr(not(test), allow(dead_code))] // as in context
mod triage;
mod usage;
pub mod workspace;

use anyhow::Context as _;
use config::VcsArg;

use atlas_engine::{CoverageSidecar, MetricsSidecar};
use atlas_model::Atlas;
use clap::{ArgMatches, Args, CommandFactory, FromArgMatches, Parser, Subcommand, ValueEnum};
use std::path::{Path, PathBuf};
use workspace::stage_run::StageStop;

#[derive(Clone, Copy, ValueEnum)]
enum PlanFormat {
    Text,
    Json,
}
#[derive(Clone, Copy, ValueEnum)]
enum ReportFormat {
    Md,
    Json,
}
#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum TriageFormat {
    Json,
    Markdown,
}

#[derive(Parser)]
#[command(name = "atlas-harness", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}

// Made once from the command line, so the size of Run (its many options) costs nothing.
#[allow(clippy::large_enum_variant)]
#[derive(Subcommand)]
enum Cmd {
    /// atlas-data에서 고칠 후보 함수를 골라 JSON으로 출력한다
    Triage {
        /// atlas-data JSON 파일
        atlas: PathBuf,
        #[arg(long, value_enum)]
        mode: Mode,
        #[command(flatten)]
        queue: Queue,
        #[arg(long, value_name = "PREFIX")]
        include_prefix: Vec<String>,
        /// Read paths, one per line, from a file or stdin (-).
        #[arg(long, value_name = "PATH")]
        files_from: Option<PathBuf>,
        #[arg(long, value_name = "SPEC")]
        seed: Vec<String>,
        #[arg(long, default_value_t = 1, value_name = "N")]
        depth: usize,
        #[arg(long, default_value = "both")]
        direction: triage::SeedDirection,
        #[arg(long, value_name = "SECS")]
        time_budget: Option<u64>,
        /// 후보마다 근거, 가설, 부수 효과, 테스트를 붙인다
        #[arg(long)]
        brief: bool,
        /// markdown은 --brief를 포함한다
        #[arg(long, value_enum, default_value = "json")]
        format: TriageFormat,
    },
    /// Run in a Git worktree (version = 1) or without Git using Perforce have or prepared files (version = 2).
    ///
    /// For v2, inspect with atlas-harness plan, then use atlas-harness run <REPO> --config <v2.toml> to export a patch and reports.
    Run(RunArgs),
    /// Inspect an isolated RSI configuration without writing to the workspace.
    Plan {
        path: PathBuf,
        #[arg(long)]
        config: PathBuf,
        #[arg(long, default_value = "auto")]
        vcs: VcsArg,
        #[arg(
            long,
            default_value = "text",
            default_value_if("check_execution", "true", "json")
        )]
        format: PlanFormat,
        #[arg(long)]
        full: bool,
        /// Inspect execution requirements without running user commands.
        #[arg(long)]
        check_execution: bool,
        /// Export all inspected external links as JSONL (P4 requires --full).
        #[arg(long, value_name = "PATH")]
        external_links_out: Option<PathBuf>,
        /// Replace identifying paths and names in plan output and diagnostics
        #[arg(long)]
        redact: bool,
        /// Atlas of an earlier build, for the cost estimate
        #[arg(long, value_name = "PATH")]
        atlas: Option<PathBuf>,
        /// Cost profile of an earlier build (repo-atlas build --cost-profile-out)
        #[arg(long, value_name = "PATH")]
        cost_profile: Option<PathBuf>,
        /// Plan with this training workload only, and every holdout. Repeatable
        #[arg(long, value_name = "NAME")]
        workload: Vec<String>,
        #[command(flatten)]
        memory: MemoryFile,
    },
    /// Copy the baseline and what its links reach outside it to a folder for baseline = "prepared".
    ///
    /// The source is only read. With --dry-run nothing is written, and the exit code is 1 when the report lists errors.
    Prepare {
        repo: PathBuf,
        /// Version 2 configuration of the source workspace
        #[arg(long, value_name = "PATH")]
        config: PathBuf,
        /// New or empty folder for the copy, outside the source
        #[arg(long, value_name = "DIR")]
        out: PathBuf,
        /// File list with hashes for vcs.prepared_manifest (default <OUT>.manifest.json)
        #[arg(long, value_name = "PATH")]
        manifest: Option<PathBuf>,
        /// Write a configuration that uses the copy
        #[arg(long, value_name = "PATH")]
        config_out: Option<PathBuf>,
        /// Compilation database to remap in place of cpp.compile_commands
        #[arg(long, value_name = "PATH")]
        compile_commands: Option<PathBuf>,
        /// Build report whose external non-system headers are copied too
        #[arg(long, value_name = "PATH")]
        report: Option<PathBuf>,
        /// Copy external files from below this folder only. Repeatable
        #[arg(long, value_name = "DIR")]
        allow_external_root: Vec<PathBuf>,
        #[arg(long, value_enum, default_value = "auto")]
        vcs: prepare::PrepareVcsArg,
        /// Report the plan and what blocks it without writing
        #[arg(long)]
        dry_run: bool,
        #[arg(long, value_enum, default_value = "text")]
        format: prepare::PrepareFormat,
    },
    /// .atlas-harness/log.jsonl 실행 결과를 Markdown 표로 요약한다
    Report {
        /// 대상 저장소, 또는 log.jsonl 파일
        path: PathBuf,
        /// 요약할 실행 (로그의 run 값, 예: atlas-harness/1765480000). 기본은 마지막 실행
        #[arg(long)]
        run: Option<String>,
        #[arg(long, default_value = "md")]
        format: ReportFormat,
    },
    /// Show how far a run is, from its files alone. Nothing is written, and holdouts are not named
    Status {
        /// Repository (v1) or state folder (v2)
        path: PathBuf,
        /// Run to show (default the last one)
        #[arg(long)]
        run: Option<String>,
        #[arg(long, value_enum, default_value_t = status::StatusFormat::Text)]
        format: status::StatusFormat,
    },
    /// Inspect a repository read-only and emit a starter version-2 atlas-rsi.toml and tools/
    Init(init::InitArgs),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, serde::Serialize)]
pub enum AgentPreset {
    /// claude -p, repo-atlas MCP 서버 연결
    Claude,
    /// codex exec, repo-atlas MCP 서버 연결
    Codex,
    /// agy -p (MCP 없음)
    Agy,
}

#[derive(ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effort {
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}
impl Effort {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Xhigh => "xhigh",
            Self::Max => "max",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Mode {
    /// 구조 리팩터링: god_function, hub, duplicate 스멜과 hotspot 상위
    Struct,
    /// 성능 최적화: 프로파일 상위 함수와 nested_loop, loop_hot_op 스멜
    Perf,
}

impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Self::Struct => "struct",
            Self::Perf => "perf",
        }
    }
}

#[derive(Args, Clone)]
pub struct Queue {
    // The two subcommands have different requirements for --mode.
    #[arg(skip = Mode::Struct)]
    pub mode: Mode,
    /// 프로파일 사이드카 (repo-atlas ingest가 만든 repo-atlas-metrics/1 JSON)
    #[arg(long)]
    pub metrics: Option<PathBuf>,
    /// 테스트 커버리지 사이드카 (repo-atlas ingest-coverage가 만든 repo-atlas-coverage/1 JSON)
    #[arg(long)]
    pub coverage: Option<PathBuf>,
    /// 후보 수
    #[arg(long, default_value_t = 10)]
    pub limit: usize,
    /// 이 디렉터리 아래 함수는 후보에서 제외한다 (저장소 기준 경로, 여러 번 줄 수 있음)
    #[arg(long)]
    pub exclude_prefix: Vec<String>,
}

impl Queue {
    pub fn sidecar(&self) -> anyhow::Result<Option<MetricsSidecar>> {
        let Some(path) = &self.metrics else {
            return Ok(None);
        };
        let text = read(path)?;
        let sidecar = MetricsSidecar::from_json(&text).map_err(anyhow::Error::msg);
        Ok(Some(sidecar.with_context(|| path.display().to_string())?))
    }

    pub fn coverage_sidecar(&self) -> anyhow::Result<Option<CoverageSidecar>> {
        self.coverage.as_deref().map(load_coverage).transpose()
    }
}

pub(crate) fn load_coverage(path: &Path) -> anyhow::Result<CoverageSidecar> {
    Ok(load_coverage_with_digest(path)?.0)
}

/// The sidecar and the SHA-256 of the bytes it was read from.
pub(crate) fn load_coverage_with_digest(path: &Path) -> anyhow::Result<(CoverageSidecar, String)> {
    let text = read(path)?;
    let sidecar = CoverageSidecar::from_json(&text).map_err(anyhow::Error::msg);
    let sidecar = sidecar.with_context(|| path.display().to_string())?;
    Ok((sidecar, workspace::sha(text.as_bytes())))
}

const DEFAULT_ATLAS_CMD: &str = "repo-atlas build .";

/// The stage after which a version 2 run stops. One flag at most.
#[derive(Args)]
#[group(id = "stage_stop", multiple = false)]
pub struct StageFlags {
    /// Copy and index S0, then stop (v2). --resume goes on from there
    #[arg(long)]
    index_only: bool,
    /// Stop once S0 is built (v2)
    #[arg(long)]
    build_only: bool,
    /// Stop once the tests of S0 ran (v2)
    #[arg(long)]
    test_only: bool,
    /// Stop once S0 is measured (v2)
    #[arg(long)]
    benchmark_only: bool,
    /// Build, test and measure S0, then stop before optimization (v2).
    #[arg(long)]
    baseline_only: bool,
}

impl StageFlags {
    pub(crate) fn stop(&self) -> Option<StageStop> {
        [
            (self.index_only, StageStop::IndexOnly),
            (self.build_only, StageStop::BuildOnly),
            (self.test_only, StageStop::TestOnly),
            (self.benchmark_only, StageStop::BenchmarkOnly),
            (self.baseline_only, StageStop::BaselineOnly),
        ]
        .into_iter()
        .find_map(|(on, stop)| on.then_some(stop))
    }
}

#[derive(Args)]
pub struct MemoryFile {
    /// What earlier RSI runs learned (default rsi-memory.jsonl in the state folder)
    #[arg(long, value_name = "PATH")]
    pub memory: Option<PathBuf>,
    /// Neither read nor write the memory of earlier RSI runs
    #[arg(long, conflicts_with = "memory")]
    pub no_memory: bool,
}

fn atlas_mode(name: &str) -> Result<config::AtlasMode, String> {
    serde_json::from_value(name.into())
        .map_err(|_| "expected strict, partial or candidates-only".into())
}

#[derive(Args)]
pub struct RunArgs {
    /// Git repository (v1) or analysis path for a Perforce have or prepared snapshot (v2)
    pub repo: PathBuf,
    #[command(flatten)]
    pub stage: StageFlags,
    /// RSI TOML configuration. Use version = 1 for Git worktrees or version = 2 for isolated copies
    #[arg(long, value_name = "PATH")]
    pub config: Option<PathBuf>,
    /// Select git (v1) or p4 (v2). Specify p4 for a Perforce client inside a Git tree
    #[arg(long, default_value = "auto")]
    pub vcs: VcsArg,
    /// RSI에서 동시에 평가할 후보 수
    #[arg(long)]
    pub beam_width: Option<usize>,
    /// RSI 후보 범위
    #[arg(long, value_enum)]
    pub scope: Option<config::Scope>,
    /// 워크로드의 입력 디렉터리 (기본은 저장소의 .atlas-harness/corpus)
    #[arg(long, value_name = "PATH")]
    pub corpus: Option<PathBuf>,
    /// 제어용 repo-atlas 실행 파일
    #[arg(long, value_name = "PATH")]
    pub control_bin: Option<PathBuf>,
    #[arg(long, value_enum, required_unless_present = "config")]
    pub mode: Option<Mode>,
    /// HEAD의 atlas-data JSON 파일. 없으면 --atlas-cmd로 만든다
    #[arg(long)]
    pub atlas: Option<PathBuf>,
    /// Build report of the --atlas file (v2). Overrides [cpp].base_report
    #[arg(long, value_name = "PATH", requires = "atlas")]
    pub atlas_report: Option<PathBuf>,
    /// How to use an --atlas that differs from S0 (v2): strict, partial or candidates-only. Overrides [cpp].atlas_mode
    #[arg(long, value_name = "MODE", value_parser = atlas_mode, requires = "atlas")]
    pub atlas_mode: Option<config::AtlasMode>,
    /// Prefix to strip from the paths of --atlas (v2). Overrides [cpp].atlas_strip_prefix
    #[arg(long, value_name = "PREFIX", requires = "atlas")]
    pub atlas_strip_prefix: Option<String>,
    /// Optimize for this training workload only. Holdouts are always checked. Repeatable
    #[arg(long, value_name = "NAME", requires = "config")]
    pub workload: Vec<String>,
    #[command(flatten)]
    pub memory: MemoryFile,
    /// Do not hold back candidates that failed in earlier RSI runs
    #[arg(long, conflicts_with = "no_memory")]
    pub retry_memory: bool,
    /// Limit RSI candidates to what this command or function reaches. Repeatable
    #[arg(long, value_name = "ID", requires = "config")]
    pub seed: Vec<String>,
    /// Which way to follow calls from --seed (default callees)
    #[arg(long, value_name = "DIRECTION", requires = "config")]
    pub seed_direction: Option<triage::SeedDirection>,
    /// Calls to follow from --seed (default unlimited, 0 keeps only the seeds)
    #[arg(long, value_name = "N", requires = "config")]
    pub seed_depth: Option<usize>,
    /// Limit RSI candidates to files under this repository path. Repeatable
    #[arg(long, value_name = "PREFIX", requires = "config")]
    pub include_prefix: Vec<String>,
    /// Write live progress events to this new file as JSONL. With --resume, the run's own file goes on
    #[arg(long, value_name = "PATH", requires = "config")]
    pub progress_jsonl: Option<PathBuf>,
    #[command(flatten)]
    pub queue: Queue,
    /// 에이전트 프리셋. 명령을 조립해 worktree에서 실행하고, claude와 codex에는 이 실행의 atlas를 읽는 repo-atlas MCP 서버를 붙인다
    #[arg(
        long,
        value_enum,
        conflicts_with = "agent_cmd",
        required_unless_present_any = ["agent_cmd", "stage_stop"]
    )]
    pub agent: Option<AgentPreset>,
    /// 에이전트 명령. 셸(sh -c, Windows는 cmd /C)로 worktree에서 실행하고 프롬프트를 표준 입력으로 준다: "claude -p", "codex exec -"
    #[arg(long, conflicts_with = "agent", required_unless_present_any = ["agent", "stage_stop"])]
    pub agent_cmd: Option<String>,
    /// --agent 프리셋에 넘길 모델 이름
    // clap drops a requirement whose target conflicts with what was given, so both are said
    #[arg(long, requires = "agent", conflicts_with = "agent_cmd")]
    pub model: Option<String>,
    /// --agent 프리셋에 넘길 추론 강도
    #[arg(long, value_enum, requires = "agent", conflicts_with = "agent_cmd")]
    pub effort: Option<Effort>,
    /// 중단된 마지막 실행을 그 worktree에서 이어 간다: 로그에서 이미 끝난 후보는 건너뛴다
    #[arg(long)]
    pub resume: bool,
    /// 후보 하나에 에이전트를 돌리는 횟수
    #[arg(long, default_value_t = 3)]
    pub max_attempts: u32,
    /// 이 접두사 아래 파일을 고치거나 새로 만들면 거부한다 (저장소 기준 경로, 여러 번 줄 수 있음)
    #[arg(long)]
    pub readonly_prefix: Vec<String>,
    /// 후보 수와 관계없이 지정한 atlas 함수 ID 하나만 실행한다
    #[arg(long)]
    pub target: Option<String>,
    /// 선택 테스트와 전체 테스트를 대신해 worktree에서 실행할 셸 명령
    #[arg(long)]
    pub test_cmd: Option<String>,
    /// 선택 테스트 뒤에 셸로 돌릴 추가 검사 (clippy, miri 등)
    #[arg(long)]
    pub extra_check: Option<String>,
    /// --mode perf: hyperfine으로 잴 cargo 바이너리 이름. 고치기 전과 후를 --release로 빌드해 비교한다
    #[arg(long, conflicts_with = "bench_cmd")]
    pub bench_bin: Option<String>,
    /// --bench-bin에 넘길 인자
    #[arg(
        long,
        default_value = "",
        requires = "bench_bin",
        allow_hyphen_values = true
    )]
    pub bench_args: String,
    /// --mode perf: hyperfine 대신 돌릴 벤치 명령. 고치기 전과 후에 한 번씩 돌려 출력의 마지막 숫자(작을수록 좋음)를 비교한다
    #[arg(long)]
    pub bench_cmd: Option<String>,
    /// --mode perf: 이만큼(%) 빨라지지 않은 변경은 버린다
    #[arg(long, default_value_t = 5.0)]
    pub min_speedup_pct: f64,
    /// --mode perf: 최대 RSS가 이만큼(%) 넘게 늘면 버린다. 안 주면 변화율을 기록만 한다
    #[arg(long)]
    pub max_rss_pct: Option<f64>,
    /// cargo 빌드 폴더. 기본은 worktree 안의 target
    #[arg(long)]
    pub target_dir: Option<PathBuf>,
    /// atlas-data를 만드는 명령. worktree에서 셸로 실행하고 뒤에 --out <파일>을 붙인다
    #[arg(long, default_value = DEFAULT_ATLAS_CMD)]
    pub atlas_cmd: String,
    /// C/C++: cmake 빌드 폴더 (worktree 기준). 없으면 cmake -S . -B <폴더>로 만든다
    #[arg(long, default_value = "build")]
    pub build_dir: PathBuf,
    /// C/C++: repo-atlas update에 줄 컴파일 명령 파일. 기본은 <build-dir>/compile_commands.json
    #[arg(long)]
    pub compile_commands: Option<PathBuf>,
    /// C/C++: cmake 구성과 빌드 대신 worktree에서 셸로 돌릴 빌드 명령
    #[arg(long)]
    pub build_cmd: Option<String>,
    /// C/C++ --mode perf: google/benchmark 실행 명령. worktree에서 셸로 돌리며 뒤에 --benchmark_repetitions=9 --benchmark_out=<파일> --benchmark_out_format=json을 붙인다. 반복 9회를 고치기 전과 Mann-Whitney U(p < 0.05)로 비교한다
    #[arg(long, conflicts_with_all = ["bench_bin", "bench_cmd"])]
    pub gbench: Option<String>,
}

impl RunArgs {
    fn load_config(&mut self, matches: &ArgMatches) -> anyhow::Result<Option<config::Config>> {
        self.queue.mode = self.mode.unwrap_or(Mode::Perf);
        if let Some(bin) = &self.control_bin {
            gate::resolve_control_bin(bin)
                .with_context(|| format!("--control-bin {}", bin.display()))?;
        }
        let Some(path) = &self.config else {
            anyhow::ensure!(
                self.vcs != VcsArg::P4,
                "--vcs p4 requires --config with version = 2"
            );
            return Ok(None);
        };
        let corpus = std::path::absolute(
            self.corpus
                .as_deref()
                .unwrap_or(&self.repo.join(".atlas-harness/corpus")),
        )?;
        let cli = config::CliOverrides {
            args: self,
            matches,
        };
        let cfg = config::load_config(path, &self.repo, &corpus, Some(cli))?;
        self.corpus = Some(corpus);
        // Existing triage and gate code reads these fields directly.
        self.queue.limit = cfg.target.candidates_per_round;
        self.queue
            .exclude_prefix
            .clone_from(&cfg.target.exclude_prefix);
        // A path in the configuration is relative to it, one on the command line to the caller.
        if let (None, Some(file)) = (&self.queue.coverage, &cfg.target.coverage) {
            self.queue.coverage = Some(path.parent().unwrap_or(path).join(file));
        }
        self.readonly_prefix.clone_from(&cfg.target.readonly_prefix);
        self.max_attempts = cfg.target.max_attempts;
        self.min_speedup_pct = cfg.gate.min_speedup_pct;
        self.max_rss_pct = Some(cfg.gate.max_rss_regression_pct);
        if let Some(dir) = &cfg.build.build_dir {
            self.build_dir = dir.into();
        }
        self.compile_commands = cfg.build.compile_commands.as_ref().map(PathBuf::from);
        self.build_cmd.clone_from(&cfg.build.build_cmd);
        self.test_cmd.clone_from(&cfg.build.test_cmd);
        self.extra_check.clone_from(&cfg.build.extra_check);
        self.atlas_cmd = cfg
            .build
            .atlas_cmd
            .clone()
            .unwrap_or_else(|| DEFAULT_ATLAS_CMD.into());
        Ok(Some(cfg))
    }
}

pub fn read(path: &Path) -> anyhow::Result<String> {
    std::fs::read_to_string(path).with_context(|| path.display().to_string())
}

pub fn load_atlas(path: &Path) -> anyhow::Result<Atlas> {
    read_atlas(path, false)
}

/// Loads `staged` (guaranteed immutable local temp file) while optionally accelerating via the
/// validated `ABIN` cache keyed by `cache_hint` (checked strictly against `staged`'s own content
/// digest so memory and disk bytes are guaranteed identical).
pub(crate) fn load_atlas_with_cache_hint(
    staged: &Path,
    cache_hint: Option<&Path>,
) -> anyhow::Result<Atlas> {
    read_atlas_inner(staged, false, cache_hint)
}

/// The atlas in the file, read in pieces (or directly from `ABIN` / its validated binary cache).
/// Explicit `.abin` inputs always run full `validate_atlas` before honoring `skip_refs`.
fn read_atlas(path: &Path, skip_refs: bool) -> anyhow::Result<Atlas> {
    read_atlas_inner(path, skip_refs, Some(path))
}

fn read_atlas_inner(
    path: &Path,
    skip_refs: bool,
    cache_hint: Option<&Path>,
) -> anyhow::Result<Atlas> {
    let sections = atlas_model::binary::ReadSections {
        graph: true,
        refs: !skip_refs,
        code: true,
    };
    // what is no regular file can be read only once
    if let Ok(meta) = std::fs::metadata(path)
        && meta.is_file()
    {
        if atlas_model::binary::is_abin(path) {
            let mut bin = atlas_model::binary::BinaryAtlas::open(path)
                .with_context(|| path.display().to_string())?;
            let mut atlas = bin
                .read_atlas(atlas_model::binary::ReadSections::ALL)
                .with_context(|| path.display().to_string())?;
            let report = atlas_model::validate::validate_atlas(&atlas);
            anyhow::ensure!(
                report.ok(),
                "{}: invalid atlas ({} errors)",
                path.display(),
                report.errors.len()
            );
            if skip_refs {
                atlas.refs = None;
            }
            return Ok(atlas);
        }
        if let Ok(mut file) = std::fs::File::open(path) {
            if let Some(hint) = cache_hint
                && let Some(kept) = atlas_model::binary::cache_path(hint)
                && kept.is_file()
                && let Ok(source) =
                    atlas_model::binary::Source::of(&mut file, env!("CARGO_PKG_VERSION"))
                && let Some(atlas) = atlas_model::binary::read_cached(&kept, &source, sections)
            {
                return Ok(atlas);
            }
            if let Some(atlas) = Atlas::from_reader(&mut file, meta.len() as usize, skip_refs) {
                return Ok(atlas);
            }
        }
    }
    Atlas::from_json(&read(path)?).with_context(|| path.display().to_string())
}

fn main() -> anyhow::Result<()> {
    let matches = Cli::command().get_matches();
    match Cli::from_arg_matches(&matches)?.command {
        Cmd::Triage {
            atlas,
            mode,
            mut queue,
            include_prefix,
            files_from,
            seed,
            depth,
            direction,
            time_budget,
            brief,
            format,
        } => {
            queue.mode = mode;
            let markdown = format == TriageFormat::Markdown;
            let brief = brief || markdown;
            // only a brief reads the reference index
            let atlas = read_atlas(&atlas, !brief)?;
            let sidecar = queue.sidecar()?;
            let coverage = queue.coverage_sidecar()?;
            let (sidecar, coverage) = (sidecar.as_ref(), coverage.as_ref());
            let mut scope = triage::TriageScope {
                include_prefix,
                seeds: seed,
                depth: Some(depth),
                direction,
                time_budget_secs: time_budget,
                ..triage::TriageScope::with_default_depth()
            };
            if let Some(path) = files_from {
                let text = if path == Path::new("-") {
                    std::io::read_to_string(std::io::stdin())?
                } else {
                    read(&path)?
                };
                scope.files_from = text
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty() && !l.starts_with('#'))
                    .map(str::to_owned)
                    .collect();
            }
            match triage::pick_scoped_with_coverage(&atlas, &queue, sidecar, &[], &scope, coverage)?
            {
                triage::TriageOutcome::Complete(mut found) => {
                    if brief {
                        triage::attach_briefs_with_coverage(
                            &atlas, &mut found, sidecar, None, coverage,
                        )?;
                    }
                    if markdown {
                        print!("{}", triage::format_markdown(&found));
                    } else {
                        println!("{}", serde_json::to_string_pretty(&found)?);
                    }
                }
                triage::TriageOutcome::TimedOut(info) => {
                    println!("{}", serde_json::to_string(&info)?);
                    std::process::exit(1)
                }
            }
            Ok(())
        }
        Cmd::Run(mut args) => {
            let m = matches.subcommand_matches("run").unwrap();
            if let Some(file) = &args.config {
                let text = read(file)?;
                if config::version(&text)? == 2 {
                    let mut cfg = config::load_v2(&text, &args.repo, args.vcs, Some(m))?;
                    let explicit =
                        |name| m.value_source(name) == Some(clap::parser::ValueSource::CommandLine);
                    if explicit("limit") {
                        cfg.rsi.candidates_per_round = args.queue.limit;
                    }
                    if explicit("max_attempts") {
                        cfg.rsi.max_attempts = args.max_attempts;
                    }
                    for id in [
                        "build_cmd",
                        "build_dir",
                        "compile_commands",
                        "target_dir",
                        "test_cmd",
                        "extra_check",
                        "atlas_cmd",
                    ] {
                        anyhow::ensure!(
                            !explicit(id),
                            "remove --{} for version = 2",
                            id.replace('_', "-")
                        );
                    }
                    cfg.workspace
                        .readonly
                        .extend(args.readonly_prefix.iter().cloned());
                    args.queue.mode = Mode::Perf;
                    args.queue.limit = cfg.rsi.candidates_per_round;
                    return workspace::run_v2(args, cfg);
                }
            }
            if let Some(stop) = args.stage.stop() {
                let flag = workspace::stage_run::stage_stop_reason(stop).replace('_', "-");
                anyhow::bail!("--{flag} requires version = 2");
            }
            for (given, flag) in [
                (args.atlas_report.is_some(), "atlas-report"),
                (args.atlas_mode.is_some(), "atlas-mode"),
                (args.atlas_strip_prefix.is_some(), "atlas-strip-prefix"),
            ] {
                anyhow::ensure!(!given, "--{flag} requires version = 2");
            }
            if let Some(cfg) = args.load_config(m)? {
                return ratchet::run_rsi(args, cfg);
            }
            ratchet::run(args)
        }
        Cmd::Plan {
            path,
            config,
            vcs,
            format,
            full,
            redact,
            check_execution,
            external_links_out,
            atlas,
            cost_profile,
            workload,
            memory,
        } => workspace::run_plan(
            &path,
            &config,
            vcs,
            format,
            workspace::PlanOptions {
                full,
                redact,
                check_execution,
                external_links_out,
                atlas,
                cost_profile,
                workload,
                memory,
            },
        ),
        Cmd::Prepare {
            repo,
            config,
            out,
            manifest,
            config_out,
            compile_commands,
            report,
            allow_external_root,
            vcs,
            dry_run,
            format,
        } => {
            let report = prepare::run(&prepare::PrepareOptions {
                repo,
                config,
                out,
                manifest,
                config_out,
                compile_commands,
                report,
                allow_external_root,
                vcs,
                dry_run,
                format,
            })?;
            println!("{}", report.render(format)?);
            anyhow::ensure!(
                report.errors.is_empty(),
                "{} errors block the preparation",
                report.errors.len()
            );
            Ok(())
        }
        Cmd::Report { path, run, format } => report::show(&path, run.as_deref(), format),
        Cmd::Status { path, run, format } => status::show(&path, run.as_deref(), format),
        Cmd::Init(args) => {
            println!("{}", init::run(&args)?);
            Ok(())
        }
    }
}

#[cfg(test)]
pub mod fixture {
    use super::{Cli, Cmd, RunArgs};
    use atlas_model::Atlas;
    use clap::Parser;
    use serde_json::{Value, json};
    use std::path::PathBuf;

    /// A one-crate atlas whose functions (id, line, code) live in src/lib.rs. An edge is (from, to,
    /// the loop depth of its call site); each of `tested` gets a test, each of `commands` a command.
    pub fn atlas(
        functions: &[(&str, u32, &str)],
        edges: &[(&str, &str, u32)],
        tested: &[&str],
        commands: &[&str],
    ) -> Atlas {
        let functions: Vec<Value> = (functions.iter())
            .map(|(id, line, code)| {
                json!({"id": id, "crate": "t", "name": id, "file": "src/lib.rs", "line": line,
                    "code": code, "hash": id, "endLine": line + code.lines().count() as u32 - 1})
            })
            .collect();
        let edges: Vec<Value> = (edges.iter())
            .map(|(from, to, depth)| {
                let mut e = json!({"from": from, "to": to, "kind": "call"});
                if *depth > 0 {
                    e["sites"] = json!([{"line": 1, "loopDepth": depth}]);
                }
                e
            })
            .collect();
        let tests: Vec<Value> = (tested.iter())
            .map(|f| json!({"name": format!("tests::{f}"), "crate": "t", "entry": [f]}))
            .collect();
        let commands: Vec<Value> = (commands.iter())
            .map(|r| json!({"id": r, "group": "CLI", "verb": "run", "label": r, "root": r}))
            .collect();
        Atlas::from_value(json!({
            "schema": atlas_model::SCHEMA, "repo": {"name": "t"},
            "crates": [{"id": "t", "name": "t"}],
            "base": {"commit": {"sha": "0"}, "functions": functions, "edges": edges,
                "commands": commands},
            "tests": tests,
        }))
        .unwrap()
    }

    /// `run . --mode struct --agent-cmd true` plus `extra`.
    pub fn run_args(extra: &[&str]) -> RunArgs {
        let base = [
            "atlas-harness",
            "run",
            ".",
            "--mode",
            "struct",
            "--agent-cmd",
            "true",
        ];
        match Cli::parse_from(base.iter().chain(extra)).command {
            Cmd::Run(args) => args,
            _ => unreachable!(),
        }
    }

    #[test]
    fn bench_args_accept_hyphenated_values() {
        let value = "--benchmarks=a --x=b";
        assert_eq!(
            run_args(&["--bench-bin", "demo", "--bench-args", value]).bench_args,
            value
        );
    }

    /// A new empty folder under the system's temporary folder.
    pub fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("atlas-harness-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn run(repo: &Path, flags: &[&str]) -> anyhow::Result<(RunArgs, Option<config::Config>)> {
        let base = [
            "atlas-harness",
            "run",
            repo.to_str().unwrap(),
            "--agent-cmd",
            "true",
        ];
        let matches = Cli::command().try_get_matches_from(base.iter().chain(flags))?;
        let Cmd::Run(mut args) = Cli::from_arg_matches(&matches)?.command else {
            unreachable!()
        };
        let cfg = args.load_config(matches.subcommand_matches("run").unwrap())?;
        Ok((args, cfg))
    }

    #[test]
    fn triage_reads_the_atlas_without_refs_and_errors_are_those_of_the_whole_text() {
        let dir = fixture::temp("read-atlas");
        let path = dir.join("atlas.json");
        let mut atlas = fixture::atlas(&[("a", 1, "fn a() {}")], &[], &[], &["a"]);
        atlas.refs = Some(Default::default());
        fs::write(&path, serde_json::to_string(&atlas).unwrap()).unwrap();
        assert_eq!(load_atlas(&path).unwrap(), atlas);
        let mut without_refs = atlas.clone();
        without_refs.refs = None;
        assert_eq!(read_atlas(&path, true).unwrap(), without_refs);

        // Explicit ABIN file is validated with ReadSections::ALL (both skip_refs=false and true)
        let mut valid_atlas = atlas.clone();
        valid_atlas.base.functions[0].hash =
            atlas_model::hash::body_hash(&valid_atlas.base.functions[0].code);
        fs::write(&path, serde_json::to_string(&valid_atlas).unwrap()).unwrap();
        let abin_path = dir.join("atlas.abin");
        let source = atlas_model::binary::Source::of(
            &mut std::fs::File::open(&path).unwrap(),
            env!("CARGO_PKG_VERSION"),
        )
        .unwrap();
        let mut copy = valid_atlas.clone();
        let mut abin_bytes = Vec::new();
        atlas_model::binary::write(&mut abin_bytes, &mut copy, &source, true).unwrap();
        fs::write(&abin_path, &abin_bytes).unwrap();
        assert_eq!(load_atlas(&abin_path).unwrap(), valid_atlas);
        let mut valid_without_refs = valid_atlas.clone();
        valid_without_refs.refs = None;
        assert_eq!(read_atlas(&abin_path, true).unwrap(), valid_without_refs);

        // Invalid explicit ABIN (bad body hash) is rejected even with skip_refs=true
        let bad_abin = dir.join("bad.abin");
        let mut bad_copy = atlas.clone(); // hash is "a", not body_hash("fn a() {}")
        let mut bad_bytes = Vec::new();
        atlas_model::binary::write(&mut bad_bytes, &mut bad_copy, &source, true).unwrap();
        fs::write(&bad_abin, &bad_bytes).unwrap();
        assert!(load_atlas(&bad_abin).is_err());
        assert!(read_atlas(&bad_abin, true).is_err());

        // Validated ABIN cache is used transparently for JSON inputs
        if let Some(kept) = atlas_model::binary::cache_path(&path) {
            let mut copy = valid_atlas.clone();
            atlas_model::binary::publish(&kept, &mut copy, &source).unwrap();
            assert_eq!(load_atlas(&path).unwrap(), valid_atlas);
            assert_eq!(read_atlas(&path, true).unwrap(), valid_without_refs);
            let _ = fs::remove_file(&kept);
        }

        fs::write(&path, "{\"schema\": 1.5}").unwrap();
        for skip_refs in [false, true] {
            let want = Atlas::from_json("{\"schema\": 1.5}").unwrap_err();
            let got = read_atlas(&path, skip_refs).unwrap_err();
            assert_eq!(got.chain().nth(1).unwrap().to_string(), want.to_string());
            assert!(read_atlas(&dir.join("absent.json"), skip_refs).is_err());
        }
    }

    #[test]
    fn mode_requirements_and_legacy_activation() {
        let repo = fixture::temp("legacy-config");
        fs::write(repo.join("atlas-rsi.toml"), "invalid toml").unwrap();
        let (args, cfg) = run(&repo, &["--mode", "struct"]).unwrap();
        assert!(cfg.is_none());
        assert_eq!(args.queue.mode, Mode::Struct);
        assert_eq!(args.queue.limit, 10);
        assert_eq!(args.min_speedup_pct, 5.0);
        assert!(
            run(&repo, &[])
                .err()
                .unwrap()
                .to_string()
                .contains("--mode")
        );
        assert!(Cli::try_parse_from(["atlas-harness", "triage", "data"]).is_err());
        assert!(Cli::try_parse_from(["atlas-harness", "triage", "data", "--mode", "perf"]).is_ok());
        fs::remove_dir_all(repo).unwrap();
    }

    #[test]
    fn only_explicit_cli_values_override_the_manifest() {
        let repo = fixture::temp("cli-overrides");
        let dir = repo.join("settings");
        fs::create_dir(&dir).unwrap();
        let path = dir.join("rsi.toml");
        fs::write(
            &path,
            r#"
version = 1
[target]
objective = "memory"
candidates_per_round = 7
max_attempts = 4
exclude_prefix = ["vendor"]
readonly_prefix = ["tests"]
[build]
release_bin = "tool"
build_dir = "other"
compile_commands = "other/cdb"
atlas_cmd = "custom atlas"
test_cmd = "custom test"
build_cmd = "make"
extra_check = "lint"
[gate]
time_metric = "wall"
min_speedup_pct = 1.5
max_rss_regression_pct = 7.5
[[workloads]]
name = "sample"
cmd = "{bin}"
oracle = "stdout-equal"
"#,
        )
        .unwrap();
        let path = path.to_str().unwrap();
        let (a, cfg) = run(&repo, &["--config", path]).unwrap();
        let cfg = cfg.unwrap();
        assert_eq!(a.mode, None);
        assert_eq!(a.corpus, Some(repo.join(".atlas-harness/corpus")));
        assert_eq!(cfg.target.objective, config::Objective::Memory);
        assert_eq!(cfg.gate.time_metric, config::TimeMetric::Wall);
        assert_eq!(a.queue.limit, 7);
        assert_eq!(a.max_attempts, 4);
        assert_eq!(a.min_speedup_pct, 1.5);
        assert_eq!(a.max_rss_pct, Some(7.5));
        assert_eq!(a.atlas_cmd, "custom atlas");
        assert_eq!(a.build_dir, Path::new("other"));
        assert_eq!(a.compile_commands.unwrap(), Path::new("other/cdb"));
        assert_eq!(a.queue.exclude_prefix, ["vendor"]);
        assert_eq!(a.readonly_prefix, ["tests", "settings/rsi.toml"]);
        assert_eq!(a.test_cmd.as_deref(), Some("custom test"));

        // Explicit values equal to the legacy defaults still win.
        let (a, cfg) = run(
            &repo,
            &[
                "--config",
                path,
                "--limit",
                "10",
                "--max-attempts",
                "3",
                "--min-speedup-pct",
                "5",
                "--max-rss-pct",
                "4",
                "--exclude-prefix",
                "lib",
                "--readonly-prefix",
                "src",
                "--build-dir",
                "build",
                "--compile-commands",
                "mine.json",
                "--atlas-cmd",
                "repo-atlas build .",
                "--test-cmd",
                " ",
                "--build-cmd",
                "build",
                "--extra-check",
                "check",
                "--control-bin",
                path,
                "--corpus",
                repo.to_str().unwrap(),
            ],
        )
        .unwrap();
        let cfg = cfg.unwrap();
        assert_eq!(cfg.target.candidates_per_round, 10);
        assert_eq!(cfg.target.max_attempts, 3);
        assert_eq!(cfg.gate.min_speedup_pct, 5.0);
        assert_eq!(cfg.gate.max_rss_regression_pct, 4.0);
        assert_eq!(cfg.target.exclude_prefix, ["lib"]);
        assert_eq!(cfg.target.readonly_prefix, ["src", "settings/rsi.toml"]);
        assert_eq!(cfg.build.atlas_cmd.as_deref(), Some("repo-atlas build ."));
        assert_eq!(cfg.build.build_dir.as_deref(), Some("build"));
        assert_eq!(cfg.build.compile_commands.as_deref(), Some("mine.json"));
        assert_eq!(cfg.build.test_cmd, None);
        assert_eq!(a.test_cmd, None);
        assert_eq!(cfg.build.build_cmd.as_deref(), Some("build"));
        assert_eq!(cfg.build.extra_check.as_deref(), Some("check"));
        assert_eq!(a.corpus.as_ref(), Some(&repo));
        let err = run(&repo, &["--config", path, "--control-bin", "."])
            .err()
            .unwrap();
        assert!(err.to_string().contains("--control-bin"));
        fs::remove_dir_all(repo).unwrap();
    }

    #[test]
    fn a_corpus_is_required_by_the_selected_workloads_only() {
        let repo = fixture::temp("workload-corpus");
        let file = repo.join("rsi.toml");
        let workload = |name: &str, cmd: &str, holdout: bool| {
            format!(
                "[[workloads]]\nname = \"{name}\"\ncmd = \"{cmd}\"\noracle = \"stdout-equal\"\nholdout = {holdout}\n"
            )
        };
        let config = |holdout: &str| {
            let head = "version = 1\n[build]\nrelease_bin = \"tool\"\n".to_owned();
            head + &workload("one", "{bin}", false)
                + &workload("other", "{bin} {corpus}", false)
                + &workload("sealed", holdout, true)
        };
        let load = |flags: &[&str]| {
            run(
                &repo,
                &[&["--config", file.to_str().unwrap()], flags].concat(),
            )
        };
        fs::write(&file, config("{bin}")).unwrap();
        let (_, cfg) = load(&["--workload", "one"]).unwrap();
        // The roles of every workload are still there for workloads.json.
        assert_eq!(cfg.unwrap().workloads.len(), 3);
        let missing = |flags: &[&str]| {
            let err = load(flags).err().unwrap().to_string();
            assert!(err.contains("missing corpus directory"), "{err}");
        };
        missing(&[]);
        missing(&["--workload", "other"]);
        fs::write(&file, config("{bin} {corpus}")).unwrap();
        missing(&["--workload", "one"]);
        fs::remove_dir_all(repo).unwrap();
    }
}
