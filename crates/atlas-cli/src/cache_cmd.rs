//! `repo-atlas cache`: what is kept on disk between builds.
use crate::format::{Failure, print_summary};
use anyhow::Context;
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
}

#[allow(dead_code)] // called by `main.rs` once `args.rs` has the command
pub(crate) fn run(args: CacheArgs, stdout: &mut impl Write) -> Result<(), Failure> {
    let CacheCommand::Prune {
        cache_dir,
        dry_run,
        all,
        format,
    } = args.command;
    let report = atlas_cpp::prune_cache(&PruneOptions {
        cache_dir,
        dry_run,
        all,
    })?;
    let summary = match format {
        CacheOutputFormat::Text => text(&report),
        CacheOutputFormat::Json => serde_json::to_string(&report).context("JSON 직렬화")?,
    };
    print_summary(summary, stdout)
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
}
