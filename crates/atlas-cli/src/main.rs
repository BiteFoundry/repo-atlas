//! repo-atlas: builds atlas data from a Rust workspace or a C/C++ repository, checks it, and packs
//! it with the viewer into one offline HTML file.
#![forbid(unsafe_code)]

mod build;
mod cdb;
mod chart;
mod diff;
mod diff_data;
mod gate;
mod ingest;
mod mcp;
mod merge;
mod mir;
mod scip_cache;
mod update;

use anyhow::Context;
use atlas_model::{Report, validate};
use atlas_pack as pack;
use clap::{Parser, Subcommand, ValueEnum};
use serde_json::Value;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "repo-atlas",
    version,
    about = "Repo Atlas 데이터 만들기, 검사, 오프라인 HTML 패킹"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

// Made once from the command line, so the size of Build (its many path options) costs nothing.
#[allow(clippy::large_enum_variant)]
#[derive(Subcommand)]
enum Command {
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
    /// atlas-data를 stdio MCP 서버로 노출한다 (atlas_search, atlas_trace, atlas_symbol, atlas_graph_diff, atlas_coverage, atlas_impact, atlas_tests_for, atlas_hotspots, atlas_refs, atlas_smells)
    Mcp {
        /// atlas-data JSON 파일. --data와 함께 쓸 수 없음
        file: Option<PathBuf>,
        /// 이름 붙인 atlas-data (여러 번 가능). 도구의 snapshot 인자로 고르고, 첫 번째가 기본값. --report, --delta, --coverage, --metrics는 첫 번째에만 적용
        #[arg(long = "data", value_name = "NAME=PATH")]
        data: Vec<String>,
        /// repo-atlas build --report로 만든 JSON 보고서 파일 (선택)
        #[arg(long)]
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
    },
    /// 테스트 커버리지를 atlas 함수에 맞춰 커버리지 사이드카(repo-atlas-coverage/1)로 쓴다. mcp --coverage가 읽음
    IngestCoverage {
        /// atlas-data JSON 파일
        atlas: PathBuf,
        /// 테스트 하나의 커버리지 파일 (여러 번 쓸 수 있음)
        #[arg(long = "test", value_name = "ID=PATH")]
        tests: Vec<String>,
        /// 커버리지 입력: 일반 JSON이나 llvm-cov JSON 파일, 또는 테스트별 JSON 폴더
        #[arg(long)]
        input: Option<PathBuf>,
        /// 입력 형식: auto, json, llvm-cov
        #[arg(long, default_value = "auto")]
        format: String,
        /// 입력의 경로에서 떼어 내 저장소 기준 경로로 만들 앞부분 (여러 번 쓸 수 있음)
        #[arg(long, value_name = "PREFIX")]
        strip_prefix: Vec<String>,
        /// 쓸 사이드카 파일
        #[arg(short, long)]
        out: PathBuf,
    },
    /// 프로파일(CPU 비율, 샘플 수)을 atlas 함수에 맞춰 지표 사이드카(repo-atlas-metrics/1)로 쓴다. mcp --metrics가 읽음
    IngestProfile {
        /// atlas-data JSON 파일
        atlas: PathBuf,
        /// 프로파일 입력 파일 (JSON, perf report --stdio, folded stacks, dhat-heap.json)
        #[arg(long)]
        input: PathBuf,
        /// 입력 형식: auto, json, perf, folded, dhat
        #[arg(long, default_value = "auto")]
        format: String,
        /// 입력의 경로에서 떼어 내 저장소 기준 경로로 만들 앞부분 (여러 번 쓸 수 있음)
        #[arg(long, value_name = "PREFIX")]
        strip_prefix: Vec<String>,
        /// 이 지표 사이드카에 합쳐 쓴다 (history는 그대로 둠)
        #[arg(long)]
        merge: Option<PathBuf>,
        /// 쓸 사이드카 파일
        #[arg(short, long)]
        out: PathBuf,
    },
    /// 파일 단위 변경 이력(커밋, 줄 수, 작성자, OWNERS)을 지표 사이드카(repo-atlas-metrics/1)로 쓴다. mcp --metrics가 읽음
    IngestHistory {
        /// atlas-data JSON 파일
        atlas: PathBuf,
        /// 이력 입력 파일 (JSON, git log --numstat, p4 filelog)
        #[arg(long)]
        input: PathBuf,
        /// 입력 형식: auto, json, git, p4
        #[arg(long, default_value = "auto")]
        format: String,
        /// 입력의 경로에서 떼어 내 저장소 기준 경로로 만들 앞부분 (여러 번 쓸 수 있음)
        #[arg(long, value_name = "PREFIX")]
        strip_prefix: Vec<String>,
        /// 폴더마다 OWNERS 파일을 찾을 저장소 루트
        #[arg(long)]
        owners_root: Option<PathBuf>,
        /// 이 지표 사이드카에 합쳐 쓴다 (profile은 그대로 둠)
        #[arg(long)]
        merge: Option<PathBuf>,
        /// 쓸 사이드카 파일
        #[arg(short, long)]
        out: PathBuf,
    },
    /// 기준 atlas-data와 지금의 Rust나 C/C++ 작업 트리를 비교해 delta(repo-atlas-delta/1)를 쓴다. mcp --delta가 읽음
    Update(update::UpdateArgs),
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
struct BuildArgs {
    /// cargo workspace 폴더 (cargo check --all-targets가 통과하는 상태)나 C/C++ 저장소 폴더. --data를 쓰면 없음
    #[arg(required_unless_present = "data")]
    dir: Option<PathBuf>,
    /// 언어 (rust/rs, cpp/c/c++/cxx, go/golang, python/py, ts/js/typescript/javascript, tcl/tk). 기본은 저장소의 설정 파일과 소스 확장자로 고름
    #[arg(long, value_enum)]
    lang: Option<Lang>,
    /// C/C++: 컴파일 명령 파일 (JSON compilation database). 없으면 폴더의 compile_commands.json, build/compile_commands.json을 찾고, 그것도 없으면 CMakeLists.txt를 cmake로 configure만 함
    #[arg(long)]
    compile_commands: Option<PathBuf>,
    /// 출력 파일. 기본은 atlas-data.json, --append일 때는 그 파일
    #[arg(long)]
    out: Option<PathBuf>,
    /// 이미 만든 SCIP 색인. 없으면 rust-analyzer scip을 돌린다
    #[arg(long)]
    scip: Option<PathBuf>,
    /// 화면에 보일 저장소 이름. 기본은 폴더 이름
    #[arg(long)]
    name: Option<String>,
    /// 수치 보고서를 JSON으로 함께 쓸 파일
    #[arg(long)]
    report: Option<PathBuf>,
    /// rust-analyzer 명령. 인자를 붙여도 됨: "rustup run 1.99.1 rust-analyzer" (기본: rust-analyzer, 툴체인에 없으면 rustup에서 찾음)
    #[arg(long)]
    rust_analyzer: Option<String>,
    /// 설정 파일. 기본은 폴더 안의 atlas.toml (있으면)
    #[arg(long)]
    config: Option<PathBuf>,
    /// 커밋 범위 A..B: A를 기준 스냅샷으로, B까지 first-parent 커밋마다 다시 색인해 변경분을 만든다
    #[arg(long, conflicts_with = "last")]
    commits: Option<String>,
    /// 마지막 N개 커밋 (HEAD~N..HEAD)
    #[arg(long)]
    last: Option<usize>,
    /// 히스토리가 있는 기존 데이터. 마지막 커밋 뒤 first-parent 커밋만 색인해 이어 붙인다 (CI용)
    #[arg(long, conflicts_with_all = ["commits", "last", "scip"])]
    append: Option<PathBuf>,
    /// --append로 붙일 마지막 커밋. 기본은 HEAD
    #[arg(long, requires = "append")]
    to: Option<String>,
    /// statechart 산출물 폴더 (SPEC.tla, graph.dot, trace.json, report.md). 데이터의 statechart를 이것으로 바꾼다
    #[arg(long)]
    statechart: Option<PathBuf>,
    /// 색인하지 않고 이미 있는 데이터에 --statechart만 넣는다. 출력 기본은 그 파일
    #[arg(long, requires = "statechart", conflicts_with_all = ["dir", "commits", "last", "append", "scip", "to", "config", "name", "features", "all_features", "no_default_features", "cache_dir", "no_cache", "no_code", "shard"])]
    data: Option<PathBuf>,
    /// Rust: 히스토리(--commits, --last, --append)에서 동시에 색인할 커밋 수(기본 1). rust-analyzer 하나가 큰 저장소에서 수 GB를 씀. C/C++: 번역 단위를 동시에 파싱할 프로세스 수(기본은 코어 수, 16까지). C/C++ 히스토리는 커밋을 하나씩 차례로 색인함
    #[arg(long, value_parser = clap::value_parser!(u16).range(1..))]
    jobs: Option<u16>,
    /// 색인할 cargo feature. 쉼표로 나누고 패키지/feature도 됨: --features self-update,uv-dev/render. rust-analyzer와 그것이 빌드 스크립트에 돌리는 cargo check에 넘기고 데이터의 index에 적음. 셋 중 하나라도 주면 atlas.toml의 [index]는 보지 않음
    #[arg(long, value_delimiter = ',')]
    features: Vec<String>,
    /// 모든 feature를 켜고 색인 (cargo --all-features)
    #[arg(long, conflicts_with_all = ["features", "no_default_features"])]
    all_features: bool,
    /// 기본 feature를 끄고 색인 (cargo --no-default-features)
    #[arg(long)]
    no_default_features: bool,
    /// C/C++: 파싱 결과 캐시 폴더. 기본은 임시 폴더의 repo-atlas-cpp-cache. 컴파일 명령과 읽은 파일이 같은 번역 단위는 다시 파싱하지 않는다
    #[arg(long, conflicts_with = "no_cache")]
    cache_dir: Option<PathBuf>,
    /// C/C++: 파싱 결과 캐시를 쓰지 않음
    #[arg(long)]
    no_cache: bool,
    /// 함수 본문 `code`를 제거하고 `signature`·`metrics`·`hash`만 저장한다
    #[arg(long)]
    no_code: bool,
    /// C/C++ 번역 단위 중 `i % N == K` 조각만 `--cache-dir`에 파싱·저장하고 종료한다
    #[arg(long, value_name = "K/N")]
    shard: Option<String>,
    #[command(flatten)]
    cpp: CppArgs,
}

/// `--shard K/N`: `0 <= K < N`.
fn parse_shard(s: &str) -> anyhow::Result<(usize, usize)> {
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
struct CppArgs {
    /// C/C++: 데이터의 snapshot.id (예: P4:14679153). 주면 데이터에 snapshot을 적음
    #[arg(long)]
    snapshot_id: Option<String>,
    /// C/C++: 데이터의 snapshot.label
    #[arg(long, requires = "snapshot_id")]
    snapshot_label: Option<String>,
    /// C/C++: symlink를 실제 경로로 풀지(resolve, 기본) 적힌 대로 둘지(keep)
    #[arg(long, value_parser = ["resolve", "keep"])]
    symlinks: Option<String>,
    /// C/C++: 저장소 밖에서 함께 색인할 폴더. "폴더"나 "이름=폴더", 여러 번 줄 수 있음
    #[arg(long)]
    include_root: Vec<String>,
    /// C/C++: 컴파일 명령의 경로 앞부분을 바꿈 "from=to", 여러 번 줄 수 있음
    #[arg(long)]
    path_map: Vec<String>,
    /// C/C++: 저장소 파일 대신 읽을 파일이 든 폴더 (저장소는 그대로 둠)
    #[arg(long)]
    overlay: Option<PathBuf>,
    /// C/C++: clang에 넘길 -resource-dir
    #[arg(long)]
    clang_resource_dir: Option<PathBuf>,
    /// Rust, C/C++: LLVM IR 2차 컴파일(mono_ir)을 생략한다 (빠른 색인. 히스토리 빌드에는 못 씀)
    #[arg(long)]
    no_ir: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum Lang {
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
fn detect_lang(dir: &Path, compile_commands: bool) -> Lang {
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
enum Format {
    Text,
    Json,
}

/// Exit codes: 0 ok, 1 the data has errors, 2 usage or I/O problem.
pub(crate) enum Failure {
    Data,
    Other(anyhow::Error),
}

impl From<anyhow::Error> for Failure {
    fn from(e: anyhow::Error) -> Self {
        Self::Other(e)
    }
}

pub(crate) fn read_json(path: &Path) -> anyhow::Result<Value> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("{} 읽기 실패", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("{} JSON 형식 오류", path.display()))
}

/// Packs `file` with the embedded viewer into the temporary folder, once per run of `tui`.
fn pack_for_browser(file: &Path) -> anyhow::Result<PathBuf> {
    let data = read_json(file)?;
    let built = pack::pack(&pack::Viewer::embedded(), &data, pack::Encoding::Packed)?;
    let stem = file.file_stem().and_then(|s| s.to_str()).unwrap_or("atlas");
    let out = std::env::temp_dir().join(format!("repo-atlas-{stem}-{}.html", std::process::id()));
    std::fs::write(&out, &built.html).with_context(|| format!("{} 쓰기 실패", out.display()))?;
    Ok(out)
}

/// Opens `page` at `#hash` in the browser. Some systems drop the part after `#` of a file
/// address they hand to the browser, so the browser gets a small page beside it that moves on to
/// the address with the hash; each open gets its own (`n`), so a browser slow to read one still
/// finds the state it was sent. `BROWSER` picks the browser; otherwise the system's opener.
fn open_page(page: &Path, hash: &str, n: u32) -> anyhow::Result<PathBuf> {
    let name = page
        .file_name()
        .and_then(|s| s.to_str())
        .context("파일 이름")?;
    let link = page.with_extension(format!("open{n}.html"));
    let target = serde_json::to_string(&format!("{name}#{hash}")).context("주소")?;
    let html = format!(
        "<!doctype html><meta charset=\"utf-8\"><title>Repo Atlas</title><script>location.replace({target})</script>\n"
    );
    std::fs::write(&link, html).with_context(|| format!("{} 쓰기 실패", link.display()))?;
    let browser = std::env::var("BROWSER").ok().and_then(|b| {
        b.split(':')
            .next()
            .map(|s| s.split_whitespace().map(String::from).collect::<Vec<_>>())
    });
    let mut cmd = match browser.as_deref() {
        Some([prog, args @ ..]) => {
            let mut c = std::process::Command::new(prog);
            c.args(args);
            c
        }
        _ if cfg!(target_os = "macos") => std::process::Command::new("open"),
        _ if cfg!(windows) => {
            let mut c = std::process::Command::new("cmd");
            c.args(["/C", "start", ""]);
            c
        }
        _ => std::process::Command::new("xdg-open"),
    };
    cmd.arg(&link)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .context("브라우저 실행")?;
    Ok(link)
}

/// The data in `path` when it passes validation; errors go to stderr.
fn read_checked(path: &Path) -> Result<atlas_model::Atlas, Failure> {
    let data = read_json(path)?;
    let report = validate(&data);
    if !report.ok() {
        for e in &report.errors {
            eprintln!("ERROR {}  {}", e.code, e.message);
        }
        eprintln!(
            "데이터 오류 {}건. repo-atlas validate로 확인하세요.",
            report.errors.len()
        );
        return Err(Failure::Data);
    }
    Ok(atlas_model::Atlas::from_value(data).context("데이터 읽기")?)
}

/// The text report, line for line what the Node validator printed before it was retired.
fn text_report(r: &Report) -> String {
    let mut s = r
        .stats
        .iter()
        .map(|(k, v)| format!("{k} {v}"))
        .collect::<Vec<_>>()
        .join(", ");
    s.push('\n');
    for w in &r.warnings {
        s.push_str(&format!("WARN  {}  {}\n", w.code, w.message));
    }
    for i in &r.infos {
        s.push_str(&format!("INFO  {}  {}\n", i.code, i.message));
    }
    for e in &r.errors {
        s.push_str(&format!("ERROR {}  {}\n", e.code, e.message));
    }
    if r.errors.is_empty() {
        s.push_str(&format!("PASS (경고 {})\n", r.warnings.len()));
    } else {
        s.push_str(&format!(
            "FAIL (오류 {}, 경고 {})\n",
            r.errors.len(),
            r.warnings.len()
        ));
    }
    s
}

/// JSON with one-space indentation, like `JSON.stringify(v, null, 1)`.
fn json_pretty(r: &Report) -> String {
    let mut buf = Vec::new();
    let mut ser = serde_json::Serializer::with_formatter(
        &mut buf,
        serde_json::ser::PrettyFormatter::with_indent(b" "),
    );
    serde::Serialize::serialize(r, &mut ser).expect("serializing to memory");
    String::from_utf8(buf).expect("serde_json writes UTF-8")
}

fn json_value_pretty(v: &Value) -> String {
    atlas_engine::golden::to_text(v).trim_end().to_string()
}

/// Pretty JSON with one-space indentation up to depth 4 (root -> base -> functions/edges ->
/// record fields), keeping deeper nested structures (`sites`, `meta`, `ctx`) compact on one line
/// so large C++ atlases do not bloat with per-site whitespace.
struct DepthFormatter {
    depth: usize,
    has_value: bool,
}

impl DepthFormatter {
    const MAX_PRETTY_DEPTH: usize = 4;
    fn new() -> Self {
        Self {
            depth: 0,
            has_value: false,
        }
    }
    fn indent<W: Write + ?Sized>(&self, w: &mut W) -> std::io::Result<()> {
        const SPACES: &[u8] = b"    ";
        w.write_all(b"\n")?;
        w.write_all(&SPACES[..self.depth.min(SPACES.len())])
    }
}

impl serde_json::ser::Formatter for DepthFormatter {
    fn begin_array<W: Write + ?Sized>(&mut self, w: &mut W) -> std::io::Result<()> {
        self.depth += 1;
        self.has_value = false;
        w.write_all(b"[")
    }
    fn end_array<W: Write + ?Sized>(&mut self, w: &mut W) -> std::io::Result<()> {
        let was_pretty = self.depth <= Self::MAX_PRETTY_DEPTH;
        self.depth -= 1;
        if was_pretty && self.has_value {
            self.indent(w)?;
        }
        w.write_all(b"]")
    }
    fn begin_array_value<W: Write + ?Sized>(
        &mut self,
        w: &mut W,
        first: bool,
    ) -> std::io::Result<()> {
        if !first {
            w.write_all(b",")?;
        }
        if self.depth <= Self::MAX_PRETTY_DEPTH {
            self.indent(w)?;
        }
        Ok(())
    }
    fn end_array_value<W: Write + ?Sized>(&mut self, _w: &mut W) -> std::io::Result<()> {
        self.has_value = true;
        Ok(())
    }
    fn begin_object<W: Write + ?Sized>(&mut self, w: &mut W) -> std::io::Result<()> {
        self.depth += 1;
        self.has_value = false;
        w.write_all(b"{")
    }
    fn end_object<W: Write + ?Sized>(&mut self, w: &mut W) -> std::io::Result<()> {
        let was_pretty = self.depth <= Self::MAX_PRETTY_DEPTH;
        self.depth -= 1;
        if was_pretty && self.has_value {
            self.indent(w)?;
        }
        w.write_all(b"}")
    }
    fn begin_object_key<W: Write + ?Sized>(
        &mut self,
        w: &mut W,
        first: bool,
    ) -> std::io::Result<()> {
        if !first {
            w.write_all(b",")?;
        }
        if self.depth <= Self::MAX_PRETTY_DEPTH {
            self.indent(w)?;
        }
        Ok(())
    }
    fn begin_object_value<W: Write + ?Sized>(&mut self, w: &mut W) -> std::io::Result<()> {
        w.write_all(if self.depth <= Self::MAX_PRETTY_DEPTH {
            b": "
        } else {
            b":"
        })
    }
    fn end_object_value<W: Write + ?Sized>(&mut self, _w: &mut W) -> std::io::Result<()> {
        self.has_value = true;
        Ok(())
    }
}

fn write_json_value(mut writer: impl Write, value: &Value) -> std::io::Result<()> {
    serde::Serialize::serialize(
        value,
        &mut serde_json::Serializer::with_formatter(&mut writer, DepthFormatter::new()),
    )?;
    writer.write_all(b"\n")?;
    writer.flush()
}

fn write_json_file(out: &Path, data: &Value) -> anyhow::Result<()> {
    std::fs::File::create(out)
        .and_then(|file| write_json_value(std::io::BufWriter::new(file), data))
        .with_context(|| format!("{} 쓰기 실패", out.display()))
}

/// `build --data <파일> --statechart <폴더>`: the chart put into data made before, without indexing.
/// The data must pass validation first; the result is checked again and written to `out` (the
/// same file by default).
fn chart_onto(
    data: &Path,
    dir: &Path,
    out: Option<&Path>,
    report: Option<&Path>,
    stdout: &mut impl Write,
) -> Result<(), Failure> {
    let mut atlas = read_checked(data)?;
    chart::attach(&mut atlas, dir)?;
    let chart_report = chart::report(&atlas)?.context("상태 차트")?;
    let value = serde_json::to_value(&atlas).context("데이터 직렬화")?;
    let checked = validate(&value);
    let out = out.unwrap_or(data);
    std::fs::write(out, json_value_pretty(&value) + "\n")
        .with_context(|| format!("{} 쓰기 실패", out.display()))?;
    if let Some(path) = report {
        let r = serde_json::to_string_pretty(&serde_json::json!({ "statechart": chart_report }))
            .context("보고서 직렬화")?;
        std::fs::write(path, r + "\n").with_context(|| format!("{} 쓰기 실패", path.display()))?;
    }
    let shown = std::path::absolute(out).unwrap_or_else(|_| out.to_path_buf());
    let mut s = format!("{}\n{}", shown.display(), chart::text(&chart_report));
    s.push_str(&text_report(&checked));
    stdout.write_all(s.as_bytes()).context("출력 실패")?;
    if checked.ok() {
        Ok(())
    } else {
        Err(Failure::Data)
    }
}

/// Options of `build` a C/C++ build does not take, by name, when given.
struct NotForCpp {
    given: Vec<&'static str>,
}

/// When libclang does not load from where clang-sys looks but is in a folder
/// `atlas_cpp::libclang::extra_dir` knows (`PATH` and Program Files on Windows, Homebrew on macOS),
/// runs this same command again with `LIBCLANG_PATH` set to it and ends with its exit code: a
/// process cannot set its own environment without unsafe code, and the worker processes inherit
/// it (docs/OS-SUPPORT.md).
fn rerun_with_found_libclang() -> anyhow::Result<()> {
    if atlas_cpp::libclang_available().is_ok() {
        return Ok(());
    }
    let Some(found) = atlas_cpp::libclang::extra_dir() else {
        return Ok(());
    };
    let status = std::process::Command::new(std::env::current_exe().context("실행 파일 경로")?)
        .args(std::env::args_os().skip(1))
        .env("LIBCLANG_PATH", &found)
        .status()
        .with_context(|| format!("LIBCLANG_PATH={}로 다시 실행 실패", found.display()))?;
    std::process::exit(status.code().unwrap_or(2));
}

/// The report, compile, chart, history and cache options of a C/C++ build (C3-1).
struct CppMore<'a> {
    report: Option<&'a Path>,
    compile_commands: Option<PathBuf>,
    jobs: Option<u16>,
    statechart: Option<&'a Path>,
    commits: Option<String>,
    last: Option<usize>,
    /// existing data and `--to`
    append: Option<PathBuf>,
    to: Option<String>,
    cache_dir: Option<PathBuf>,
    no_cache: bool,
    no_code: bool,
    shard: Option<(usize, usize)>,
    cpp: CppArgs,
}

/// One C/C++ snapshot with its Tcl, Python and TS bridges merged in: what `build` writes and
/// `update` compares.
fn cpp_snapshot(
    options: &atlas_cpp::Options,
    extra: &atlas_cpp::Extra,
) -> anyhow::Result<atlas_cpp::Built> {
    let (dir, exclude) = (&options.dir, &options.config.exclude);
    let mut b = atlas_cpp::build_with(options, extra)?;
    let bridge_start = std::time::Instant::now();
    let tcl_test_globs = options
        .config
        .tcl
        .as_ref()
        .map(|t| t.test_globs.clone())
        .unwrap_or_default();
    let ran_bridge = !b.tcl.is_empty() || !b.py.is_empty() || merge::can_bridge_ts(&b.atlas);
    if !b.tcl.is_empty() {
        let tcl = atlas_tcl::build(&atlas_tcl::Options {
            dir: dir.clone(),
            repo: options.repo.clone(),
            commit: options.commit.clone(),
            exclude: exclude.clone(),
            test_globs: tcl_test_globs,
        })?;
        merge::merge_tcl(&mut b, &tcl);
        merge::ensure_cpp_tcl_commands(&mut b, &tcl.export);
    }
    merge::apply_cpp_surfaces(&mut b);
    if !b.py.is_empty() {
        let py = atlas_py::build(&atlas_py::Options {
            dir: dir.clone(),
            repo: options.repo.clone(),
            commit: options.commit.clone(),
            exclude: exclude.clone(),
        })?;
        merge::merge_py(&mut b, py);
    }
    merge::build_and_merge_ts(&mut b.atlas, dir, exclude)?;
    if ran_bridge {
        b.times
            .push(("브리지", bridge_start.elapsed().as_secs_f64()));
    }
    Ok(b)
}

/// `build` of a C/C++ repository (docs/PLAN-cpp.md, BUILD-GUIDE 2.8).
fn build_cpp(
    dir: &Path,
    out: &Path,
    name: Option<String>,
    config: Option<&Path>,
    more: CppMore,
    stdout: &mut impl Write,
) -> Result<(), Failure> {
    rerun_with_found_libclang()?;
    let config = load_config(dir, config)?;
    let name = match name {
        Some(n) => n,
        None => std::path::absolute(dir)
            .context("폴더 경로")?
            .file_name()
            .map_or_else(|| "repo".into(), |n| n.to_string_lossy().into_owned()),
    };
    let commit = head_commit(dir);
    let jobs = more.jobs.map_or_else(
        || std::thread::available_parallelism().map_or(1, |n| n.get().min(16)),
        usize::from,
    );
    let exe = std::env::current_exe().context("실행 파일 경로")?;
    let worker = move || {
        let mut c = std::process::Command::new(&exe);
        c.arg("cpp-worker");
        c
    };
    let options = atlas_cpp::Options {
        dir: dir.to_path_buf(),
        compile_commands: more.compile_commands,
        jobs,
        worker: Some(&worker),
        repo: atlas_model::schema::Repo {
            name,
            badge: None,
            example: None,
            version: None,
            lang: None,
        },
        commit,
        config: &config,
    };
    let cache = if more.no_cache {
        None
    } else {
        atlas_cpp::libclang_available().map_err(|e| anyhow::anyhow!(e))?;
        let d = more
            .cache_dir
            .clone()
            .unwrap_or_else(atlas_cpp::cache::Cache::default_dir);
        Some(atlas_cpp::cache::Cache::open(&d)?)
    };
    let range = match (more.commits, more.last, &more.append) {
        (Some(_), Some(_), _) => {
            return Err(Failure::Other(anyhow::anyhow!(
                "--commits와 --last는 함께 쓸 수 없음"
            )));
        }
        (Some(r), None, None) => Some(atlas_cpp::history::Range::Commits(r)),
        (None, Some(n), None) => Some(atlas_cpp::history::Range::Last(n)),
        (None, None, Some(path)) => {
            let data = read_checked(path)?;
            if !data.repo.lang().is_c_family() {
                return Err(Failure::Other(anyhow::anyhow!(
                    "{}는 Rust 데이터임. C/C++ 데이터에만 이어 붙임",
                    path.display()
                )));
            }
            Some(atlas_cpp::history::Range::Append {
                data: Box::new(data),
                to: more.to.clone(),
            })
        }
        (None, None, None) => None,
        _ => {
            return Err(Failure::Other(anyhow::anyhow!(
                "--append는 --commits, --last와 함께 쓸 수 없음"
            )));
        }
    };
    if range.is_none() && more.to.is_some() {
        return Err(Failure::Other(anyhow::anyhow!(
            "--to는 --append와 함께만 씀"
        )));
    }
    let (mut built, summary) = match range {
        None => {
            let extra = atlas_cpp::Extra {
                cache: cache.as_ref(),
                cmake_build: None,
                snapshot_id: more.cpp.snapshot_id,
                snapshot_label: more.cpp.snapshot_label,
                symlinks_keep: more.cpp.symlinks.map(|s| s == "keep"),
                include_roots: more.cpp.include_root,
                path_map: more.cpp.path_map,
                overlay: more.cpp.overlay,
                clang_resource_dir: more.cpp.clang_resource_dir,
                no_ir: more.cpp.no_ir,
                shard: more.shard,
            };
            if let (Some((k, n)), Some(cache)) = (more.shard, &cache) {
                // only the cache is filled: no data, no bridges, no validation
                let report = atlas_cpp::build_with(&options, &extra)?.report;
                if let Some(path) = more.report {
                    let r = serde_json::to_string_pretty(&report).context("보고서 직렬화")?;
                    std::fs::write(path, r + "\n")
                        .with_context(|| format!("{} 쓰기 실패", path.display()))?;
                }
                writeln!(
                    stdout,
                    "[cpp] shard {k}/{n}: translationUnits={}, cache={}",
                    report.translation_units,
                    cache.dir().display()
                )
                .context("출력 실패")?;
                return Ok(());
            }
            let b = cpp_snapshot(&options, &extra)?;
            let t = atlas_cpp::text(&b);
            (b, t)
        }
        Some(range) => {
            let outcome = atlas_cpp::history::build_history(&atlas_cpp::history::HistoryOptions {
                options,
                range,
                cache: cache.as_ref(),
            })?;
            match outcome {
                atlas_cpp::history::Outcome::Built(h) => {
                    let t = atlas_cpp::history::text(&h);
                    (h.built, t)
                }
                atlas_cpp::history::Outcome::UpToDate { last } => {
                    let from = more.append.context("--append")?;
                    if let Some(sc) = more.statechart {
                        return chart_onto(&from, sc, Some(out), more.report, stdout);
                    }
                    let mut s = format!(
                        "{}: 새 커밋 없음. 마지막 커밋 {last}이 {}와 같아 데이터를 그대로 둠\n",
                        from.display(),
                        more.to.as_deref().unwrap_or("HEAD")
                    );
                    if std::path::absolute(out).context("출력 경로")?
                        != std::path::absolute(&from).context("기존 데이터 경로")?
                    {
                        std::fs::copy(&from, out)
                            .with_context(|| format!("{} 쓰기 실패", out.display()))?;
                        s.push_str(&format!("{}에 그대로 복사함\n", out.display()));
                    }
                    stdout.write_all(s.as_bytes()).context("출력 실패")?;
                    return Ok(());
                }
            }
        }
    };
    if let Some(dir) = more.statechart {
        chart::attach(&mut built.atlas, dir)?;
    }
    if more.no_code {
        build::strip_code(&mut built.atlas);
    }
    let chart_report = chart::report(&built.atlas)?;
    let data = serde_json::to_value(&built.atlas).context("데이터 직렬화")?;
    // 17-2: only the value is written from here, so the data goes before its text is made
    let build_report = built.report;
    drop(built.atlas);
    let checked = validate(&data);
    write_json_file(out, &data)?;
    if let Some(path) = more.report {
        let mut v = serde_json::to_value(&build_report).context("보고서 직렬화")?;
        if let Some(c) = &chart_report {
            v["statechart"] = serde_json::to_value(c).context("보고서 직렬화")?;
        }
        let r = serde_json::to_string_pretty(&v).context("보고서 직렬화")?;
        std::fs::write(path, r + "\n").with_context(|| format!("{} 쓰기 실패", path.display()))?;
    }
    let shown = std::path::absolute(out).unwrap_or_else(|_| out.to_path_buf());
    let mut s = format!("{}\n{summary}", shown.display());
    if let Some(c) = &chart_report {
        s.push_str(&chart::text(c));
    }
    s.push_str(&text_report(&checked));
    stdout.write_all(s.as_bytes()).context("출력 실패")?;
    if checked.ok() {
        Ok(())
    } else {
        Err(Failure::Data)
    }
}

fn load_config(
    dir: &Path,
    config_path: Option<&Path>,
) -> anyhow::Result<atlas_extract::config::Config> {
    let path = match config_path {
        Some(p) => p.to_path_buf(),
        None => dir.join("atlas.toml"),
    };
    if path.exists() {
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("{} 읽기 실패", path.display()))?;
        atlas_extract::config::Config::from_toml(&text).context("설정")
    } else {
        Ok(atlas_extract::config::Config::default())
    }
}

/// The HEAD commit of `dir`, or a stand-in for an uncommitted work tree.
pub(crate) fn head_commit(dir: &Path) -> atlas_model::schema::BaseCommit {
    atlas_extract::git::commit(dir, "HEAD").unwrap_or_else(|_| atlas_model::schema::BaseCommit {
        sha: "worktree".into(),
        title: Some("커밋되지 않은 작업 트리".into()),
        pr: None,
        merged_at: None,
    })
}

/// `build` of a Tcl, TS/JS, Go or Python repository.
fn build_script_lang(
    lang: Lang,
    dir: &Path,
    out: &Path,
    name: Option<String>,
    config_path: Option<&Path>,
    no_code: bool,
    stdout: &mut impl Write,
) -> Result<(), Failure> {
    let config = load_config(dir, config_path)?;
    let (display, language) = match lang {
        Lang::Tcl => ("Tcl", "tcl"),
        Lang::Ts => ("TS/JS", "typescript"),
        Lang::Go => ("Go", "go"),
        _ => ("Python", "python"),
    };
    let name = name
        .or_else(|| config.repo.name.clone())
        .or_else(|| {
            std::path::absolute(dir)
                .ok()
                .and_then(|p| p.file_name().map(|s| s.to_string_lossy().into_owned()))
        })
        .unwrap_or_else(|| language.into());
    let commit = head_commit(dir);
    let repo = atlas_model::schema::Repo {
        name,
        badge: config.repo.badge,
        example: None,
        version: config.repo.version,
        lang: Some(language.into()),
    };
    let (mut atlas, files) = match lang {
        Lang::Tcl => {
            let test_globs = config
                .tcl
                .as_ref()
                .map(|t| t.test_globs.clone())
                .unwrap_or_default();
            let mut built = atlas_tcl::build(&atlas_tcl::Options {
                dir: dir.to_path_buf(),
                repo,
                commit,
                exclude: config.exclude,
                test_globs,
            })?;
            merge::ensure_tcl_commands(&mut built.atlas, &built.export);
            (built.atlas, built.files)
        }
        Lang::Ts => {
            let mut built = atlas_ts::build(&atlas_ts::Options {
                dir: dir.to_path_buf(),
                repo,
                commit,
                exclude: config.exclude,
            })?;
            merge::ensure_ts_commands(&mut built.atlas);
            (built.atlas, built.files)
        }
        Lang::Go => {
            let mut built = atlas_go::build(&atlas_go::Options {
                dir: dir.to_path_buf(),
                repo,
                commit,
                exclude: config.exclude.clone(),
            })?;
            merge::ensure_go_commands(&mut built.atlas);
            merge::build_and_merge_ts(&mut built.atlas, dir, &config.exclude)?;
            (built.atlas, built.files)
        }
        _ => {
            let mut built = atlas_py::build(&atlas_py::Options {
                dir: dir.to_path_buf(),
                repo,
                commit,
                exclude: config.exclude.clone(),
            })?;
            merge::ensure_py_commands(&mut built.atlas);
            merge::build_and_merge_ts(&mut built.atlas, dir, &config.exclude)?;
            (built.atlas, built.files)
        }
    };
    if no_code {
        build::strip_code(&mut atlas);
    }
    let data = serde_json::to_value(&atlas).context("데이터 직렬화")?;
    let checked = validate(&data);
    write_json_file(out, &data)?;
    let shown = std::path::absolute(out).unwrap_or_else(|_| out.to_path_buf());
    let s = format!(
        "{}\n{display} 파일 {files}개, 함수 {}개, 엣지 {}개, 커맨드 {}개\n{}",
        shown.display(),
        atlas.base.functions.len(),
        atlas.base.edges.len(),
        atlas.base.commands.len(),
        text_report(&checked)
    );
    stdout.write_all(s.as_bytes()).context("출력 실패")?;
    if checked.ok() {
        Ok(())
    } else {
        Err(Failure::Data)
    }
}

/// The atlas files of `mcp`: FILE alone, or every `--data NAME=PATH` in the order given.
fn mcp_slots(file: Option<PathBuf>, data: Vec<String>) -> anyhow::Result<Vec<mcp::SlotSpec>> {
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

fn run(cli: Cli) -> Result<ExitCode, Failure> {
    let mut stdout = std::io::stdout().lock();
    let done: Result<(), Failure> = match cli.command {
        Command::Cdb { cmd } => return Ok(cdb::run(cmd)?),
        Command::CppWorker => {
            atlas_cpp::worker_lines(std::io::stdin().lock(), &mut stdout)?;
            Ok(())
        }
        Command::Build(args) => run_build(args, &mut stdout),
        Command::Validate { file, format } => run_validate(&file, format, &mut stdout),
        Command::Diff {
            file,
            base,
            head,
            format,
        } => run_diff(&file, base.as_deref(), head.as_deref(), format, &mut stdout),
        Command::DiffData {
            base,
            head,
            delta,
            format,
            renames,
            expect,
        } => diff_data::run(
            &base,
            head.as_deref(),
            delta.as_deref(),
            format,
            renames.as_deref(),
            expect.is_some(),
            &mut stdout,
        ),
        Command::Tui { file } => run_tui(&file),
        Command::Mcp {
            file,
            data,
            report,
            delta,
            coverage,
            metrics,
        } => mcp::run(
            mcp_slots(file, data)?,
            report.as_deref(),
            delta.as_deref(),
            coverage.as_deref(),
            metrics.as_deref(),
            std::io::stdin().lock(),
            &mut stdout,
        ),
        Command::IngestCoverage {
            atlas,
            tests,
            input,
            format,
            strip_prefix,
            out,
        } => print_summary(
            ingest::run_ingest_coverage(ingest::IngestCoverageArgs {
                atlas,
                tests,
                input,
                format,
                strip_prefix,
                out,
            })?,
            &mut stdout,
        ),
        Command::IngestProfile {
            atlas,
            input,
            format,
            strip_prefix,
            merge,
            out,
        } => print_summary(
            ingest::run_ingest_profile(ingest::IngestProfileArgs {
                atlas,
                input,
                format,
                strip_prefix,
                merge,
                out,
            })?,
            &mut stdout,
        ),
        Command::IngestHistory {
            atlas,
            input,
            format,
            strip_prefix,
            owners_root,
            merge,
            out,
        } => print_summary(
            ingest::run_ingest_history(ingest::IngestHistoryArgs {
                atlas,
                input,
                format,
                strip_prefix,
                owners_root,
                merge,
                out,
            })?,
            &mut stdout,
        ),
        Command::Update(args) => update::run(args, &mut stdout),
        Command::Gate(args) => gate::run(&args, &mut stdout),
        Command::Pack {
            file,
            out,
            encoding,
            template,
        } => run_pack(&file, out, encoding, template.as_deref(), &mut stdout),
    };
    done.map(|()| ExitCode::SUCCESS)
}

/// Writes the summary JSON an `ingest-*` command returns.
fn print_summary(summary: String, stdout: &mut impl Write) -> Result<(), Failure> {
    writeln!(stdout, "{summary}").context("출력 실패")?;
    Ok(())
}

/// `repo-atlas build`: index the repository, write the data and the report, check the data.
fn run_build(args: BuildArgs, stdout: &mut impl Write) -> Result<(), Failure> {
    let BuildArgs {
        dir,
        lang,
        compile_commands,
        out,
        scip,
        name,
        report,
        rust_analyzer,
        config,
        commits,
        last,
        append,
        to,
        statechart,
        data,
        jobs,
        features,
        all_features,
        no_default_features,
        cache_dir,
        no_cache,
        no_code,
        shard,
        cpp,
    } = args;
    if let Some(data) = data {
        let sc = statechart.context("--statechart")?;
        return chart_onto(&data, &sc, out.as_deref(), report.as_deref(), stdout);
    }
    let dir = dir.context("cargo workspace 폴더")?;
    let lang = lang.unwrap_or_else(|| detect_lang(&dir, compile_commands.is_some()));
    let history = commits.is_some() || last.is_some() || append.is_some();
    let shard = shard.as_deref().map(parse_shard).transpose()?;
    if shard.is_some() && (lang != Lang::Cpp || history || no_cache) {
        return Err(Failure::Other(anyhow::anyhow!(
            "--shard는 캐시를 쓰는 히스토리 없는 C/C++ 빌드(--lang cpp)에만 씀: --no-cache, --append, --commits, --last와 함께 쓸 수 없음"
        )));
    }
    // --no-ir is Rust's too; the rest are one C/C++ snapshot's
    let no_ir = cpp.no_ir;
    let cpp_only = cpp
        != CppArgs {
            no_ir,
            ..CppArgs::default()
        };
    if (history && (cpp_only || no_ir))
        || (lang != Lang::Cpp && (cpp_only || (no_ir && lang != Lang::Rust)))
    {
        return Err(Failure::Other(anyhow::anyhow!(
            "--snapshot-id, --snapshot-label, --symlinks, --include-root, --path-map, --overlay, --clang-resource-dir는 히스토리 없는 C/C++ 빌드(--lang cpp)에만, --no-ir는 히스토리 없는 Rust나 C/C++ 빌드에만 씀"
        )));
    }
    if lang == Lang::Cpp {
        let not = NotForCpp {
            given: [
                ("--scip", scip.is_some()),
                ("--features", !features.is_empty()),
                ("--all-features", all_features),
                ("--no-default-features", no_default_features),
                ("--rust-analyzer", rust_analyzer.is_some()),
            ]
            .into_iter()
            .filter_map(|(n, g)| g.then_some(n))
            .collect(),
        };
        if !not.given.is_empty() {
            return Err(Failure::Other(anyhow::anyhow!(
                "C/C++ 빌드는 {}를 받지 않음",
                not.given.join(", ")
            )));
        }
        let out = out
            .or_else(|| append.clone())
            .unwrap_or_else(|| PathBuf::from("atlas-data.json"));
        return build_cpp(
            &dir,
            &out,
            name,
            config.as_deref(),
            CppMore {
                report: report.as_deref(),
                compile_commands,
                jobs,
                statechart: statechart.as_deref(),
                commits,
                last,
                append,
                to,
                cache_dir,
                no_cache,
                no_code,
                shard,
                cpp,
            },
            stdout,
        );
    }
    if matches!(lang, Lang::Python | Lang::Ts | Lang::Go | Lang::Tcl)
        && (last.is_some() || commits.is_some() || append.is_some())
    {
        return Err(Failure::Other(anyhow::anyhow!(
            "--last, --commits, --append는 Rust와 C/C++ 빌드에서만 지원함"
        )));
    }
    if matches!(lang, Lang::Python | Lang::Ts | Lang::Go | Lang::Tcl) {
        let out = out.unwrap_or_else(|| PathBuf::from("atlas-data.json"));
        return build_script_lang(lang, &dir, &out, name, config.as_deref(), no_code, stdout);
    }
    if compile_commands.is_some() {
        return Err(Failure::Other(anyhow::anyhow!(
            "--compile-commands는 C/C++ 빌드(--lang cpp)에만 씀"
        )));
    }
    if cache_dir.is_some() || no_cache {
        return Err(Failure::Other(anyhow::anyhow!(
            "--cache-dir, --no-cache는 C/C++ 빌드(--lang cpp)에만 씀"
        )));
    }
    let out = out
        .or_else(|| append.clone())
        .unwrap_or_else(|| PathBuf::from("atlas-data.json"));
    let outcome = build::run(&build::Options {
        dir,
        scip,
        name,
        rust_analyzer,
        config,
        commits,
        last,
        append: append.clone(),
        to: to.clone(),
        jobs: usize::from(jobs.unwrap_or(1)),
        features: (!features.is_empty() || all_features || no_default_features)
            .then(|| build::Features::new(&features, all_features, no_default_features)),
        no_ir,
    })?;
    let mut built = match outcome {
        build::Outcome::Built(b) => b,
        build::Outcome::UpToDate { last } if statechart.is_none() => {
            let from = append.context("--append")?;
            let mut s = format!(
                "{}: 새 커밋 없음. 마지막 커밋 {last}이 {}와 같아 데이터를 그대로 둠\n",
                from.display(),
                to.as_deref().unwrap_or("HEAD")
            );
            if std::path::absolute(&out).context("출력 경로")?
                != std::path::absolute(&from).context("기존 데이터 경로")?
            {
                std::fs::copy(&from, &out)
                    .with_context(|| format!("{} 쓰기 실패", out.display()))?;
                s.push_str(&format!("{}에 그대로 복사함\n", out.display()));
            }
            stdout.write_all(s.as_bytes()).context("출력 실패")?;
            return Ok(());
        }
        build::Outcome::UpToDate { .. } => {
            // nothing new to add, but a new chart for the data as it is
            let from = append.context("--append")?;
            let sc = statechart.as_deref().context("--statechart")?;
            return chart_onto(&from, sc, Some(&out), report.as_deref(), stdout);
        }
    };
    if let Some(dir) = &statechart {
        chart::attach(&mut built.atlas, dir)?;
    }
    if no_code {
        build::strip_code(&mut built.atlas);
    }
    let chart_report = chart::report(&built.atlas)?;
    let data = serde_json::to_value(&built.atlas).context("데이터 직렬화")?;
    let checked = validate(&data);
    write_json_file(&out, &data)?;
    if let Some(path) = report {
        let r = match (&chart_report, &built.atlas.index, &built.rust_analyzer) {
            (None, None, None) => serde_json::to_string_pretty(&built.report),
            (chart, index, ra) => {
                let mut v = serde_json::to_value(&built.report).context("보고서 직렬화")?;
                if let Some(r) = ra {
                    v["rustAnalyzer"] = serde_json::to_value(r).context("보고서 직렬화")?;
                }
                if let Some(i) = index {
                    v["index"] = serde_json::to_value(i).context("보고서 직렬화")?;
                }
                if let Some(c) = chart {
                    v["statechart"] = serde_json::to_value(c).context("보고서 직렬화")?;
                }
                serde_json::to_string_pretty(&v)
            }
        }
        .context("보고서 직렬화")?;
        std::fs::write(&path, r + "\n").with_context(|| format!("{} 쓰기 실패", path.display()))?;
    }
    let shown = std::path::absolute(&out).unwrap_or(out);
    let mut s = format!("{}\n{}", shown.display(), build::text(&built));
    if let Some(c) = &chart_report {
        s.push_str(&chart::text(c));
    }
    s.push_str(&text_report(&checked));
    stdout.write_all(s.as_bytes()).context("출력 실패")?;
    if checked.ok() {
        Ok(())
    } else {
        Err(Failure::Data)
    }
}

/// `repo-atlas validate`: check a data file; exit 1 when it has errors.
fn run_validate(file: &Path, format: Format, stdout: &mut impl Write) -> Result<(), Failure> {
    let data = read_json(file)?;
    let report = validate(&data);
    let text = match format {
        Format::Text => text_report(&report),
        Format::Json => json_pretty(&report) + "\n",
    };
    stdout.write_all(text.as_bytes()).context("출력 실패")?;
    if report.ok() {
        Ok(())
    } else {
        Err(Failure::Data)
    }
}

/// `repo-atlas diff`: what changed between two commits of the data.
fn run_diff(
    file: &Path,
    base: Option<&str>,
    head: Option<&str>,
    format: Format,
    stdout: &mut impl Write,
) -> Result<(), Failure> {
    let atlas = read_checked(file)?;
    let engine = atlas_engine::Engine::new(&atlas).context("policy 정규식")?;
    let (d, b, h) = diff::run(&engine, base, head)?;
    let text = match format {
        Format::Text => diff::text(&engine, &d, &b, &h),
        Format::Json => json_value_pretty(&diff::json(&d, atlas.repo.lang())) + "\n",
    };
    stdout.write_all(text.as_bytes()).context("출력 실패")?;
    Ok(())
}

/// `repo-atlas tui`: the terminal viewer; links open the packed page in the browser.
fn run_tui(file: &Path) -> Result<(), Failure> {
    let atlas = read_checked(file)?;
    let mut page: Option<PathBuf> = None;
    let mut opened = 0;
    let mut open = |hash: &str| -> Result<String, String> {
        let p = match &page {
            Some(p) => p.clone(),
            None => {
                let p = pack_for_browser(file).map_err(|e| format!("{e:#}"))?;
                page = Some(p.clone());
                p
            }
        };
        opened += 1;
        let link = open_page(&p, hash, opened).map_err(|e| format!("{e:#}"))?;
        Ok(format!("브라우저로 엶: {}", link.display()))
    };
    atlas_tui::run(&atlas, &mut open).context("터미널")?;
    Ok(())
}

/// `repo-atlas pack`: the checked data with the viewer in one HTML file.
fn run_pack(
    file: &Path,
    out: PathBuf,
    encoding: pack::Encoding,
    template: Option<&Path>,
    stdout: &mut impl Write,
) -> Result<(), Failure> {
    let data = read_json(file)?;
    // the records are read while the data is validated; only valid data is packed, and the JSON
    // goes before packing
    let (report, prepared) = std::thread::scope(|s| {
        let prepared = s.spawn(|| pack::prepare(&data, encoding));
        let report = validate(&data);
        (report, prepared.join().expect("reading the data"))
    });
    drop(data);
    for w in &report.warnings {
        writeln!(stdout, "WARN  {}  {}", w.code, w.message).context("출력 실패")?;
    }
    if !report.ok() {
        for e in &report.errors {
            eprintln!("ERROR {}  {}", e.code, e.message);
        }
        eprintln!(
            "데이터 오류 {}건. repo-atlas validate로 확인하세요.",
            report.errors.len()
        );
        return Err(Failure::Data);
    }
    let viewer = match template {
        Some(t) => pack::Viewer::from_file(t)?,
        None => pack::Viewer::embedded(),
    };
    let built = pack::pack_prepared(&viewer, prepared?)?;
    std::fs::write(&out, &built.html).with_context(|| format!("{} 쓰기 실패", out.display()))?;
    let shown = std::path::absolute(&out).unwrap_or(out);
    writeln!(stdout, "{}  {}", shown.display(), built.summary(encoding)).context("출력 실패")?;
    Ok(())
}

fn main() -> ExitCode {
    if let Some(status) = mir::wrapper_entry() {
        return status;
    }
    match run(Cli::parse()) {
        Ok(code) => code,
        Err(Failure::Data) => ExitCode::from(1),
        Err(Failure::Other(e)) => {
            eprintln!("repo-atlas: {e:#}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streaming_value_matches_golden_bytes_and_compacts_deep_nesting() {
        let shallow = serde_json::json!({"z": ["\n\"\\한글", {}], "a": []});
        let mut bytes = Vec::new();
        write_json_value(&mut bytes, &shallow).unwrap();
        assert_eq!(bytes, (json_value_pretty(&shallow) + "\n").as_bytes());

        let deep = serde_json::json!({
            "base": {
                "edges": [
                    {"from": "a", "to": "b", "sites": [{"line": 10, "col": 2}]}
                ]
            }
        });
        let mut deep_bytes = Vec::new();
        write_json_value(&mut deep_bytes, &deep).unwrap();
        let text = String::from_utf8(deep_bytes).unwrap();
        assert!(
            text.contains("\"sites\": [{\"line\":10,\"col\":2}]"),
            "{text}"
        );
        assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), deep);
    }

    #[test]
    fn language_aliases_select_the_expected_extractor() {
        for (alias, expected) in [
            ("rs", Lang::Rust),
            ("c", Lang::Cpp),
            ("c++", Lang::Cpp),
            ("cxx", Lang::Cpp),
            ("go", Lang::Go),
            ("golang", Lang::Go),
            ("py", Lang::Python),
            ("tk", Lang::Tcl),
            ("ts", Lang::Ts),
            ("typescript", Lang::Ts),
            ("js", Lang::Ts),
            ("javascript", Lang::Ts),
        ] {
            let cli = Cli::try_parse_from(["repo-atlas", "build", ".", "--lang", alias]).unwrap();
            assert!(
                matches!(cli.command, Command::Build(args) if args.lang == Some(expected)),
                "{alias}"
            );
        }
    }

    #[test]
    fn detect_typescript_preserves_backend_priority() {
        let dir = std::env::temp_dir().join(format!("atlas-detect-ts-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let markers = ["tsconfig.json", "package.json", "app.ts", "app.js"];
        for name in markers {
            let file = dir.join(name);
            std::fs::write(&file, "").unwrap();
            assert_eq!(detect_lang(&dir, false), Lang::Ts, "{name}");
            std::fs::remove_file(file).unwrap();
        }
        let priority = [
            ("script.tcl", Lang::Tcl),
            ("app.ts", Lang::Ts),
            ("pyproject.toml", Lang::Python),
            ("go.mod", Lang::Go),
            ("CMakeLists.txt", Lang::Cpp),
            ("Cargo.toml", Lang::Rust),
        ];
        for (name, expected) in priority {
            std::fs::write(dir.join(name), "").unwrap();
            assert_eq!(detect_lang(&dir, false), expected);
        }
        for (name, _) in priority {
            std::fs::remove_file(dir.join(name)).unwrap();
        }
        std::fs::remove_dir(dir).unwrap();
    }
}
