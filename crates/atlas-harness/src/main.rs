//! atlas-harness: picks refactoring or optimization candidates from atlas data, hands each one to
//! an agent command inside a git worktree, and commits only what passes the gates.
//!
//! - [`triage`]: the candidate queue
//! - [`agent`]: the agent's command, `--agent-cmd` or a preset wired to the atlas over MCP
//! - [`context`]: one candidate's context pack, the body of the agent's prompt
//! - [`gate`]: the four gates of a change
//! - [`cpp`]: what the gates and the pack do for a C or C++ repository (`repo.lang` of the atlas)
//! - [`ratchet`]: the worktree loop that commits or rolls back
//! - [`report`]: a run of the log as Markdown
#![forbid(unsafe_code)]

mod agent;
mod context;
mod cpp;
mod gate;
mod ratchet;
mod report;
mod triage;

use anyhow::Context as _;
use atlas_engine::MetricsSidecar;
use atlas_model::Atlas;
use clap::{Args, Parser, Subcommand, ValueEnum};
use std::path::{Path, PathBuf};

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
        #[command(flatten)]
        queue: Queue,
    },
    /// 후보마다 git worktree에서 에이전트를 돌리고, 게이트를 통과한 변경만 커밋한다
    Run(RunArgs),
    /// .atlas-harness/log.jsonl 실행 결과를 Markdown 표로 요약한다
    Report {
        /// 대상 저장소, 또는 log.jsonl 파일
        path: PathBuf,
        /// 요약할 실행 (로그의 run 값, 예: atlas-harness/1765480000). 기본은 마지막 실행
        #[arg(long)]
        run: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum AgentPreset {
    /// claude -p, repo-atlas MCP 서버 연결
    Claude,
    /// codex exec, repo-atlas MCP 서버 연결
    Codex,
    /// agy -p (MCP 없음)
    Agy,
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

#[derive(Args)]
pub struct Queue {
    #[arg(long, value_enum)]
    pub mode: Mode,
    /// 프로파일 사이드카 (repo-atlas ingest가 만든 repo-atlas-metrics/1 JSON)
    #[arg(long)]
    pub metrics: Option<PathBuf>,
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
}

#[derive(Args)]
pub struct RunArgs {
    /// 대상 git 저장소 (cargo workspace, 또는 repo.lang이 cpp인 데이터의 cmake 저장소). HEAD에서 worktree를 만들어 그 안에서만 고친다
    pub repo: PathBuf,
    /// HEAD의 atlas-data JSON 파일. 없으면 --atlas-cmd로 만든다
    #[arg(long)]
    pub atlas: Option<PathBuf>,
    #[command(flatten)]
    pub queue: Queue,
    /// 에이전트 프리셋. 명령을 조립해 worktree에서 실행하고, claude와 codex에는 이 실행의 atlas를 읽는 repo-atlas MCP 서버를 붙인다
    #[arg(
        long,
        value_enum,
        conflicts_with = "agent_cmd",
        required_unless_present = "agent_cmd"
    )]
    pub agent: Option<AgentPreset>,
    /// 에이전트 명령. 셸(sh -c, Windows는 cmd /C)로 worktree에서 실행하고 프롬프트를 표준 입력으로 준다: "claude -p", "codex exec -"
    #[arg(long, conflicts_with = "agent", required_unless_present = "agent")]
    pub agent_cmd: Option<String>,
    /// --agent 프리셋에 넘길 모델 이름
    // clap drops a requirement whose target conflicts with what was given, so both are said
    #[arg(long, requires = "agent", conflicts_with = "agent_cmd")]
    pub model: Option<String>,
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
    #[arg(long, default_value = "repo-atlas build .")]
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

pub fn read(path: &Path) -> anyhow::Result<String> {
    std::fs::read_to_string(path).with_context(|| path.display().to_string())
}

pub fn load_atlas(path: &Path) -> anyhow::Result<Atlas> {
    Atlas::from_json(&read(path)?).with_context(|| path.display().to_string())
}

fn main() -> anyhow::Result<()> {
    match Cli::parse().command {
        Cmd::Triage { atlas, queue } => {
            let atlas = load_atlas(&atlas)?;
            let found = triage::candidates(&atlas, &queue, queue.sidecar()?.as_ref(), &[], None)?;
            println!("{}", serde_json::to_string_pretty(&found)?);
            Ok(())
        }
        Cmd::Run(args) => ratchet::run(args),
        Cmd::Report { path, run } => {
            print!("{}", report::report(&path, run.as_deref())?);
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
