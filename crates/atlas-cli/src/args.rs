use super::{cdb, gate, mcp, migrate, update};
use atlas_pack as pack;
use clap::{Parser, Subcommand, ValueEnum};
use std::path::{Path, PathBuf};

#[derive(Parser)]
#[command(
    name = "repo-atlas",
    version,
    about = "Repo Atlas 데이터 만들기, 검사, 오프라인 HTML 패킹"
)]
pub(super) struct Cli {
    #[command(subcommand)]
    pub(super) command: Command,
}

// Made once from the command line, so the size of Build (its many path options) costs nothing.
#[allow(clippy::large_enum_variant)]
#[derive(Subcommand)]
pub(super) enum Command {
    /// Rust workspace나 C/C++ 저장소에서 atlas-data를 만든다. Rust는 rust-analyzer scip, C/C++는 libclang으로 색인하고 결과를 검사한다
    Build(BuildArgs),
    /// atlas-data 파일을 검사한다. 오류가 있으면 종료 코드 1
    Validate {
        /// atlas-data JSON 파일
        file: PathBuf,
        /// 출력 형식
        #[arg(long, value_enum, default_value_t = Format::Text)]
        format: Format,
    },
    /// 두 커밋을 비교해 바뀐 함수, 영향받는 커맨드, 다시 돌릴 테스트, PR 판정을 보인다
    Diff {
        /// atlas-data JSON 파일
        file: PathBuf,
        /// 기준 커밋 sha (앞부분만 적어도 됨). 기본은 --head 바로 앞 커밋
        #[arg(long)]
        base: Option<String>,
        /// 비교할 커밋 sha. 기본은 마지막 커밋
        #[arg(long)]
        head: Option<String>,
        /// 출력 형식. json은 정답 파일의 비교 형식에 시험 명령을 더한 것(Rust는 nextest, C/C++는 ctest)
        #[arg(long, value_enum, default_value_t = Format::Text)]
        format: Format,
    },
    /// 터미널에서 데이터를 본다: 커맨드 목록, 호출 트리, 촌수, 호출하는 곳과 대상, 코드
    Tui {
        /// atlas-data JSON 파일
        file: PathBuf,
    },
    /// 두 atlas-data 파일을 호출 그래프로 비교한다: 추가·삭제·본문 변경 함수, 본문은 같고 직접 호출만 바뀐 함수, 엣지, 커맨드 도달. --expect refactor 위반이면 종료 코드 1
    DiffData {
        /// 기준 atlas-data JSON 파일
        base: PathBuf,
        /// 비교할 atlas-data JSON 파일. --delta와 함께 쓸 수 없음
        head: Option<PathBuf>,
        /// head 파일 대신, 기준에 적용해 비교할 repo-atlas update의 delta JSON 파일. 다른 기준으로 만든 delta면 종료 코드 2
        #[arg(long, conflicts_with = "head", required_unless_present = "head")]
        delta: Option<PathBuf>,
        /// 출력 형식
        #[arg(long, value_enum, default_value_t = Format::Text)]
        format: Format,
        /// 이름이 바뀐 함수: {"옛 symbol/id": "새 symbol/id"} JSON, 또는 그 JSON 파일
        #[arg(long)]
        renames: Option<String>,
        /// refactor: 남은 함수 사이의 직접 호출 도달 관계가 그대로인지(추가·삭제된 함수를 거치는 경로는 이어 붙여) 검사한다
        #[arg(long, value_parser = ["refactor"])]
        expect: Option<String>,
    },
    /// atlas-data를 stdio MCP 서버로 노출한다 (atlas_search, atlas_trace, atlas_path, atlas_symbol, atlas_graph_diff, atlas_coverage, atlas_impact, atlas_tests_for, atlas_hotspots, atlas_refs, atlas_smells)
    Mcp {
        /// atlas-data JSON 파일. --data와 함께 쓸 수 없음
        file: Option<PathBuf>,
        /// 이름 붙인 atlas-data (여러 번 가능). 도구의 snapshot 인자로 고르고, 첫 번째가 기본값. --report, --delta, --coverage, --metrics는 첫 번째에만 적용
        #[arg(long = "data", value_name = "NAME=PATH")]
        data: Vec<String>,
        /// READ: repo-atlas build --report로 만든 JSON 보고서 파일 (선택)
        #[arg(long, visible_alias = "report-in")]
        report: Option<PathBuf>,
        /// repo-atlas update로 만든 개인 작업 공간 delta (선택). 파일이 바뀌면 다음 호출에서 다시 읽고, 아직 없으면 기준 데이터만 보임
        #[arg(long)]
        delta: Option<PathBuf>,
        /// ingest-coverage로 만든 커버리지 사이드카(repo-atlas-coverage/1, 선택). atlas_impact와 atlas_tests_for가 쓰고, 파일이 바뀌면 다음 호출에서 다시 읽음
        #[arg(long)]
        coverage: Option<PathBuf>,
        /// ingest-profile, ingest-history로 만든 지표 사이드카(repo-atlas-metrics/1, 선택). atlas_hotspots가 쓰고, 파일이 바뀌면 다음 호출에서 다시 읽음
        #[arg(long)]
        metrics: Option<PathBuf>,
        /// 지금의 소스 체크아웃 폴더 (선택). 답에 나온 함수마다 그 파일이 색인 때와 같은지(freshness: unchanged, modified, unknown)를 호출마다 파일을 읽어 fileHashes와 비교해 알림
        #[arg(long)]
        repo: Option<PathBuf>,
    },
    /// 테스트 커버리지를 atlas 함수에 맞춰 커버리지 사이드카(repo-atlas-coverage/1)로 쓴다. mcp --coverage가 읽음
    IngestCoverage(crate::ingest::IngestCoverageArgs),
    /// 프로파일(CPU 비율, 샘플 수)을 atlas 함수에 맞춰 지표 사이드카(repo-atlas-metrics/1)로 쓴다. mcp --metrics가 읽음
    IngestProfile(crate::ingest::IngestProfileArgs),
    /// 파일 단위 변경 이력(커밋, 줄 수, 작성자, OWNERS)을 지표 사이드카(repo-atlas-metrics/1)로 쓴다. mcp --metrics가 읽음
    IngestHistory(crate::ingest::IngestHistoryArgs),
    /// 빌드 사이에 디스크에 남는 C/C++ 파싱 캐시를 정리한다
    Cache(crate::cache_cmd::CacheArgs),
    /// 기준 atlas-data와 지금의 Rust나 C/C++ 작업 트리를 비교해 delta(repo-atlas-delta/1)를 쓴다. mcp --delta가 읽음
    Update(update::UpdateArgs),
    /// 옛 버전이 만든 C/C++ atlas-data에 지금 필요한 compileConfig.units와 snapshot.id를 채우고, 지금의 저장소와 얼마나 같은지 보고한다
    Migrate(migrate::MigrateArgs),
    /// atlas-data와 빌드 보고서가 품질 기준을 넘는지 검사한다 (CI용). 기준 미달이면 종료 코드 1, 인자나 파일 문제면 2
    Gate(gate::GateArgs),
    /// compile_commands.json을 make -n 로그에서 만들거나(generate) 점검한다(audit)
    Cdb {
        #[command(subcommand)]
        cmd: cdb::CdbCommand,
    },
    /// build가 C/C++ 번역 단위를 나눠 파싱할 때 돌리는 프로세스. 표준 입력의 작업을 파싱해 표준 출력에 씀
    #[command(hide = true)]
    CppWorker,
    /// 검사를 통과한 데이터를 뷰어, 글꼴과 함께 HTML 한 파일로 묶는다
    Pack {
        /// atlas-data JSON 파일
        file: PathBuf,
        /// 출력 파일
        #[arg(long, default_value = "repo-atlas.html")]
        out: PathBuf,
        /// 기존 출력 파일 덮어쓰기
        #[arg(long)]
        overwrite: bool,
        /// 데이터를 넣는 방식
        #[arg(long, value_enum, default_value_t = pack::Encoding::Packed)]
        encoding: pack::Encoding,
        /// 실행 파일에 들어 있는 뷰어 대신 쓸 템플릿. 같은 폴더의 dist/(engine.js, app.js, atlas.wasm)를 함께 읽는다
        #[arg(long)]
        template: Option<PathBuf>,
    },
}

/// `repo-atlas build`'s options.
#[derive(clap::Args)]
pub(super) struct BuildArgs {
    /// cargo workspace 폴더 (cargo check --all-targets가 통과하는 상태)나 C/C++ 저장소 폴더. --data를 쓰면 없음
    #[arg(required_unless_present = "data")]
    pub(super) dir: Option<PathBuf>,
    /// 언어 (rust/rs, cpp/c/c++/cxx, go/golang, python/py, ts/js/typescript/javascript, tcl/tk). 기본은 저장소의 설정 파일과 소스 확장자로 고름
    #[arg(long, value_enum)]
    pub(super) lang: Option<Lang>,
    /// C/C++: 컴파일 명령 파일 (JSON compilation database). 없으면 폴더의 compile_commands.json, build/compile_commands.json을 찾고, 그것도 없으면 CMakeLists.txt를 cmake로 configure만 함
    #[arg(long)]
    pub(super) compile_commands: Option<PathBuf>,
    /// 출력 파일. 기본은 atlas-data.json, --append일 때는 그 파일
    #[arg(long)]
    pub(super) out: Option<PathBuf>,
    /// 이미 만든 SCIP 색인. 없으면 rust-analyzer scip을 돌린다
    #[arg(long)]
    pub(super) scip: Option<PathBuf>,
    /// 화면에 보일 저장소 이름. 기본은 폴더 이름
    #[arg(long)]
    pub(super) name: Option<String>,
    /// 외부 커맨드가 없는 라이브러리로 색인 (cmd_none을 경고로 낮춤)
    #[arg(long)]
    pub(super) library: bool,
    /// WRITE: 수치 보고서를 JSON으로 함께 쓸 파일
    #[arg(long, visible_alias = "report-out")]
    pub(super) report: Option<PathBuf>,
    /// WRITE: C/C++: 모든 번역 단위의 오류 진단을 한 줄에 하나씩 JSON으로 쓸 파일. 파싱하지 못한 단위는 severity가 failed. 히스토리 빌드에는 못 씀
    #[arg(long, value_name = "PATH", conflicts_with_all = ["data", "pch_warm", "estimate", "commits", "last", "append"])]
    pub(super) diagnostics_out: Option<PathBuf>,
    /// 기존 출력 파일과 보고서 덮어쓰기
    #[arg(long)]
    pub(super) overwrite: bool,
    /// rust-analyzer 명령. 인자를 붙여도 됨: "rustup run 1.99.1 rust-analyzer" (기본: rust-analyzer, 툴체인에 없으면 rustup에서 찾음)
    #[arg(long)]
    pub(super) rust_analyzer: Option<String>,
    /// 설정 파일. 기본은 폴더 안의 atlas.toml (있으면)
    #[arg(long)]
    pub(super) config: Option<PathBuf>,
    /// 커밋 범위 A..B: A를 기준 스냅샷으로, B까지 first-parent 커밋마다 다시 색인해 변경분을 만든다
    #[arg(long, conflicts_with = "last")]
    pub(super) commits: Option<String>,
    /// 마지막 N개 커밋 (HEAD~N..HEAD)
    #[arg(long)]
    pub(super) last: Option<usize>,
    /// 히스토리가 있는 기존 데이터. 마지막 커밋 뒤 first-parent 커밋만 색인해 이어 붙인다 (CI용)
    #[arg(long, conflicts_with_all = ["commits", "last", "scip"])]
    pub(super) append: Option<PathBuf>,
    /// --append로 붙일 마지막 커밋. 기본은 HEAD
    #[arg(long, requires = "append")]
    pub(super) to: Option<String>,
    /// statechart 산출물 폴더 (SPEC.tla, graph.dot, trace.json, report.md). 데이터의 statechart를 이것으로 바꾼다
    #[arg(long)]
    pub(super) statechart: Option<PathBuf>,
    /// 색인하지 않고 이미 있는 데이터에 --statechart만 넣는다. 출력 기본은 그 파일
    #[arg(long, requires = "statechart", conflicts_with_all = ["dir", "commits", "last", "append", "scip", "to", "config", "name", "features", "all_features", "no_default_features", "cache_dir", "no_cache", "no_code", "shard", "shard_by", "shard_queue", "reclaim_claims", "shard_gather_out", "merge_shards", "estimate", "pch_warm", "cost_profile", "cost_profile_out", "progress_jsonl", "cache_errors", "max_rss"])]
    pub(super) data: Option<PathBuf>,
    /// Rust: 히스토리(--commits, --last, --append)에서 동시에 색인할 커밋 수(기본 1). rust-analyzer 하나가 큰 저장소에서 수 GB를 씀. C/C++: 번역 단위를 동시에 파싱할 프로세스 수(기본은 코어 수, 16까지). C/C++ 히스토리는 커밋을 하나씩 차례로 색인함
    #[arg(long, value_parser = clap::value_parser!(u16).range(1..))]
    pub(super) jobs: Option<u16>,
    /// 색인할 cargo feature. 쉼표로 나누고 패키지/feature도 됨: --features self-update,uv-dev/render. rust-analyzer와 그것이 빌드 스크립트에 돌리는 cargo check에 넘기고 데이터의 index에 적음. 셋 중 하나라도 주면 atlas.toml의 [index]는 보지 않음
    #[arg(long, value_delimiter = ',')]
    pub(super) features: Vec<String>,
    /// 모든 feature를 켜고 색인 (cargo --all-features)
    #[arg(long, conflicts_with_all = ["features", "no_default_features"])]
    pub(super) all_features: bool,
    /// 기본 feature를 끄고 색인 (cargo --no-default-features)
    #[arg(long)]
    pub(super) no_default_features: bool,
    /// C/C++: 파싱 결과 캐시 폴더. 기본은 사용자 비공개 캐시 폴더(Unix: $XDG_CACHE_HOME 또는 ~/.cache 아래 repo-atlas/cpp-cache, Windows: %LOCALAPPDATA%\repo-atlas\cpp-cache). 컴파일 명령과 읽은 파일이 같은 번역 단위는 다시 파싱하지 않는다. Rust: rust-analyzer SCIP 캐시 폴더. 작업 트리가 커밋과 같을 때만 저장하고 다시 쓴다. 주지 않으면 캐시를 쓰지 않음
    #[arg(long, conflicts_with = "no_cache")]
    pub(super) cache_dir: Option<PathBuf>,
    /// C/C++: 파싱 결과 캐시를 쓰지 않음
    #[arg(long)]
    pub(super) no_cache: bool,
    /// 함수 본문 `code`를 제거하고 `signature`·`metrics`·`hash`만 저장한다
    #[arg(long)]
    pub(super) no_code: bool,
    /// C/C++ 번역 단위 중 K번째 조각(기본 `i % N == K`, --shard-by)만 `--cache-dir`에 파싱·저장하고 종료한다
    #[arg(long, value_name = "K/N", conflicts_with_all = ["shard_queue", "pch_warm", "estimate", "merge_shards"])]
    pub(super) shard: Option<String>,
    /// --shard의 조각 나누기: mod(기본), group(타깃 그룹별), cost(비용 프로파일 LPT), block(비용 프로파일 연속 구간)
    #[arg(long, value_parser = ["mod", "group", "cost", "block"], requires = "shard")]
    pub(super) shard_by: Option<String>,
    /// C/C++: `--shard K/N --shard-by block`의 부분 병합 결과(SG01)를 쓸 파일 (`--merge-shards` 입력)
    #[arg(long, value_name = "PATH", requires = "shard", conflicts_with_all = ["data", "shard_queue", "pch_warm", "estimate", "merge_shards", "commits", "last", "append"])]
    pub(super) shard_gather_out: Option<PathBuf>,
    /// C/C++: 공유 파일시스템 동적 작업 큐 폴더 (여러 워커가 `--cache-dir`를 공유하며 미완료 번역 단위를 가져감)
    #[arg(long, value_name = "DIR", conflicts_with_all = ["data", "shard", "pch_warm", "estimate", "merge_shards", "commits", "last", "append"])]
    pub(super) shard_queue: Option<PathBuf>,
    /// C/C++: `--shard-queue` 오프라인 복구 — 기존 워커 정지 후 미완료 claim과 미게시 lock을 정리하고 재실행
    #[arg(long, requires = "shard_queue")]
    pub(super) reclaim_claims: bool,
    /// C/C++: `--shard-gather-out`으로 만든 SG01 파일이나 폴더를 병합해 최종 atlas-data를 만든다 (여러 번 가능)
    #[arg(long, value_name = "PATH", conflicts_with_all = ["data", "shard", "shard_queue", "pch_warm", "estimate", "commits", "last", "append"])]
    pub(super) merge_shards: Vec<PathBuf>,
    /// C/C++: 파싱 없이 번역 단위 수·예상 비용·(캐시 가능 시) 메타데이터 적중 추정만 출력하고 종료한다
    #[arg(long, conflicts_with_all = ["data", "shard", "shard_queue", "pch_warm", "merge_shards", "diagnostics_out", "commits", "last", "append"])]
    pub(super) estimate: bool,
    /// C/C++: 번역 단위는 파싱하지 않고 전체 빌드가 만들 영구 PCH만 `--cache-dir` 옆(<cache-dir>-pch)에 빌드·저장하고 종료한다. 같은 캐시의 --shard 빌드는 PCH를 전체 단위 기준으로 똑같이 계획하므로 이 PCH를 새로 빌드하지 않고 다시 쓴다
    #[arg(long, conflicts_with_all = ["data", "shard", "shard_queue", "estimate", "merge_shards", "cost_profile_out", "commits", "last", "append"])]
    pub(super) pch_warm: bool,
    /// C/C++: 이전 빌드의 TU별 비용 프로파일 JSON (`--shard-by cost|block`, `--shard-queue`, `--estimate`에서 사용, 여러 번 가능)
    #[arg(long, value_name = "PATH", conflicts_with_all = ["data", "commits", "last", "append"])]
    pub(super) cost_profile: Vec<PathBuf>,
    /// WRITE: C/C++: 이번 실행에서 실측·추정한 TU별 비용 프로파일 JSON을 쓸 파일
    #[arg(long, value_name = "PATH", conflicts_with_all = ["data", "pch_warm", "commits", "last", "append"])]
    pub(super) cost_profile_out: Option<PathBuf>,
    /// 빌드 완료 후 출력 atlas-data의 탐색 가능 바이너리 캐시(ABIN)를 사용자 캐시 폴더에 즉시 기록한다
    #[arg(long, conflicts_with_all = ["no_bin_cache", "shard", "shard_queue", "pch_warm", "estimate"])]
    pub(super) bin_cache: bool,
    /// 바이너리 캐시(ABIN)를 읽지도 쓰지도 않는다
    #[arg(long, conflicts_with = "bin_cache")]
    pub(super) no_bin_cache: bool,
    /// WRITE: 빌드 단계·진행률·ETA·메모리 이벤트를 한 줄에 하나씩 JSONL로 실시간 기록할 파일
    #[arg(long, value_name = "PATH", conflicts_with = "data")]
    pub(super) progress_jsonl: Option<PathBuf>,
    #[command(flatten)]
    pub(super) cpp: CppArgs,
}

/// `--shard K/N`: `0 <= K < N`.
pub(super) fn parse_shard(s: &str) -> anyhow::Result<(usize, usize)> {
    let parsed = s
        .split_once('/')
        .and_then(|(k, n)| Some((k.trim().parse().ok()?, n.trim().parse().ok()?)));
    match parsed {
        Some((k, n)) if k < n => Ok((k, n)),
        _ => anyhow::bail!("--shard {s}: K/N 꼴이어야 하고 0 <= K < N이어야 함 (예: 0/4)"),
    }
}

/// `build`'s snapshot and path options of one C/C++ snapshot (`atlas_cpp::Extra`).
#[derive(clap::Args, Default, PartialEq)]
pub(super) struct CppArgs {
    /// Git을 호출하지 않고 작업 트리를 색인
    #[arg(long)]
    pub(super) no_git: bool,
    /// CMake configure를 생략하고 컴파일 명령과 폴더만 사용
    #[arg(long)]
    pub(super) no_cmake: bool,
    /// C/C++: 데이터의 snapshot.id (예: P4:14679153). 주면 데이터에 snapshot을 적음
    #[arg(long)]
    pub(super) snapshot_id: Option<String>,
    /// C/C++: 데이터의 snapshot.label
    #[arg(long, requires = "snapshot_id")]
    pub(super) snapshot_label: Option<String>,
    /// C/C++: symlink를 실제 경로로 풀지(resolve, 기본) 적힌 대로 둘지(keep)
    #[arg(long, value_parser = ["resolve", "keep"])]
    pub(super) symlinks: Option<String>,
    /// C/C++: 저장소 밖에서 함께 색인할 폴더. "폴더"나 "이름=폴더", 여러 번 줄 수 있음
    #[arg(long)]
    pub(super) include_root: Vec<String>,
    /// C/C++: 컴파일 명령의 경로 앞부분을 바꿈 "from=to", 여러 번 줄 수 있음
    #[arg(long)]
    pub(super) path_map: Vec<String>,
    /// C/C++: 저장소 파일 대신 읽을 파일이 든 폴더 (저장소는 그대로 둠)
    #[arg(long)]
    pub(super) overlay: Option<PathBuf>,
    /// C/C++: clang에 넘길 -resource-dir
    #[arg(long)]
    pub(super) clang_resource_dir: Option<PathBuf>,
    /// Rust, C/C++: LLVM IR 2차 컴파일(mono_ir)을 생략한다 (빠른 색인. 히스토리 빌드에는 못 씀)
    #[arg(long)]
    pub(super) no_ir: bool,
    /// C/C++: 매크로-격리 클러스터 PCH를 활성화해 대규모 C/C++ 콜드 인덱싱을 가속한다
    #[arg(long)]
    pub(super) fast_pch: bool,
    /// C/C++: `#include`를 찾지 못했거나 파싱에 실패한 번역 단위의 결과도 캐시에 저장하고 다시 쓴다. 없던 헤더를 나중에 추가해도 그 결과를 계속 쓰므로, 그때는 이 옵션 없이 빌드할 것
    #[arg(long)]
    pub(super) cache_errors: bool,
    /// C/C++: 색인에 쓸 메모리 상한 (예: 24G, 512MiB). 상한에 가까워지면 파싱 프로세스를 새로 띄우고 동시에 파싱하는 수를 줄인다. Linux에서만 동작함
    #[arg(long, value_name = "SIZE", value_parser = atlas_common::parse_byte_size)]
    pub(super) max_rss: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub(super) enum Lang {
    #[value(aliases = ["rs"])]
    Rust,
    #[value(aliases = ["c", "c++", "cxx"])]
    Cpp,
    #[value(aliases = ["golang"])]
    Go,
    #[value(aliases = ["py"])]
    Python,
    #[value(aliases = ["typescript", "js", "javascript"])]
    Ts,
    #[value(aliases = ["tk"])]
    Tcl,
}

/// The language of the repository in `dir` when `--lang` is not given.
pub(super) fn detect_lang(dir: &Path, compile_commands: bool) -> Lang {
    if dir.join("Cargo.toml").is_file() {
        return Lang::Rust;
    }
    let cpp = compile_commands
        || [
            "compile_commands.json",
            "build/compile_commands.json",
            "CMakeLists.txt",
        ]
        .iter()
        .any(|f| dir.join(f).is_file());
    if cpp {
        return Lang::Cpp;
    }
    if dir.join("go.mod").is_file() || dir.join("go.work").is_file() || has_ext(dir, &["go"]) {
        return Lang::Go;
    }
    if dir.join("pyproject.toml").is_file()
        || dir.join("setup.py").is_file()
        || has_ext(dir, &["py"])
    {
        return Lang::Python;
    }
    if dir.join("tsconfig.json").is_file()
        || dir.join("package.json").is_file()
        || has_ext(dir, &["ts", "tsx", "js", "jsx"])
    {
        return Lang::Ts;
    }
    if has_ext(dir, &["tcl", "tk"]) {
        return Lang::Tcl;
    }
    Lang::Rust
}

fn has_ext(dir: &Path, exts: &[&str]) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|e| {
        let p = e.path();
        p.is_file()
            && p.extension()
                .and_then(|s| s.to_str())
                .is_some_and(|ext| exts.contains(&ext))
    })
}

#[derive(Clone, Copy, ValueEnum)]
pub(super) enum Format {
    Text,
    Json,
}

/// The atlas files of `mcp`: FILE alone, or every `--data NAME=PATH` in the order given.
pub(super) fn mcp_slots(
    file: Option<PathBuf>,
    data: Vec<String>,
) -> anyhow::Result<Vec<mcp::SlotSpec>> {
    match (file, data.is_empty()) {
        (Some(_), false) => anyhow::bail!("FILE과 --data는 함께 쓸 수 없음"),
        (None, true) => anyhow::bail!("FILE 또는 --data NAME=PATH가 필요함"),
        (Some(path), true) => return Ok(vec![mcp::SlotSpec { name: None, path }]),
        (None, false) => {}
    }
    let mut slots: Vec<mcp::SlotSpec> = Vec::new();
    for entry in data {
        let named = entry
            .split_once('=')
            .filter(|(n, p)| !n.is_empty() && !p.is_empty());
        let Some((name, path)) = named else {
            anyhow::bail!("--data는 NAME=PATH 형식이어야 함: {entry}");
        };
        if slots.iter().any(|s| s.name.as_deref() == Some(name)) {
            anyhow::bail!("중복된 스냅샷 이름: {name}");
        }
        slots.push(mcp::SlotSpec {
            name: Some(name.into()),
            path: path.into(),
        });
    }
    Ok(slots)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn max_rss_is_a_size_and_not_for_data() {
        let parse = |more: &[&str]| {
            Cli::try_parse_from(["repo-atlas", "build"].iter().chain(more)).map(|c| c.command)
        };
        let Ok(Command::Build(args)) = parse(&[".", "--max-rss", "24G", "--cache-errors"]) else {
            panic!("a build");
        };
        assert_eq!(args.cpp.max_rss, Some(24 << 30));
        assert!(args.cpp.cache_errors);
        for bad in ["0", "-1G", "4X"] {
            assert!(parse(&[".", "--max-rss", bad]).is_err(), "{bad}");
        }
        let data = ["--data", "a.json", "--statechart", "sc"];
        assert!(parse(&data).is_ok());
        assert!(parse(&[&data[..], &["--max-rss", "1G"]].concat()).is_err());
        assert!(parse(&[&data[..], &["--cache-errors"]].concat()).is_err());
    }
}
