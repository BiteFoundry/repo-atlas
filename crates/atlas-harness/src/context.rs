//! One candidate's context pack: what the agent needs to know about the function, as Markdown.

use crate::cpp;
use crate::triage::{Candidate, metric};
use anyhow::Context as _;
use atlas_engine::{
    Engine, ImpactOptions, ImpactResult, MetricsSidecar, StaticMetrics, TestMatch, View,
    compute_static_metrics, extract_signature, impact, tests_for,
};
use atlas_model::Atlas;
use atlas_model::schema::Function;
use std::collections::HashSet;
use std::fmt::Write as _;
use std::path::Path;

/// The largest context pack. The function's own source comes before the lists and the neighbours'
/// source, so those are what a large pack loses.
pub const CONTEXT_MAX_BYTES: usize = 32 * 1024;

pub struct Pack {
    pub text: String,
    /// the tests that reach the function: what the selected-test gate runs
    pub tests: Vec<TestMatch>,
}

/// The pack of `cand`, its source read from the files under `root` at the atlas's lines. None
/// when the atlas no longer has the function.
pub fn pack(
    atlas: &Atlas,
    root: &Path,
    cand: &Candidate,
    sidecar: Option<&MetricsSidecar>,
) -> anyhow::Result<Option<Pack>> {
    pack_with_ledger(atlas, root, cand, sidecar, "")
}

pub fn pack_with_ledger(
    atlas: &Atlas,
    root: &Path,
    cand: &Candidate,
    sidecar: Option<&MetricsSidecar>,
    ledger_section: &str,
) -> anyhow::Result<Option<Pack>> {
    let engine = Engine::new(atlas)?;
    let view = engine.view(0);
    let functions = &view.snapshot.functions;
    let id = cand.id.as_str();
    let Some(&f) = functions.get(id) else {
        return Ok(None);
    };
    let m = compute_static_metrics(atlas, &view).by_id[id];
    let imp = impact(atlas, &view, &[id], &ImpactOptions::default(), None);
    let tests = tests_for(atlas, &view, &[id], None).tests;
    let ([caller_list, callee_list], near) = neighbours(&view, id)?;
    let mut out = header(cand, f, m, &imp, sidecar)?;
    writeln!(out, "## Source\n\n{}", slice(root, f)?)?;
    writeln!(
        out,
        "## Callers\n\n{caller_list}\n## Callees\n\n{callee_list}"
    )?;
    writeln!(out, "## Tests that reach it\n")?;
    for t in &tests {
        writeln!(
            out,
            "- {} ({})",
            t.name,
            t.krate.as_deref().unwrap_or_default()
        )?;
    }
    writeln!(out)?;
    out.push_str(&cpp::refs_section(atlas, id));
    if !ledger_section.is_empty() {
        writeln!(out, "{}\n", ledger_section.trim_end())?;
    }
    writeln!(out, "## Source of callers and callees\n")?;
    for g in near {
        let source = slice(root, g)?;
        if out.len() + source.len() <= CONTEXT_MAX_BYTES {
            writeln!(out, "{source}")?;
        }
    }
    let mut end = out.len().min(CONTEXT_MAX_BYTES);
    while !out.is_char_boundary(end) {
        end -= 1;
    }
    out.truncate(end);
    Ok(Some(Pack { text: out, tests }))
}

fn neighbours<'a>(view: &View<'a>, id: &str) -> anyhow::Result<([String; 2], Vec<&'a Function>)> {
    let functions = &view.snapshot.functions;
    // one hop away: the callers, then the callees, each function once per list
    let callers: Vec<&str> = view
        .callers(id)
        .into_iter()
        .map(|(from, ..)| from)
        .collect();
    let callees = (view.snapshot.edges.get(id).into_iter().flatten()).map(|e| e.to.as_str());
    let mut near: Vec<&Function> = Vec::new();
    let mut lists = [String::new(), String::new()];
    for (list, ids) in lists.iter_mut().zip([callers, callees.collect()]) {
        let mut seen = HashSet::from([id]);
        for other in ids {
            if let Some(&g) = functions.get(other)
                && seen.insert(other)
            {
                writeln!(list, "- {} ({}:{})", g.id, g.file, g.line)?;
                if !near.iter().any(|n| n.id == g.id) {
                    near.push(g);
                }
            }
        }
    }
    Ok((lists, near))
}

fn header(
    cand: &Candidate,
    f: &Function,
    m: StaticMetrics,
    imp: &ImpactResult,
    sidecar: Option<&MetricsSidecar>,
) -> anyhow::Result<String> {
    let id = cand.id.as_str();
    let mut out = String::new();
    writeln!(out, "# {id}\n")?;
    writeln!(out, "- found as: {} ({})", cand.kind, cand.reason)?;
    if cand.kind == "loop_hot_op" {
        out.push_str(
            "- hint: the loop body allocates, clones, locks or does blocking file I/O on every pass (the ops are named above).\n  \
             Reuse a buffer, or hoist the allocation, lock or I/O out of the loop, and keep the behaviour identical.\n",
        );
    }
    writeln!(out, "- signature: {}", extract_signature(&f.code))?;
    writeln!(
        out,
        "- metrics: lines={}, cyclomatic={}, loopDepth={}, fanIn={}, fanOut={}",
        m.lines, m.cyclomatic, m.loop_depth, m.fan_in, m.fan_out
    )?;
    let profile = sidecar
        .filter(|s| s.profile_source.as_deref() != Some("dhat") || s.memory.is_empty())
        .and_then(|s| metric(&s.profile, f));
    if let Some(p) = profile {
        let total = p
            .total_pct
            .map_or(String::new(), |t| format!(", total {t}%"));
        writeln!(out, "- profile: self {}%{total}", p.self_pct)?;
    }
    if let Some(m) = sidecar.and_then(|s| metric(&s.memory, f)) {
        let mb = |bytes: u64| bytes as f64 / 1_000_000.0;
        out.push_str("- memory: ");
        if let Some(bytes) = m.peak_live_bytes {
            out.push_str("peak live ");
            if let Some(p) = m.peak_live_pct {
                write!(out, "{p:.1}% ")?;
            }
            write!(out, "({:.1} MB), ", mb(bytes))?;
        }
        write!(
            out,
            "total alloc {:.1}% ({:.1} MB)",
            m.alloc_pct,
            mb(m.alloc_bytes)
        )?;
        if let Some(blocks) = m.blocks {
            write!(out, ", blocks {blocks}")?;
        }
        writeln!(out)?;
    }
    let commands: Vec<&str> = imp.commands.iter().map(|c| c.id.as_str()).collect();
    writeln!(
        out,
        "- impact: {} direct callers, {} more behind them, risk {} ({}), commands: {}\n",
        imp.direct.len(),
        imp.transitive.len(),
        imp.risk.level,
        imp.risk.score,
        commands.join(", ")
    )?;
    Ok(out)
}

/// The function's lines (`line..=endLine`) as they are in the file now, under a heading that says where.
fn slice(root: &Path, f: &Function) -> anyhow::Result<String> {
    let path = root.join(&f.file);
    let text = std::fs::read_to_string(&path).with_context(|| path.display().to_string())?;
    let count = match f.end_line {
        Some(end) => (end + 1).saturating_sub(f.line),
        None => f.code.lines().count() as u32,
    };
    let first = f.line.saturating_sub(1) as usize;
    let body: Vec<&str> = text.lines().skip(first).take(count as usize).collect();
    let (file, line, end) = (&f.file, f.line, f.line + count.saturating_sub(1));
    let body = body.join("\n");
    Ok(format!(
        "### {} ({file}:{line}-{end})\n\n```\n{body}\n```\n",
        f.id
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::{atlas, temp};
    use crate::{Mode, load_atlas, triage::triage};

    fn candidate(id: &str) -> Candidate {
        Candidate {
            id: id.into(),
            kind: "god_function".into(),
            file: String::new(),
            line: 0,
            score: 1.0,
            reason: "lines=200".into(),
            commands: 0,
            tests: 0,
        }
    }

    #[test]
    fn the_pack_has_the_signature_impact_neighbours_tests_and_source() {
        let root = Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../fixtures/extract-mini"
        ));
        let a = load_atlas(&root.join("atlas-data.json")).unwrap();
        let cand = triage(&a, Mode::Struct, None, 100).unwrap();
        let cand = cand.iter().find(|c| c.id == "shop_core::validate").unwrap();
        let sidecar = MetricsSidecar::from_json(
            r#"{"schema": "repo-atlas-metrics/1",
                "profile": {"shop_core::validate": {"selfPct": 12.5, "totalPct": 30.0}}}"#,
        )
        .unwrap();
        let p = pack(&a, root, cand, Some(&sidecar)).unwrap().unwrap();
        let f = (a.base.functions.iter().find(|f| f.id == cand.id)).unwrap();
        let (line, end) = (f.line, f.end_line.unwrap());
        for want in [
            "# shop_core::validate\n",
            "- found as: hotspot (",
            &format!("- signature: {}", extract_signature(&f.code)),
            "- metrics: lines=",
            "- profile: self 12.5%, total 30%",
            " direct callers, ",
            "## Callers\n\n- shop_api::",
            "## Tests that reach it\n\n- tests::validate_rejects_empty_name (shop-core)",
            &format!("### shop_core::validate (crates/shop-core/src/lib.rs:{line}-{end})"),
            // the file's own lines, and a caller's
            &f.code,
            "### shop_api::",
        ] {
            assert!(
                p.text.contains(want),
                "{want:?} is missing from\n{}",
                p.text
            );
        }
        assert!(
            p.tests
                .iter()
                .any(|t| t.name == "tests::validate_rejects_empty_name")
        );
        assert!(
            pack(&a, root, &candidate("no::such"), None)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn the_pack_of_c_and_cpp_data_lists_the_symbols_the_function_references() {
        let dir = temp("refs");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/lib.rs"), "void bump() {}\nvoid show() {}\n").unwrap();
        let functions = [("bump", 1, "void bump() {}"), ("show", 2, "void show() {}")];
        let mut a = atlas(&functions, &[], &[], &[]);
        let p = pack(&a, &dir, &candidate("bump"), None).unwrap().unwrap();
        assert!(!p.text.contains("## Symbols it references"), "{}", p.text);
        // only a loop_hot_op candidate is told how such a loop is usually fixed
        assert!(!p.text.contains("- hint: "), "{}", p.text);
        let mut hot = candidate("bump");
        hot.kind = "loop_hot_op".into();
        let p = pack(&a, &dir, &hot, None).unwrap().unwrap();
        let want = "- found as: loop_hot_op (lines=200)\n- hint: the loop body allocates";
        assert!(
            p.text.contains(want)
                && p.text
                    .contains("out of the loop, and keep the behaviour identical.\n- signature:"),
            "{}",
            p.text
        );

        a.repo.lang = Some("cpp".into());
        let refs = serde_json::json!({
            "symbols": [
                {"symbol": "c:@S@Counter@FI@n", "name": "Counter::n", "kind": "field",
                    "file": "include/counter.h", "line": 4},
                {"symbol": "c:@S@Counter", "name": "Counter", "kind": "type",
                    "file": "include/counter.h", "line": 2}],
            "byFn": {
                "bump": [{"sym": 0, "access": 3, "lines": [1]}, {"sym": 1}],
                "show": [{"sym": 0, "access": 1}]}});
        a.refs = Some(serde_json::from_value(refs).unwrap());
        let p = pack(&a, &dir, &candidate("bump"), None).unwrap().unwrap();
        let want = "## Symbols it references\n\n\
            - field `Counter::n` (include/counter.h:4), read and written here; other functions using it: 1 (1 read, 0 write)\n\
            - type `Counter` (include/counter.h:2); other functions using it: 0 (0 read, 0 write)\n\n\
            ## Source of callers and callees\n";
        assert!(p.text.contains(want), "{}", p.text);
        // a non-const pointer or reference argument may write: told apart from a write
        let uses = &mut a.refs.as_mut().unwrap().by_fn;
        uses.get_mut("bump").unwrap()[0].access = 5;
        uses.get_mut("show").unwrap()[0].access = 4;
        let p = pack(&a, &dir, &candidate("bump"), None).unwrap().unwrap();
        let want = "(include/counter.h:4), read and possibly written here; other functions using it: 1 (0 read, 0 write, 1 may-write)\n";
        assert!(p.text.contains(want), "{}", p.text);
        // a function the index has nothing of gets no list
        a.refs.as_mut().unwrap().by_fn.remove("bump");
        let p = pack(&a, &dir, &candidate("bump"), None).unwrap().unwrap();
        assert!(!p.text.contains("## Symbols it references"), "{}", p.text);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn dhat_memory_and_ledger_precede_neighbour_source_within_the_pack_budget() {
        let dir = temp("context-ledger");
        let big = format!("fn big() {{ {} }}", "x();".repeat(8000));
        let small = "fn small() { big() }";
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/lib.rs"), format!("{small}\n{big}\n")).unwrap();
        let mut a = atlas(
            &[("small", 1, small), ("big", 2, &big)],
            &[("small", "big", 0)],
            &[],
            &[],
        );
        a.base.functions[0].symbol = Some("symbol".into());
        let mut s = MetricsSidecar::from_json(r#"{"schema":"repo-atlas-metrics/1","profileSource":"dhat",
            "profile":{"small":{"selfPct":27.1}},
            "memory":{"symbol":{"peakLiveBytes":48200000,"peakLivePct":31.4,"allocBytes":412000000,"allocPct":27.1,"blocks":120400}}}"#).unwrap();
        let cand = candidate("small");
        let ledger = format!(
            "## Previous experiments in this run\n\n{}",
            "- attempt\n".repeat(300)
        );
        let text = pack_with_ledger(&a, &dir, &cand, Some(&s), &ledger)
            .unwrap()
            .unwrap()
            .text;
        assert!(text.contains(
            "- memory: peak live 31.4% (48.2 MB), total alloc 27.1% (412.0 MB), blocks 120400"
        ));
        assert!(!text.contains("- profile:"));
        assert!(text.contains(&format!("{ledger}\n## Source of callers and callees")));
        assert!(text.len() <= CONTEXT_MAX_BYTES && !text.contains("### big ("));
        let m = s.memory.get_mut("symbol").unwrap();
        m.peak_live_bytes = None;
        m.peak_live_pct = None;
        s.profile_source = Some("perf".into());
        let text = pack(&a, &dir, &cand, Some(&s)).unwrap().unwrap().text;
        assert!(text.contains("- memory: total alloc 27.1%"));
        assert!(text.contains("- profile: self 27.1%"));
        assert!(text.contains("### big ("));
        s.profile_source = Some("dhat".into());
        s.memory.clear();
        assert!(
            pack(&a, &dir, &cand, Some(&s))
                .unwrap()
                .unwrap()
                .text
                .contains("- profile: self 27.1%")
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_large_pack_stops_at_the_limit_and_keeps_the_function_first() {
        let dir = temp("context");
        let big = format!(
            "fn big() {{\n{}}}",
            "    let é = caller_of_none();\n".repeat(2000)
        );
        let small = "fn small() {\n    big()\n}";
        let line = big.lines().count() as u32 + 1;
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/lib.rs"), format!("{big}\n{small}\n")).unwrap();
        let a = atlas(
            &[("big", 1, &big), ("small", line, small)],
            &[("small", "big", 0)],
            &[],
            &[],
        );
        let p = pack(&a, &dir, &candidate("big"), None).unwrap().unwrap();
        assert!(big.len() > CONTEXT_MAX_BYTES);
        assert!(p.text.len() <= CONTEXT_MAX_BYTES && p.text.len() > CONTEXT_MAX_BYTES - 4);
        assert!(
            p.text
                .contains("### big (src/lib.rs:1-2002)\n\n```\nfn big() {")
        );
        // a small one has everything, the caller's lines read at the caller's place in the file
        let p = pack(&a, &dir, &candidate("small"), None).unwrap().unwrap();
        assert!(p.text.contains(&format!(
            "### small (src/lib.rs:{line}-{})\n\n```\n{small}\n```",
            line + 2
        )));
        assert!(p.text.contains("## Callees\n\n- big (src/lib.rs:1)"));
        assert!(
            !p.text.contains("### big ("),
            "the callee's source does not fit"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
