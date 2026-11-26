//! `repo-atlas build --statechart <폴더>`: the statechart skill's output and trace.json put into the
//! data (atlas_extract::statechart), and the chart's report (atlas_engine::chart_report).
use anyhow::{Context, bail};
use atlas_engine::ChartReport;
use atlas_model::Atlas;
use std::path::Path;

/// Replaces the data's chart with the one the folder gives, its functions resolved in the last
/// snapshot. Any problem in the files stops the build: nothing is written.
pub fn attach(atlas: &mut Atlas, dir: &Path) -> anyhow::Result<()> {
    match atlas_extract::statechart::read_dir(dir, atlas) {
        Ok(sc) => {
            atlas.statechart = Some(sc);
            Ok(())
        }
        Err(problems) => {
            let lines: Vec<String> = problems.iter().map(|p| format!("ERROR {p}")).collect();
            bail!(
                "{}의 상태 차트 오류 {}건. 데이터를 쓰지 않음\n{}",
                dir.display(),
                problems.len(),
                lines.join("\n")
            )
        }
    }
}

/// The report of the data's chart against its last snapshot; none without a chart.
pub fn report(atlas: &Atlas) -> anyhow::Result<Option<ChartReport>> {
    let Some(sc) = &atlas.statechart else {
        return Ok(None);
    };
    let engine = atlas_engine::Engine::new(atlas).context("policy 정규식")?;
    let view = engine.view(engine.history().len() - 1);
    Ok(Some(atlas_engine::chart_report(&view, sc)))
}

/// The report as lines for people.
pub fn text(r: &ChartReport) -> String {
    let mut s = format!(
        "상태 차트 {}: 상태 {}, 전이 {}, action {}, 규칙 {}",
        r.name, r.states, r.transitions, r.actions, r.invariants
    );
    if let Some(n) = r.bug_steps {
        s.push_str(&format!(", 버그 경로 {n}단계"));
    }
    s.push('\n');
    let list = |label: &str, names: &[String]| {
        if names.is_empty() {
            String::new()
        } else {
            format!("{label} {}: {}\n", names.len(), names.join(", "))
        }
    };
    s.push_str(&list("구현 함수가 없는 action", &r.unmapped));
    if !r.off_path.is_empty() {
        let items: Vec<String> = r
            .off_path
            .iter()
            .map(|o| {
                let mut fns = o.functions.clone();
                fns.extend(o.missing.iter().map(|m| format!("{m} 데이터에 없음")));
                format!("{} ({})", o.action, fns.join(", "))
            })
            .collect();
        s.push_str(&format!(
            "어느 커맨드에서도 닿지 않는 함수가 있는 action {}: {}\n",
            items.len(),
            items.join(", ")
        ));
    }
    s.push_str(&list("전이가 없는 action", &r.unused));
    s.push_str(&list("검사 함수나 테스트가 없는 규칙", &r.unchecked));
    s
}
