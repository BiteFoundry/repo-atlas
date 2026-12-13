//! `repo-atlas cdb generate|audit` CLI subcommand (B5).
//! Implemented in Wave 3B Track 3B-2.

use anyhow::Context;
use atlas_cpp::cdb::{GenerateOptions, audit, compile_dir_marker, generate_from_str};
use atlas_cpp::vfs::PathMap;
use clap::{Args, Subcommand};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Subcommand)]
pub(crate) enum CdbCommand {
    /// GNU make `-n` 로그(또는 stdin)에서 compile_commands.json을 생성한다
    Generate(GenerateArgs),
    /// 기존 compile_commands.json의 경로·중복·표준·파일 누락을 점검한다
    Audit(AuditArgs),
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

pub(crate) fn run(cmd: CdbCommand) -> anyhow::Result<ExitCode> {
    match cmd {
        CdbCommand::Generate(args) => generate(args),
        CdbCommand::Audit(args) => {
            let path_map = PathMap::parse(&args.path_map)?;
            let report = audit(&args.file, args.dir.as_deref(), &path_map)?;
            println!("{}", serde_json::to_string_pretty(&report)?);
            Ok(ExitCode::SUCCESS)
        }
    }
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
