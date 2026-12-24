//! `repo-atlas cdb generate|audit|slice|units` CLI subcommand (B5).
//! Implemented in Wave 3B Track 3B-2.

use crate::Failure;
use crate::args::Format;
use crate::output_guard::{self, StagedSet};
use anyhow::{Context, anyhow};
use atlas_cpp::cdb::{GenerateOptions, audit, compile_dir_marker, generate_from_str};
use atlas_cpp::parse::Scope;
use atlas_cpp::vfs::{PathMap, parse_include_roots};
use atlas_engine::View;
use atlas_model::Atlas;
use atlas_model::binary::ReadSections;
use clap::{Args, Subcommand};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Subcommand)]
pub(crate) enum CdbCommand {
    /// GNU make `-n` 로그(또는 stdin)에서 compile_commands.json을 생성한다
    Generate(GenerateArgs),
    /// 기존 compile_commands.json의 경로·중복·표준·파일 누락을 점검한다
    Audit(AuditArgs),
    /// 커맨드나 함수가 닿는 번역 단위의 항목만 골라 작은 compile_commands.json을 만든다
    Slice(SliceArgs),
    /// 같은 옵션의 build가 파싱할 번역 단위를 JSON 문자열 배열로 출력한다
    Units(UnitsArgs),
}

#[derive(Args)]
pub(crate) struct GenerateArgs {
    /// 저장소 루트 폴더
    pub(crate) dir: PathBuf,
    /// make -n 출력 파일 (`-`이면 stdin)
    #[arg(long)]
    pub(crate) log: PathBuf,
    /// 출력할 compile_commands.json 경로
    #[arg(long)]
    pub(crate) out: PathBuf,
    /// 설정 파일 (기본: <dir>/atlas.toml; `[cpp].path_map` 재사용)
    #[arg(long)]
    pub(crate) config: Option<PathBuf>,
    /// 경로 접두사 치환 (`from=to`, 반복 가능)
    #[arg(long = "path-map")]
    pub(crate) path_map: Vec<String>,
    /// 모든 컴파일 명령 뒤에 추가할 컴파일러 인자 (반복 가능)
    #[arg(long = "arg", allow_hyphen_values = true)]
    pub(crate) extra_args: Vec<String>,
    /// 시작 작업 디렉터리 (기본: 저장소 루트)
    #[arg(long)]
    pub(crate) cwd: Option<PathBuf>,
    /// 첫 번째 캡처 그룹으로 시작 작업 디렉터리 기준 경로를 지정하는 정규식
    #[arg(long = "dir-marker")]
    pub(crate) dir_marker: Option<String>,
}

#[derive(Args)]
pub(crate) struct AuditArgs {
    /// 점검할 compile_commands.json 파일
    pub(crate) file: PathBuf,
    /// 저장소 루트 폴더 (상대 경로·저장소 외 파일 집계용, 선택)
    #[arg(long)]
    pub(crate) dir: Option<PathBuf>,
    /// 경로 접두사 치환 (`from=to`, 반복 가능)
    #[arg(long = "path-map")]
    pub(crate) path_map: Vec<String>,
}

/// How a build turns the paths of the compile commands into atlas paths.
#[derive(Args)]
pub(crate) struct PathArgs {
    /// 심볼릭 링크 처리: resolve(실제 경로) 또는 keep(적힌 경로)
    #[arg(long, value_parser = ["resolve", "keep"])]
    pub(crate) symlinks: Option<String>,
    /// 저장소 밖 헤더 폴더 (`label=path`, 반복 가능)
    #[arg(long = "include-root")]
    pub(crate) include_root: Vec<String>,
    /// 경로 접두사 치환 (`from=to`, 반복 가능)
    #[arg(long = "path-map")]
    pub(crate) path_map: Vec<String>,
}

#[derive(Args)]
pub(crate) struct UnitsArgs {
    /// 저장소 루트 폴더 (`atlas.toml`이 있으면 함께 읽음)
    pub(crate) dir: PathBuf,
    #[arg(long)]
    pub(crate) compile_commands: PathBuf,
    #[command(flatten)]
    pub(crate) paths: PathArgs,
}

#[derive(Args)]
pub(crate) struct SliceArgs {
    /// atlas-data JSON 파일
    pub(crate) atlas: PathBuf,
    /// 커맨드 ID, 커맨드 라벨 또는 함수 ID (반복 가능)
    #[arg(long, required = true, value_name = "ID_OR_LABEL")]
    pub(crate) command: Vec<String>,
    /// 따라갈 호출 단계 수 (기본: 제한 없음, 0은 핸들러만)
    #[arg(long, value_name = "N")]
    pub(crate) depth: Option<u32>,
    /// 전체 compile_commands.json
    #[arg(long)]
    pub(crate) cdb: PathBuf,
    /// 같은 atlas의 `build --report` 파일. 닿은 헤더를 포함하는 번역 단위까지 고른다
    #[arg(long)]
    pub(crate) report: Option<PathBuf>,
    /// 더 넣을 파일 목록. 한 줄에 저장소 기준 경로 하나, `#` 줄은 건너뜀 (반복 가능)
    #[arg(long, value_name = "LIST_FILE")]
    pub(crate) include_files: Vec<PathBuf>,
    /// 저장소 루트 폴더 (기본: 컴파일 명령과 atlas의 경로에서 추론)
    #[arg(long)]
    pub(crate) root: Option<PathBuf>,
    #[command(flatten)]
    pub(crate) paths: PathArgs,
    /// 출력할 compile_commands.json 경로
    #[arg(long)]
    pub(crate) out: PathBuf,
    /// 이미 있는 출력 파일을 덮어쓴다
    #[arg(long)]
    pub(crate) overwrite: bool,
    #[arg(long, default_value = "text")]
    pub(crate) format: Format,
}

pub(crate) fn run(cmd: CdbCommand) -> Result<ExitCode, Failure> {
    match cmd {
        CdbCommand::Generate(args) => Ok(generate(args)?),
        CdbCommand::Audit(args) => Ok(run_audit(&args)?),
        CdbCommand::Slice(args) => slice(&args),
        CdbCommand::Units(args) => {
            let config = crate::load_config(&args.dir, None)?;
            let units = compile_units(&args.dir, &args.compile_commands, &args.paths, &config)?;
            println!("{}", json!(units));
            Ok(ExitCode::SUCCESS)
        }
    }
}

/// The units a build of `dir` with these compile commands and path options parses.
pub(crate) fn compile_units(
    dir: &Path,
    compile_commands: &Path,
    paths: &PathArgs,
    config: &atlas_common::config::Config,
) -> anyhow::Result<Vec<String>> {
    let symlinks = (paths.symlinks.as_deref())
        .or_else(|| config.cpp.as_ref().and_then(|c| c.symlinks.as_deref()));
    atlas_cpp::selected_compile_units(
        dir,
        compile_commands,
        symlinks == Some("keep"),
        &paths.include_root,
        &paths.path_map,
        config,
    )
}

fn run_audit(args: &AuditArgs) -> anyhow::Result<ExitCode> {
    let path_map = PathMap::parse(&args.path_map)?;
    let report = audit(&args.file, args.dir.as_deref(), &path_map)?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(ExitCode::SUCCESS)
}

/// The files of the functions that `name` reaches in at most `depth` calls.
fn reached_files(
    view: &View<'_>,
    name: &str,
    depth: Option<u32>,
    files: &mut BTreeSet<String>,
) -> anyhow::Result<()> {
    let commands = &view.snapshot.commands;
    let mut found: Vec<_> = commands.iter().filter(|c| c.id == name).collect();
    if found.is_empty() {
        found = commands.iter().filter(|c| c.label == name).collect();
    }
    let from_function;
    let reach = match found.as_slice() {
        [c] => view
            .shortest(&c.id)
            .with_context(|| format!("커맨드 {name}의 핸들러 {}가 atlas에 없음", c.root))?,
        [] => {
            let node = (view.graph.node(name))
                .filter(|&n| view.graph.is_function(n))
                .with_context(|| format!("--command {name}: 커맨드도 함수 ID도 없음"))?;
            from_function = view.graph.bfs(node);
            &from_function
        }
        many => {
            let ids: Vec<_> = many.iter().map(|c| c.id.as_str()).collect();
            return Err(anyhow!(
                "--command {name}: 라벨이 같은 커맨드가 {}개. ID로 지정할 것: {}",
                many.len(),
                ids.join(", ")
            ));
        }
    };
    for &n in reach.order() {
        // the start is step 1
        let near = depth.is_none_or(|max| reach.get(n).is_some_and(|s| s.d - 1 <= max));
        if near && let Some(f) = view.snapshot.functions.get(view.graph.id(n)) {
            files.insert(f.file.clone());
            let declared = f.meta.as_ref().and_then(|m| m.decl_site.as_ref());
            files.extend(declared.map(|d| d.file.clone()));
        }
    }
    Ok(())
}

/// The one folder under which every compiled file that ends in an atlas path has that path.
fn infer_root(atlas: &Atlas, files: &[PathBuf]) -> anyhow::Result<PathBuf> {
    let units = atlas.compile_config.iter().flat_map(|c| &c.units);
    let known: HashSet<&str> = units
        .chain(atlas.base.functions.iter().map(|f| &f.file))
        .map(String::as_str)
        .collect();
    let mut common: Option<BTreeSet<String>> = None;
    for file in files {
        let path = file.to_string_lossy().replace('\\', "/");
        let roots: BTreeSet<_> = path
            .match_indices('/')
            .filter(|(i, _)| known.contains(&path[i + 1..]))
            .map(|(i, _)| path[..=i].to_owned())
            .collect();
        if !roots.is_empty() {
            common = Some(match common {
                Some(c) => &c & &roots,
                None => roots,
            });
        }
    }
    let mut roots = common.unwrap_or_default().into_iter();
    match (roots.next(), roots.next()) {
        (Some(root), None) => Ok(root.into()),
        _ => Err(anyhow!(
            "컴파일 명령의 경로에서 저장소 루트를 하나로 정할 수 없음. --root <REPO_ROOT>를 줄 것"
        )),
    }
}

fn slice(a: &SliceArgs) -> Result<ExitCode, Failure> {
    let mut inputs = vec![a.atlas.clone(), a.cdb.clone()];
    inputs.extend(a.report.clone());
    inputs.extend(a.include_files.iter().cloned());
    output_guard::preflight(Some(&a.out), None, None, &inputs, a.overwrite)?;

    let atlas = crate::read_checked_sections(&a.atlas, ReadSections::GRAPH)?;
    let engine = atlas_engine::Engine::new(&atlas).context("policy 정규식")?;
    let view = engine.view(engine.history().len().saturating_sub(1));
    let mut wanted = BTreeSet::new();
    for name in &a.command {
        reached_files(&view, name, a.depth, &mut wanted)?;
    }
    for list in &a.include_files {
        let text = std::fs::read_to_string(list)
            .with_context(|| format!("{} 읽기 실패", list.display()))?;
        for line in text.lines().map(str::trim) {
            if !line.is_empty() && !line.starts_with('#') {
                let path = line.replace('\\', "/");
                wanted.insert(path.strip_prefix("./").unwrap_or(&path).to_owned());
            }
        }
    }

    let mut selected = wanted.clone();
    let mut covered = HashSet::new();
    if let Some(path) = &a.report {
        #[derive(serde::Deserialize)]
        struct Unit {
            unit: String,
            includes: Vec<String>,
        }
        let mut report = crate::read_json(path)?;
        let units: Vec<Unit> = serde_json::from_value(report["unitCoverage"].take())
            .with_context(|| format!("{}: unitCoverage를 읽을 수 없음", path.display()))?;
        for u in units {
            let hits: Vec<_> = (u.includes.into_iter())
                .filter(|h| wanted.contains(h))
                .collect();
            if !hits.is_empty() {
                selected.insert(u.unit);
                covered.extend(hits);
            }
        }
    }

    // the same steps as atlas_cpp::compdb::read
    let bad_cdb = || format!("{} 형식 오류 (JSON compilation database)", a.cdb.display());
    let entries: Vec<Value> =
        serde_json::from_value(crate::read_json(&a.cdb)?).with_context(bad_cdb)?;
    let keep = a.paths.symlinks.as_deref() == Some("keep");
    let path_map = PathMap::parse(&a.paths.path_map).context("--path-map")?;
    let mut scope = Scope {
        symlinks_keep: keep,
        include_roots: parse_include_roots(&a.paths.include_root, keep)?,
        ..Default::default()
    };
    let parent = |p: &Path| scope.normalize(&p.parent().unwrap_or(Path::new("")).join("."));
    let base = parent(&a.cdb);
    let moved = parent(&a.out) != base;
    let mut files = Vec::new();
    for e in &entries {
        let (Some(dir), Some(file)) = (e["directory"].as_str(), e["file"].as_str()) else {
            return Err(anyhow!("{}", bad_cdb()).into());
        };
        let dir = scope.normalize(&base.join(path_map.apply_path(Path::new(dir))));
        files.push(scope.normalize(&dir.join(path_map.apply_path(Path::new(file)))));
    }
    scope.root = match &a.root {
        Some(root) => scope.normalize(root),
        None => scope.normalize(&infer_root(&atlas, &files)?),
    };

    let total = entries.len();
    let mut kept = Vec::new();
    for (mut e, file) in entries.into_iter().zip(&files) {
        let Some(rel) = scope.relative(file).filter(|rel| selected.contains(rel)) else {
            continue;
        };
        covered.insert(rel);
        let dir = e["directory"].as_str().unwrap();
        let relative = !Path::new(dir).has_root() && !atlas_cpp::paths::is_windows(dir);
        if moved && relative {
            let dir = std::path::absolute(base.join(dir)).context("directory")?;
            e["directory"] = json!(dir);
        }
        kept.push(e);
    }
    if kept.is_empty() {
        return Err(anyhow!(
            "고른 파일 {}개를 컴파일하는 명령이 {}에 없음 (저장소 루트 {})",
            selected.len(),
            a.cdb.display(),
            scope.root.display()
        )
        .into());
    }
    let count = kept.len();
    let unmatched: Vec<_> = wanted.iter().filter(|f| !covered.contains(*f)).collect();
    if a.report.is_none() && !unmatched.is_empty() {
        eprintln!(
            "WARN  컴파일 명령이 없는 파일 {}개 (헤더를 포함하는 번역 단위까지 고르려면 --report 사용)",
            unmatched.len()
        );
    }
    let mut staged = StagedSet::default();
    staged.bytes(&a.out, format!("{:#}\n", Value::Array(kept)).as_bytes())?;
    staged.commit()?;
    match a.format {
        Format::Json => println!(
            "{:#}",
            json!({"out": a.out, "entries": count, "totalEntries": total,
                "unmatchedHeaders": unmatched})
        ),
        Format::Text => println!(
            "{}: 컴파일 명령 {total}개 중 {count}개, 명령이 없는 파일 {}개",
            a.out.display(),
            unmatched.len()
        ),
    }
    Ok(ExitCode::SUCCESS)
}

fn generate(args: GenerateArgs) -> anyhow::Result<ExitCode> {
    // atlas.toml's [cpp].path_map, then --path-map
    let config = crate::load_config(&args.dir, args.config.as_deref())?;
    let mut path_map = config.cpp.map(|c| c.path_map).unwrap_or_default();
    path_map.extend(args.path_map);
    let dir_marker = args
        .dir_marker
        .as_deref()
        .map(compile_dir_marker)
        .transpose()?;
    let log = if args.log == Path::new("-") {
        std::io::read_to_string(std::io::stdin()).context("stdin 읽기 실패")?
    } else {
        std::fs::read_to_string(&args.log)
            .with_context(|| format!("{} 읽기 실패", args.log.display()))?
    };
    let root = std::path::absolute(&args.dir).unwrap_or(args.dir);
    let opts = GenerateOptions {
        initial_dir: args.cwd.unwrap_or_else(|| root.clone()),
        dir_marker,
        root,
        path_map: PathMap::parse(&path_map)?,
        extra_args: args.extra_args,
    };
    let (entries, report) = match generate_from_str(&log, &opts) {
        Ok(found) => found,
        // a log without compile commands is the data's failure (exit 1), as in the other commands
        Err(e) => {
            eprintln!("repo-atlas: {e:#}");
            return Ok(ExitCode::from(1));
        }
    };
    if let Some(parent) = args.out.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("{} 만들기 실패", parent.display()))?;
    }
    let json = serde_json::to_string_pretty(&entries)? + "\n";
    std::fs::write(&args.out, json).with_context(|| format!("{} 쓰기 실패", args.out.display()))?;
    for w in &report.warnings {
        eprintln!("WARN  {w}");
    }
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(ExitCode::SUCCESS)
}
