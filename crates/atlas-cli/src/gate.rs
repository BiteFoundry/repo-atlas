//! `repo-atlas gate`: quality thresholds over one atlas and its build report, for CI. Exit 0
//! when every configured check passes, 1 when one fails, 2 on a usage, I/O or JSON problem.

use crate::mcp::tools;
use crate::{Failure, Format};
use anyhow::{Context, anyhow};
use atlas_model::Atlas;
use atlas_model::schema::EdgeKind;
use serde_json::{Value, json};
use std::io::Write;
use std::path::PathBuf;

#[derive(clap::Args)]
pub(crate) struct GateArgs {
    /// atlas-data JSON 파일
    atlas: PathBuf,
    /// READ: repo-atlas build --report로 만든 JSON 보고서
    #[arg(long, visible_alias = "report-in")]
    report: PathBuf,
    /// 비교할 이전 atlas-data JSON 파일
    #[arg(long)]
    prev: Option<PathBuf>,
    /// 오류가 있거나 파싱하지 못한 번역 단위 수의 상한
    #[arg(long)]
    max_unit_errors: Option<u64>,
    /// IR을 낸 번역 단위 비율의 하한 (0~1)
    #[arg(long)]
    min_ir_ratio: Option<f64>,
    /// 대상을 못 정한 호출 비율의 상한 (0~1)
    #[arg(long)]
    max_unresolved_ratio: Option<f64>,
    /// --prev 대비 함수 수 변화율(%)의 상한
    #[arg(long, requires = "prev")]
    max_fn_delta_pct: Option<f64>,
    /// --prev 대비 엣지 수 변화율(%)의 상한
    #[arg(long, requires = "prev")]
    max_edge_delta_pct: Option<f64>,
    /// --prev 대비 한 종류 엣지 수 변화율(%)의 상한 "call|dyn|spawn|chan|mw|net=퍼센트", 여러 번 줄 수 있음
    #[arg(long, requires = "prev", value_parser = kind_pct)]
    max_kind_delta_pct: Vec<(EdgeKind, f64)>,
    /// 있어야 하는 함수 "id|symbol|이름", 또는 커맨드에서 닿아야 하는 함수 "커맨드=함수". 여러 번 줄 수 있음
    #[arg(long)]
    anchor: Vec<String>,
    /// 출력 형식
    #[arg(long, value_enum, default_value_t = Format::Text)]
    format: Format,
}

fn kind_pct(s: &str) -> Result<(EdgeKind, f64), String> {
    let bad = || format!("{s}: call|dyn|spawn|chan|mw|net=<0 이상의 퍼센트> 꼴이어야 함");
    let (kind, pct) = s.split_once('=').ok_or_else(bad)?;
    let kind = serde_json::from_value(json!(kind)).map_err(|_| bad())?;
    let pct = pct.parse().ok().filter(|p| *p >= 0.0).ok_or_else(bad)?;
    Ok((kind, pct))
}

fn check(name: String, passed: bool, actual: Value, threshold: Value, detail: String) -> Value {
    json!({"name": name, "passed": passed, "actual": actual, "threshold": threshold, "detail": detail})
}

/// `prev -> cur` may move by at most `max` percent; from 0 only 0 passes.
fn delta(name: String, prev: usize, cur: usize, max: f64) -> Value {
    let pct = (prev > 0).then(|| (cur as f64 - prev as f64).abs() / prev as f64 * 100.0);
    let passed = pct.map_or(cur == 0, |p| p <= max);
    check(
        name,
        passed,
        json!(pct),
        json!(max),
        format!("{prev} -> {cur}"),
    )
}

fn report_checks(a: &GateArgs, report: &Value) -> anyhow::Result<Vec<Value>> {
    // a number the report must have for a check that was asked for
    let num = |key: &str| {
        (report[key].as_f64()).with_context(|| format!("{}: 숫자 {key}가 없음", a.report.display()))
    };
    let len = |key: &str| report[key].as_array().map_or(0, Vec::len) as f64;
    let mut checks = Vec::new();
    if let Some(max) = a.max_unit_errors {
        let n = num("unitsWithErrors")? + len("failedUnits");
        let detail = "unitsWithErrors + failedUnits".into();
        checks.push(check(
            "max-unit-errors".into(),
            n <= max as f64,
            json!(n),
            json!(max),
            detail,
        ));
    }
    if let Some(min) = a.min_ir_ratio {
        let with_ir = num("unitsWithIr")?;
        let eligible = match report.get("irEligibleUnits") {
            Some(_) => num("irEligibleUnits")?,
            None => with_ir + len("irErrors"),
        };
        let ratio = if eligible == 0.0 {
            1.0
        } else {
            with_ir / eligible
        };
        let detail = format!("{with_ir} / {eligible}");
        checks.push(check(
            "min-ir-ratio".into(),
            ratio >= min,
            json!(ratio),
            json!(min),
            detail,
        ));
    }
    if let Some(max) = a.max_unresolved_ratio {
        let r = num("unresolvedCallRatio")?;
        let detail = "unresolvedCallRatio".into();
        checks.push(check(
            "max-unresolved-ratio".into(),
            r <= max,
            json!(r),
            json!(max),
            detail,
        ));
    }
    Ok(checks)
}

fn delta_checks(a: &GateArgs, atlas: &Atlas, prev: &Atlas, checks: &mut Vec<Value>) {
    let (p, c) = (&prev.base, &atlas.base);
    if let Some(max) = a.max_fn_delta_pct {
        let name = "max-fn-delta-pct".into();
        checks.push(delta(name, p.functions.len(), c.functions.len(), max));
    }
    if let Some(max) = a.max_edge_delta_pct {
        checks.push(delta(
            "max-edge-delta-pct".into(),
            p.edges.len(),
            c.edges.len(),
            max,
        ));
    }
    for &(kind, max) in &a.max_kind_delta_pct {
        let count = |x: &Atlas| x.base.edges.iter().filter(|e| e.kind == kind).count();
        let name = format!("max-kind-delta-pct {}", kind.as_str());
        checks.push(delta(name, count(prev), count(atlas), max));
    }
}

fn anchor_check(view: &atlas_engine::View<'_>, spec: &str) -> anyhow::Result<Value> {
    // the id of the one function a target names; several functions of one name are a
    // mistake in the option, not in the data
    let find = |target: &str| match tools::resolve(view, target) {
        Ok(f) => Ok(f.map(|(id, _)| id)),
        Err(e) => Err(anyhow!("--anchor {spec}: {e}")),
    };
    // a function's own name may hold '=' (operator==): the whole spec is tried first
    let (passed, detail) = match (find(spec)?, spec.split_once('=')) {
        (Some(id), _) => (true, id.to_string()),
        (None, None) => (false, "함수 없음".to_string()),
        (None, Some((cmd, target))) => {
            let commands = &view.snapshot.commands;
            let named: Vec<_> = (commands.iter())
                .filter(|c| c.id == cmd || c.label == cmd)
                .collect();
            match (named.as_slice(), find(target)?) {
                ([], _) => (false, format!("커맨드 없음: {cmd}")),
                ([_], None) => (false, format!("함수 없음: {target}")),
                ([c], Some(id)) => {
                    let ok = view.path_to(&c.id, id).is_some();
                    let how = if ok { "닿음" } else { "닿지 않음" };
                    (ok, format!("{} -> {id}: {how}", c.id))
                }
                (many, _) => {
                    let n = many.len();
                    return Err(anyhow!("--anchor {spec}: 커맨드 {cmd}가 {n}개"));
                }
            }
        }
    };
    Ok(check(
        format!("anchor {spec}"),
        passed,
        json!(passed),
        json!(true),
        detail,
    ))
}

pub(crate) fn run(a: &GateArgs, stdout: &mut impl Write) -> Result<(), Failure> {
    let atlas = crate::read_checked(&a.atlas)?;
    let report = crate::read_json(&a.report)?;
    let prev = (a.prev.as_deref().map(crate::read_checked)).transpose()?;
    let mut checks = report_checks(a, &report)?;
    if let Some(prev) = &prev {
        delta_checks(a, &atlas, prev, &mut checks);
    }
    if !a.anchor.is_empty() {
        let engine = atlas_engine::Engine::new(&atlas).context("policy 정규식")?;
        let view = engine.view(engine.history().len().saturating_sub(1));
        for spec in &a.anchor {
            checks.push(anchor_check(&view, spec)?);
        }
    }

    let version = |x: &Atlas| x.snapshot.as_ref().and_then(|s| s.tool_version.clone());
    let tool_version = match (version(&atlas), prev.as_ref().map(version)) {
        (Some(cur), None) => cur,
        (None, None) => report["toolVersion"]
            .as_str()
            .unwrap_or("unavailable")
            .into(),
        (Some(cur), Some(Some(old))) if cur == old => "same".into(),
        (Some(cur), Some(Some(old))) => format!("changed: {old} -> {cur}"),
        _ => "unavailable".into(),
    };
    let passed = checks.iter().all(|c| c["passed"] == true);
    let (functions, edges, commands) = (
        atlas.base.functions.len(),
        atlas.base.edges.len(),
        atlas.base.commands.len(),
    );
    let text = match a.format {
        Format::Json => crate::json_value_pretty(&json!({
            "passed": passed,
            "toolVersion": tool_version,
            "gateToolVersion": env!("CARGO_PKG_VERSION"),
            "checks": checks,
            "summary": {"functions": functions, "edges": edges, "commands": commands},
        })),
        Format::Text => {
            let mut s = String::new();
            for c in &checks {
                s.push_str(&format!(
                    "{}  {}  actual {}  threshold {}  ({})\n",
                    if c["passed"] == true { "PASS" } else { "FAIL" },
                    c["name"].as_str().unwrap_or_default(),
                    c["actual"],
                    c["threshold"],
                    c["detail"].as_str().unwrap_or_default()
                ));
            }
            let failed = checks.iter().filter(|c| c["passed"] != true).count();
            s + &format!(
                "toolVersion {tool_version}\n함수 {functions}개, 엣지 {edges}개, 커맨드 {commands}개\n{}",
                if passed {
                    format!("PASS (검사 {})", checks.len())
                } else {
                    format!("FAIL ({failed}/{})", checks.len())
                }
            )
        }
    };
    writeln!(stdout, "{text}").context("출력 실패")?;
    if passed { Ok(()) } else { Err(Failure::Data) }
}
