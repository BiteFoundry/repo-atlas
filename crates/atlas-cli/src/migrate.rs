//! `repo-atlas migrate`: gives C/C++ atlas data of an older version what `update` and the harness
//! need of it now (`compileConfig.units`, `snapshot.id`), and says how fresh it is.

use crate::args::Format;
use crate::cdb::{PathArgs, compile_units};
use crate::output_guard::{StagedSet, check_cdb, preflight};
use crate::{Failure, update};
use anyhow::{Context, anyhow, ensure};
use atlas_model::Atlas;
use atlas_model::schema::SnapshotMeta;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashSet};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

#[derive(clap::Args)]
pub(crate) struct MigrateArgs {
    /// 옛 atlas-data JSON 파일
    #[arg(long)]
    atlas: PathBuf,
    /// READ: 그 atlas를 만든 빌드의 전체 build --report JSON. compileConfig.units를 여기서 복원함
    #[arg(long, visible_alias = "report-in")]
    report: Option<PathBuf>,
    /// --report가 없을 때 compileConfig.units를 복원할 컴파일 명령 파일
    #[arg(long, requires = "repo")]
    compile_commands: Option<PathBuf>,
    /// 지금의 저장소 폴더. 파일을 fileHashes와 비교함
    #[arg(long)]
    repo: Option<PathBuf>,
    /// 설정 파일. 기본은 --repo 폴더 안의 atlas.toml
    #[arg(long)]
    config: Option<PathBuf>,
    #[command(flatten)]
    paths: PathArgs,
    /// 데이터에 적을 snapshot.id. --repo를 함께 주면 모든 파일이 fileHashes와 같아야 함
    #[arg(long)]
    snapshot_id: Option<String>,
    /// 옮긴 atlas-data를 쓸 파일
    #[arg(long, required_unless_present = "dry_run")]
    out: Option<PathBuf>,
    /// 기존 출력 파일 덮어쓰기
    #[arg(long)]
    overwrite: bool,
    /// 파일을 쓰지 않고 결과만 보임
    #[arg(long)]
    dry_run: bool,
    /// 출력 형식
    #[arg(long, value_enum, default_value_t = Format::Text)]
    format: Format,
}

pub(crate) fn run(a: &MigrateArgs, stdout: &mut impl Write) -> Result<(), Failure> {
    let out = a.out.as_deref().filter(|_| !a.dry_run);
    let config_file = (a.config.clone()).or_else(|| Some(a.repo.as_ref()?.join("atlas.toml")));
    let inputs: Vec<PathBuf> = (std::iter::once(&a.atlas))
        .chain(&a.report)
        .chain(&a.compile_commands)
        .chain(&config_file)
        .cloned()
        .collect();
    preflight(out, None, None, &inputs, a.overwrite)?;
    let mut atlas = crate::read_checked(&a.atlas)?;

    let status = recover_units(a, out, &mut atlas)?;
    let fresh = match &a.repo {
        Some(repo) => freshness(a, repo, &atlas)?,
        None => None,
    };
    let old_version = atlas.snapshot.as_ref().and_then(|s| s.tool_version.clone());
    if let Some(id) = &a.snapshot_id {
        // the data stays what the old version made: its version is kept, unknown when it had none
        let snapshot = atlas.snapshot.get_or_insert_with(|| SnapshotMeta {
            id: String::new(),
            label: None,
            tool_version: None,
        });
        snapshot.id.clone_from(id);
    }
    let same = |f: &Freshness| f.modified_files.is_empty() && f.missing_files.is_empty();
    let other_files =
        a.snapshot_id.is_some() && a.repo.is_some() && !fresh.as_ref().is_some_and(same);
    let written = out.filter(|_| !other_files && status != "unrecoverable");
    if let Some(out) = written {
        let mut staged = StagedSet::default();
        staged.atlas(out, &atlas)?;
        staged.commit()?;
    }
    let version = env!("CARGO_PKG_VERSION");
    let summary = json!({
        "toolVersion": old_version,
        "currentToolVersion": version,
        "toolVersionChanged": old_version.as_deref() != Some(version),
        "compileConfigUnits": status,
        "unitCount": atlas.compile_config.as_ref().map_or(0, |c| c.units.len()),
        "freshness": fresh,
        "snapshotId": atlas.snapshot.as_ref().map(|s| &s.id),
        "out": written,
    });
    let shown = match a.format {
        Format::Json => crate::json_value_pretty(&summary),
        Format::Text => text(&summary),
    };
    writeln!(stdout, "{shown}").context("출력 실패")?;
    if other_files {
        eprintln!(
            "repo-atlas: --snapshot-id: 저장소가 atlas의 fileHashes와 다르거나 atlas에 fileHashes가 없음"
        );
        return Err(Failure::Data);
    }
    if out.is_some() && status == "unrecoverable" {
        return Err(Failure::Other(anyhow!(
            "compileConfig.units를 복원할 수 없음. --report나 --compile-commands와 --repo를 줄 것"
        )));
    }
    Ok(())
}

/// Fills in `compileConfig.units` where the data has none, and says where they came from.
fn recover_units(
    a: &MigrateArgs,
    out: Option<&Path>,
    atlas: &mut Atlas,
) -> anyhow::Result<&'static str> {
    if (atlas.compile_config.as_ref()).is_some_and(|c| !c.units.is_empty()) {
        return Ok("already_present");
    }
    let (mut units, status) = if let Some(report) = &a.report {
        let units = update::legacy_units(report, atlas)
            .with_context(|| format!("--report {}: 전체 build 보고서 필요", report.display()))?;
        (units, "recovered_from_report")
    } else if let (Some(cc), Some(repo)) = (&a.compile_commands, &a.repo) {
        let config = crate::load_config(repo, a.config.as_deref())?;
        check_cdb(repo, Some(cc), &config, &[out])?;
        let units = compile_units(repo, cc, &a.paths, &config)?;
        check_sources(atlas, &units)?;
        (units, "recovered_from_cdb")
    } else {
        return Ok("unrecoverable");
    };
    units.sort_unstable();
    atlas.compile_config.get_or_insert_default().units = units;
    Ok(status)
}

/// Every source file (not a header) that defines a function of the data must be one of `units`. A
/// unit without functions is none of the data's files.
fn check_sources(atlas: &Atlas, units: &[String]) -> anyhow::Result<()> {
    const SOURCES: [&str; 7] = ["c", "cc", "cpp", "cxx", "c++", "m", "mm"];
    let units: HashSet<&str> = units.iter().map(String::as_str).collect();
    let is_source = |file: &str| {
        let ext = Path::new(file).extension().and_then(|e| e.to_str());
        ext.is_some_and(|e| SOURCES.iter().any(|s| e.eq_ignore_ascii_case(s)))
    };
    let left_out: BTreeSet<&str> = (atlas.base.functions.iter())
        .map(|f| f.file.as_str())
        .filter(|f| is_source(f) && !units.contains(f))
        .collect();
    ensure!(
        left_out.is_empty(),
        "--compile-commands에 atlas의 소스 파일 {}개가 없음 (전체 CDB나 --include-root 확인): {}",
        left_out.len(),
        Vec::from_iter(left_out).join(", ")
    );
    Ok(())
}

/// How much of the data's files the checkout still has as they were.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Freshness {
    total_files: usize,
    unchanged_files: usize,
    modified_files: Vec<String>,
    missing_files: Vec<String>,
    /// `unchanged_files` over `total_files`
    reuse_ratio: f64,
    /// the units to parse again, one per compile configuration
    reparse_units: Vec<String>,
    /// `reparse_units` has the units of a changed header: only a report lists what they include
    header_impact_known: bool,
}

/// None for data without `fileHashes`.
fn freshness(a: &MigrateArgs, repo: &Path, atlas: &Atlas) -> anyhow::Result<Option<Freshness>> {
    let Some(hashes) = atlas.file_hashes.as_ref().filter(|h| !h.is_empty()) else {
        return Ok(None);
    };
    let (mut modified, mut missing) = (Vec::new(), Vec::new());
    for (rel, hash) in hashes {
        let path = repo.join(rel);
        match std::fs::read(&path) {
            Ok(bytes) if atlas_model::hash::file_hash(&bytes) == *hash => {}
            Ok(_) => modified.push(rel.clone()),
            Err(e) if e.kind() == ErrorKind::NotFound => missing.push(rel.clone()),
            Err(e) => return Err(e).with_context(|| format!("{} 읽기 실패", path.display())),
        }
    }
    let changed: HashSet<&String> = modified.iter().chain(&missing).collect();
    let reparse_units = match &a.report {
        Some(report) => units_reading(report, &changed)?,
        None => (atlas.compile_config.iter().flat_map(|c| &c.units))
            .filter(|u| changed.contains(u))
            .cloned()
            .collect(),
    };
    let unchanged = hashes.len() - changed.len();
    Ok(Some(Freshness {
        total_files: hashes.len(),
        unchanged_files: unchanged,
        reuse_ratio: unchanged as f64 / hashes.len() as f64,
        reparse_units,
        header_impact_known: a.report.is_some(),
        modified_files: modified,
        missing_files: missing,
    }))
}

/// The units of `report` that are or include a file of `changed`.
fn units_reading(report: &Path, changed: &HashSet<&String>) -> anyhow::Result<Vec<String>> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Report {
        unit_coverage: Vec<Unit>,
    }
    #[derive(Deserialize)]
    struct Unit {
        unit: String,
        includes: Vec<String>,
    }
    let file =
        std::fs::File::open(report).with_context(|| format!("{} 읽기 실패", report.display()))?;
    let r: Report = serde_json::from_reader(std::io::BufReader::new(file))
        .with_context(|| format!("{}: unitCoverage를 읽을 수 없음", report.display()))?;
    let mut units: Vec<String> = (r.unit_coverage.into_iter())
        .filter(|u| changed.contains(&u.unit) || u.includes.iter().any(|h| changed.contains(h)))
        .map(|u| u.unit)
        .collect();
    units.sort_unstable();
    Ok(units)
}

fn text(v: &Value) -> String {
    let or_none = |v: &Value| v.as_str().unwrap_or("없음").to_owned();
    let mut lines = vec![
        format!(
            "toolVersion: {} -> {}",
            or_none(&v["toolVersion"]),
            or_none(&v["currentToolVersion"])
        ),
        format!(
            "compileConfig.units: {} ({}개)",
            or_none(&v["compileConfigUnits"]),
            v["unitCount"]
        ),
        format!("snapshot.id: {}", or_none(&v["snapshotId"])),
    ];
    let f = &v["freshness"];
    let list = |key: &str| f[key].as_array().map_or(&[][..], Vec::as_slice);
    if f.is_null() {
        lines.push("freshness: 알 수 없음 (--repo나 fileHashes 없음)".into());
    } else {
        lines.push(format!(
            "freshness: 파일 {}개 중 {}개 같음, 수정 {}개, 없음 {}개, 다시 파싱할 번역 단위 {}개{}",
            f["totalFiles"],
            f["unchangedFiles"],
            list("modifiedFiles").len(),
            list("missingFiles").len(),
            list("reparseUnits").len(),
            if f["headerImpactKnown"] == true {
                ""
            } else {
                " (--report가 없어 바뀐 헤더의 영향은 빠짐)"
            }
        ));
        for (key, what) in [("modifiedFiles", "수정"), ("missingFiles", "없음")] {
            lines.extend((list(key).iter()).map(|file| format!("  {what}  {}", or_none(file))));
        }
    }
    if let Some(out) = v["out"].as_str() {
        lines.push(format!("출력: {out}"));
    }
    lines.join("\n")
}
