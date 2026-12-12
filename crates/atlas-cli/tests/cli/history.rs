use super::*;
use pretty_assertions::assert_eq;

const CALC_A: &str = r#"//! Numbers.

/// Parses a number.
pub fn parse(s: &str) -> u64 {
    s.trim().parse().unwrap_or(0)
}

/// Adds parsed numbers.
pub fn total(items: &[&str]) -> u64 {
    items.iter().map(|s| parse(s)).sum()
}

/// One.
pub fn helper() -> u64 {
    1
}

/// Doubles.
pub fn double(n: u64) -> u64 {
    n * 2 + helper() - 1
}

#[cfg(test)]
mod tests {
    #[test]
    fn parses() {
        assert_eq!(super::parse(" 3"), 3);
    }
}
"#;

const CALC_B: &str = r#"//! Numbers.

/// Squares.
pub fn square(n: u64) -> u64 {
    n * n
}

/// Half of a parsed number.
pub fn discount(s: &str) -> u64 {
    parse(s) / 2
}

/// Parses a number.
pub fn parse(s: &str) -> u64 {
    s.trim().parse().unwrap_or(0)
}

/// Adds parsed numbers, half off.
pub fn total(items: &[&str]) -> u64 {
    items.iter().map(|s| parse(s) - discount(s)).sum()
}

/// Doubles.
pub fn double(n: u64) -> u64 {
    n * 2
}

#[cfg(test)]
mod tests {
    #[test]
    fn totals() {
        assert_eq!(super::total(&["2", "4"]), 3);
    }
}
"#;

const CALC_C: &str = r#"//! Numbers.
mod tax;
pub use tax::tax;

/// Half off.
pub fn discount(n: u64) -> u64 {
    n / 2
}

/// Parses a number.
pub fn parse(s: &str) -> u64 {
    s.trim().parse().unwrap_or(0)
}

/// Adds lengths, half off, with tax.
pub fn total(items: &[&str]) -> u64 {
    tax(discount(items.iter().map(|s| s.len() as u64).sum()))
}

#[cfg(test)]
mod tests {
    #[test]
    fn totals() {
        assert_eq!(super::total(&["55", "55"]), 2);
    }

    #[test]
    fn parses() {
        assert_eq!(super::parse(" 3"), 3);
    }
}
"#;

const TAX_C: &str = "/// Adds a tenth.\npub fn tax(n: u64) -> u64 {\n    n + n / 10\n}\n";
const TAX_S: &str =
    "/// Adds a tenth, at least one.\npub fn tax(n: u64) -> u64 {\n    n + (n / 10).max(1)\n}\n";

const MAIN_A: &str = "fn main() {\n    let n = calc::total(&[\"1\", \"2\"]);\n    println!(\"{}\", calc::double(n));\n}\n";
const MAIN_C: &str =
    "fn main() {\n    println!(\"{}\", calc::total(&[\"1\", \"2\"]) + calc::parse(\"3\"));\n}\n";
const MAIN_D: &str = "fn main() {\n    println!(\"{} {}\", extra::hello(), calc::total(&[\"1\", \"2\"]) + calc::parse(\"3\"));\n}\n";
/// Commands rooted at functions that come and go; the first one's root is added in B.
const ATLAS_TOML: &str = r#"[[commands]]
id = "square"
group = "CLI"
verb = "CLI"
label = "calc square"
root = "calc::square"

[[commands]]
id = "double"
group = "CLI"
verb = "CLI"
label = "calc double"
root = "calc::double"

[[commands]]
id = "total"
group = "CLI"
verb = "CLI"
label = "calc total"
root = "calc::total"
"#;

const WS_A: &str = "[workspace]\nresolver = \"3\"\nmembers = [\"crates/calc\", \"crates/app\"]\n";
const WS_D: &str = "[workspace]\nresolver = \"3\"\nmembers = [\"crates/calc\", \"crates/app\", \"crates/extra\"]\n";
const CALC_TOML: &str = "[package]\nname = \"calc\"\nversion = \"0.1.0\"\nedition = \"2024\"\n";
const APP_TOML_A: &str = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\ncalc = { path = \"../calc\" }\n";
const APP_TOML_D: &str = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\ncalc = { path = \"../calc\" }\nextra = { path = \"../extra\" }\n";
const EXTRA_TOML: &str = "[package]\nname = \"extra\"\nversion = \"0.1.0\"\nedition = \"2024\"\n";
const EXTRA_LIB: &str = "/// Greets.\npub fn hello() -> &'static str {\n    \"hello\"\n}\n";

/// Commits for the append test, on main: A, B (functions, edges and a command added, functions
/// changed and removed, a test replaced), C (two functions, two edges and two commands removed, a
/// new file, the old test back), D (only line numbers move in calc, a new crate), E (merges a
/// branch S made from C). The removals in C list records added in B before older ones in the
/// extracted order, and after them in the order replayed from the data. Returns (dir, [A, B, C, D, S, E]).
fn history_repo() -> (PathBuf, Vec<String>) {
    let dir = tmp("append-repo");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    git_in(&dir, &["init", "--quiet"]);
    let a = commit_files(
        &dir,
        "A first",
        &[
            ("Cargo.toml", WS_A),
            (".gitignore", "/target\n"),
            ("atlas.toml", ATLAS_TOML),
            ("crates/calc/Cargo.toml", CALC_TOML),
            ("crates/calc/src/lib.rs", CALC_A),
            ("crates/app/Cargo.toml", APP_TOML_A),
            ("crates/app/src/main.rs", MAIN_A),
        ],
    );
    let b = commit_files(
        &dir,
        "B discount (#2)",
        &[("crates/calc/src/lib.rs", CALC_B)],
    );
    let c = commit_files(
        &dir,
        "C tax",
        &[
            ("crates/calc/src/lib.rs", CALC_C),
            ("crates/calc/src/tax.rs", TAX_C),
            ("crates/app/src/main.rs", MAIN_C),
        ],
    );
    let moved = format!("// moved\n// down\n// three lines\n{CALC_C}");
    let d = commit_files(
        &dir,
        "D extra crate",
        &[
            ("Cargo.toml", WS_D),
            ("crates/calc/src/lib.rs", &moved),
            ("crates/app/Cargo.toml", APP_TOML_D),
            ("crates/app/src/main.rs", MAIN_D),
            ("crates/extra/Cargo.toml", EXTRA_TOML),
            ("crates/extra/src/lib.rs", EXTRA_LIB),
        ],
    );
    git_in(&dir, &["checkout", "--quiet", "-b", "side", &c]);
    let s = commit_files(
        &dir,
        "S tax at least one",
        &[("crates/calc/src/tax.rs", TAX_S)],
    );
    git_in(&dir, &["checkout", "--quiet", "main"]);
    git_in(
        &dir,
        &[
            "merge",
            "--quiet",
            "--no-ff",
            "-m",
            "Merge pull request #5 from side",
            "side",
        ],
    );
    let e = git_in(&dir, &["rev-parse", "HEAD"]);
    (dir, vec![a, b, c, d, s, e])
}

#[test]
fn parallel_edge_kinds_survive_full_and_appended_history() {
    if !Command::new("rust-analyzer")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        eprintln!("rust-analyzer unavailable");
        return;
    }
    let dir = own_tmp("edge-kinds").join("repo");
    std::fs::create_dir_all(&dir).unwrap();
    git_in(&dir, &["init", "--quiet"]);
    let source = |body: &str| {
        format!("fn target() {{}}\nfn run(flag: bool) {{ {body} }}\nfn main() {{ run(true); }}\n")
    };
    let call = "if flag { target() }";
    let spawn = "if !flag { std::thread::spawn(target).join().unwrap(); }";
    let part = dir.with_file_name("append.json");
    let full = dir.with_file_name("full.json");
    let first = commit_files(
        &dir,
        "call",
        &[
            (
                "Cargo.toml",
                "[package]\nname='multi'\nversion='0.1.0'\nedition='2021'\n[workspace]\n",
            ),
            (".gitignore", "/target\n/index.scip\n"),
            ("src/main.rs", &source(call)),
        ],
    );
    let second = commit_files(
        &dir,
        "both",
        &[("src/main.rs", &source(&format!("{call} {spawn}")))],
    );
    ok(&build_in(
        &dir,
        &[
            "--commits",
            &format!("{first}..{second}"),
            "--out",
            part.to_str().unwrap(),
        ],
    ));
    commit_files(&dir, "spawn", &[("src/main.rs", &source(spawn))]);
    ok(&build_in(&dir, &["--append", part.to_str().unwrap()]));
    ok(&build_in(
        &dir,
        &[
            "--commits",
            &format!("{first}..HEAD"),
            "--out",
            full.to_str().unwrap(),
        ],
    ));
    for path in [&part, &full] {
        let data: atlas_model::Atlas =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let history = atlas_model::History::new(&data);
        let call = ("call", Some("[flag]"));
        let spawn = ("spawn", Some("[!flag]"));
        let expected = [vec![call], vec![call, spawn], vec![spawn]];
        assert_eq!(history.len(), expected.len());
        for (index, want) in expected.iter().enumerate() {
            let snap = history.snapshot(index);
            let mut actual: Vec<_> = snap.edges["multi::run"]
                .iter()
                .filter(|e| e.to == "multi::target")
                .map(|e| (e.kind.as_str(), e.cond.as_deref()))
                .collect();
            actual.sort_unstable();
            assert_eq!(&actual, want);
        }
    }
}

#[test]
fn append_gives_the_same_bytes_as_one_full_build() {
    let ra = Command::new("rust-analyzer").arg("--version").output();
    if !ra.is_ok_and(|o| o.status.success()) {
        eprintln!("rust-analyzer가 없어 건너뜀");
        return;
    }
    let (dir, shas) = history_repo();
    let [a, b, c, _d, s, _e] = &shas[..] else {
        panic!()
    };
    // a failing hook in the repository (qdrant's build installs rusty-hook's) does not stop the
    // history worktrees: `git worktree add` runs post-checkout and gives its exit code
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let hook = dir.join(".git/hooks/post-checkout");
        std::fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = |n: &str| tmp(&format!("append-{n}.json"));
    let s_ = |p: &PathBuf| p.to_string_lossy().into_owned();
    let full = path("full");
    let parallel = path("parallel");
    let grown = path("grown");
    let charted = path("charted");
    let sc_dir = tmp("append-chart");
    // builds that do not read each other's data run side by side, each its own process with its
    // own temporary folder (own_tmp) for its worktrees: one after another they were 16
    // rust-analyzer runs, side by side the longest chain is the full build's 5
    let (part, grown_chart) = std::thread::scope(|scope| {
        let full_build = scope.spawn(|| {
            ok(&build_in_tmp(
                &dir,
                &["--commits", &format!("{a}..HEAD"), "--out", &s_(&full)],
                &own_tmp("append-full"),
            ))
        });
        // five snapshots in three jobs (2, 2, 1), each in its own worktree: the same bytes
        let parallel_build = scope.spawn(|| {
            ok(&build_in_tmp(
                &dir,
                &[
                    "--commits",
                    &format!("{a}..HEAD"),
                    "--jobs",
                    "3",
                    "--out",
                    &s_(&parallel),
                ],
                &own_tmp("append-parallel"),
            ))
        });
        ok(&build_in(
            &dir,
            &["--commits", &format!("{a}..{b}"), "--out", &s_(&grown)],
        ));
        let part = std::fs::read(&grown).unwrap();
        // a chart put in with --data stays through --append, its report shown again
        std::fs::write(&charted, &part).unwrap();
        let first_fn =
            serde_json::from_slice::<Value>(&part).unwrap()["base"]["functions"][0]["id"]
                .as_str()
                .unwrap()
                .to_string();
        write_tiny_chart(&sc_dir, &first_fn);
        let chart_append = scope.spawn(|| {
            ok(&run(&[
                OsString::from("build"),
                "--data".into(),
                charted.clone().into(),
                "--statechart".into(),
                sc_dir.clone().into(),
            ]));
            let chart = serde_json::from_slice::<Value>(&std::fs::read(&charted).unwrap()).unwrap()
                ["statechart"]
                .clone();
            let out = ok(&build_in_tmp(
                &dir,
                &["--append", &s_(&charted)],
                &own_tmp("append-chart"),
            ));
            (chart, out)
        });
        // to C, then in place up to HEAD
        let out = ok(&build_in(&dir, &["--append", &s_(&grown), "--to", c]));
        assert!(out.contains("이어 붙인 커밋 1 (데이터의 커밋 2)"), "{out}");
        let out = ok(&build_in(&dir, &["--append", &s_(&grown)]));
        assert!(out.contains("이어 붙인 커밋 2 (데이터의 커밋 4)"), "{out}");
        assert!(out.contains("PASS"), "{out}");
        joined(full_build);
        joined(parallel_build);
        assert!(
            std::fs::read(&parallel).unwrap() == std::fs::read(&full).unwrap(),
            "--jobs 3과 차례로 만든 데이터가 다름: {} {}",
            parallel.display(),
            full.display()
        );
        let (chart, out) = joined(chart_append);
        assert_eq!(chart["actions"][0]["functions"][0], first_fn.as_str());
        assert!(
            out.contains("상태 차트 Tiny: 상태 2, 전이 2, action 2, 규칙 0\n"),
            "{out}"
        );
        let grown_chart: Value = serde_json::from_slice(&std::fs::read(&charted).unwrap()).unwrap();
        assert_eq!(grown_chart["statechart"], chart);
        (part, grown_chart)
    });
    for role in ["append-full", "append-parallel", "append-chart"] {
        let _ = std::fs::remove_dir_all(own_tmp(role));
    }
    let want = std::fs::read(&full).unwrap();
    assert!(
        std::fs::read(&grown).unwrap() == want,
        "append와 한 번에 만든 데이터가 다름: {} {}",
        grown.display(),
        full.display()
    );
    let data: Value = serde_json::from_slice(&want).unwrap();
    assert_eq!(data["base"]["commit"]["sha"], a.as_str());
    assert_eq!(data["commits"][0]["sha"], b.as_str());
    let compare = |base: &str, head: &str| {
        let result = run(&[
            "diff",
            &s_(&full),
            "--base",
            base,
            "--head",
            head,
            "--format",
            "json",
        ]);
        ok(&result);
        result.stdout
    };
    assert_eq!(compare(a, b), compare(&a[..7], &b[..7]));
    // the merged branch's own commit is not a step of its own
    let titles: Vec<&str> = data["commits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["title"].as_str().unwrap())
        .collect();
    assert_eq!(
        titles,
        [
            "B discount (#2)",
            "C tax",
            "D extra crate",
            "Merge pull request #5 from side"
        ]
    );

    // nothing new: the data stays, and a different --out gets a copy
    let copy = path("copy");
    let _ = std::fs::remove_file(&copy);
    let out = ok(&build_in(
        &dir,
        &["--append", &s_(&grown), "--out", &s_(&copy)],
    ));
    assert!(out.contains("새 커밋 없음"), "{out}");
    assert!(std::fs::read(&copy).unwrap() == want);

    // the chart's data grown by --append is the full build's with the chart
    let mut without = grown_chart.clone();
    without.as_object_mut().unwrap().remove("statechart");
    assert!(
        serde_json::to_vec(&without).unwrap()
            == serde_json::to_vec(&serde_json::from_slice::<Value>(&want).unwrap()).unwrap()
    );
    // nothing new, but --statechart given: the chart is put in anyway
    let out = ok(&build_in(
        &dir,
        &["--append", &s_(&charted), "--statechart", &s_(&sc_dir)],
    ));
    assert!(out.contains("상태 차트 Tiny"), "{out}");

    // refusals, before any indexing
    let part_v: Value = serde_json::from_slice(&part).unwrap();
    let refuse = |data: &Value, extra: &[&str], want: &str| {
        let p = path("refused");
        std::fs::write(&p, serde_json::to_string(data).unwrap()).unwrap();
        let mut args = vec!["--append".to_string(), s_(&p)];
        args.extend(extra.iter().map(|s| s.to_string()));
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let o = build_in(&dir, &args);
        assert_eq!(o.status.code(), Some(2), "{}", text(&o.stdout));
        assert!(text(&o.stderr).contains(want), "{}", text(&o.stderr));
        assert!(std::fs::read(&p).unwrap() == serde_json::to_vec(data).unwrap());
    };
    refuse(&part_v, &["--to", a], "의 조상이 아님");
    let orphan = git_in(
        &dir,
        &["commit-tree", "-m", "orphan", &format!("{a}^{{tree}}")],
    );
    refuse(
        &with_last_commit(&part_v, &orphan[..7]),
        &[],
        "의 조상이 아님",
    );
    refuse(
        &with_last_commit(&part_v, &s[..7]),
        &[],
        "first-parent 줄기에 없음",
    );
    let mut flat = part_v.clone();
    flat.as_object_mut().unwrap().remove("commits");
    for t in flat["tests"].as_array_mut().unwrap() {
        t.as_object_mut().unwrap().remove("since");
    }
    refuse(&flat, &[], "커밋 히스토리가 없어");
    let o = build_in(
        &dir,
        &["--append", &s_(&grown), "--commits", "HEAD~1..HEAD"],
    );
    assert_eq!(o.status.code(), Some(2));
}

/// A workspace in a subfolder of its repository (a monorepo): the history worktrees index that
/// subfolder and the changed files are the workspace's only, by paths from its folder. The data is
/// the one the same commits give with the workspace at the repository's root, but for the shas.
#[test]
fn history_of_a_workspace_in_a_subfolder() {
    let ra = Command::new("rust-analyzer").arg("--version").output();
    if !ra.is_ok_and(|o| o.status.success()) {
        eprintln!("rust-analyzer가 없어 건너뜀");
        return;
    }
    let first = [
        ("Cargo.toml", WS_A),
        (".gitignore", "/target\n"),
        ("atlas.toml", ATLAS_TOML),
        ("crates/calc/Cargo.toml", CALC_TOML),
        ("crates/calc/src/lib.rs", CALC_A),
        ("crates/app/Cargo.toml", APP_TOML_A),
        ("crates/app/src/main.rs", MAIN_A),
    ];
    let second = [("crates/calc/src/lib.rs", CALC_B)];
    let fresh = |name: &str| {
        let dir = tmp(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        git_in(&dir, &["init", "--quiet"]);
        dir
    };
    let s_ = |p: &PathBuf| p.to_string_lossy().into_owned();
    let (want, got) = (tmp("sub-root.json"), tmp("sub-mono.json"));
    // the build at the repository's root and the one in the monorepo run side by side
    let (a, b, ma, mb) = std::thread::scope(|scope| {
        let root_build = scope.spawn(|| {
            let root = fresh("sub-root");
            let a = commit_files(&root, "A first", &first);
            let b = commit_files(&root, "B discount (#2)", &second);
            let range = format!("{a}..{b}");
            ok(&build_in(
                &root,
                &["--commits", &range, "--name", "ws", "--out", &s_(&want)],
            ));
            (a, b)
        });
        // the same commits under apps/ws, next to a file of the repository that changes too
        let mono = fresh("sub-mono");
        let ws = mono.join("apps/ws");
        let commit_mono = |title: &str, files: &[(&str, &str)], readme: &str| {
            std::fs::write(mono.join("README.md"), readme).unwrap();
            for (path, content) in files {
                let p = ws.join(path);
                std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                std::fs::write(&p, content).unwrap();
            }
            let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
            let o = Command::new(cargo)
                .args(["generate-lockfile", "--offline", "--quiet"])
                .current_dir(&ws)
                .output()
                .unwrap();
            assert!(o.status.success(), "{}", text(&o.stderr));
            git_in(&mono, &["add", "-A"]);
            git_in(&mono, &["commit", "--quiet", "-m", title]);
            git_in(&mono, &["rev-parse", "HEAD"])
        };
        let ma = commit_mono("A first", &first, "monorepo\n");
        let mb = commit_mono("B discount (#2)", &second, "monorepo B\n");
        let range = format!("{ma}..{mb}");
        ok(&build_in(
            &ws,
            &["--commits", &range, "--name", "ws", "--out", &s_(&got)],
        ));
        let (a, b) = joined(root_build);
        (a, b, ma, mb)
    });
    let read = |p: &PathBuf| serde_json::from_slice::<Value>(&std::fs::read(p).unwrap()).unwrap();
    let (want, got) = (read(&want), read(&got));
    let files: Vec<&str> = got["commits"][0]["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();
    assert_eq!(files, ["crates/calc/src/lib.rs"]);
    // every sha the root data cites, as long as it is written there, becomes the monorepo's
    let mut want = serde_json::to_string(&want).unwrap();
    for (r, m) in [(&a, &ma), (&b, &mb)] {
        for n in (7..=r.len()).rev() {
            want = want.replace(&format!("\"{}\"", &r[..n]), &format!("\"{}\"", &m[..n]));
        }
    }
    assert_eq!(serde_json::to_string(&got).unwrap(), want);
}

const FEAT_WS: &str = "[workspace]\nresolver = \"3\"\nmembers = [\"crates/calc\"]\n";
const FEAT_CALC_TOML: &str = "[package]\nname = \"calc\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[features]\nextra = []\n";
const FEAT_ATLAS_TOML: &str = "[[commands]]\nid = \"one\"\ngroup = \"CLI\"\nverb = \"CLI\"\nlabel = \"calc one\"\nroot = \"calc::one\"\n";
const FEAT_A: &str = "/// One.\npub fn one() -> u64 {\n    1\n}\n\n/// Two, with the feature.\n#[cfg(feature = \"extra\")]\npub fn two() -> u64 {\n    one() + 1\n}\n";
const FEAT_B: &str = "/// One.\npub fn one() -> u64 {\n    1\n}\n\n/// Two, with the feature.\n#[cfg(feature = \"extra\")]\npub fn two() -> u64 {\n    one() + 1\n}\n\n/// Three, with the feature.\n#[cfg(feature = \"extra\")]\npub fn three() -> u64 {\n    two() + 1\n}\n";
const FEAT_C: &str = "/// One.\npub fn one() -> u64 {\n    1\n}\n\n/// Three, with the feature.\n#[cfg(feature = \"extra\")]\npub fn three() -> u64 {\n    one() + 2\n}\n";

/// History and --append index every commit with the same feature options (the real
/// rust-analyzer): functions under a feature are in the data only with it, and --append refuses
/// data indexed another way.
#[test]
fn history_and_append_keep_the_feature_options() {
    let ra = Command::new("rust-analyzer").arg("--version").output();
    if !ra.is_ok_and(|o| o.status.success()) {
        eprintln!("rust-analyzer가 없어 건너뜀");
        return;
    }
    let dir = tmp("features-repo");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    git_in(&dir, &["init", "--quiet"]);
    let lib = "crates/calc/src/lib.rs";
    let a = commit_files(
        &dir,
        "A one, two",
        &[
            ("Cargo.toml", FEAT_WS),
            (".gitignore", "/target\n"),
            ("atlas.toml", FEAT_ATLAS_TOML),
            ("crates/calc/Cargo.toml", FEAT_CALC_TOML),
            (lib, FEAT_A),
        ],
    );
    let b = commit_files(&dir, "B three", &[(lib, FEAT_B)]);
    commit_files(&dir, "C no two", &[(lib, FEAT_C)]);
    let path = |n: &str| tmp(&format!("features-{n}.json"));
    let s_ = |p: &PathBuf| p.to_string_lossy().into_owned();
    let read = |p: &PathBuf| -> Value {
        serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
    };
    let ids = |d: &Value| -> Vec<String> {
        d["base"]["functions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["id"].as_str().unwrap().to_string())
            .collect()
    };
    let range = format!("{a}..HEAD");
    let (full, plain, part) = (path("full"), path("plain"), path("part"));
    // builds that do not read each other's data run side by side, each its own process with its
    // own temporary folder (own_tmp) for its worktrees: one after another they were 9
    // rust-analyzer runs, side by side the longest chain is 3
    let (full_out, out) = std::thread::scope(|scope| {
        let full_build = scope.spawn(|| {
            ok(&build_in_tmp(
                &dir,
                &[
                    "--commits",
                    &range,
                    "--features",
                    "extra",
                    "--out",
                    &s_(&full),
                ],
                &own_tmp("features-full"),
            ))
        });
        let plain_build = scope.spawn(|| {
            ok(&build_in_tmp(
                &dir,
                &["--commits", &range, "--out", &s_(&plain)],
                &own_tmp("features-plain"),
            ))
        });
        ok(&build_in(
            &dir,
            &[
                "--commits",
                &format!("{a}..{b}"),
                "--features",
                "extra",
                "--out",
                &s_(&part),
            ],
        ));
        let before = std::fs::read(&part).unwrap();
        for extra in [
            &[][..],
            &["--all-features"],
            &["--features", "extra", "--no-default-features"],
        ] {
            let mut args: Vec<String> = vec!["--append".into(), s_(&part)];
            args.extend(extra.iter().map(|s| s.to_string()));
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            let o = build_in(&dir, &args);
            assert_eq!(o.status.code(), Some(2), "{extra:?}: {}", text(&o.stdout));
            assert!(
                text(&o.stderr).contains("기존 데이터는 --features extra로 색인했고 이번 설정은"),
                "{}",
                text(&o.stderr)
            );
            assert!(std::fs::read(&part).unwrap() == before);
        }
        let out = ok(&build_in(
            &dir,
            &["--append", &s_(&part), "--features", "extra"],
        ));
        joined(plain_build);
        (joined(full_build), out)
    });
    for role in ["features-full", "features-plain"] {
        let _ = std::fs::remove_dir_all(own_tmp(role));
    }
    assert!(
        full_out.contains("색인한 cargo feature: --features extra\n"),
        "{full_out}"
    );
    let d = read(&full);
    assert_eq!(ids(&d), ["calc::one", "calc::two"]);
    assert_eq!(d["index"], serde_json::json!({"features": ["extra"]}));
    let added = &d["commits"][0]["delta"]["functions"]["added"];
    assert_eq!(added[0]["id"], "calc::three");
    let p = read(&plain);
    assert_eq!(ids(&p), ["calc::one"]);
    assert!(p.get("index").is_none());
    assert!(
        p["commits"][0]["delta"].get("functions").is_none(),
        "{}",
        p["commits"][0]
    );

    assert!(out.contains("이어 붙인 커밋 1 (데이터의 커밋 2)"), "{out}");
    assert!(
        std::fs::read(&part).unwrap() == std::fs::read(&full).unwrap(),
        "append와 한 번에 만든 데이터가 다름: {} {}",
        part.display(),
        full.display()
    );
}
