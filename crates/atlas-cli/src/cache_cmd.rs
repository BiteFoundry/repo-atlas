//! `repo-atlas cache`: what is kept on disk between builds.
use crate::format::{Failure, print_summary};
use anyhow::Context;
use atlas_cpp::cache_ops::{
    CacheInspectReport, CacheStatsReport, CacheVerifyReport, cache_stats, inspect_cache,
    verify_cache,
};
use atlas_cpp::{PruneOptions, PruneReport};
use clap::{Args, Subcommand, ValueEnum};
use std::io::Write;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, ValueEnum)]
pub enum CacheOutputFormat {
    #[default]
    Text,
    Json,
}

#[derive(Debug, Args)]
pub struct CacheArgs {
    #[command(subcommand)]
    pub command: CacheCommand,
}

#[derive(Debug, Subcommand)]
pub enum CacheCommand {
    /// C/C++ 파싱 캐시와 그 옆 PCH 폴더(<cache-dir>-pch)에서 더는 읽지 않는 항목을 지운다. 다른 libclang의 항목, 새 버전의 항목, 캐시가 만들지 않은 파일은 남긴다
    Prune {
        /// 캐시 폴더. 기본은 build와 같은 사용자 캐시 폴더
        #[arg(long, value_name = "DIR")]
        cache_dir: Option<PathBuf>,
        /// 지우지 않고 지울 양만 보인다
        #[arg(long)]
        dry_run: bool,
        /// 지금 쓰는 항목과 PCH까지 모두 지운다. 캐시가 만들지 않은 파일이 하나라도 있으면 아무것도 지우지 않는다. 이 캐시를 쓰는 빌드가 없을 때만 쓸 것
        #[arg(long)]
        all: bool,
        /// 출력 형식
        #[arg(long, value_enum, default_value_t = CacheOutputFormat::Text)]
        format: CacheOutputFormat,
    },
    /// READ: C/C++ 파싱 캐시와 PCH 폴더의 파일 수, 크기, 종류를 센다. libclang이 필요 없고 아무것도 쓰지 않는다
    Stats(ReadArgs),
    /// READ: 지금 쓰는 캐시 항목과 PCH 매니페스트를 모두 읽어 깨진 것을 찾는다. 있으면 종료 코드 1, 읽을 수 없으면 2
    Verify {
        #[command(flatten)]
        read: ReadArgs,
        /// 결과 안의 LLVM IR까지 푼다
        #[arg(long)]
        deep: bool,
    },
    /// READ: 같은 옵션의 build가 번역 단위마다 캐시를 쓸 수 있는지, 없으면 왜인지 보인다. 파싱도 CMake configure도 하지 않는다
    Inspect(Box<InspectArgs>),
}

#[derive(Debug, Args)]
pub struct ReadArgs {
    /// 캐시 폴더. 기본은 build와 같은 사용자 캐시 폴더
    #[arg(long, value_name = "DIR")]
    cache_dir: Option<PathBuf>,
    /// 출력 형식
    #[arg(long, value_enum, default_value_t = CacheOutputFormat::Text)]
    format: CacheOutputFormat,
}

#[derive(Debug, Args)]
pub struct InspectArgs {
    /// 저장소 루트 폴더
    dir: PathBuf,
    /// 컴파일 명령 파일 (JSON compilation database)
    #[arg(long, value_name = "CDB")]
    compile_commands: PathBuf,
    #[command(flatten)]
    read: ReadArgs,
    /// 설정 파일. 기본은 폴더 안의 atlas.toml (있으면)
    #[arg(long)]
    config: Option<PathBuf>,
    #[command(flatten)]
    paths: crate::cdb::PathArgs,
    /// clang에 넘길 -resource-dir
    #[arg(long)]
    clang_resource_dir: Option<PathBuf>,
    /// build --cache-errors가 읽는 결과도 쓸 수 있는 것으로 센다
    #[arg(long)]
    cache_errors: bool,
}

pub(crate) fn run(args: CacheArgs, stdout: &mut impl Write) -> Result<(), Failure> {
    match args.command {
        CacheCommand::Prune {
            cache_dir,
            dry_run,
            all,
            format,
        } => {
            let report = atlas_cpp::prune_cache(&PruneOptions {
                cache_dir,
                dry_run,
                all,
            })?;
            print(&report, format, text, stdout)
        }
        CacheCommand::Stats(read) => {
            let report = cache_stats(read.cache_dir.as_deref())?;
            print(&report, read.format, stats_text, stdout)
        }
        CacheCommand::Verify { read, deep } => {
            let report = verify_cache(read.cache_dir.as_deref(), deep)?;
            print(&report, read.format, verify_text, stdout)?;
            match report.corrupt_entries.is_empty() {
                true => Ok(()),
                false => Err(Failure::Data),
            }
        }
        CacheCommand::Inspect(args) => {
            crate::rerun_with_found_libclang()?;
            print(&inspect(&args)?, args.read.format, inspect_text, stdout)
        }
    }
}

fn print<T: serde::Serialize>(
    report: &T,
    format: CacheOutputFormat,
    text: impl Fn(&T) -> String,
    stdout: &mut impl Write,
) -> Result<(), Failure> {
    let summary = match format {
        CacheOutputFormat::Text => text(report),
        CacheOutputFormat::Json => serde_json::to_string(report).context("JSON 직렬화")?,
    };
    print_summary(summary, stdout)
}

fn inspect(args: &InspectArgs) -> anyhow::Result<CacheInspectReport> {
    let config = crate::load_config(&args.dir, args.config.as_deref())?;
    let extra = atlas_cpp::Extra {
        symlinks_keep: args.paths.symlinks.as_deref().map(|s| s == "keep"),
        include_roots: args.paths.include_root.clone(),
        path_map: args.paths.path_map.clone(),
        clang_resource_dir: args.clang_resource_dir.clone(),
        cache_errors: args.cache_errors,
        ..atlas_cpp::Extra::default()
    };
    // the name a build gives the repository without --name
    let dir = std::path::absolute(&args.dir).context("폴더 경로")?;
    let name = (dir.file_name()).map_or_else(|| "repo".into(), |n| n.to_string_lossy());
    inspect_cache(
        &args.dir,
        &args.compile_commands,
        args.read.cache_dir.as_deref(),
        &config,
        &extra,
        &name,
    )
}

fn mib(bytes: u64) -> f64 {
    bytes as f64 / f64::from(1 << 20)
}

fn stats_text(r: &CacheStatsReport) -> String {
    let (e, p) = (&r.entries, &r.pch);
    let mut out = format!(
        "{}: {}파일 {}개 ({:.1} MiB), 목록이 깨진 항목 {}개",
        r.cache_dir.display(),
        if r.exists { "" } else { "폴더 없음, " },
        e.total_files,
        mib(e.total_bytes),
        e.corrupt_files,
    );
    for (kind, k) in &e.by_kind {
        out += &format!("\n  {kind}: {}개 ({:.1} MiB)", k.files, mib(k.bytes));
    }
    for (salt, s) in &e.by_salt {
        let now = if *salt == r.meta.salt16 {
            " (마지막 빌드)"
        } else {
            ""
        };
        out += &format!(
            "\n  salt {salt}{now}: 항목 {}개, 결과 {}개 (오류 {}개), {:.1} MiB (풀면 {:.1} MiB)",
            s.files,
            s.variants,
            s.error_variants,
            mib(s.compressed_payload_bytes),
            mib(s.raw_payload_bytes),
        );
    }
    let m = &p.manifests;
    out + &format!(
        "\nPCH: 파일 {}개 ({:.1} MiB), 매니페스트 {}개 (구 {}개, 깨짐 {}개), .pch {}개 (참조 없음 {}개, {:.1} MiB)",
        p.total_files,
        mib(p.total_bytes),
        m.live,
        m.obsolete,
        m.corrupt,
        p.pch_files,
        p.orphan_pch_files,
        mib(p.orphan_pch_bytes),
    )
}

fn verify_text(r: &CacheVerifyReport) -> String {
    let mut out = format!(
        "{}: {}항목 {}개 (결과 {}개), PCH 매니페스트 {}개 (.pch {}개) 확인, 깨진 것 {}개",
        r.cache_dir.display(),
        if r.exists { "" } else { "폴더 없음, " },
        r.entries,
        r.variants,
        r.manifests,
        r.pch_files,
        r.corrupt_entries.len(),
    );
    for c in &r.corrupt_entries {
        out += &format!("\n  {}: {}", c.path.display(), c.reason);
    }
    out
}

fn inspect_text(r: &CacheInspectReport) -> String {
    let o = &r.cache_overview;
    let mut out = format!(
        "{}: {}번역 단위 {}개 중 적중 {}개 ({:.1}%, {:.1} MiB), 새로 파싱할 것 {}개",
        r.cache_dir.display(),
        if r.exists { "" } else { "폴더 없음, " },
        r.total_units,
        r.hits,
        r.hit_rate_pct,
        mib(r.cached_payload_bytes),
        r.misses,
    );
    for (reason, n) in &r.miss_reasons {
        out += &format!("\n  {reason}: {n}개");
    }
    for s in &r.miss_samples {
        let detail = s.detail.as_ref().map(|d| format!(" ({d})"));
        out += &format!(
            "\n    {}: {}{}",
            s.unit,
            s.reason,
            detail.unwrap_or_default()
        );
    }
    out + &format!(
        "\n캐시 항목: 지금 salt {}, 구 salt {}개, 다른 salt {}개, 구 포맷 {}개, 구 캐시 키 {}개",
        o.active_salt16,
        o.obsolete_salt_files,
        o.other_salt_files,
        o.legacy_format_files,
        o.legacy_key_files,
    )
}

fn text(r: &PruneReport) -> String {
    format!(
        "{}: 파일 {}개 ({:.1} MiB) {} [구 포맷 {}, 구 캐시 키 {}, 구 추출 버전 {}, PCH 폴더 {}]",
        r.cache_dir.display(),
        r.removed_files,
        r.removed_bytes as f64 / f64::from(1 << 20),
        if r.dry_run { "삭제 예정" } else { "삭제" },
        r.legacy_format,
        r.legacy_key,
        r.obsolete_salt,
        r.pch_files,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct Cli {
        #[command(flatten)]
        args: CacheArgs,
    }

    fn output(args: &[&str]) -> Result<String, Failure> {
        let cli = Cli::try_parse_from([&["cache", "prune"], args].concat()).expect("arguments");
        let mut out = Vec::new();
        run(cli.args, &mut out)?;
        Ok(String::from_utf8(out).expect("UTF-8"))
    }

    #[test]
    fn prune_tells_what_it_removes_as_text_and_json() {
        let root = std::env::temp_dir().join(format!("atlas-cache-cmd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("cache");
        let at = dir.to_str().expect("UTF-8");
        let none = output(&["--cache-dir", at]).ok().expect("no folder");
        assert!(none.contains("파일 0개") && !root.exists(), "{none}");

        std::fs::create_dir_all(dir.join("ab")).expect("dir");
        let entry = dir.join("ab").join(format!("{}.r27", "ab".repeat(32)));
        std::fs::write(&entry, "old").expect("write");
        let dry = output(&["--cache-dir", at, "--dry-run"]).ok().expect("dry");
        assert!(
            dry.contains("파일 1개") && dry.contains("삭제 예정"),
            "{dry}"
        );
        assert!(entry.exists());

        let json = output(&["--cache-dir", at, "--format", "json"]);
        let json: serde_json::Value =
            serde_json::from_str(&json.ok().expect("pruned")).expect("JSON");
        assert_eq!(json["removedFiles"], 1);
        assert_eq!(json["removedBytes"], 3);
        assert_eq!(json["legacyFormat"], 1);
        assert_eq!(json["dryRun"], false);
        assert!(!entry.exists());

        std::fs::write(dir.join("notes.txt"), "mine").expect("write");
        match output(&["--cache-dir", at, "--all"]) {
            Err(Failure::Other(e)) => assert!(e.to_string().contains("notes.txt"), "{e}"),
            _ => panic!("a file that is not the cache's"),
        }
        std::fs::remove_dir_all(&root).expect("rm");
    }

    #[test]
    fn verify_prints_its_report_and_fails_for_a_damaged_entry_alone() {
        let root = std::env::temp_dir().join(format!("atlas-cache-verify-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("cache");
        let at = dir.to_str().expect("UTF-8");
        let run_json = |command: &str| {
            let words = ["cache", command, "--cache-dir", at, "--format", "json"];
            let mut out = Vec::new();
            let done = run(
                Cli::try_parse_from(words).expect("arguments").args,
                &mut out,
            );
            (done, serde_json::from_slice::<serde_json::Value>(&out).ok())
        };
        let (done, json) = run_json("verify");
        assert!(done.is_ok() && !root.exists());
        assert_eq!(json.expect("JSON")["corruptEntries"], serde_json::json!([]));

        std::fs::create_dir_all(dir.join("ab")).expect("dir");
        let name = format!("{}-{}.r28", "0".repeat(16), "ab".repeat(32));
        std::fs::write(dir.join("ab").join(name), "x").expect("write");
        let (done, json) = run_json("verify");
        assert!(matches!(done, Err(Failure::Data)));
        assert_eq!(
            json.expect("JSON")["corruptEntries"][0]["reason"],
            "badList"
        );
        let (done, json) = run_json("stats");
        assert!(done.is_ok());
        assert_eq!(json.expect("JSON")["entries"]["corruptFiles"], 1);

        std::fs::remove_dir_all(&dir).expect("rm");
        std::fs::write(&dir, "a file").expect("write");
        assert!(matches!(run_json("verify").0, Err(Failure::Other(_))));
        std::fs::remove_dir_all(&root).expect("rm");
    }
}
