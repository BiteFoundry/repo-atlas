use super::{ExcludedCrate, ExcludedCrateReason};
use crate::{Def, Input, Role, workspace::Package};
use atlas_model::schema::{Crate, Test};
use std::collections::{HashMap, HashSet};

fn config_excluded(input: &Input, p: &Package, pkg_docs: &[usize]) -> bool {
    let ix = input.index;
    let cfg = input.config;
    if !pkg_docs.is_empty() {
        pkg_docs
            .iter()
            .all(|&di| cfg.excluded(&ix.documents[di].path))
    } else {
        (!p.dir.is_empty() && cfg.excluded(&format!("{}/", p.dir)))
            || (!p.targets.is_empty() && p.targets.iter().all(|t| cfg.excluded(&t.src_path)))
    }
}

fn exclusion_reason(
    all_config_excluded: bool,
    dev_only: bool,
    pkg_docs: &[usize],
    tests: (usize, usize),
    has_test_code: bool,
    skip_doc: &[bool],
) -> (ExcludedCrateReason, String) {
    let (pkg_tests, pkg_tests_with_entry) = tests;
    if all_config_excluded {
        (
            ExcludedCrateReason::ConfigExcluded,
            "atlas.toml의 exclude 규칙으로 공개 그래프에서 제외됨".to_string(),
        )
    } else if dev_only {
        let detail = if pkg_tests > 0 {
            format!(
                "workspace dev-dependency 전용 crate라 시험 지원 코드(Role::TestOnly)로 분류되어 공개 그래프에서 제외됨 (소속 테스트 {pkg_tests}개 중 {pkg_tests_with_entry}개가 제품 함수 진입점을 유지)"
            )
        } else {
            "workspace dev-dependency 전용 crate라 시험 지원 코드(Role::TestOnly)로 분류되어 공개 그래프에서 제외됨"
                    .to_string()
        };
        (ExcludedCrateReason::DevOnly, detail)
    } else if pkg_docs.is_empty() {
        (
            ExcludedCrateReason::NoIndexDocuments,
            "SCIP 색인에 이 crate의 문서가 없음".to_string(),
        )
    } else if has_test_code {
        (
            ExcludedCrateReason::TestOnly,
            "색인된 함수가 모두 테스트 또는 테스트 전용 코드로 분류됨".to_string(),
        )
    } else if pkg_docs.iter().all(|&di| skip_doc[di]) {
        (
            ExcludedCrateReason::NoGraphFunctions,
            "공개 그래프 대상 소스(examples/benches/build.rs 제외)가 없음".to_string(),
        )
    } else {
        (
            ExcludedCrateReason::NoGraphFunctions,
            "공개 그래프에 포함할 본문 있는 함수가 없음".to_string(),
        )
    }
}

/// Computes the excluded workspace member crates (`ws.packages` minus `used_crates`) and the
/// observed reason for each exclusion.
pub(crate) fn excluded_crates(
    input: &Input,
    used_crates: &[Crate],
    defs: &[Def],
    tests: &[Test],
    skip_doc: &[bool],
) -> Vec<ExcludedCrate> {
    let ws = input.workspace;
    let ix = input.index;
    let used: HashSet<&str> = used_crates.iter().map(|c| c.id.as_str()).collect();
    let dev_only = ws.dev_only_crates();

    let mut docs_by_pkg: HashMap<&str, Vec<usize>> = HashMap::new();
    for (di, d) in ix.documents.iter().enumerate() {
        if let Some(pkg) = ws.package_of(&d.path) {
            docs_by_pkg.entry(pkg.name.as_str()).or_default().push(di);
        }
    }

    let mut test_only_by_pkg: HashMap<&str, usize> = HashMap::new();
    let mut test_defs_by_pkg: HashMap<&str, usize> = HashMap::new();
    for d in defs {
        match d.role {
            Role::TestOnly => *test_only_by_pkg.entry(d.sym.package.as_str()).or_default() += 1,
            Role::Test => *test_defs_by_pkg.entry(d.sym.package.as_str()).or_default() += 1,
            Role::Graph => {}
        }
    }

    let mut tests_by_pkg: HashMap<&str, (usize, usize)> = HashMap::new();
    for t in tests {
        if let Some(k) = t.krate.as_deref() {
            let entry = tests_by_pkg.entry(k).or_default();
            entry.0 += 1;
            if t.entry.as_deref().is_some_and(|e| !e.is_empty()) {
                entry.1 += 1;
            }
        }
    }

    let mut out = Vec::new();
    for p in &ws.packages {
        let name = p.name.as_str();
        if used.contains(name) {
            continue;
        }
        let pkg_docs = docs_by_pkg.get(name).map_or(&[][..], Vec::as_slice);
        let (pkg_tests, pkg_tests_with_entry) = tests_by_pkg.get(name).copied().unwrap_or((0, 0));
        let pkg_test_only = test_only_by_pkg.get(name).copied().unwrap_or(0);
        let pkg_test_defs = test_defs_by_pkg.get(name).copied().unwrap_or(0);

        let (reason, detail) = exclusion_reason(
            config_excluded(input, p, pkg_docs),
            dev_only.contains(name),
            pkg_docs,
            (pkg_tests, pkg_tests_with_entry),
            pkg_test_defs > 0 || pkg_test_only > 0,
            skip_doc,
        );

        out.push(ExcludedCrate {
            name: p.name.clone(),
            reason,
            detail,
            tests: pkg_tests,
            tests_with_entry: pkg_tests_with_entry,
            test_only_functions: pkg_test_only,
        });
    }
    out
}
