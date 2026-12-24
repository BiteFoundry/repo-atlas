//! `repo-atlas update`: a warm full Rust or C/C++ build of the working tree, written as the
//! `repo-atlas-delta/1` patch against a base atlas. `repo-atlas mcp --delta` applies it.

use crate::{
    Failure,
    gate::{UnitCounts, UnitReport},
    output_guard::{StagedSet, check_cdb, preflight_many},
};
use anyhow::{Context, bail, ensure};
use atlas_cpp::{
    parse::Scope,
    vfs::{include_root_prefix, parse_include_roots},
};
use atlas_model::Atlas;
use std::collections::{BTreeMap, HashSet};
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
    /// WRITE: C/C++ 번역 단위와 헤더 의존성을 포함한 빌드 보고서
    #[arg(long, visible_alias = "report-out")]
    report: Option<PathBuf>,
    /// WRITE: C/C++: 모든 번역 단위의 오류 진단을 한 줄에 하나씩 JSON으로 쓸 파일. build와 같음
    #[arg(long, value_name = "PATH")]
    diagnostics_out: Option<PathBuf>,
    /// READ: 기준 atlas와 같은 빌드의 보고서 JSON. 주면 거기서 이미 파싱에 실패한 번역 단위는 허용하고 새로 실패한 것만 거부함. unitCoverage와 failedUnits만 있어도 되지만, compileConfig.units가 없는 0.5.3 이하 atlas에는 전체 build --report가 필요함
    #[arg(long, value_name = "PATH")]
    base_report: Option<PathBuf>,
    /// 기존 출력 파일과 보고서 덮어쓰기
    #[arg(long)]
    overwrite: bool,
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
    /// 함수 본문 `code`를 제거하고 비교한다. 기준 데이터가 `noCode: true`가 아니면 오류(종료 코드 2)
    #[arg(long)]
    no_code: bool,
    /// C/C++: `#include`를 찾지 못했거나 파싱에 실패한 번역 단위의 결과도 캐시에 저장하고 다시 쓴다. build와 같음
    #[arg(long)]
    cache_errors: bool,
    /// C/C++: 색인에 쓸 메모리 상한 (예: 24G, 512MiB). build와 같음
    #[arg(long, value_name = "SIZE", value_parser = atlas_common::parse_byte_size)]
    max_rss: Option<u64>,
}

pub(crate) fn run(a: UpdateArgs, stdout: &mut impl Write) -> Result<(), Failure> {
    let start = std::time::Instant::now();
    let mut inputs = vec![
        a.base.clone(),
        a.config
            .clone()
            .unwrap_or_else(|| a.repo.join("atlas.toml")),
    ];
    inputs.extend(a.base_report.iter().chain(&a.compile_commands).cloned());
    inputs.extend(
        a.changed_files
            .iter()
            .chain(&a.changed_files_json)
            .filter(|p| p.as_os_str() != "-")
            .cloned(),
    );
    preflight_many(
        Some(&a.out),
        &[
            ("--report", a.report.as_deref()),
            ("--diagnostics-out", a.diagnostics_out.as_deref()),
        ],
        None,
        &inputs,
        a.overwrite,
    )?;
    let mut staged = StagedSet::default();
    let (base, mut head, report, is_cpp) = base_and_head(&a, &mut staged)?;
    if let Some(list) = a.changed_files.as_ref().or(a.changed_files_json.as_ref()) {
        check_changed_files(list, &head, a.changed_files_json.is_some())?;
    }
    if base.no_code == Some(true) {
        // compared as the base was stored, so an unchanged function is not a change;
        // always runs after bridges so bridge functions merged after C++ indexing are stripped too
        crate::build::strip_code(&mut head);
    }
    let checked = if is_cpp {
        atlas_model::validate::validate_atlas_skip_body_hashes(&head)
    } else {
        atlas_model::validate::validate_atlas(&head)
    };
    if !checked.ok() {
        eprint!("{}", crate::text_report(&checked));
        return Err(Failure::Data);
    }
    let delta = atlas_engine::compute_delta(&base, &head, a.label);
    staged.write(&a.out, |w| Ok(serde_json::to_writer(w, &delta)?))?;
    if let (Some(path), Some(r)) = (&a.report, &report) {
        staged.write(path, |w| Ok(serde_json::to_writer(w, r)?))?;
    }
    staged.commit()?;
    let shown = std::path::absolute(&a.out).unwrap_or(a.out);
    let mut s = format!("{}\n", shown.display());
    if let Some(c) = report.and_then(|r| r.cache) {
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

/// The base and the working tree indexed the way the base was, with its C/C++ report.
fn base_and_head(
    a: &UpdateArgs,
    staged: &mut StagedSet,
) -> Result<(Atlas, Atlas, Option<atlas_cpp::BuildReport>, bool), Failure> {
    let repo = base_repo(&a.base)?;
    let lang = repo.lang();
    if lang == atlas_model::schema::Lang::Rust {
        if a.no_git
            || a.no_cmake
            || a.report.is_some()
            || a.diagnostics_out.is_some()
            || a.base_report.is_some()
            || a.cache_errors
            || a.max_rss.is_some()
        {
            return Err(Failure::Other(anyhow::anyhow!(
                "--no-git, --no-cmake, --report, --diagnostics-out, --base-report, --cache-errors, --max-rss는 C/C++ update 전용"
            )));
        }
        let base = crate::read_checked(&a.base)?;
        if a.no_code && base.no_code != Some(true) {
            return Err(Failure::Other(anyhow::anyhow!(
                "--no-code는 noCode: true인 기준 atlas에만 씀"
            )));
        }
        let head =
            crate::build::rust_snapshot_for_update(&a.repo, &base, a.config.as_deref(), a.no_ir)?;
        Ok((base, head, None, false))
    } else if lang.is_c_family() {
        let config = crate::load_config(&a.repo, a.config.as_deref())?;
        check_cdb(
            &a.repo,
            a.compile_commands.as_deref(),
            &config,
            &[
                Some(&a.out),
                a.report.as_deref(),
                a.diagnostics_out.as_deref(),
            ],
        )?;
        crate::rerun_with_found_libclang()?;
        let scope = unit_scope(a, &config)?;
        let diagnostics = (a.diagnostics_out.as_deref())
            .map(|dest| staged.reserve(dest))
            .transpose()?;
        let early_no_code = atlas_model::header::read_header_fields(&a.base)
            .ok()
            .and_then(|h| h.no_code)
            == Some(true);
        let applied_no_code = a.no_code || early_no_code;
        let mut built = cpp_head(a, &repo, &config, diagnostics.as_deref(), applied_no_code)?;
        // read after the parse, so that the base and the parse do not hold memory at once
        let base = crate::read_checked(&a.base)?;
        let base_no_code = base.no_code == Some(true);
        if a.no_code && !base_no_code {
            return Err(Failure::Other(anyhow::anyhow!(
                "--no-code는 noCode: true인 기준 atlas에만 씀"
            )));
        }
        if applied_no_code && !base_no_code {
            // Early header hint disagreed with the validated base (e.g. duplicate keys):
            // rebuild once with bodies preserved so unchanged functions match the base.
            built = cpp_head(a, &repo, &config, diagnostics.as_deref(), false)?;
        }
        check_units(&base, a.base_report.as_deref(), &built, &scope)?;
        Ok((base, built.atlas, Some(built.report), true))
    } else {
        Err(Failure::Other(anyhow::anyhow!(
            "update는 Rust와 C/C++ 데이터만 지원합니다"
        )))
    }
}

/// The base data's `repo`, without reading the rest into memory: handles both `ABIN` and JSON,
/// stopping once `repo` is read.
fn base_repo(path: &Path) -> anyhow::Result<atlas_model::schema::Repo> {
    atlas_model::header::read_repo_only(path).map_err(|e| {
        if matches!(
            e.kind(),
            std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied
        ) {
            anyhow::Error::new(e).context(format!("{} 읽기 실패", path.display()))
        } else {
            anyhow::Error::new(e).context(format!("{} JSON 형식 오류", path.display()))
        }
    })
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
    for line in
        changed_paths(&text, json).with_context(|| format!("{} 변경 목록", list.display()))?
    {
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
    a: &UpdateArgs,
    base: &atlas_model::schema::Repo,
    config: &atlas_common::config::Config,
    diagnostics_out: Option<&Path>,
    no_code: bool,
) -> anyhow::Result<atlas_cpp::Built> {
    let worker = crate::cpp_build::spawn_worker()?;
    let cache = match a.cache_dir.as_deref() {
        Some(d) => atlas_cpp::cache::Cache::open(d)?,
        None => atlas_cpp::cache::Cache::open_default()?,
    };
    crate::cpp_snapshot(
        &atlas_cpp::Options {
            dir: a.repo.clone(),
            compile_commands: a.compile_commands.clone(),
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
            config,
        },
        &atlas_cpp::Extra {
            no_git: a.no_git,
            no_cmake: a.no_cmake,
            collect_coverage: a.report.is_some() || a.base_report.is_some(),
            diagnostics_out,
            cache: Some(&cache),
            symlinks_keep: a.symlinks.as_deref().map(|s| s == "keep"),
            include_roots: a.include_root.clone(),
            path_map: a.path_map.clone(),
            overlay: a.overlay.clone(),
            clang_resource_dir: a.clang_resource_dir.clone(),
            no_ir: a.no_ir,
            no_code,
            fast_pch: a.fast_pch || config.cpp.as_ref().is_some_and(|c| c.fast_pch),
            cache_errors: a.cache_errors,
            max_rss: a.max_rss,
            ..atlas_cpp::Extra::default()
        },
    )
}

fn unit_scope(a: &UpdateArgs, config: &atlas_common::config::Config) -> anyhow::Result<Scope> {
    let cpp = config.cpp.as_ref();
    let keep = a
        .symlinks
        .as_deref()
        .or_else(|| cpp.and_then(|c| c.symlinks.as_deref()))
        == Some("keep");
    let mut roots = cpp.map(|c| c.include_roots.clone()).unwrap_or_default();
    roots.extend_from_slice(&a.include_root);
    let mut scope = Scope {
        symlinks_keep: keep,
        include_roots: parse_include_roots(&roots, keep)?,
        ..Default::default()
    };
    scope.root = scope.normalize(&a.repo);
    scope.overlay = a.overlay.as_deref().map(|p| scope.normalize(p));
    Ok(scope)
}

/// The units of an atlas without `compileConfig.units`, from the full report of its build.
pub(crate) fn legacy_units(path: &Path, base: &Atlas) -> anyhow::Result<Vec<String>> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Report {
        lang: String,
        targets_from: String,
        translation_units: usize,
        unit_coverage: Vec<Unit>,
        functions: Option<usize>,
    }
    #[derive(serde::Deserialize)]
    struct Unit {
        unit: String,
    }
    let r: Report = serde_json::from_slice(&std::fs::read(path)?)?;
    ensure!(
        matches!(r.lang.as_str(), "cpp" | "c")
            && !r.targets_from.trim().is_empty()
            && !r.unit_coverage.is_empty()
            && r.unit_coverage.iter().all(|u| !u.unit.trim().is_empty())
            && r.translation_units == r.unit_coverage.len()
            && (base.base.functions.is_empty() || r.functions.unwrap_or_default() > 0),
        "기준 atlas와 같은 전체 C/C++ build --report가 필요함"
    );
    Ok(r.unit_coverage.into_iter().map(|u| u.unit).collect())
}

fn counts(units: &[String]) -> BTreeMap<&str, usize> {
    let mut counts = BTreeMap::new();
    for unit in units {
        *counts.entry(unit.as_str()).or_default() += 1;
    }
    counts
}

fn check_units(
    base: &Atlas,
    report: Option<&Path>,
    built: &atlas_cpp::Built,
    scope: &Scope,
) -> anyhow::Result<()> {
    let recorded = (base.compile_config.as_ref())
        .map(|c| c.units.as_slice())
        .filter(|u| !u.is_empty());
    let (mut failed_before, mut legacy) = (UnitCounts::default(), None);
    if let Some(p) = report {
        failed_before = UnitReport::read(p).context("--base-report")?.counts();
        if recorded.is_none() {
            let units = legacy_units(p, base).with_context(|| {
                format!("--base-report {}: 전체 build 보고서 필요", p.display())
            })?;
            legacy = Some(units);
        }
    }
    let r = &built.report;
    let coverage = r.unit_coverage.iter();
    let now = UnitCounts::of(
        coverage.map(|u| (u.unit.as_str(), u.status.as_str())),
        &r.failed_units,
    );
    let failed: Vec<&str> = now.new_failed(&failed_before).into_keys().collect();
    ensure!(
        failed.is_empty(),
        "{} 파싱 실패 (failed). 전체 CDB와 소스 파일을 확인할 것",
        failed.join(", ")
    );
    let baseline = recorded
        .or(legacy.as_deref())
        .context("compileConfig.units 없음. 기준 atlas를 다시 빌드하거나 --base-report 지정")?;
    let config = built
        .atlas
        .compile_config
        .as_ref()
        .context("전체 CDB 필요")?;
    let head = counts(&config.units);
    for (unit, n) in counts(baseline) {
        let remaining = head.get(unit).copied().unwrap_or_default();
        if remaining >= n {
            continue;
        }
        ensure!(
            remaining == 0,
            "{unit} 컴파일 구성 감소 ({n} -> {remaining}). 전체 CDB 필요"
        );
        if let Some(dir) = &scope.overlay {
            require_deleted(&dir.join(unit))?;
        }
        require_deleted(&scope.root.join(unit))?;
        if let Some((prefix, rel)) = unit.split_once('/').filter(|(p, _)| p.starts_with('@')) {
            let mut roots = scope
                .include_roots
                .iter()
                .filter(|(label, dir)| include_root_prefix(label.as_deref(), dir) == prefix)
                .peekable();
            ensure!(
                roots.peek().is_some(),
                "{prefix} 외부 루트 누락. --include-root 지정 필요"
            );
            for (_, dir) in roots {
                require_deleted(&dir.join(rel))?;
            }
        }
    }
    Ok(())
}

fn require_deleted(path: &Path) -> anyhow::Result<()> {
    match path.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).with_context(|| format!("{} 삭제 확인 실패", path.display())),
        Ok(_) => bail!("{} 번역 단위 누락. 전체 CDB 필요", path.display()),
    }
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
        let mut staged = super::StagedSet::default();
        staged
            .write(&out, |w| Ok(serde_json::to_writer(w, &repo)?))
            .unwrap();
        staged.commit().unwrap();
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
