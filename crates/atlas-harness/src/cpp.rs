//! What a C or C++ repository (`repo.lang` is "c" or "cpp") needs in place of cargo: the cmake build, ctest, google/benchmark
//! read with a Mann-Whitney U test, the symbols a function references, and the atlas made from a
//! `repo-atlas update` delta.

use crate::RunArgs;
use crate::cdb_remap::{Coverage, UnitCoverage};
use crate::gate::{Bench, COMMAND_LINE_MAX};
use atlas_engine::{AtlasDelta, DeltaApplyOutcome, TestMatch, apply_delta, build_refs_index};
use atlas_model::Atlas;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

/// What ctest prints when `-R` selects nothing and `--no-tests=error` makes that a failure.
pub const NO_TESTS: &str = "No tests were found";
/// A google/benchmark change with a p-value under this is not noise.
const P_MAX: f64 = 0.05;

pub fn is_cpp(atlas: &Atlas) -> bool {
    atlas.repo.lang().is_c_family()
}

/// `--compile-commands`, or the file cmake writes into the build folder.
pub fn compile_commands(a: &RunArgs) -> PathBuf {
    (a.compile_commands.clone()).unwrap_or_else(|| a.build_dir.join("compile_commands.json"))
}

/// The cmake commands that configure (a new worktree has no build folder) and build.
pub fn cmake(build_dir: &Path) -> [Command; 2] {
    let mut configure = Command::new("cmake");
    configure.args(["-S", ".", "-B"]).arg(build_dir);
    configure.arg("-DCMAKE_EXPORT_COMPILE_COMMANDS=ON");
    let mut build = Command::new("cmake");
    build.arg("--build").arg(build_dir);
    [configure, build]
}

pub fn cmake_release(build_dir: &Path) -> [Command; 2] {
    let [mut configure, build] = cmake(build_dir);
    configure.arg("-DCMAKE_BUILD_TYPE=Release");
    #[cfg(windows)]
    if std::env::var_os("CMAKE_GENERATOR").is_none() {
        configure.args(["-G", "Ninja"]);
    }
    [configure, build]
}

/// ctest for the selected tests, in the form of `Diff::ctest`: one `-R` of their names. No
/// selection, or one too long for a command line, is every test.
pub fn ctest(build_dir: &Path, tests: &[TestMatch]) -> (Command, bool) {
    let mut c = Command::new("ctest");
    c.arg("--test-dir")
        .arg(build_dir)
        .arg("--output-on-failure");
    let regex = selected_tests_regex(tests);
    if let Some(regex) = &regex {
        c.args(["--no-tests=error", "-R", regex]);
    }
    (c, regex.is_none())
}

/// One regular expression that matches the names of `tests` and nothing else. None for no test,
/// and for more names than a command line holds.
pub(crate) fn selected_tests_regex(tests: &[TestMatch]) -> Option<String> {
    let names: Vec<String> = tests.iter().map(|t| regex_escape(&t.name)).collect();
    let regex = format!("^({})$", names.join("|"));
    (!tests.is_empty() && regex.len() <= COMMAND_LINE_MAX).then_some(regex)
}

/// A test name as ctest's regular expression reads it literally.
fn regex_escape(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if r"\.^$|()[]{}*+?".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

pub fn update_help(control_bin: &Path) -> anyhow::Result<String> {
    crate::gate::run(Command::new(control_bin).args(["update", "--help"]))
        .map_err(anyhow::Error::msg)
}

pub fn supports_compile_units(update_help: &str) -> bool {
    update_help.contains("--base-report")
}

/// Whether `update --base-report` accepts the TUs that failed before. The versions before 0.6.0 have
/// the option too, but refuse every failed TU.
pub fn supports_v060_update(update_help: &str) -> bool {
    update_help.contains("--diagnostics-out")
}

/// The TUs of the atlas, one for each configuration.
pub fn base_units(base: &Atlas) -> &[String] {
    base.compile_config.as_ref().map_or(&[], |c| &c.units)
}

/// The coverage of an atlas that came without a report: no known error in any configuration.
pub fn assumed_coverage(base: &Atlas) -> Coverage {
    let units = base_units(base).iter().map(|unit| UnitCoverage {
        unit: unit.clone(),
        status: "ok".into(),
        includes: vec![],
    });
    Coverage {
        unit_coverage: units.collect(),
        ..Default::default()
    }
}

/// Whether a changed file can be a TU or a header of one, by its extension.
pub fn is_c_file(file: &str) -> bool {
    let ext = Path::new(file).extension().unwrap_or_default();
    let ext = ext.to_ascii_lowercase();
    matches!(
        ext.to_str(),
        Some(
            "c" | "cc"
                | "cpp"
                | "cxx"
                | "c++"
                | "m"
                | "mm"
                | "h"
                | "hh"
                | "hpp"
                | "hxx"
                | "inl"
                | "inc"
                | "ipp"
                | "tpp"
                | "cuh"
        )
    )
}

pub fn check_cpp_base_compat(base: &Atlas, supports_compile_units: bool) -> anyhow::Result<()> {
    if is_cpp(base) {
        match (supports_compile_units, !base_units(base).is_empty()) {
            (true, false) => anyhow::bail!(
                "compileConfig.units is missing: add it with repo-atlas migrate, rebuild base atlas with 0.5.4+ or omit --atlas"
            ),
            (false, true) => anyhow::bail!(
                "upgrade --control-bin to 0.5.4+ or rebuild base atlas with the matching version"
            ),
            (false, false) | (true, true) => {}
        }
    }
    Ok(())
}

pub fn apply_update(base: &Atlas, delta: &str, report: &Coverage) -> Result<Atlas, String> {
    let mut head = apply(base, delta)?;
    if !base_units(base).is_empty() {
        let mut units: Vec<_> = report
            .unit_coverage
            .iter()
            .map(|u| u.unit.clone())
            .collect();
        if units.is_empty() || units.iter().any(String::is_empty) {
            return Err("missing unitCoverage in update report".into());
        }
        units.sort();
        head.compile_config.get_or_insert_default().units = units;
    }
    Ok(head)
}

/// The shell command that writes the delta of the worktree (the current folder) against `base`.
/// `base_report` is the report of the build that made `base`.
pub fn update(
    base: &Path,
    compile_commands: &Path,
    out: &Path,
    report: &Path,
    base_report: Option<&Path>,
    no_ir: bool,
) -> String {
    let flags = if no_ir { " --no-ir" } else { "" };
    let base_report = base_report.map_or_else(String::new, |p| {
        format!(" --base-report \"{}\"", p.display())
    });
    format!(
        "repo-atlas update \"{}\" . --compile-commands \"{}\"{flags} --report \"{}\"{base_report} --out \"{}\"",
        base.display(),
        compile_commands.display(),
        report.display(),
        out.display()
    )
}

/// `base` with the delta applied.
pub fn apply(base: &Atlas, delta: &str) -> Result<Atlas, String> {
    let delta: AtlasDelta =
        serde_json::from_str(delta).map_err(|e| format!("repo-atlas update delta: {e}"))?;
    match apply_delta(base, &delta) {
        DeltaApplyOutcome::Applied { atlas, .. } => Ok(*atlas),
        DeltaApplyOutcome::Mismatch { reason } => Err(format!(
            "the delta of repo-atlas update was not made against this base: {reason}"
        )),
    }
}

/// One number for each repetition of a google/benchmark JSON file: the `real_time` of its
/// `run_type == "iteration"` rows (the mean, median and stddev rows are left out) added up.
pub fn gbench_samples(json: &str) -> Result<Vec<f64>, String> {
    let v: Value = serde_json::from_str(json).map_err(|e| format!("google/benchmark JSON: {e}"))?;
    let mut by_repetition: BTreeMap<u64, f64> = BTreeMap::new();
    for row in v["benchmarks"].as_array().into_iter().flatten() {
        if row["run_type"] == "iteration"
            && let Some(time) = row["real_time"].as_f64()
        {
            *by_repetition
                .entry(row["repetition_index"].as_u64().unwrap_or(0))
                .or_default() += time;
        }
    }
    if by_repetition.is_empty() {
        return Err("google/benchmark JSON: no row with run_type \"iteration\"".into());
    }
    Ok(by_repetition.into_values().collect())
}

/// The two-sided p-value of the Mann-Whitney U test by its normal approximation: how likely two
/// sets of samples this far apart are when nothing changed.
pub fn mann_whitney_p(a: &[f64], b: &[f64]) -> f64 {
    let mut all: Vec<(f64, bool)> = (a.iter().map(|&x| (x, true)))
        .chain(b.iter().map(|&x| (x, false)))
        .collect();
    all.sort_by(|x, y| x.0.total_cmp(&y.0));
    // the ranks of a added up, equal values sharing the mean of their ranks
    let (mut rank_sum, mut i) = (0.0, 0);
    while i < all.len() {
        let j = i + all[i..].iter().take_while(|x| x.0 == all[i].0).count();
        let of_a = all[i..j].iter().filter(|x| x.1).count();
        rank_sum += (i + 1 + j) as f64 / 2.0 * of_a as f64;
        i = j;
    }
    let (n1, n2) = (a.len() as f64, b.len() as f64);
    let u = rank_sum - n1 * (n1 + 1.0) / 2.0;
    let z = (u - n1 * n2 / 2.0) / (n1 * n2 * (n1 + n2 + 1.0) / 12.0).sqrt();
    // erfc(|z| / sqrt 2), Abramowitz and Stegun 7.1.26
    let x = z.abs() / std::f64::consts::SQRT_2;
    let t = 1.0 / (1.0 + 0.3275911 * x);
    let poly =
        0.254829592 + t * (-0.284496736 + t * (1.421413741 + t * (-1.453152027 + t * 1.061405429)));
    t * poly * (-x * x).exp()
}

/// The medians of the samples taken before and after, and the p-value [`Bench::verdict`] reads.
pub fn bench(before: &[f64], after: &[f64]) -> Bench {
    let median = |s: &[f64]| {
        let mut s = s.to_vec();
        s.sort_by(f64::total_cmp);
        (s[(s.len() - 1) / 2] + s[s.len() / 2]) / 2.0
    };
    let (b, a) = (median(before), median(after));
    Bench {
        metric: "gbench real_time".into(),
        before: b,
        after: a,
        speedup_pct: (b - a) / b * 100.0,
        rss_pct: None,
        p_value: Some(mann_whitney_p(before, after)),
    }
}

/// Why a google/benchmark change is noise, when its p-value says so.
pub fn noise(p_value: f64) -> Option<String> {
    (p_value >= P_MAX).then(|| {
        format!("the benchmark's change is within its noise: Mann-Whitney U p={p_value:.3}, and under {P_MAX} is needed")
    })
}

/// The pack's list of the types, fields, globals, enumerators and macros the function references
/// (`atlas.refs`, which C and C++ data has), each with how many other functions read and write it.
pub fn refs_section(atlas: &Atlas, id: &str) -> String {
    let uses = atlas
        .refs
        .as_ref()
        .and_then(|r| Some((r, r.by_fn.get(id)?)));
    let Some((refs, uses)) = uses else {
        return String::new();
    };
    let index = build_refs_index(atlas);
    let mut out = String::from("## Symbols it references\n\n");
    for u in uses {
        let s = &refs.symbols[u.sym as usize];
        let others = index.by_sym[u.sym as usize].iter().filter(|o| o.0 != id);
        let (mut functions, mut readers, mut writers, mut may_writers) = (0, 0, 0, 0);
        for (_, access, _) in others {
            functions += 1;
            readers += access & 1;
            writers += access >> 1 & 1;
            may_writers += access >> 2 & 1;
        }
        let access = [
            "",
            ", read here",
            ", written here",
            ", read and written here",
            ", possibly written here",
            ", read and possibly written here",
            ", written here",
            ", read and written here",
        ];
        let may = if may_writers > 0 {
            format!(", {may_writers} may-write")
        } else {
            String::new()
        };
        let _ = writeln!(
            out,
            "- {} `{}` ({}:{}){}; other functions using it: {functions} ({readers} read, {writers} write{may})",
            s.kind.as_str(),
            s.name,
            s.file,
            s.line,
            access[usize::from(u.access & 7)]
        );
    }
    out + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::{atlas, run_args};
    use crate::gate::graph_gate;

    fn args(c: &Command) -> Vec<String> {
        c.get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn the_language_is_the_atlas_s_and_the_build_is_cmake_in_the_build_folder() {
        let mut a = atlas(&[("f", 1, "void f() {}")], &[], &[], &[]);
        assert!(!is_cpp(&a), "data without repo.lang is Rust data");
        for (lang, c_family) in [("cpp", true), ("c", true), ("python", false)] {
            a.repo.lang = Some(lang.into());
            assert_eq!(is_cpp(&a), c_family, "{lang}");
        }

        let run = run_args(&[]);
        let [configure, build] = cmake(&run.build_dir);
        assert_eq!(
            args(&configure),
            [
                "-S",
                ".",
                "-B",
                "build",
                "-DCMAKE_EXPORT_COMPILE_COMMANDS=ON"
            ]
        );
        assert_eq!(args(&build), ["--build", "build"]);
        assert_eq!(
            compile_commands(&run),
            Path::new("build").join("compile_commands.json")
        );
        let run = run_args(&["--build-dir", "out", "--compile-commands", "cdb.json"]);
        assert_eq!(args(&cmake(&run.build_dir)[1]), ["--build", "out"]);
        assert_eq!(
            update(
                Path::new("base.json"),
                &compile_commands(&run),
                Path::new("delta.json"),
                Path::new("report"),
                None,
                false
            ),
            r#"repo-atlas update "base.json" . --compile-commands "cdb.json" --report "report" --out "delta.json""#
        );
    }

    #[test]
    fn release_commands_and_no_ir() {
        let [configure, build] = cmake_release(Path::new("out"));
        let flags = args(&configure);
        assert!(flags.contains(&"-DCMAKE_BUILD_TYPE=Release".to_owned()));
        assert!(flags.contains(&"-DCMAKE_EXPORT_COMPILE_COMMANDS=ON".to_owned()));
        assert_eq!(
            flags.windows(2).any(|w| w == ["-G", "Ninja"]),
            cfg!(windows) && std::env::var_os("CMAKE_GENERATOR").is_none()
        );
        assert_eq!(args(&build), ["--build", "out"]);
        assert_eq!(
            update(
                Path::new("base"),
                Path::new("db"),
                Path::new("delta"),
                Path::new("report"),
                Some(Path::new("parent")),
                true
            ),
            r#"repo-atlas update "base" . --compile-commands "db" --no-ir --report "report" --base-report "parent" --out "delta""#
        );
    }

    #[test]
    fn ctest_takes_the_selected_names_as_one_regex_and_no_selection_is_every_test() {
        let test = |name: &str| TestMatch {
            name: name.into(),
            krate: None,
            framework: None,
            source: "static".into(),
            distance: None,
            entry: None,
        };
        let dir = Path::new("build");
        let (c, full) = ctest(dir, &[test("Store.Get"), test("Math/Add.Sum(1+2)")]);
        assert!(!full);
        assert_eq!(c.get_program(), "ctest");
        assert_eq!(
            args(&c),
            [
                "--test-dir",
                "build",
                "--output-on-failure",
                "--no-tests=error",
                "-R",
                r"^(Store\.Get|Math/Add\.Sum\(1\+2\))$"
            ]
        );
        let all = ["--test-dir", "build", "--output-on-failure"];
        assert_eq!(args(&ctest(dir, &[]).0), all);
        // more names than a command line holds: every test
        let many: Vec<TestMatch> = (0..2000)
            .map(|i| test(&format!("Suite.number_{i}")))
            .collect();
        let (command, full) = ctest(dir, &many);
        assert!(full);
        assert_eq!(args(&command), all);
        // the same expression, for a command that is not ctest
        assert_eq!(
            selected_tests_regex(&[test("a.b"), test("c[0]")]).unwrap(),
            r"^(a\.b|c\[0\])$"
        );
        assert_eq!(selected_tests_regex(&[]), None);
        assert_eq!(selected_tests_regex(&many), None);
        let longest = test(&"n".repeat(COMMAND_LINE_MAX - 4));
        assert_eq!(
            selected_tests_regex(std::slice::from_ref(&longest)).map(|r| r.len()),
            Some(COMMAND_LINE_MAX)
        );
        assert_eq!(selected_tests_regex(&[longest, test("n")]), None);
    }

    const GBENCH: &str = r#"{"context": {"date": "2026-12-08", "num_cpus": 8}, "benchmarks": [
        {"name": "BM_Get", "run_type": "iteration", "repetition_index": 0, "real_time": 100.0, "cpu_time": 1.0, "time_unit": "ns"},
        {"name": "BM_Put", "run_type": "iteration", "repetition_index": 0, "real_time": 10.0, "cpu_time": 1.0, "time_unit": "ns"},
        {"name": "BM_Get", "run_type": "iteration", "repetition_index": 1, "real_time": 120.0, "cpu_time": 1.0, "time_unit": "ns"},
        {"name": "BM_Put", "run_type": "iteration", "repetition_index": 1, "real_time": 12.0, "cpu_time": 1.0, "time_unit": "ns"},
        {"name": "BM_Get_mean", "run_type": "aggregate", "aggregate_name": "mean", "real_time": 110.0},
        {"name": "BM_Get_median", "run_type": "aggregate", "aggregate_name": "median", "real_time": 110.0},
        {"name": "BM_Get_stddev", "run_type": "aggregate", "aggregate_name": "stddev", "real_time": 14.1}]}"#;

    #[test]
    fn google_benchmark_json_gives_one_number_a_repetition_from_its_iteration_rows() {
        assert_eq!(gbench_samples(GBENCH), Ok(vec![110.0, 132.0]));
        let aggregates = r#"{"benchmarks": [{"run_type": "aggregate", "real_time": 1.0}]}"#;
        assert!(gbench_samples(aggregates).unwrap_err().contains("no row"));
        assert!(gbench_samples("not json").is_err());
    }

    const BEFORE: [f64; 9] = [80.0, 120.0, 90.0, 130.0, 100.0, 140.0, 85.0, 125.0, 110.0];

    #[test]
    fn mann_whitney_u_keeps_a_clear_gain_and_refuses_one_within_the_noise() {
        let low: Vec<f64> = (1..=9).map(f64::from).collect();
        let high: Vec<f64> = (10..=18).map(f64::from).collect();
        // no overlap of 9 and 9: U = 0, z = 3.576
        assert!((mann_whitney_p(&low, &high) - 0.000349).abs() < 1e-6);
        assert!((mann_whitney_p(&high, &low) - 0.000349).abs() < 1e-6);
        assert!(mann_whitney_p(&low, &low) > 0.999, "ties share their ranks");

        let fast = bench(
            &BEFORE,
            &[50.0, 51.0, 52.0, 53.0, 54.0, 55.0, 56.0, 57.0, 58.0],
        );
        assert_eq!(
            (fast.metric.as_str(), fast.before, fast.after),
            ("gbench real_time", 110.0, 54.0)
        );
        assert!(fast.p_value.unwrap() < 0.001);
        assert_eq!(fast.verdict(5.0, None), Ok(()));
        assert!(
            fast.verdict(60.0, None)
                .unwrap_err()
                .contains("50.91% faster")
        );

        // the median is 10.9% lower, and the two sets overlap almost wholly
        let noisy = bench(
            &BEFORE,
            &[78.0, 118.0, 88.0, 128.0, 98.0, 95.0, 83.0, 123.0, 104.0],
        );
        assert!(noisy.speedup_pct > 10.0);
        assert_eq!(
            noisy.verdict(5.0, None).unwrap_err(),
            "the benchmark's change is within its noise: Mann-Whitney U p=0.402, and under 0.05 is needed"
        );
        let logged = serde_json::to_value(&noisy).unwrap();
        assert!((logged["pValue"].as_f64().unwrap() - 0.4015).abs() < 1e-3);
    }

    #[test]
    fn the_delta_of_update_is_applied_to_its_base_and_no_other() {
        let functions = [("a", 1, "void a() {\n    b();\n}"), ("b", 4, "void b() {}")];
        let base = atlas(&functions, &[("a", "b", 0)], &[], &[]);
        let delta = |functions: u32| {
            format!(
                r#"{{"schema": "repo-atlas-delta/1", "base": {{"functions": {functions}, "edges": 1}},
                    "edges": {{"a": []}}}}"#
            )
        };
        let head = apply(&base, &delta(2)).unwrap();
        assert!(head.base.edges.is_empty() && head.base.functions.len() == 2);
        // the lost call is what the graph gate of a refactoring refuses
        assert!(graph_gate(&base, &head, true).is_err());
        assert_eq!(graph_gate(&base, &head, false).unwrap().len(), 1);
        assert_eq!(
            apply(&base, &delta(3)).unwrap_err(),
            "the delta of repo-atlas update was not made against this base: base_changed"
        );
        assert!(
            apply(&base, "not json")
                .unwrap_err()
                .starts_with("repo-atlas update delta: ")
        );
    }
}
