//! C3-1: the history fixture (fixtures/cpp-history, made into a git repository by its
//! make-repo.sh) built commit by commit, against the hand-written expected.json: how each commit
//! got its compile commands, how many units the parse cache saved, and each commit's diff (changed
//! functions, impact, tests, verdict, ctest command). The data is the same with the cache, without
//! it, on a second run, through `Append`, and for the last commit as a single build.
//! Without libclang, cmake or git the test says so and passes.
use atlas_common::config::Config;
use atlas_cpp::cache::Cache;
use atlas_cpp::history::{
    Commands, HistoryBuilt, HistoryOptions, Outcome, Range, build_history, build_history_owned,
};
use atlas_engine::Engine;
use atlas_model::schema::{Atlas, BaseCommit, Repo};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

fn fixture(rel: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures")
        .join(rel)
}

fn skip() -> bool {
    if let Err(e) = atlas_cpp::libclang_available() {
        eprintln!("SKIP: libclang이 없어 C/C++ 히스토리 사례를 건너뜀: {e}");
        return true;
    }
    for tool in ["cmake", "git", "bash"] {
        if std::process::Command::new(tool)
            .arg("--version")
            .output()
            .is_err()
        {
            eprintln!("SKIP: {tool}이 없어 C/C++ 히스토리 사례를 건너뜀");
            return true;
        }
    }
    false
}

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("atlas-cpp-c31-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

/// The fixture's repository in a new folder.
fn make_repo(dir: &Path) {
    // Use Git's shell so native paths reach Git Bash on Windows.
    let out = std::process::Command::new("git")
        .args(["-c", "alias.atlas-fixture=!bash", "atlas-fixture"])
        .arg(fixture("cpp-history/make-repo.sh"))
        .arg(dir)
        .output()
        .expect("make-repo.sh");
    assert!(
        out.status.success(),
        "make-repo.sh: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn config(repo: &Path) -> Config {
    let text = std::fs::read_to_string(repo.join("atlas.toml")).unwrap_or_default();
    Config::from_toml(&text).expect("config")
}

fn repo_record() -> Repo {
    Repo {
        name: "cpp-history".into(),
        badge: None,
        example: None,
        version: None,
        lang: None,
        library: None,
    }
}

fn history(repo: &Path, config: &Config, cache: Option<&Cache>, range: Range) -> HistoryBuilt {
    built(build_history(&options(repo, config, cache, range)))
}

fn options<'a>(
    repo: &Path,
    config: &'a Config,
    cache: Option<&'a Cache>,
    range: Range,
) -> HistoryOptions<'a> {
    HistoryOptions {
        options: atlas_cpp::Options {
            dir: repo.to_path_buf(),
            compile_commands: None,
            jobs: 1,
            worker: None,
            repo: repo_record(),
            commit: BaseCommit {
                sha: String::new(),
                title: None,
                pr: None,
                merged_at: None,
            },
            config,
        },
        range,
        cache,
    }
}

fn built(outcome: anyhow::Result<Outcome>) -> HistoryBuilt {
    match outcome.expect("history") {
        Outcome::Built(h) => *h,
        Outcome::UpToDate { last } => panic!("새 커밋 없음: {last}"),
    }
}

fn expected() -> Value {
    let text = std::fs::read_to_string(fixture("cpp-history/expected.json")).expect("expected");
    serde_json::from_str(&text).expect("expected.json JSON")
}

fn commands_word(c: Commands) -> &'static str {
    match c {
        Commands::Configured => "configured",
        Commands::ConfigureKept => "kept",
        Commands::Tracked => "tracked",
        Commands::Reused => "reused",
    }
}

fn value(a: &Atlas) -> Value {
    serde_json::to_value(a).expect("data")
}

/// What expected.json says of a diff, from the engine's.
fn diff_summary(engine: &Engine<'_>, bi: usize, hi: usize) -> Value {
    let d = engine.diff(bi, hi);
    let g = atlas_engine::golden::diff(&d);
    let impact: Vec<Value> = d
        .impact
        .iter()
        .map(|x| json!({"command": x.command, "kind": x.kind.as_str(), "d": x.d, "via": x.via}))
        .collect();
    let tests: Vec<Value> = d
        .tests
        .iter()
        .map(|t| {
            let reason = match &t.reason {
                atlas_engine::Reason::Coverage => "coverage".to_string(),
                atlas_engine::Reason::New => "new".to_string(),
                atlas_engine::Reason::Call { d, .. } => format!("call {d}"),
                atlas_engine::Reason::Dep { id, kind } => format!("dep {} {id}", kind.as_str()),
                atlas_engine::Reason::InputFile { path } => format!("inputFile {path}"),
                atlas_engine::Reason::Data { group, .. } => format!("data {group}"),
            };
            json!({"name": t.name, "reason": reason})
        })
        .collect();
    let mut v = json!({
        "added": g["functions"]["added"],
        "modified": g["functions"]["modified"],
        "removed": g["functions"]["removed"],
        "edgesAdded": g["edges"]["added"],
        "edgesRemoved": g["edges"]["removed"],
        "impact": impact,
        "tests": tests,
        "verdict": g["verdict"],
        "ctest": d.test_command(engine.atlas().repo.lang()),
    });
    let hit: Vec<&str> = g["rules"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| r["hit"] == true && r["level"] != "info")
        .filter_map(|r| r["id"].as_str())
        .collect();
    if !hit.is_empty() {
        v["rulesHit"] = json!(hit);
    }
    v
}

#[test]
fn history_cache_and_diffs_match_the_answers() {
    if skip() {
        return;
    }
    let repo = temp("repo");
    make_repo(&repo);
    let config = config(&repo);
    let cache_dir = temp("cache");
    let cache = Cache::open(&cache_dir).expect("cache");
    let exp = expected();
    let steps = exp["commits"].as_array().expect("commits");
    let n = steps.len();
    let range = || Range::Commits(format!("HEAD~{}..HEAD", n - 1));

    // 1. an empty cache: what each commit parses
    let first = history(&repo, &config, Some(&cache), range());
    assert_eq!(first.snapshots, n);
    let got: Vec<Value> = first
        .steps
        .iter()
        .map(|s| {
            let c = s.cache.as_ref().expect("cache stats");
            json!({"commands": commands_word(s.commands), "parsed": c.parsed, "hits": c.hits})
        })
        .collect();
    let want: Vec<Value> = steps
        .iter()
        .map(|s| json!({"commands": s["commands"], "parsed": s["parsed"], "hits": s["hits"]}))
        .collect();
    assert_eq!(got, want, "커밋마다 컴파일 명령과 파싱 수");
    let data = value(&first.built.atlas);
    let checked = atlas_model::validate(&data);
    assert!(checked.ok(), "validate: {:?}", checked.errors);
    assert_eq!(data["repo"]["lang"], "cpp");
    let titles: Vec<&str> = data["commits"]
        .as_array()
        .expect("commits")
        .iter()
        .filter_map(|c| c["title"].as_str())
        .collect();
    let want_titles: Vec<&str> = steps[1..]
        .iter()
        .filter_map(|s| s["title"].as_str())
        .collect();
    assert_eq!(titles, want_titles);

    // 2. the base snapshot and each commit's diff
    let atlas = &first.built.atlas;
    let mut ids: Vec<&str> = atlas.base.functions.iter().map(|f| f.id.as_str()).collect();
    ids.sort_unstable();
    let mut want_ids: Vec<&str> = steps[0]["functions"]
        .as_array()
        .expect("functions")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    want_ids.sort_unstable();
    assert_eq!(ids, want_ids, "기준 스냅샷의 함수");
    let cmds: Vec<&str> = atlas.base.commands.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(json!(cmds), steps[0]["commandIds"]);
    let tests: Vec<&str> = atlas
        .tests
        .iter()
        .flatten()
        .map(|t| t.name.as_str())
        .collect();
    assert_eq!(
        json!(tests),
        json!(["Calc.Add", "Calc.Mul", "Parse.Simple", "Stats.Sum"]),
        "마지막 스냅샷의 시험"
    );
    let engine = Engine::new(atlas).expect("engine");
    for (i, s) in steps.iter().enumerate().skip(1) {
        assert_eq!(
            diff_summary(&engine, i - 1, i),
            s["diff"],
            "커밋 {} ({})",
            s["step"],
            s["title"]
        );
    }

    // 3. a second run parses nothing and gives the same data
    let second = history(&repo, &config, Some(&cache), range());
    for s in &second.steps {
        let c = s.cache.as_ref().expect("cache stats");
        assert_eq!((c.parsed, c.hits), (0, c.hits), "두 번째 실행 {}", s.sha);
    }
    assert_eq!(value(&second.built.atlas), data, "두 번째 실행의 데이터");

    // 4. without the cache: the same data
    let plain = history(&repo, &config, None, range());
    assert!(plain.steps.iter().all(|s| s.cache.is_none()));
    assert_eq!(value(&plain.built.atlas), data, "캐시 없이 만든 데이터");

    // 5. the first commits, then the rest appended: the same data
    let head = history(
        &repo,
        &config,
        Some(&cache),
        Range::Commits(format!("HEAD~{}..HEAD~2", n - 1)),
    );
    let append = |data: &Atlas| Range::Append {
        data: Box::new(data.clone()),
        to: None,
    };
    let appended = history(&repo, &config, Some(&cache), append(&head.built.atlas));
    assert_eq!(appended.snapshots, 2);
    assert_eq!(value(&appended.built.atlas), data, "이어 붙인 데이터");
    let owned = built(build_history_owned(options(
        &repo,
        &config,
        Some(&cache),
        append(&head.built.atlas),
    )));
    assert_eq!(owned.commits_total, appended.commits_total);
    assert_eq!(
        value(&owned.built.atlas),
        data,
        "데이터를 넘겨 이어 붙인 데이터"
    );

    // 6. the last commit built once from the repository folder, without the cache: the history's
    // last snapshot (the worktree's path does not show)
    let build_dir = temp("single-build");
    let mut single_config = config.clone();
    single_config
        .cpp
        .get_or_insert_with(Default::default)
        .build_dir = Some(build_dir.display().to_string());
    let single = atlas_cpp::build(&atlas_cpp::Options {
        dir: repo.clone(),
        compile_commands: None,
        jobs: 1,
        worker: None,
        repo: repo_record(),
        commit: atlas.commits().last().map_or_else(
            || atlas.base.commit.clone(),
            |c| BaseCommit {
                sha: c.sha.clone(),
                title: c.title.clone(),
                pr: c.pr,
                merged_at: c.merged_at.clone(),
            },
        ),
        config: &single_config,
    })
    .expect("single build");
    let last = atlas_common::history::last_snapshot(atlas);
    let sorted = |v: Value| {
        let mut list: Vec<String> = v
            .as_array()
            .expect("list")
            .iter()
            .map(|x| x.to_string())
            .collect();
        list.sort();
        list
    };
    let one = value(&single.atlas);
    let hist = serde_json::to_value(&last).expect("snapshot");
    for k in ["functions", "edges", "commands"] {
        assert_eq!(
            sorted(one["base"][k].clone()),
            sorted(hist[k].clone()),
            "마지막 커밋 {k}"
        );
    }
    let mut tests = one["tests"].clone();
    for t in tests.as_array_mut().into_iter().flatten() {
        t.as_object_mut().map(|o| o.remove("since"));
    }
    let mut htests = data["tests"].clone();
    for t in htests.as_array_mut().into_iter().flatten() {
        t.as_object_mut().map(|o| o.remove("since"));
    }
    assert_eq!(tests, htests, "마지막 커밋의 시험");
    assert!(
        !serde_json::to_string(&data)
            .expect("text")
            .contains("repo-atlas-wt-"),
        "데이터에 임시 worktree 경로가 나옴"
    );

    for d in [&repo, &cache_dir, &build_dir] {
        let _ = std::fs::remove_dir_all(d);
    }
}
