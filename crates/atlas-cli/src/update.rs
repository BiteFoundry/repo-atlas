//! `repo-atlas update`: a warm full Rust or C/C++ build of the working tree, written as the
//! `repo-atlas-delta/1` patch against a base atlas. `repo-atlas mcp --delta` applies it.

use crate::Failure;
use anyhow::Context;
use atlas_model::Atlas;
use std::collections::HashSet;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

#[derive(clap::Args)]
pub(crate) struct UpdateArgs {
    /// 기준 atlas-data JSON 파일 (mcp가 읽는 그 파일)
    base: PathBuf,
    /// 지금의 저장소 폴더 (Rust나 C/C++. 기준 데이터의 언어를 따름)
    repo: PathBuf,
    /// delta를 쓸 파일
    #[arg(long)]
    out: PathBuf,
    /// C/C++: 컴파일 명령 파일. build와 같음
    #[arg(long)]
    compile_commands: Option<PathBuf>,
    /// C/C++: 파싱 결과 캐시 폴더. 기본은 build와 같은 임시 폴더의 캐시
    #[arg(long)]
    cache_dir: Option<PathBuf>,
    /// 바꾼 파일 목록(한 줄에 하나, #은 주석), -면 표준 입력. 색인에 없는 파일을 경고함
    #[arg(long)]
    changed_files: Option<PathBuf>,
    /// 변경 파일 목록 (JSON 문자열 배열, -면 표준 입력)
    #[arg(long, conflicts_with = "changed_files")]
    changed_files_json: Option<PathBuf>,
    /// C/C++: 번역 단위와 헤더 의존성을 포함한 빌드 보고서
    #[arg(long)]
    report: Option<PathBuf>,
    /// C/C++: Git 호출 생략
    #[arg(long)]
    no_git: bool,
    /// C/C++: CMake configure 생략
    #[arg(long)]
    no_cmake: bool,
    /// delta에 적을 이름 (MCP 답의 snapshot.overlay.label)
    #[arg(long)]
    label: Option<String>,
    /// C/C++: 번역 단위를 동시에 파싱할 프로세스 수
    #[arg(long, value_parser = clap::value_parser!(u16).range(1..))]
    jobs: Option<u16>,
    /// 설정 파일. 기본은 폴더 안의 atlas.toml
    #[arg(long)]
    config: Option<PathBuf>,
    /// C/C++: symlink를 실제 경로로 풀지(resolve, 기본) 적힌 대로 둘지(keep)
    #[arg(long, value_parser = ["resolve", "keep"])]
    symlinks: Option<String>,
    /// C/C++: 저장소 밖에서 함께 색인할 폴더. "폴더"나 "이름=폴더"
    #[arg(long)]
    include_root: Vec<String>,
    /// C/C++: 컴파일 명령의 경로 앞부분을 바꿈 "from=to"
    #[arg(long)]
    path_map: Vec<String>,
    /// C/C++: 저장소 파일 대신 읽을 파일이 든 폴더
    #[arg(long)]
    overlay: Option<PathBuf>,
    /// C/C++: clang에 넘길 -resource-dir
    #[arg(long)]
    clang_resource_dir: Option<PathBuf>,
    /// LLVM IR 2차 컴파일(mono_ir)을 생략한다. 기준 데이터를 만든 build와 같은 값으로 줄 것
    /// (IR이 있고 없음에 따라 간접 호출의 엣지가 달라져 그 차이가 delta에 들어감)
    #[arg(long)]
    no_ir: bool,
    /// C/C++: 매크로-격리 클러스터 PCH를 활성화해 대규모 C/C++ 콜드 인덱싱을 가속한다
    #[arg(long)]
    fast_pch: bool,
}

pub(crate) fn run(mut a: UpdateArgs, stdout: &mut impl Write) -> Result<(), Failure> {
    let start = std::time::Instant::now();
    let (base, mut head, cache) = base_and_head(&mut a)?;
    if let Some(list) = a.changed_files.as_ref().or(a.changed_files_json.as_ref()) {
        check_changed_files(list, &head, a.changed_files_json.is_some())?;
    }
    if base.no_code == Some(true) {
        // compared as the base was stored, so an unchanged function is not a change
        crate::build::strip_code(&mut head);
    }
    let delta = atlas_engine::compute_delta(&base, &head, a.label);
    write_atomic(&a.out, &delta)?;
    let shown = std::path::absolute(&a.out).unwrap_or(a.out);
    let mut s = format!("{}\n", shown.display());
    if let Some(c) = &cache {
        s.push_str(&format!("캐시: 적중 {}, 파싱 {}\n", c.hits, c.parsed));
    }
    s.push_str(&format!(
        "functionsChanged {}, functionsRemoved {}, edgeSourcesChanged {}\n{:.1}초\n",
        delta.functions.len(),
        delta.removed.len(),
        delta.edges.len(),
        start.elapsed().as_secs_f64()
    ));
    stdout.write_all(s.as_bytes()).context("출력 실패")?;
    Ok(())
}

/// The base and the working tree indexed the way the base was, with what the C/C++ parse cache
/// did.
fn base_and_head(
    a: &mut UpdateArgs,
) -> Result<(Atlas, Atlas, Option<atlas_cpp::cache::Stats>), Failure> {
    let repo = base_repo(&a.base)?;
    let lang = repo.lang();
    if lang == atlas_model::schema::Lang::Rust {
        if a.no_git || a.no_cmake || a.report.is_some() {
            return Err(Failure::Other(anyhow::anyhow!(
                "--no-git, --no-cmake, --report는 C/C++ update 전용"
            )));
        }
        let base = crate::read_checked(&a.base)?;
        let head =
            crate::build::rust_snapshot_for_update(&a.repo, &base, a.config.as_deref(), a.no_ir)?;
        Ok((base, head, None))
    } else if lang.is_c_family() {
        crate::rerun_with_found_libclang()?;
        let built = cpp_head(a, &repo)?;
        // read after the parse, so that the base and the parse do not hold memory at once
        let base = crate::read_checked(&a.base)?;
        if let Some(report) = &a.report {
            write_atomic(report, &built.report)?;
        }
        Ok((base, built.atlas, built.report.cache))
    } else {
        Err(Failure::Other(anyhow::anyhow!(
            "update는 Rust와 C/C++ 데이터만 지원합니다"
        )))
    }
}

/// The base data's `repo`, without reading the rest into memory: its language decides whether
/// this command runs again with libclang found before the whole base is loaded. The fields before
/// it are skipped, and the read stops at it.
fn base_repo(path: &Path) -> anyhow::Result<atlas_model::schema::Repo> {
    use serde::de::{self, Deserializer, IgnoredAny, MapAccess, Visitor};
    /// What stops the read once `repo` is in its slot: an `Ok` would have serde_json read on to
    /// the end and check it.
    const FOUND: &str = "repo found";
    struct RepoOnly<'s>(&'s mut Option<atlas_model::schema::Repo>);
    impl<'de> Visitor<'de> for RepoOnly<'_> {
        type Value = ();

        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("atlas-data")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
            while let Some(key) = map.next_key::<String>()? {
                if key == "repo" {
                    *self.0 = Some(map.next_value()?);
                    return Err(de::Error::custom(FOUND));
                }
                map.next_value::<IgnoredAny>()?;
            }
            Ok(())
        }
    }
    let file =
        std::fs::File::open(path).with_context(|| format!("{} 읽기 실패", path.display()))?;
    let mut slot = None;
    let reader = std::io::BufReader::with_capacity(256 * 1024, file);
    let read = serde_json::Deserializer::from_reader(reader).deserialize_map(RepoOnly(&mut slot));
    match slot {
        Some(repo) => Ok(repo),
        None => {
            let err = read
                .err()
                .unwrap_or_else(|| de::Error::missing_field("repo"));
            Err(err).with_context(|| format!("{} JSON 형식 오류", path.display()))
        }
    }
}

fn changed_paths(text: &str, json: bool) -> anyhow::Result<Vec<String>> {
    if json {
        return Ok(serde_json::from_str(text)?);
    }
    Ok(text
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.starts_with('#'))
        .map(str::to_owned)
        .collect())
}

fn check_changed_files(list: &Path, head: &atlas_model::Atlas, json: bool) -> anyhow::Result<()> {
    let text = if list.as_os_str() == "-" {
        let mut s = String::new();
        std::io::stdin()
            .read_to_string(&mut s)
            .context("표준 입력 읽기 실패")?;
        s
    } else {
        std::fs::read_to_string(list).with_context(|| format!("{} 읽기 실패", list.display()))?
    };
    let functions = &head.base.functions;
    let indexed: HashSet<&str> = functions.iter().map(|f| f.file.as_str()).collect();
    for line in changed_paths(&text, json)? {
        let file = line.replace('\\', "/");
        let file = file.strip_prefix("./").unwrap_or(&file);
        if !indexed.contains(file) {
            eprintln!(
                "WARN  {file}: 색인된 함수가 없는 파일. 이 파일의 변경은 delta에 들어가지 않음"
            );
        }
    }
    Ok(())
}

/// The C/C++ working tree as one snapshot, through the parse cache.
fn cpp_head(
    a: &mut UpdateArgs,
    base: &atlas_model::schema::Repo,
) -> anyhow::Result<atlas_cpp::Built> {
    let config = crate::load_config(&a.repo, a.config.as_deref())?;
    let worker = crate::cpp_build::spawn_worker()?;
    let cache = atlas_cpp::cache::Cache::open(
        &(a.cache_dir.take()).unwrap_or_else(atlas_cpp::cache::Cache::default_dir),
    )?;
    crate::cpp_snapshot(
        &atlas_cpp::Options {
            dir: a.repo.clone(),
            compile_commands: a.compile_commands.take(),
            jobs: a.jobs.map_or_else(
                || std::thread::available_parallelism().map_or(1, |n| n.get().min(16)),
                usize::from,
            ),
            worker: Some(&worker),
            repo: atlas_model::schema::Repo {
                name: base.name.clone(),
                badge: None,
                example: None,
                version: None,
                lang: None,
                library: base.library,
            },
            commit: crate::run_build::head_commit_if(&a.repo, a.no_git),
            config: &config,
        },
        &atlas_cpp::Extra {
            no_git: a.no_git,
            no_cmake: a.no_cmake,
            collect_coverage: a.report.is_some(),
            cache: Some(&cache),
            cmake_build: None,
            snapshot_id: None,
            snapshot_label: None,
            symlinks_keep: a.symlinks.as_deref().map(|s| s == "keep"),
            include_roots: std::mem::take(&mut a.include_root),
            path_map: std::mem::take(&mut a.path_map),
            overlay: a.overlay.take(),
            clang_resource_dir: a.clang_resource_dir.take(),
            no_ir: a.no_ir,
            fast_pch: a.fast_pch || config.cpp.as_ref().is_some_and(|c| c.fast_pch),
            shard: None,
            shard_by: atlas_cpp::ShardBy::Mod,
            pch_warm: false,
        },
    )
}

/// Writes `value` as JSON beside `out` as it is serialized, and renames over it, so a reader
/// (`mcp --delta`) never sees half a file.
fn write_atomic(out: &Path, value: &impl serde::Serialize) -> anyhow::Result<()> {
    let mut tmp = out.as_os_str().to_owned();
    tmp.push(format!(".tmp.{}", std::process::id()));
    let tmp = PathBuf::from(tmp);
    std::fs::File::create(&tmp)
        .and_then(|file| {
            let mut w = std::io::BufWriter::with_capacity(128 * 1024, file);
            serde_json::to_writer(&mut w, value)?;
            w.flush()
        })
        .and_then(|()| {
            // a destination some reader holds open cannot be replaced on Windows: remove, retry
            std::fs::rename(&tmp, out).or_else(|_| {
                std::fs::remove_file(out)?;
                std::fs::rename(&tmp, out)
            })
        })
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })
        .with_context(|| format!("{} 쓰기 실패", out.display()))
}

#[cfg(test)]
mod tests {
    #[test]
    fn changed_paths_preserve_json_names() {
        assert_eq!(
            super::changed_paths(r##"["#a.cc"," b.cc"]"##, true).unwrap(),
            ["#a.cc", " b.cc"]
        );
        assert_eq!(
            super::changed_paths("#a.cc\n b.cc\n[dir]/c.cc", false).unwrap(),
            ["b.cc", "[dir]/c.cc"]
        );
        assert_eq!(
            crate::run_build::head_commit_if(std::path::Path::new("."), true).sha,
            "worktree"
        );
    }

    /// `repo` is found wherever it is among the fields, the read stopping there; data without it,
    /// or not JSON before it, is an error.
    #[test]
    fn the_base_repo_is_read_alone_and_the_delta_written_whole() {
        let dir = std::env::temp_dir().join(format!("atlas-update-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("base.json");
        let repo = serde_json::json!({"name": "r", "library": false, "lang": "cpp"});
        for text in [
            serde_json::json!({"repo": repo, "base": {"functions": []}}).to_string(),
            format!(r#"{{"skip":{{"a":[1,"}}"]}},"repo":{repo}, then not json"#),
        ] {
            std::fs::write(&file, text).unwrap();
            let got = super::base_repo(&file).unwrap();
            assert_eq!(serde_json::to_value(got).unwrap()["name"], "r");
        }
        for text in [r#"{"base":{}}"#, r#"{"base":nope,"repo":{}}"#] {
            std::fs::write(&file, text).unwrap();
            let err = format!("{:#}", super::base_repo(&file).unwrap_err());
            assert!(err.contains("JSON 형식 오류"), "{err}");
        }
        // over a file there, nothing left beside it
        let out = dir.join("delta.json");
        std::fs::write(&out, "old").unwrap();
        super::write_atomic(&out, &repo).unwrap();
        assert_eq!(std::fs::read_to_string(&out).unwrap(), repo.to_string());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_inherits_no_code_from_base() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../fixtures/strata/atlas-data.json"
        );
        let head = crate::read_checked(std::path::Path::new(path))
            .ok()
            .unwrap();
        let mut base = head.clone();
        crate::build::strip_code(&mut base);
        assert!(
            !atlas_engine::compute_delta(&base, &head, None)
                .functions
                .is_empty()
        );
        let mut head = head;
        crate::build::strip_code(&mut head);
        let delta = atlas_engine::compute_delta(&base, &head, None);
        assert!(delta.functions.is_empty() && delta.removed.is_empty() && delta.edges.is_empty());
    }
}
