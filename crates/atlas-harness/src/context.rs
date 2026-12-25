//! One candidate's context pack: what the agent needs to know about the function, as Markdown.

use crate::triage::{
    Candidate, brief_markdown, cpu_share, external_via, file_map_mark, metric, resolve_candidate,
    resolve_macro_type_def, unattributed_cpu_pct,
};
use crate::{cpp, macro_plan};
use anyhow::Context as _;
use atlas_engine::{
    CoverageSidecar, Engine, ImpactOptions, ImpactResult, MetricsSidecar, StaticMetrics, TestMatch,
    TestsForResult, View, compute_static_metrics, extract_signature, impact, tests_for,
};
use atlas_model::Atlas;
use atlas_model::schema::Function;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt::Write as _;
use std::path::Path;

/// The largest context pack. The header, the start of the source and the [`Notes`] always have room;
/// the lists and the neighbours' source are what a large pack loses.
pub const CONTEXT_MAX_BYTES: usize = 32 * 1024;
pub const MACRO_CONTEXT_MAX_BYTES: usize = 64 * 1024;

/// What the parts that always have room may take of a pack, 32 KiB together.
const HEADER_BYTES: usize = 8 * 1024;
const SOURCE_START_BYTES: usize = 4 * 1024;
const BRIEF_BYTES: usize = 4 * 1024;
const DIFF_BYTES: usize = 4 * 1024;
const LEDGER_BYTES: usize = 8 * 1024;
const LESSONS_BYTES: usize = 4 * 1024;

/// `text`, cut to at most `max` bytes, a newline being the last of them.
fn clip(mut text: String, max: usize) -> String {
    if text.len() > max {
        text.truncate(text.floor_char_boundary(max.saturating_sub(1)));
        text.push('\n');
    }
    text
}

/// The bounded sections of a pack: `before` goes ahead of the source, `after` behind the lists.
struct Notes {
    before: String,
    after: String,
}

impl Notes {
    fn new(
        cand: &Candidate,
        diff: &ProfileDiff<'_>,
        ledger: String,
        lessons: &[String],
    ) -> anyhow::Result<Self> {
        let mut before = String::new();
        if let Some(brief) = &cand.brief {
            before = clip(
                format!("\n## Brief\n\n{}", brief_markdown(brief)),
                BRIEF_BYTES,
            );
        }
        let mut shift = String::new();
        diff.summary(&mut shift)?;
        before += &clip(shift, DIFF_BYTES);
        let mut after = clip(ledger, LEDGER_BYTES);
        if !lessons.is_empty() {
            let mut note = String::new();
            if lessons.iter().any(|l| l.contains("\n  edit: ")) {
                note = format!("{}\n", crate::ledger::EDIT_NOTE);
            }
            let lessons = format!(
                "## Lessons from earlier runs\n\n{note}- {}\n\n",
                lessons.join("\n- ")
            );
            after += &clip(lessons, LESSONS_BYTES);
        }
        Ok(Self { before, after })
    }
}

pub struct Pack {
    pub text: String,
    /// the tests that reach the function, without those only mapped to its file: what the
    /// selected-test gate runs
    pub tests: Vec<TestMatch>,
}

struct Shift {
    prev: Option<f64>,
    curr: f64,
    /// percent, when the bytes of both rounds are known
    alloc_change: Option<f64>,
    /// whether the shares are of the memory at the peak
    has_peak: bool,
}

impl Shift {
    fn delta(&self) -> f64 {
        self.curr - self.prev.unwrap_or_default()
    }

    /// The change that ranks it: of the share, else of the allocated bytes, 0 for none.
    fn sort_key(&self) -> f64 {
        match self.delta() {
            0.0 => (self.alloc_change.filter(|p| p.abs() >= 1.0)).unwrap_or(0.0),
            delta => delta,
        }
    }
}

type Channel<'a> = BTreeMap<&'a str, Shift>;

#[derive(Default)]
struct ProfileDiff<'a> {
    cpu: Channel<'a>,
    memory: Channel<'a>,
}

impl<'a> ProfileDiff<'a> {
    fn compute(atlas: &'a Atlas, prev: &'a MetricsSidecar, curr: &MetricsSidecar) -> Self {
        let mut diff = Self::default();
        if [prev, curr]
            .iter()
            .all(|s| s.profile_source.as_deref() != Some("dhat"))
        {
            diff.cpu = Self::compare(atlas, &prev.profile, &curr.profile, |a, b, _| {
                (cpu_share(a), cpu_share(b), None, false)
            });
        }
        diff.memory = Self::compare(atlas, &prev.memory, &curr.memory, |a, b, gone| {
            let peaks = a.peak_live_pct.zip(b.peak_live_pct);
            let (old, new) = peaks.unwrap_or((a.alloc_pct, b.alloc_pct));
            // 0 in a function that is still there: the profile did not tell its bytes
            let bytes = (a.alloc_bytes > 0 && (gone || b.alloc_bytes > 0))
                .then(|| (b.alloc_bytes as f64 / a.alloc_bytes as f64 - 1.0) * 100.0);
            (old, new, bytes, peaks.is_some())
        });
        diff
    }

    fn compare<T: Default>(
        atlas: &'a Atlas,
        prev: &'a BTreeMap<String, T>,
        curr: &BTreeMap<String, T>,
        shares: impl Fn(&T, &T, bool) -> (f64, f64, Option<f64>, bool),
    ) -> Channel<'a> {
        let mut shifts = Channel::new();
        if prev.is_empty() || curr.is_empty() {
            return shifts;
        }
        let zero = T::default();
        let mut record = |id: &'a str, a: Option<&T>, b: Option<&T>| {
            let (old, curr, alloc_change, has_peak) =
                shares(a.unwrap_or(&zero), b.unwrap_or(&zero), b.is_none());
            shifts.insert(
                id,
                Shift {
                    prev: a.map(|_| old),
                    curr,
                    alloc_change,
                    has_peak,
                },
            );
        };
        let mut unmatched: HashSet<_> = prev.keys().map(String::as_str).collect();
        for f in &atlas.base.functions {
            let (a, b) = (metric(prev, f), metric(curr, f));
            if a.is_none() && b.is_none() {
                continue;
            }
            unmatched.remove(f.id.as_str());
            if let Some(symbol) = &f.symbol {
                unmatched.remove(symbol.as_str());
            }
            record(&f.id, a, b);
        }
        for id in unmatched {
            record(id, Some(&prev[id]), None);
        }
        shifts
    }

    fn summary(&self, out: &mut String) -> std::fmt::Result {
        let mut heading = "\n## Profile shift since previous round (share deltas; a higher share can reflect other code getting faster)\n\n";
        for (label, channel) in [("CPU", &self.cpu), ("Memory", &self.memory)] {
            let mut ranked: Vec<_> = channel
                .iter()
                .filter(|(_, s)| s.sort_key() != 0.0)
                .collect();
            ranked.sort_by(|a, b| b.1.sort_key().abs().total_cmp(&a.1.sort_key().abs()));
            let mut counts = [0; 2];
            let mut entries = Vec::new();
            for (id, s) in ranked {
                let delta = s.delta();
                let count = &mut counts[usize::from(s.sort_key() > 0.0)];
                if *count == 3 {
                    continue;
                }
                *count += 1;
                if delta == 0.0 {
                    let of = if s.has_peak { "peak" } else { "alloc" };
                    let (p, curr) = (s.sort_key(), s.curr);
                    entries.push(format!("allocBytes {p:+.0}% `{id}` ({of} {curr:.1}%)"));
                    continue;
                }
                let bytes = s
                    .alloc_change
                    .map_or(String::new(), |p| format!(", allocBytes {p:+.0}%"));
                entries.push(format!(
                    "{delta:+.1}pp `{id}` ({:.1}% -> {:.1}%{bytes})",
                    s.prev.unwrap_or_default(),
                    s.curr
                ));
            }
            if !entries.is_empty() {
                writeln!(out, "{heading}- {label}: {}", entries.join(", "))?;
                heading = "";
            }
        }
        Ok(())
    }
}

fn annotation(channel: &Channel<'_>, f: &Function) -> String {
    if let Some(s) = channel.get(f.id.as_str())
        && let Some(prev) = s.prev
    {
        return format!(" (prev {prev:.1}%, {:+.1}pp)", s.delta());
    }
    String::new()
}

/// The share of the external leaves a function calls, when it is worth a mention, and the leaves
/// that the profile names for it.
fn external(p: &atlas_engine::ProfileMetric) -> String {
    let via = external_via(p);
    p.external_self_pct
        .filter(|&ext| ext >= 1.0)
        .map_or(String::new(), |ext| format!(", external {ext:.1}%{via}"))
}

fn block_average(m: &atlas_engine::MemoryMetric) -> String {
    let Some(blocks) = m.blocks.filter(|&b| b > 0) else {
        return String::new();
    };
    let bytes = m.alloc_bytes / blocks;
    let size = match bytes {
        0..1000 => format!("{bytes} B"),
        1000..1_000_000 => format!("{:.1} KB", bytes as f64 / 1000.0),
        _ => format!("{:.1} MB", bytes as f64 / 1_000_000.0),
    };
    format!(", avg {size}/block")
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
    if !cand.members.is_empty() {
        return pack_macro(atlas, root, cand, sidecar, ledger_section);
    }
    pack_with_diff(atlas, root, cand, sidecar, None, ledger_section)
}

pub fn pack_with_diff(
    atlas: &Atlas,
    root: &Path,
    cand: &Candidate,
    sidecar: Option<&MetricsSidecar>,
    prev_sidecar: Option<&MetricsSidecar>,
    ledger_section: &str,
) -> anyhow::Result<Option<Pack>> {
    pack_with_memory(
        atlas,
        root,
        cand,
        sidecar,
        prev_sidecar,
        ledger_section,
        &[],
    )
}

/// [`pack_with_diff`] with what earlier runs learned about the candidate, a function or a cluster.
pub fn pack_with_memory(
    atlas: &Atlas,
    root: &Path,
    cand: &Candidate,
    sidecar: Option<&MetricsSidecar>,
    prev_sidecar: Option<&MetricsSidecar>,
    ledger_section: &str,
    memory_lessons: &[String],
) -> anyhow::Result<Option<Pack>> {
    pack_with_memory_with_coverage(
        atlas,
        root,
        cand,
        sidecar,
        prev_sidecar,
        ledger_section,
        memory_lessons,
        None,
    )
}

/// [`pack_with_memory`] with the tests a coverage sidecar has.
#[allow(clippy::too_many_arguments)]
pub fn pack_with_memory_with_coverage(
    atlas: &Atlas,
    root: &Path,
    cand: &Candidate,
    sidecar: Option<&MetricsSidecar>,
    prev_sidecar: Option<&MetricsSidecar>,
    ledger_section: &str,
    memory_lessons: &[String],
    coverage: Option<&CoverageSidecar>,
) -> anyhow::Result<Option<Pack>> {
    let diff = prev_sidecar
        .zip(sidecar)
        .map(|(prev, curr)| ProfileDiff::compute(atlas, prev, curr))
        .unwrap_or_default();
    if !cand.members.is_empty() {
        return macro_with_diff(
            atlas,
            root,
            cand,
            sidecar,
            ledger_section,
            &diff,
            memory_lessons,
            coverage,
        );
    }
    let engine = Engine::new(atlas)?;
    let view = engine.view(0);
    let functions = &view.snapshot.functions;
    let id = cand.id.as_str();
    let Some(&f) = functions.get(id) else {
        return Ok(None);
    };
    let m = compute_static_metrics(atlas, &view).by_id[id];
    let imp = impact(atlas, &view, &[id], &ImpactOptions::default(), coverage);
    let tests = tests_for(atlas, &view, &[id], coverage);
    let ([caller_list, callee_list], near) = neighbours(&view, id)?;
    let mut ledger = String::new();
    if !ledger_section.is_empty() {
        writeln!(ledger, "{}\n", ledger_section.trim_end())?;
    }
    let notes = Notes::new(cand, &diff, ledger, memory_lessons)?;
    let mut lists = String::new();
    writeln!(
        lists,
        "## Callers\n\n{caller_list}\n## Callees\n\n{callee_list}"
    )?;
    writeln!(lists, "## Tests that reach it\n")?;
    let tests = list_tests(&mut lists, tests)?;
    writeln!(lists)?;
    lists.push_str(&cpp::refs_section(atlas, id));
    let header = header(cand, f, m, &imp, sidecar, &view, &diff)?;
    let mut out = clip(header, HEADER_BYTES) + &notes.before;
    let source = format!("\n## Source\n\n{}\n", slice(root, f)?);
    let left = CONTEXT_MAX_BYTES.checked_sub(out.len() + source.len() + notes.after.len());
    let Some(left) = left else {
        // the source takes all that the notes leave
        writeln!(out)?;
        out += &notes.after;
        out += &source;
        out.truncate(out.floor_char_boundary(CONTEXT_MAX_BYTES));
        return Ok(Some(Pack { text: out, tests }));
    };
    out += &source;
    out += &clip(lists, left);
    out += &notes.after;
    writeln!(out, "## Source of callers and callees\n")?;
    for g in near {
        let source = slice(root, g)?;
        if out.len() + source.len() <= CONTEXT_MAX_BYTES {
            writeln!(out, "{source}")?;
        }
    }
    out.truncate(out.floor_char_boundary(CONTEXT_MAX_BYTES));
    Ok(Some(Pack { text: out, tests }))
}

pub fn pack_macro(
    atlas: &Atlas,
    root: &Path,
    cand: &Candidate,
    sidecar: Option<&MetricsSidecar>,
    ledger_section: &str,
) -> anyhow::Result<Option<Pack>> {
    macro_with_diff(
        atlas,
        root,
        cand,
        sidecar,
        ledger_section,
        &ProfileDiff::default(),
        &[],
        None,
    )
}

/// Lists the tests, or why there are none, and gives those that can be run for the function.
fn list_tests(out: &mut String, found: TestsForResult) -> anyhow::Result<Vec<TestMatch>> {
    if let Some(reason) = found.zero_tests_reason {
        writeln!(out, "- 0 tests (reason: {})", reason.as_str())?;
    }
    for t in &found.tests {
        let krate = t.krate.as_deref().unwrap_or_default();
        writeln!(out, "- {} ({krate}){}", t.name, file_map_mark(t))?;
    }
    let mut tests = found.tests;
    tests.retain(|t| !t.is_file_map());
    Ok(tests)
}

#[allow(clippy::too_many_arguments)]
fn macro_with_diff(
    atlas: &Atlas,
    root: &Path,
    cand: &Candidate,
    sidecar: Option<&MetricsSidecar>,
    ledger_section: &str,
    diff: &ProfileDiff<'_>,
    memory_lessons: &[String],
    coverage: Option<&CoverageSidecar>,
) -> anyhow::Result<Option<Pack>> {
    let Some(cluster) = resolve_candidate(atlas, cand) else {
        return Ok(None);
    };
    let engine = Engine::new(atlas)?;
    let view = engine.view(0);
    let member_refs: Vec<_> = cluster.members.iter().map(String::as_str).collect();
    let tests = tests_for(atlas, &view, &member_refs, coverage);
    let mut members = Vec::new();
    let (mut cpu, mut u) = (0.0, 0.0);
    let (mut alloc_sum, mut peak_sum, mut all_peak) = (0.0, None, true);
    for &id in &member_refs {
        let f = view.snapshot.functions[id];
        let (c, m) = sidecar.map_or((0.0, 0.0), |s| macro_plan::shares(s, f));
        cpu += c;
        u += sidecar.map_or(0.0, |s| unattributed_cpu_pct(&view, s, f));
        if let Some(m) = sidecar.and_then(|s| metric(&s.memory, f)) {
            alloc_sum += m.alloc_pct;
            if let Some(p) = m.peak_live_pct {
                *peak_sum.get_or_insert(0.0) += p;
            } else {
                all_peak = false;
            }
        }
        members.push((f, c, m));
    }
    members.sort_by(|a, b| {
        b.1.max(b.2)
            .total_cmp(&a.1.max(a.2))
            .then(a.0.id.cmp(&b.0.id))
    });
    let mut out = format!(
        "# {}\n\n- found as: {} ({})\n",
        cluster.id, cluster.kind, cand.reason
    );
    write!(out, "- combined: CPU {cpu:.2}%, Memory ")?;
    // Shares of the peak and of all allocations do not add up.
    match peak_sum {
        None => write!(out, "{alloc_sum:.2}%")?,
        Some(peak) if !all_peak => {
            write!(out, "{alloc_sum:.2}% alloc (partial peak {peak:.2}%)")?;
        }
        Some(peak) => {
            write!(out, "{peak:.2}%")?;
            if alloc_sum > peak + 1.0 {
                write!(out, ", total alloc {alloc_sum:.2}%")?;
            }
        }
    }
    if u >= 1.0 {
        write!(out, " (+{u:.1}% unexplained inclusive)")?;
    }
    writeln!(out, "\n\n## Members\n")?;
    for (f, c, m) in &members {
        let avg = sidecar
            .and_then(|s| metric(&s.memory, f))
            .map_or(String::new(), block_average);
        write!(
            out,
            "- {} ({}:{}), CPU {c:.2}%{}, Memory {m:.2}%",
            f.id,
            f.file,
            f.line,
            annotation(&diff.cpu, f)
        )?;
        // Show the comparable allocation share when only this round has peak data.
        if let Some(shift) = diff.memory.get(f.id.as_str())
            && shift.prev.is_some()
            && shift.curr != *m
        {
            write!(out, ", alloc {:.2}%", shift.curr)?;
        }
        write!(out, "{}{avg}", annotation(&diff.memory, f))?;
        if let Some(m) = sidecar.and_then(|s| metric(&s.memory, f))
            && m.peak_live_pct == Some(0.0)
            && m.alloc_pct > 0.0
        {
            let (mb, b) = (m.alloc_bytes as f64 / 1_000_000.0, m.blocks.unwrap_or(0));
            let pct = m.alloc_pct;
            write!(out, ", churn alloc {pct:.2}% ({mb:.1} MB, blocks {b})")?;
        }
        if *c > 0.0
            && let Some(p) = sidecar.and_then(|s| metric(&s.profile, f))
        {
            out.push_str(&external(p));
        }
        writeln!(out)?;
    }
    let head = out;
    let mut out = String::new();
    writeln!(out, "\n## Cluster call graph\n")?;
    let mut boundary = BTreeSet::new();
    for e in &atlas.base.edges {
        match (
            cluster.members.contains(&e.from),
            cluster.members.contains(&e.to),
        ) {
            (true, true) => {
                let depth = e
                    .sites
                    .iter()
                    .flatten()
                    .filter_map(|s| s.loop_depth)
                    .max()
                    .unwrap_or(0);
                writeln!(out, "- {} -> {} [loopDepth={depth}]", e.from, e.to)?;
            }
            (false, true) => {
                boundary.insert(("caller", e.from.as_str()));
            }
            (true, false) => {
                boundary.insert(("callee", e.to.as_str()));
            }
            _ => {}
        }
    }
    if let Some((file, line)) = cluster
        .type_def
        .or_else(|| resolve_macro_type_def(atlas, root, &cand.id))
    {
        let source = crate::read(&root.join(&file))?;
        writeln!(out, "\n## Type definition ({file}:{line})\n\n```")?;
        for row in source
            .lines()
            .skip(line.saturating_sub(1) as usize)
            .take(80)
        {
            writeln!(out, "{row}")?;
        }
        writeln!(out, "```\n")?;
    }
    for &id in &member_refs {
        let refs = cpp::refs_section(atlas, id);
        if !refs.is_empty() {
            writeln!(out, "\n### {id}\n\n{refs}")?;
        }
    }
    writeln!(out, "\n## Tests that reach this cluster\n")?;
    let tests = list_tests(&mut out, tests)?;
    let mut ledger = String::new();
    if !ledger_section.is_empty() {
        if !ledger_section
            .trim_start()
            .starts_with("## Previous experiments in this run")
        {
            writeln!(ledger, "\n## Previous experiments in this run")?;
        }
        writeln!(ledger, "\n{}\n", ledger_section.trim_end())?;
    }
    let mut source = String::from("\n## Source of cluster members\n\n");
    for (f, ..) in members {
        if source.len() >= MACRO_CONTEXT_MAX_BYTES {
            break;
        }
        writeln!(source, "{}", slice(root, f)?)?;
    }
    let notes = Notes::new(cand, diff, ledger, memory_lessons)?;
    let lists = out;
    let mut out = clip(head, HEADER_BYTES) + &notes.before;
    let taken = out.len() + notes.after.len() + source.len().min(SOURCE_START_BYTES);
    out += &clip(lists, MACRO_CONTEXT_MAX_BYTES - taken);
    out += &notes.after;
    out += &source;
    writeln!(out, "## External callers and callees\n")?;
    for (role, id) in boundary {
        if out.len() >= MACRO_CONTEXT_MAX_BYTES {
            break;
        }
        if let Some(f) = view.snapshot.functions.get(id) {
            let sig = f
                .signature
                .clone()
                .unwrap_or_else(|| extract_signature(&f.code));
            writeln!(out, "- {role} {id} ({}:{}): {sig}", f.file, f.line)?;
        }
    }
    out.truncate(out.floor_char_boundary(MACRO_CONTEXT_MAX_BYTES));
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
    view: &View<'_>,
    diff: &ProfileDiff<'_>,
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
        .and_then(|s| metric(&s.profile, f).map(|p| (s, p)));
    if let Some((s, p)) = profile {
        let total = p
            .total_pct
            .map_or(String::new(), |t| format!(", total {t}%"));
        write!(out, "- profile: self {}%{total}{}", p.self_pct, external(p))?;
        let unattr = unattributed_cpu_pct(view, s, f);
        if unattr >= 1.0 {
            write!(out, ", unexplained inclusive ~{unattr:.1}%")?;
        }
        if p.ambiguous {
            out.push_str(" [ambiguous match]");
        }
        writeln!(out, "{}", annotation(&diff.cpu, f))?;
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
            write!(out, ", blocks {blocks}{}", block_average(m))?;
        }
        if let Some(t) = m.total_alloc_pct.filter(|&t| t > m.alloc_pct + 1.0) {
            write!(out, ", inclusive alloc {t:.1}%")?;
        }
        if m.ambiguous {
            out.push_str(" [ambiguous match]");
        }
        writeln!(out, "{}", annotation(&diff.memory, f))?;
    }
    let commands: Vec<&str> = imp.commands.iter().map(|c| c.id.as_str()).collect();
    writeln!(
        out,
        "- impact: {} direct callers, {} more behind them, risk {} ({}), commands: {}",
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

    #[test]
    fn micro_and_macro_keep_diagnostics_and_tests_before_utf8_truncation() {
        let root = temp("diff-pack");
        std::fs::create_dir_all(root.join("src")).unwrap();
        let source = root.join("src/lib.rs");
        let mut a = atlas(
            &[("a", 1, "fn a() {}"), ("b", 2, "fn b() {}")],
            &[("a", "b", 0)],
            &["a"],
            &[],
        );
        a.base.functions[0].symbol = Some("sym".into());
        let prev = MetricsSidecar::from_json(
            r#"{"schema":"repo-atlas-metrics/1",
            "profile":{"sym":{"selfPct":1},"gone":{"selfPct":20}},
            "memory":{"a":{"peakLivePct":40,"allocPct":6,"allocBytes":200},
                      "sym":{"allocPct":99},"b":{"allocPct":7},"removed":{"allocPct":8,"allocBytes":1}}}"#,
        )
        .unwrap();
        let curr = MetricsSidecar::from_json(
            r#"{"schema":"repo-atlas-metrics/1",
            "profile":{"a":{"selfPct":3,"totalPct":16,"ambiguous":true},"b":{"selfPct":7}},
            "memory":{"sym":{"peakLivePct":25,"peakLiveBytes":84,"allocPct":5,"totalAllocPct":10,
                      "allocBytes":126,"blocks":3,"ambiguous":true},
                      "b":{"allocPct":6,"peakLivePct":8,"blocks":2,"allocBytes":6800}}}"#,
        )
        .unwrap();
        let mut cluster = candidate("macro:chain:a");
        cluster.members = vec!["a".into(), "b".into()];
        let ledger = "## Previous experiments in this run\n\n- previous";
        let render = |c| {
            pack_with_diff(&a, &root, c, Some(&curr), Some(&prev), ledger)
                .unwrap()
                .unwrap()
        };
        std::fs::write(&source, "fn a() {}\nfn b() {}").unwrap();
        let micro = candidate("a");
        assert!(
            render(&micro)
                .text
                .contains(&format!("{ledger}\n\n## Source of callers and callees"))
        );
        std::fs::write(&source, "한".repeat(MACRO_CONTEXT_MAX_BYTES)).unwrap();
        for (c, limit) in [
            (&micro, CONTEXT_MAX_BYTES),
            (&cluster, MACRO_CONTEXT_MAX_BYTES),
        ] {
            let p = render(c);
            assert_eq!(p.tests[0].name, "tests::a");
            let text = p.text;
            assert!((limit - 2..=limit).contains(&text.len()) && text.ends_with('한'));
            let (header, shift) = text
                .split_once("## Profile shift since previous round")
                .unwrap();
            assert!(shift.contains(
                "- CPU: -20.0pp `gone` (20.0% -> 0.0%), +7.0pp `b` (0.0% -> 7.0%), +2.0pp `a`"
            ));
            assert!(shift.contains("- Memory: -15.0pp `a` (40.0% -> 25.0%, allocBytes -37%), -8.0pp `removed` (8.0% -> 0.0%, allocBytes -100%)"));
            assert!(!shift.contains("`sym`"));
            if c.members.is_empty() {
                assert!(header.contains("- profile: self 3%, total 16%, unexplained inclusive ~6.0% [ambiguous match] (prev 1.0%, +2.0pp)"));
                assert!(header.contains("blocks 3, avg 42 B/block, inclusive alloc 10.0% [ambiguous match] (prev 40.0%, -15.0pp)"));
            } else {
                assert!(header.contains(
                    "- combined: CPU 10.00%, Memory 33.00% (+6.0% unexplained inclusive)"
                ));
                assert!(
                    header.contains(
                        "Memory 8.00%, alloc 6.00% (prev 7.0%, -1.0pp), avg 3.4 KB/block"
                    )
                );
                assert!(header.contains("CPU 3.00% (prev 1.0%, +2.0pp), Memory 25.00% (prev 40.0%, -15.0pp), avg 42 B/block"));
            }
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn channel_availability_is_independent_and_mixed_peak_data_uses_alloc() {
        let a = atlas(&[("a", 1, "fn a() {}")], &[], &[], &[]);
        let mut prev = MetricsSidecar::from_json(
            r#"{"schema":"repo-atlas-metrics/1","profileSource":"dhat",
            "profile":{"a":{"selfPct":10}},"memory":{"a":{"allocPct":4,"peakLivePct":20}}}"#,
        )
        .unwrap();
        let mut curr = MetricsSidecar::from_json(
            r#"{"schema":"repo-atlas-metrics/1",
            "profile":{"a":{"selfPct":6}},"memory":{"a":{"allocPct":5}}}"#,
        )
        .unwrap();
        let diff = ProfileDiff::compute(&a, &prev, &curr);
        assert!(diff.cpu.is_empty());
        assert_eq!(diff.memory["a"].delta(), 1.0);
        assert_eq!(diff.memory["a"].alloc_change, None);
        curr.memory.clear();
        let mut out = String::new();
        ProfileDiff::compute(&a, &curr, &prev)
            .summary(&mut out)
            .unwrap();
        assert!(out.is_empty());
        prev.profile_source = None;
        assert_eq!(
            ProfileDiff::compute(&a, &prev, &curr).cpu["a"].delta(),
            -4.0
        );
        curr.profile.clear();
        assert!(ProfileDiff::compute(&a, &prev, &curr).cpu.is_empty());
    }

    #[test]
    fn a_change_of_allocated_bytes_shows_where_the_share_stays() {
        let functions = [("a", 1, ""), ("b", 2, ""), ("c", 3, "")];
        let a = atlas(&functions, &[], &[], &[]);
        let side = |a: u32, b: u32, c: u32| {
            MetricsSidecar::from_json(&format!(
                r#"{{"schema":"repo-atlas-metrics/1","memory":{{
                "a":{{"allocPct":9,"peakLivePct":0,"allocBytes":{a}}},
                "b":{{"allocPct":5,"allocBytes":{b}}},"c":{{"allocPct":5,"allocBytes":{c}}}}}}}"#
            ))
            .unwrap()
        };
        let (prev, curr) = (side(200, 1000, 100), side(100, 1005, 150));
        let mut out = String::new();
        ProfileDiff::compute(&a, &prev, &curr)
            .summary(&mut out)
            .unwrap();
        assert!(
            out.ends_with(
                "- Memory: allocBytes -50% `a` (peak 0.0%), allocBytes +50% `c` (alloc 5.0%)\n"
            ),
            "{out}"
        );
    }

    #[test]
    fn bytes_that_one_round_does_not_tell_are_no_change() {
        let a = atlas(&[("a", 1, ""), ("b", 2, "")], &[], &[], &[]);
        let side = |memory: &str| {
            let text = format!(r#"{{"schema":"repo-atlas-metrics/1","memory":{{{memory}}}}}"#);
            MetricsSidecar::from_json(&text).unwrap()
        };
        let prev = side(
            r#""a":{"allocPct":9,"allocBytes":200},"b":{"allocPct":5},"gone":{"allocPct":2,"allocBytes":7}"#,
        );
        let curr = side(r#""a":{"allocPct":9},"b":{"allocPct":5,"allocBytes":100}"#);
        let diff = ProfileDiff::compute(&a, &prev, &curr);
        for id in ["a", "b"] {
            assert_eq!(diff.memory[id].alloc_change, None, "{id}");
        }
        assert_eq!(diff.memory["gone"].alloc_change, Some(-100.0));
        let mut out = String::new();
        diff.summary(&mut out).unwrap();
        assert!(
            out.ends_with("- Memory: -2.0pp `gone` (2.0% -> 0.0%, allocBytes -100%)\n"),
            "{out}"
        );
    }

    #[test]
    fn a_cluster_adds_up_only_shares_of_the_same_whole() {
        let root = temp("mixed-memory");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/lib.rs"), "fn a() {}\nfn b() {}").unwrap();
        let functions = [("a", 1, "fn a() {}"), ("b", 2, "fn b() {}")];
        let a = atlas(&functions, &[("a", "b", 0)], &[], &[]);
        let mut cluster = candidate("macro:chain:a");
        cluster.members = vec!["a".into(), "b".into()];
        for (memory, want) in [
            (
                r#""a":{"peakLivePct":30,"allocPct":4},"b":{"allocPct":9}"#,
                "Memory 13.00% alloc (partial peak 30.00%)\n",
            ),
            (
                r#""a":{"peakLivePct":30,"allocPct":4},"b":{"peakLivePct":2,"allocPct":9}"#,
                "Memory 32.00%\n",
            ),
            (r#""a":{"peakLivePct":30,"allocPct":4}"#, "Memory 30.00%\n"),
            (
                r#""a":{"allocPct":4},"b":{"allocPct":9}"#,
                "Memory 13.00%\n",
            ),
        ] {
            let text = format!(r#"{{"schema":"repo-atlas-metrics/1","memory":{{{memory}}}}}"#);
            let s = MetricsSidecar::from_json(&text).unwrap();
            let pack = pack_with_diff(&a, &root, &cluster, Some(&s), None, "").unwrap();
            let text = pack.unwrap().text;
            assert!(
                text.contains(&format!("- combined: CPU 0.00%, {want}")),
                "{text}"
            );
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn packs_tell_churn_external_cpu_and_mapped_tests_apart() {
        let root = temp("churn-pack");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/lib.rs"), "fn a() {}\nfn b() {}").unwrap();
        let a = atlas(
            &[("a", 1, "fn a() {}"), ("b", 2, "fn b() {}")],
            &[("a", "b", 0)],
            &[],
            &[],
        );
        let s = MetricsSidecar::from_json(
            r#"{"schema":"repo-atlas-metrics/1",
            "profile":{"a":{"selfPct":1,"externalSelfPct":20}},
            "memory":{"a":{"peakLivePct":0,"allocPct":50,"allocBytes":12300000,"blocks":100},
                      "b":{"peakLivePct":3,"allocPct":3}}}"#,
        )
        .unwrap();
        let cov = CoverageSidecar::from_json(
            r#"{"schema":"repo-atlas-coverage/1",
            "tests":[{"id":"suite","mappedFiles":["src/lib.rs"]}]}"#,
        )
        .unwrap();
        let micro = candidate("a");
        let mut cluster = candidate("macro:chain:a");
        cluster.members = vec!["a".into(), "b".into()];
        let render = |c: &Candidate, cov: Option<&CoverageSidecar>| {
            pack_with_memory_with_coverage(&a, &root, c, Some(&s), None, "", &[], cov)
                .unwrap()
                .unwrap()
        };
        for c in [&micro, &cluster] {
            let p = render(c, Some(&cov));
            assert!(p.text.contains("- suite () [file_map]\n"), "{}", p.text);
            assert!(p.tests.is_empty());
            let p = render(c, None);
            assert!(p.text.contains("- 0 tests (reason: "), "{}", p.text);
        }
        let text = render(&micro, None).text;
        assert!(
            text.contains("- profile: self 1%, external 20.0%\n"),
            "{text}"
        );
        let text = render(&cluster, None).text;
        for want in [
            "- combined: CPU 21.00%, Memory 3.00%, total alloc 53.00%\n",
            ", churn alloc 50.00% (12.3 MB, blocks 100), external 20.0%\n",
        ] {
            assert!(text.contains(want), "{want} missing in {text}");
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn packs_name_the_external_leaves_that_a_profile_has() {
        let root = temp("external-leaves");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/lib.rs"), "fn a() {}\nfn b() {}").unwrap();
        let a = atlas(
            &[("a", 1, "fn a() {}"), ("b", 2, "fn b() {}")],
            &[("a", "b", 0)],
            &[],
            &[],
        );
        let s = MetricsSidecar::from_json(
            r#"{"schema":"repo-atlas-metrics/1","profile":{
            "a":{"selfPct":1,"externalSelfPct":20,"externalCallees":[
                {"symbol":"memcpy","pct":12.34},{"symbol":"malloc","pct":5}]},
            "b":{"selfPct":3,"externalSelfPct":0.5,"externalCallees":[
                {"symbol":"free","pct":0.5}]}}}"#,
        )
        .unwrap();
        let mut cluster = candidate("macro:chain:a");
        cluster.members = vec!["a".into(), "b".into()];
        let render = |c: &Candidate| {
            let pack = pack_with_diff(&a, &root, c, Some(&s), None, "").unwrap();
            pack.unwrap().text
        };
        let via = ", external 20.0% (via `memcpy` 12.3%, `malloc` 5.0%)\n";
        let text = render(&candidate("a"));
        assert!(text.contains(&format!("- profile: self 1%{via}")), "{text}");
        // an external share under 1% is not mentioned, and neither are its leaves
        let text = render(&cluster);
        assert!(text.contains(via) && !text.contains("`free`"), "{text}");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn summary_limits_each_direction_without_limiting_annotations() {
        let a = atlas(
            &[
                ("a", 1, "fn a() {}"),
                ("b", 2, "fn b() {}"),
                ("c", 3, "fn c() {}"),
                ("d", 4, "fn d() {}"),
                ("e", 5, "fn e() {}"),
            ],
            &[],
            &[],
            &[],
        );
        let prev = MetricsSidecar::from_json(
            r#"{"schema":"repo-atlas-metrics/1","profile":{
            "a":{"selfPct":1},"b":{"selfPct":2},"old1":{"selfPct":1},"old2":{"selfPct":2},
            "old3":{"selfPct":3},"old4":{"selfPct":4}}}"#,
        )
        .unwrap();
        let curr = MetricsSidecar::from_json(r#"{"schema":"repo-atlas-metrics/1","profile":{
            "a":{"selfPct":1.1},"b":{"selfPct":2},"c":{"selfPct":3},"d":{"selfPct":4},"e":{"selfPct":5}}}"#).unwrap();
        let diff = ProfileDiff::compute(&a, &prev, &curr);
        let mut out = String::new();
        diff.summary(&mut out).unwrap();
        assert_eq!(out.matches("pp `").count(), 6);
        for id in ["c", "d", "e", "old2", "old3", "old4"] {
            assert!(out.contains(&format!("`{id}`")));
        }
        assert_eq!(
            annotation(&diff.cpu, &a.base.functions[0]),
            " (prev 1.0%, +0.1pp)"
        );
        assert_eq!(
            annotation(&diff.cpu, &a.base.functions[1]),
            " (prev 2.0%, +0.0pp)"
        );
    }

    #[test]
    fn macro_pack_orders_evidence_and_truncates_only_the_prompt() {
        let root = temp("macro-pack");
        std::fs::create_dir_all(root.join("src")).unwrap();
        let first = "fn a() { b(); }";
        let second = "fn b() { ext(); }";
        let source = root.join("src/lib.rs");
        std::fs::write(&source, format!("{first}\n{second}")).unwrap();
        std::fs::write(
            root.join("types.h"),
            format!(
                "// header\nstruct Item {{\n{}line_81",
                "int n;\n".repeat(79)
            ),
        )
        .unwrap();
        let mut a = atlas(
            &[
                ("outer", 4, "fn outer() {}"),
                ("a", 1, first),
                ("b", 2, second),
                ("ext", 7, "fn ext() {}"),
            ],
            &[("outer", "a", 0), ("a", "b", 3), ("b", "ext", 0)],
            &["a", "b", "outer"],
            &[],
        );
        a.refs = Some(
            serde_json::from_value(serde_json::json!({
                "symbols":[{"symbol":"item","name":"Item","kind":"type","file":"types.h","line":2}],
                "byFn":{"a":[{"sym":0}],"b":[{"sym":0}]}
            }))
            .unwrap(),
        );
        let s = MetricsSidecar::from_json(
            r#"{"schema":"repo-atlas-metrics/1",
            "profile":{"a":{"selfPct":3},"b":{"selfPct":7}},"memory":{"b":{"allocPct":13}}}"#,
        )
        .unwrap();
        let mut c = candidate("macro:type:item");
        c.kind = "macro_type".into();
        c.members = vec!["a".into(), "b".into()];
        let ledger = "## Previous experiments in this run\n\n- previous";
        let p = pack_macro(&a, &root, &c, Some(&s), ledger)
            .unwrap()
            .unwrap();
        let mut tail = p.text.as_str();
        for want in [
            "# macro:type:item",
            "macro_type",
            "CPU 10.00%, Memory 13.00%",
            "b (src/lib.rs:2)",
            "## Cluster call graph",
            "a -> b [loopDepth=3]",
            "## Type definition (types.h:2)",
            "struct Item",
            "## Symbols it references",
            "## Tests that reach this cluster",
            "tests::outer",
            ledger,
            "## Source of cluster members",
            second,
            first,
            "## External callers and callees",
            "ext (src/lib.rs:7): fn ext",
        ] {
            tail = tail
                .split_once(want)
                .unwrap_or_else(|| panic!("{want} missing in {}", p.text))
                .1;
        }
        assert!(p.text.contains("outer (src/lib.rs:4): fn outer"));
        assert!(!p.text.contains("line_81"));
        assert_eq!(p.text.matches("## Previous experiments").count(), 1);
        assert_eq!(p.tests.len(), 3);
        let huge = "한".repeat(MACRO_CONTEXT_MAX_BYTES);
        std::fs::write(&source, format!("{first}\n{huge}")).unwrap();
        let truncated = pack_with_ledger(&a, &root, &c, Some(&s), ledger)
            .unwrap()
            .unwrap();
        assert!(truncated.text.contains(ledger) && !truncated.text.contains(first));
        assert!(
            (MACRO_CONTEXT_MAX_BYTES - 2..=MACRO_CONTEXT_MAX_BYTES).contains(&truncated.text.len())
        );
        assert_eq!(p.tests, truncated.tests);
        a.tests.as_mut().unwrap()[0].name = huge;
        let p = pack_macro(&a, &root, &c, None, "").unwrap().unwrap();
        // a list of any length leaves room for the start of the source
        let (_, source) = p.text.split_once("## Source of cluster members").unwrap();
        assert!(source.contains(first) && p.text.len() <= MACRO_CONTEXT_MAX_BYTES);
        assert_eq!(
            p.tests,
            tests_for(&a, &Engine::new(&a).unwrap().view(0), &["a", "b"], None).tests
        );
        c.members.push("gone".into());
        assert!(pack_macro(&a, &root, &c, None, "").unwrap().is_none());
        std::fs::remove_dir_all(root).unwrap();
    }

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
            members: vec![],
            type_def: None,
            brief: None,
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
    fn a_brief_the_ledger_and_lessons_have_room_beside_the_start_of_a_large_source() {
        use crate::triage::{CandidateBrief, Confidence};
        let dir = temp("context-notes");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let write = |n: usize| {
            let body = format!("fn a() {{ {} }}\nfn b() {{}}\n", "한".repeat(n));
            std::fs::write(dir.join("src/lib.rs"), body).unwrap();
        };
        let mut a = atlas(
            &[("a", 1, "fn a() {}"), ("b", 2, "fn b() {}")],
            &[("a", "b", 0)],
            &["a"],
            &[],
        );
        // the lists alone would fill the pack
        a.tests.as_mut().unwrap()[0].name = "é".repeat(MACRO_CONTEXT_MAX_BYTES);
        let side = |pct: u32| {
            MetricsSidecar::from_json(&format!(
                r#"{{"schema":"repo-atlas-metrics/1","profile":{{"a":{{"selfPct":{pct}}}}}}}"#
            ))
            .unwrap()
        };
        let (prev, curr) = (side(3), side(9));
        let ledger = "## Previous experiments in this run\n\n- tried\n";
        for (members, max) in [
            (vec![], CONTEXT_MAX_BYTES),
            (vec!["a".to_string(), "b".into()], MACRO_CONTEXT_MAX_BYTES),
        ] {
            let mut c = candidate("a");
            c.members = members;
            let mut brief = CandidateBrief {
                evidence: vec!["measured".into()],
                hypothesis: "reuse the buffer".into(),
                side_effects: vec![],
                confidence: Confidence::High,
                relevant_tests: vec![],
                tests_reason: None,
                suggested_benchmark: None,
                affected_commands: vec![],
            };
            let pack = |c: &Candidate, lessons: &[String]| {
                let p = pack_with_memory(&a, &dir, c, Some(&curr), Some(&prev), ledger, lessons)
                    .unwrap()
                    .unwrap();
                assert!(p.text.len() <= max);
                assert_eq!(p.tests.len(), 1);
                assert_eq!(p.tests[0].name.len(), 2 * MACRO_CONTEXT_MAX_BYTES);
                p.text
            };
            let source = "### a (src/lib.rs:1-1)\n\n```\nfn a() { 한";
            let lesson = "## Lessons from earlier runs\n\n- hoisting failed\n";
            c.brief = Some(brief.clone());
            for n in [1, MACRO_CONTEXT_MAX_BYTES] {
                write(n);
                let text = pack(&c, &["hoisting failed".into()]);
                let mut rest = text.as_str();
                for want in [
                    "## Brief\n\n- hypothesis: reuse the buffer\n",
                    "## Profile shift since previous round",
                ] {
                    rest = rest.split_once(want).expect(want).1;
                }
                let notes = rest.split_once("- tried\n").expect("ledger").1;
                assert!(notes.contains(lesson) && rest.contains(source), "{n}");
                assert!(!text.contains(crate::ledger::EDIT_NOTE));
            }
            // a lesson that shows an edit brings the sentence about edits
            let edited = "fail: slow\n  edit: a.cc (+1 -0)\n    + x();";
            let text = pack(&c, &["commit".into(), edited.into()]);
            let note = crate::ledger::EDIT_NOTE;
            let lessons = format!("## Lessons from earlier runs\n\n{note}\n- commit\n- {edited}\n");
            assert!(text.contains(&lessons), "{text}");
            // every note longer than its share, at any alignment of its characters
            for pad in 0..3 {
                brief.hypothesis = "x".repeat(pad) + &"한".repeat(MACRO_CONTEXT_MAX_BYTES);
                c.brief = Some(brief.clone());
                let text = pack(
                    &c,
                    &["y".repeat(pad) + &"한".repeat(MACRO_CONTEXT_MAX_BYTES)],
                );
                assert!(text.len() > max - 4);
                let (_, source) = text.split_once(source).expect("source start");
                assert!(source.len() > SOURCE_START_BYTES / 2);
                assert!(text.contains("## Lessons") && text.contains("- tried\n"));
            }
        }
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
