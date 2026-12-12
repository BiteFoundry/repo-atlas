use super::*;

/// The report as lines for people.
pub fn text(b: &Built) -> String {
    let r = &b.report;
    let edges: Vec<String> = r.edges.iter().map(|(k, v)| format!("{k} {v}")).collect();
    let mut s = format!(
        "파일 {}, 함수 {}, 엣지 {} (추론 {}), 커맨드 {}, 테스트 {} (진입 함수 없음 {})\n",
        r.files,
        r.functions,
        if edges.is_empty() {
            "0".into()
        } else {
            edges.join(", ")
        },
        r.inferred_edges,
        r.commands,
        r.tests,
        r.tests_without_entry
    );
    s.push_str(&format!(
        "요약 없음 {}, 공통 유틸 {} (호출 지점 {} 이상), 본문 없는 trait 선언 {}, 읽지 못한 정의 {}\n",
        r.summary_missing,
        r.hubs.len(),
        r.hub_threshold,
        r.trait_declarations,
        r.unreadable.len()
    ));
    s.push_str(&format!(
        "커맨드 도달 {}/{} ({:.1}%), 커맨드 미도달 {} (라이브러리 {}, 라이브러리 경유 {}, 나머지 {})\n",
        r.reached,
        r.functions,
        r.reached_ratio * 100.0,
        r.unreached.total,
        r.unreached.library,
        r.unreached.under_library,
        r.unreached.nowhere,
    ));
    unreached(&mut s, r);
    if let Some(input) = &r.source_input {
        s.push_str(&format!("{input}\n"));
    }
    if !r.excluded_crates.is_empty() {
        let items: Vec<String> = r
            .excluded_crates
            .iter()
            .map(|c| format!("{} ({})", c.name, c.reason.as_str()))
            .collect();
        s.push_str(&format!(
            "공개 그래프 crate {}/{} (제외 {}: {})\n",
            r.graph_crates,
            r.workspace_crates,
            r.excluded_crates.len(),
            items.join(", "),
        ));
    }
    s.push_str(&format!(
        "색인 문서 {} 중 workspace {}\n",
        r.index_documents, r.matched_documents
    ));
    if let Some(ra) = &b.rust_analyzer {
        s.push_str(&format!("rust-analyzer: {ra}\n"));
    }
    implicit_drop(&mut s, r);
    if b.atlas.index.is_some() {
        s.push_str(&format!(
            "색인한 cargo feature: {}\n",
            Features::from_settings(b.atlas.index.as_ref()).args()
        ));
    }
    if !r.config_missing_roots.is_empty() {
        s.push_str(&format!(
            "atlas.toml 커맨드 중 시작 함수가 없어 뺀 것: {}\n",
            r.config_missing_roots.join(", ")
        ));
    }
    if let Some(total) = b.commits_total {
        s.push_str(&format!(
            "이어 붙인 커밋 {} (데이터의 커밋 {total}). 위 수치는 마지막 스냅샷\n",
            b.snapshots
        ));
    } else if b.snapshots > 1 {
        s.push_str(&format!(
            "스냅샷 {} (기준 커밋 + 커밋 {}). 위 수치는 마지막 스냅샷\n",
            b.snapshots,
            b.snapshots - 1
        ));
    }
    let times: Vec<String> = b
        .times
        .iter()
        .map(|(k, v)| format!("{k} {v:.1}초"))
        .collect();
    s.push_str(&times.join(", "));
    s.push('\n');
    s
}

fn unreached(s: &mut String, r: &BuildReport) {
    let nb = &r.unreached.nowhere_breakdown;
    if r.unreached.nowhere > 0 || nb.scope == atlas_extract::ReachScope::Unknown {
        match nb.scope {
            atlas_extract::ReachScope::Complete => {
                s.push_str(&format!(
                    "커맨드 미도달 나머지 {}: 테스트만 {}, 예제만 {}, 테스트+예제 {}, 분석한 루트에서 미도달 {}\n",
                    r.unreached.nowhere,
                    nb.test_only.unwrap_or(0),
                    nb.example_only.unwrap_or(0),
                    nb.test_and_example.unwrap_or(0),
                    nb.unreached.unwrap_or(0),
                ));
            }
            atlas_extract::ReachScope::Unknown => {
                s.push_str(&format!(
                    "커맨드 미도달 나머지 {}: 테스트·예제 분석 범위 미상 ({})\n",
                    r.unreached.nowhere,
                    nb.missing_roots.join(", "),
                ));
            }
        }
    }
}

fn implicit_drop(s: &mut String, r: &BuildReport) {
    if let Some(mir) = &r.implicit_drop_mir {
        match mir.status {
            atlas_extract::MirCollectionStatus::Complete => {
                s.push_str(&format!(
                    "암시적 Drop MIR: {}/{} 타깃 ({:.1} KB)\n",
                    mir.targets_collected,
                    mir.targets_expected,
                    mir.total_bytes as f64 / 1024.0
                ));
            }
            atlas_extract::MirCollectionStatus::Partial => {
                let failed: Vec<String> = mir
                    .targets_failed
                    .iter()
                    .map(|f| format!("{}:{}:{}", f.package, f.kind, f.target_name))
                    .collect();
                s.push_str(&format!(
                    "암시적 Drop MIR: 일부 실패 {}/{} 타깃 (실패: {})\n",
                    mir.targets_collected,
                    mir.targets_expected,
                    failed.join(", ")
                ));
            }
            atlas_extract::MirCollectionStatus::Failed => {
                s.push_str(&format!(
                    "암시적 Drop MIR: 실패 0/{} 타깃 ({})\n",
                    mir.targets_expected,
                    mir.reason.as_deref().unwrap_or("오류")
                ));
            }
            atlas_extract::MirCollectionStatus::Unavailable => {
                s.push_str(&format!(
                    "암시적 Drop MIR: 미수집 ({})\n",
                    mir.reason.as_deref().unwrap_or("미지원")
                ));
            }
        }
    }
}
