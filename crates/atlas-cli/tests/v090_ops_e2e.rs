//! v0.9.0 through the binary: the read-only cache commands, `cdb audit --semantic`, the JSONL
//! progress of a build and what it refuses to replace, and what `ingest-coverage` and
//! `ingest-profile` make of a record up to the MCP answers. No compiler has to be on PATH.
#[path = "support/workspace.rs"]
mod workspace;

use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use workspace::Workspace;

const HEADER: &str = "int f(int);\n";

/// The JSON a command writes to stdout.
fn stdout_json(w: &Workspace, args: &[&str], code: i32) -> Value {
    let (stdout, _) = run(w, args, code);
    serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("{e}: {stdout}"))
}

/// [`stdout_json`] where no tool and no libclang can be found.
fn offline(w: &Workspace, args: &[&str], code: i32) -> Value {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_repo-atlas"));
    cmd.env("PATH", "").env("LIBCLANG_PATH", "absent");
    let (stdout, _) = finish(w, cmd, args, code);
    serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("{e}: {stdout}"))
}

/// What a command writes to stdout and stderr.
fn run(w: &Workspace, args: &[&str], code: i32) -> (String, String) {
    let cmd = Command::new(env!("CARGO_BIN_EXE_repo-atlas"));
    finish(w, cmd, args, code)
}

fn finish(w: &Workspace, mut cmd: Command, args: &[&str], code: i32) -> (String, String) {
    let out = cmd.current_dir(&w.0).args(args).output().unwrap();
    let text = |bytes| String::from_utf8(bytes).unwrap();
    let (stdout, stderr) = (text(out.stdout), text(out.stderr));
    assert_eq!(
        out.status.code(),
        Some(code),
        "{args:?}\n{stdout}\n{stderr}"
    );
    (stdout, stderr)
}

/// Every file and folder below the workspace with its bytes.
fn tree(w: &Workspace) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    let (mut found, mut left) = (BTreeMap::new(), vec![w.0.clone()]);
    while let Some(dir) = left.pop() {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                left.push(path.clone());
                found.insert(path, None);
            } else {
                let bytes = fs::read(&path).unwrap();
                found.insert(path, Some(bytes));
            }
        }
    }
    found
}

/// A compilation database whose entries are (file, "arguments" or "command", its value).
fn write_cdb(w: &Workspace, file: &str, entries: &[(&str, Value)]) {
    let dir = w.0.join("repo");
    let entries = entries.iter().map(|(file, how)| {
        let key = if how.is_array() {
            "arguments"
        } else {
            "command"
        };
        json!({"directory": dir, "file": file, key: how})
    });
    w.write(file, Value::from_iter(entries).to_string());
}

/// Two C units that share a header, and cdb.json for them.
fn c_repo(name: &str) -> Workspace {
    let w = Workspace::new(name);
    w.write("repo/inc/h.h", HEADER);
    w.write("repo/early/unused.h", "");
    w.write("repo/a.c", "#include \"h.h\"\nint f(int x) { return x; }\n");
    w.write(
        "repo/b.c",
        "#include \"h.h\"\nint main(void) { return f(2); }\n",
    );
    let args = |file: &str| json!(["cc", "-Iearly", "-Iinc", "-c", file]);
    write_cdb(
        &w,
        "cdb.json",
        &[("a.c", args("a.c")), ("b.c", args("b.c"))],
    );
    w
}

/// `build repo` of [`c_repo`] with `more` options.
fn build_c<'a>(cdb: &'a str, more: &[&'a str]) -> Vec<&'a str> {
    let mut args = vec!["build", "repo", "--lang", "cpp", "--no-git", "--no-cmake"];
    args.extend(["--library", "--jobs", "1", "--compile-commands", cdb]);
    args.extend(more);
    args
}

/// The only `.r28` files of the cache, sorted.
fn entries(w: &Workspace, cache: &str) -> Vec<PathBuf> {
    let files = tree(w).into_keys();
    files
        .filter(|p| p.starts_with(w.0.join(cache)) && p.extension().is_some_and(|e| e == "r28"))
        .collect()
}

#[test]
fn cache_stats_counts_what_is_there_and_touches_nothing() {
    let w = c_repo("v090-stats");
    w.cli(
        &build_c("cdb.json", &["--cache-dir", "cache", "--out", "o.json"]),
        0,
    );
    assert!(w.0.join("cache/.cache-meta.json").is_file());
    let files = entries(&w, "cache");
    assert_eq!(files.len(), 2);
    w.write(&format!("cache-pch/{}.pch", "ab".repeat(32)), "orphan");

    let before = tree(&w);
    let args = ["cache", "stats", "--cache-dir", "cache", "--format", "json"];
    let s = offline(&w, &args, 0);
    assert_eq!(s["exists"], true);
    assert_eq!(s["meta"]["valid"], true);
    let salt = s["meta"]["salt16"].as_str().unwrap();
    let bytes: u64 = files.iter().map(|f| f.metadata().unwrap().len()).sum();
    assert_eq!(s["entries"]["totalFiles"], 2);
    assert_eq!(s["entries"]["totalBytes"], bytes);
    assert_eq!(s["entries"]["corruptFiles"], 0);
    assert_eq!(
        s["entries"]["byKind"],
        json!({"live": {"files": 2, "bytes": bytes}})
    );
    assert_eq!(s["entries"]["bySalt"][salt]["variants"], 2);
    assert_eq!(s["pch"]["pchFiles"], 1);
    assert_eq!(s["pch"]["orphanPchFiles"], 1);
    assert_eq!(s["pch"]["orphanPchBytes"], 6);

    let text = w.cli(&["cache", "stats", "--cache-dir", "cache"], 0);
    assert!(serde_json::from_str::<Value>(&text).is_err(), "{text}");
    for command in ["stats", "verify"] {
        let args = ["cache", command, "--cache-dir", "none", "--format", "json"];
        assert_eq!(offline(&w, &args, 0)["exists"], false);
    }
    assert_eq!(tree(&w), before);
}

#[test]
fn cache_verify_fails_for_corrupt_entries_and_lost_pch_files() {
    let w = c_repo("v090-verify");
    w.cli(
        &build_c("cdb.json", &["--cache-dir", "cache", "--out", "o.json"]),
        0,
    );
    let verify = |code| {
        let args = [
            "cache",
            "verify",
            "--deep",
            "--cache-dir",
            "cache",
            "--format",
            "json",
        ];
        let before = tree(&w);
        let report = offline(&w, &args, code);
        assert_eq!(tree(&w), before);
        assert_eq!(report["deep"], true);
        report["corruptEntries"].clone()
    };
    assert_eq!(verify(0), json!([]));

    // after the magic come the list and the payloads, each as [raw size][packed size][packed]
    let entry = &entries(&w, "cache")[0];
    let good = fs::read(entry).unwrap();
    let list = u32::from_le_bytes(good[8..12].try_into().unwrap()) as usize;
    let mut bad = good.clone();
    bad[12 + list + 8..].fill(0xff);
    fs::write(entry, &bad).unwrap();
    let found = verify(1);
    assert_eq!(found.as_array().unwrap().len(), 1, "{found}");
    let name = entry.file_name().unwrap().to_str().unwrap();
    assert!(
        found[0]["path"].as_str().unwrap().ends_with(name),
        "{found}"
    );
    let reason = found[0]["reason"].as_str().unwrap();
    assert!(reason.starts_with("variant 0: "), "{reason}");
    fs::write(entry, &good[..good.len() - 1]).unwrap();
    assert_eq!(verify(1)[0]["reason"], "truncated");
    fs::write(entry, &good).unwrap();

    let args = ["cache", "stats", "--cache-dir", "cache", "--format", "json"];
    let stats = stdout_json(&w, &args, 0);
    let salt = stats["meta"]["salt16"].as_str().unwrap();
    let generation = "cd".repeat(32);
    let manifest = json!({"kind": "p", "text": "", "parent": null, "generation": generation,
                          "resource": null, "deps": [], "shadow_paths": []});
    let (key, group) = ("0".repeat(32), "1".repeat(32));
    w.write(
        &format!("cache-pch/{salt}-{key}-{group}.json"),
        manifest.to_string(),
    );
    let found = verify(1);
    assert_eq!(found.as_array().unwrap().len(), 1, "{found}");
    assert_eq!(found[0]["reason"], format!("missingPch: {generation}.pch"));
}

#[cfg(unix)]
#[test]
fn cache_verify_refuses_symbolic_links() {
    use std::os::unix::fs::symlink;
    let w = c_repo("v090-links");
    w.cli(
        &build_c("cdb.json", &["--cache-dir", "cache", "--out", "o.json"]),
        0,
    );
    symlink("cache", w.0.join("linked")).unwrap();
    w.cli(&["cache", "verify", "--deep", "--cache-dir", "linked"], 2);
    let entry = entries(&w, "cache").remove(0);
    fs::rename(&entry, w.0.join("moved")).unwrap();
    symlink(w.0.join("moved"), &entry).unwrap();
    w.cli(&["cache", "verify", "--deep", "--cache-dir", "cache"], 2);
}

#[test]
fn cache_inspect_says_why_each_unit_misses() {
    let w = c_repo("v090-inspect");
    let inspect = |cdb: &str, cache: &str, more: &[&str]| {
        let mut args = vec!["cache", "inspect", "repo", "--compile-commands", cdb];
        args.extend(["--cache-dir", cache, "--format", "json"]);
        args.extend(more);
        let before = tree(&w);
        let report = stdout_json(&w, &args, 0);
        assert_eq!(tree(&w), before);
        report
    };
    let r = inspect("cdb.json", "cache", &[]);
    assert_eq!(r["exists"], false);
    assert_eq!(r["missReasons"], json!({"noEntry": 2}));

    w.cli(
        &build_c("cdb.json", &["--cache-dir", "cache", "--out", "o.json"]),
        0,
    );
    let r = inspect("cdb.json", "cache", &[]);
    assert_eq!(
        json!([r["totalUnits"], r["hits"], r["misses"], r["hitRatePct"]]),
        json!([2, 2, 0, 100.0])
    );
    assert_eq!(r["missReasons"], json!({}));
    assert!(r["cachedPayloadBytes"].as_u64().unwrap() > 0);
    let overview = &r["cacheOverview"];
    assert_eq!(overview["activeSalt16"].as_str().unwrap().len(), 16);
    assert_eq!(overview["obsoleteSaltFiles"], 0);

    // not even in the folder for temporary files
    let temp = w.0.join("temp");
    fs::create_dir(&temp).unwrap();
    let changed = || fs::metadata(&temp).unwrap().modified().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&temp, fs::Permissions::from_mode(0o500)).unwrap();
    }
    let since = changed();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_repo-atlas"));
    for name in ["TMPDIR", "TMP", "TEMP"] {
        cmd.env(name, &temp);
    }
    let mut args = vec!["cache", "inspect", "repo", "--compile-commands"];
    args.extend(["cdb.json", "--cache-dir", "cache", "--format", "json"]);
    let (report, _) = finish(&w, cmd, &args, 0);
    let report: Value = serde_json::from_str(&report).unwrap();
    assert_eq!(report["hits"], 2);
    assert_eq!(changed(), since);
    assert_eq!(fs::read_dir(&temp).unwrap().count(), 0);

    w.write("repo/inc/h.h", "long f(int);\n");
    let r = inspect("cdb.json", "cache", &[]);
    assert_eq!(r["missReasons"], json!({"depModified": 2}));
    let detail = r["missSamples"][0]["detail"].as_str().unwrap();
    assert!(detail.ends_with("h.h"), "{detail}");
    w.write("repo/inc/h.h", HEADER);

    w.write("repo/early/h.h", HEADER);
    let r = inspect("cdb.json", "cache", &[]);
    assert_eq!(r["missReasons"], json!({"shadowed": 2}));
    fs::remove_file(w.0.join("repo/early/h.h")).unwrap();

    fs::remove_file(&entries(&w, "cache")[0]).unwrap();
    let r = inspect("cdb.json", "cache", &[]);
    assert_eq!(r["hits"], 1);
    assert_eq!(r["missReasons"], json!({"noEntry": 1}));

    w.write("repo/bad.c", "#include \"gone.h\"\nint g(void);\n");
    write_cdb(&w, "bad.json", &[("bad.c", json!(["cc", "-c", "bad.c"]))]);
    let more = [
        "--cache-errors",
        "--cache-dir",
        "errors",
        "--out",
        "bad-o.json",
    ];
    w.cli(&build_c("bad.json", &more), 0);
    let r = inspect("bad.json", "errors", &[]);
    assert_eq!(r["missReasons"], json!({"errorCachedExcluded": 1}));
    assert_eq!(
        inspect("bad.json", "errors", &["--cache-errors"])["hits"],
        1
    );
}

#[test]
fn cdb_audit_finds_traps_only_when_asked_and_only_where_they_are() {
    let w = Workspace::new("v090-audit");
    for file in [
        "ws.c", "wscmd.c", "quote.c", "input.c", "std.c", "ok1.c", "ok2.c", "ok3.c", "ok4.c",
    ] {
        w.write(&format!("repo/{file}"), "int x;\n");
    }
    w.write("repo/std.cpp", "int x;\n");
    w.write("repo/omp.c", "#include <omp.h>\n");
    w.write("repo/res.c", "#include <stddef.h>\n");
    let gcc = "repo/lib/gcc/x/13/include";
    w.write(&format!("{gcc}/stddef.h"), "#error the header of gcc\n");
    write_cdb(
        &w,
        "cdb.json",
        &[
            ("ws.c", json!(["gcc", "-DA B=1", "-c", "ws.c"])),
            ("wscmd.c", json!("gcc -DMSG=hello world -c wscmd.c")),
            ("quote.c", json!(["gcc", "-I\"inc\"", "-c", "quote.c"])),
            ("input.c", json!("cc -c input.c missing.o")),
            ("std.c", json!(["gcc", "-std=c++17", "-c", "std.c"])),
            ("std.cpp", json!(["g++", "-std=c11", "-c", "std.cpp"])),
            // without the folders of the host, one of which may have an omp.h
            (
                "omp.c",
                json!(["gcc", "-nostdinc", "-fopenmp", "-c", "omp.c"]),
            ),
            (
                "res.c",
                json!(["gcc", "-isystem", w.0.join(gcc), "-c", "res.c"]),
            ),
            ("ok1.c", json!("cc -DMSG=\"a b\" -c ok1.c")),
            ("ok2.c", json!(["cc", "-DMSG=\"a b\"", "-c", "ok2.c"])),
            (
                "ok3.c",
                json!(["cc", "-x", "c++", "ok3.c", "-std=gnu++17", "-c"]),
            ),
            ("ok4.c", json!(["cc", "-fopenmp", "-c", "ok4.c"])),
        ],
    );
    let plain = stdout_json(&w, &["cdb", "audit", "cdb.json", "--dir", "repo"], 0);
    let keys: Vec<_> = plain.as_object().unwrap().keys().cloned().collect();
    assert_eq!(
        keys,
        [
            "totalEntries",
            "uniqueFiles",
            "duplicateFiles",
            "duplicateSample",
            "missingFiles",
            "missingSample",
            "outsideRepo",
            "outsideSample",
            "compilers",
            "standards",
        ]
    );
    assert_eq!(plain["totalEntries"], 12);

    let mut args = vec!["cdb", "audit", "cdb.json", "--dir", "repo", "--semantic"];
    args.extend(["--sample-by-config", "1", "--max-samples", "100"]);
    args.extend(["--format", "json"]);
    let mut full = stdout_json(&w, &args, 0);
    let mut found = BTreeMap::new();
    for issue in full["issues"].as_array().unwrap() {
        let sample = issue["sample"].as_array().unwrap().iter();
        let mut files: Vec<_> = sample
            .map(|s| {
                let file = Path::new(s["file"].as_str().unwrap());
                file.file_name().unwrap().to_str().unwrap()
            })
            .collect();
        files.sort();
        files.dedup();
        assert_eq!(issue["count"], files.len(), "{issue}");
        found.insert(issue["class"].as_str().unwrap(), files);
    }
    let want = BTreeMap::from([
        ("whitespace_macro", vec!["ws.c", "wscmd.c"]),
        ("shell_quote", vec!["quote.c"]),
        ("non_source_input", vec!["input.c"]),
        ("lang_std_mismatch", vec!["std.c", "std.cpp"]),
        ("resource_header_collision", vec!["res.c"]),
        ("openmp_issue", vec!["omp.c"]),
    ]);
    assert_eq!(found, want, "{full}");
    assert_eq!(full["semantic"]["units"], 12);
    assert_eq!(
        full["semantic"]["sampledUnits"],
        full["semantic"]["configGroups"]
    );
    // the rest of the report is the plain one
    let report = full.as_object_mut().unwrap();
    report.remove("issues");
    report.remove("semantic");
    assert_eq!(full, plain);

    let base = ["cdb", "audit", "cdb.json", "--sample-by-config"];
    w.cli(&[&base[..], &["0", "--semantic"]].concat(), 2);
    w.cli(&[&base[..], &["1"]].concat(), 2);
}

#[test]
fn cdb_audit_forwarded_headers_ignore_process_cwd_shadow() {
    let w = Workspace::new("v090-audit-cwd-shadow");
    w.write("poison_cwd/config.h", "#error from_process_cwd\n");
    w.write("repo/sub/inc/config.h", "#define N 7\n");
    w.write("repo/sub/a.c", "int main(void) { return N; }\n");
    w.write("repo/sub/b.c", "int fb(void) { return N; }\n");
    w.write("repo/sub/c.c", "int fc(void) { return N; }\n");
    w.write("repo/sub/d.c", "int fd(void) { return N; }\n");
    let sub_dir = w.0.join("repo/sub");
    let entries = json!([
        {"directory": &sub_dir, "file": "a.c", "command": "cc -Wp,-I,inc -Wp,-imacros,config.h -c a.c"},
        {"directory": &sub_dir, "file": "b.c", "command": "cc -Xclang -Iinc -Xclang -imacros -Xclang config.h -c b.c"},
        {"directory": &sub_dir, "file": "c.c", "command": "cc -Wp,-I,inc -Wp,-include,config.h -c c.c"},
        {"directory": &sub_dir, "file": "d.c", "command": "cc -Xclang -Iinc -Xclang -include -Xclang config.h -c d.c"}
    ]);
    w.write("cdb.json", entries.to_string());

    let out = Command::new(env!("CARGO_BIN_EXE_repo-atlas"))
        .current_dir(w.0.join("poison_cwd"))
        .args([
            "cdb",
            "audit",
            w.0.join("cdb.json").to_str().unwrap(),
            "--dir",
            w.0.join("repo").to_str().unwrap(),
            "--semantic",
            "--sample-by-config",
            "4",
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    let stdout = String::from_utf8(out.stdout).unwrap();
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let report: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(report["semantic"]["units"], 4, "{report:#}");
    assert_eq!(report["semantic"]["sampledUnits"], 4, "{report:#}");
    assert_eq!(report["semantic"]["cleanUnits"], 4, "{report:#}");
    assert_eq!(report["semantic"]["errorUnits"], 0, "{report:#}");

    // A25: cached build from poison_cwd uses inc/config.h and invalidates when sub/config.h shadows it
    let cache = w.0.join("cache");
    let build_from = |out_name: &str| {
        let out = Command::new(env!("CARGO_BIN_EXE_repo-atlas"))
            .current_dir(w.0.join("poison_cwd"))
            .args([
                "build",
                w.0.join("repo").to_str().unwrap(),
                "--lang",
                "cpp",
                "--compile-commands",
                w.0.join("cdb.json").to_str().unwrap(),
                "--cache-dir",
                cache.to_str().unwrap(),
                "--out",
                w.0.join(out_name).to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(0),
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    };
    build_from("atlas1.json");
    let inspect_from = || -> Value {
        let out = Command::new(env!("CARGO_BIN_EXE_repo-atlas"))
            .current_dir(w.0.join("poison_cwd"))
            .args([
                "cache",
                "inspect",
                w.0.join("repo").to_str().unwrap(),
                "--compile-commands",
                w.0.join("cdb.json").to_str().unwrap(),
                "--cache-dir",
                cache.to_str().unwrap(),
                "--format",
                "json",
            ])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(0));
        serde_json::from_slice(&out.stdout).unwrap()
    };
    let hit = inspect_from();
    assert_eq!(hit["hits"], 4, "{hit:#}");
    // Creating repo/sub/config.h shadows inc/config.h -> stable cache key changes -> miss!
    w.write("repo/sub/config.h", "#define N 9\n");
    let after_shadow = inspect_from();
    assert_eq!(after_shadow["hits"], 0, "{after_shadow:#}");
    assert_eq!(after_shadow["misses"], 4, "{after_shadow:#}");
}

#[test]
fn unresolved_env_absolute_and_ordered_forced_headers_match_clang() {
    let w = Workspace::new("v090-forced-hdr-order");
    // A14: unresolved forced headers MUST NOT read an unrelated config.h in the CLI CWD
    w.write("poison_cwd/config.h", "#define N 7\n");
    w.write("repo/miss/a.c", "int fa(void) { return N; }\n");
    w.write("repo/miss/b.c", "int fb(void) { return N; }\n");
    let miss_dir = w.0.join("repo/miss");
    let miss_cdb = json!([
        {"directory": &miss_dir, "file": "a.c", "command": "cc -Iinc -Wp,-imacros,config.h -c a.c"},
        {"directory": &miss_dir, "file": "b.c", "command": "cc -Iinc -Xclang -include -Xclang config.h -c b.c"}
    ]);
    w.write("miss.json", miss_cdb.to_string());
    let out = Command::new(env!("CARGO_BIN_EXE_repo-atlas"))
        .current_dir(w.0.join("poison_cwd"))
        .args([
            "cdb",
            "audit",
            w.0.join("miss.json").to_str().unwrap(),
            "--dir",
            w.0.join("repo").to_str().unwrap(),
            "--semantic",
            "--sample-by-config",
            "2",
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let miss_rep: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(miss_rep["semantic"]["cleanUnits"], 0, "{miss_rep:#}");
    assert_eq!(miss_rep["semantic"]["errorUnits"], 2, "{miss_rep:#}");

    // A26: Clang's effective search order:
    // - direct `-I` beats forwarded `-Wp,-I` / `-Xclang -I`
    // - `CPATH` beats `-Xclang -I` and `-isystem`
    // - `-Ifirst -Isecond -isystem first` drops duplicate `first` from `-I` so `second` wins
    // - `-resource-dir /sdk` beats `-idirafter first` AND beats a conflicting `poison_cwd` file (A14)
    w.write("repo/ord/first/conf.h", "#error wrong_first\n");
    w.write("repo/ord/second/conf.h", "#define OK 1\n");
    w.write("repo/ord/sys/envconf.h", "#error wrong_sys\n");
    w.write("rel_cpath/envconf.h", "#define ENV_OK 1\n");
    w.write("rel_cpath/conf.h", "#define OK 1\n");
    w.write("sdk/include/sdkconf.h", "#define SDK_OK 1\n");
    w.write("repo/ord/first/sdkconf.h", "#error wrong_after\n");
    w.write("repo/ord/internal/sdkconf.h", "#error wrong_internal\n");
    w.write("poison_cwd/sdkconf.h", "#error wrong_cwd\n");
    w.write("repo/ord/a.c", "int fa(void) { return OK; }\n");
    w.write("repo/ord/b.c", "int fb(void) { return OK; }\n");
    w.write("repo/ord/c.c", "int fc(void) { return ENV_OK; }\n");
    w.write("repo/ord/d.c", "int fd(void) { return OK; }\n");
    w.write("repo/ord/e.c", "int fe(void) { return OK; }\n");
    w.write("repo/ord/f.c", "int ff(void) { return SDK_OK; }\n");
    w.write("repo/ord/g.c", "int fg(void) { return SDK_OK; }\n");
    w.write("repo/ord/h.c", "int fh(void) { return SDK_OK; }\n");
    w.write("repo/ord/i.c", "int fi(void) { return SDK_OK; }\n");
    let ord_dir = w.0.join("repo/ord");
    let sdk_str = w.0.join("sdk").to_string_lossy().replace('\\', "/");
    let int_str =
        w.0.join("repo/ord/internal")
            .to_string_lossy()
            .replace('\\', "/");
    let ord_cdb = json!([
        {"directory": &ord_dir, "file": "a.c", "command": "cc -Wp,-I,first -Isecond -Wp,-imacros,conf.h -c a.c"},
        {"directory": &ord_dir, "file": "b.c", "command": "cc -Xclang -I -Xclang first -Isecond -Xclang -imacros -Xclang conf.h -c b.c"},
        {"directory": &ord_dir, "file": "c.c", "command": "cc -isystem sys -Wp,-imacros,envconf.h -c c.c"},
        {"directory": &ord_dir, "file": "d.c", "command": "cc -Xclang -Ifirst -Wp,-imacros,conf.h -c d.c"},
        {"directory": &ord_dir, "file": "e.c", "command": "cc -Ifirst -Isecond -isystem first -Wp,-imacros,conf.h -c e.c"},
        {"directory": &ord_dir, "file": "f.c", "command": format!("cc -resource-dir {sdk_str} -idirafter first -Wp,-imacros,sdkconf.h -c f.c")},
        {"directory": &ord_dir, "file": "g.c", "command": format!("cc -resource-dir {sdk_str} -Wp,-imacros,sdkconf.h -c g.c")},
        {"directory": &ord_dir, "file": "h.c", "command": format!("cc -resource-dir {sdk_str} -Xclang -internal-isystem -Xclang {int_str} -Wp,-imacros,sdkconf.h -c h.c")},
        {"directory": &ord_dir, "file": "i.c", "command": format!("cc -resource-dir {sdk_str} -Xclang -internal-externc-isystem -Xclang {int_str} -Wp,-imacros,sdkconf.h -c i.c")}
    ]);
    w.write("ord.json", ord_cdb.to_string());
    let ord_out = Command::new(env!("CARGO_BIN_EXE_repo-atlas"))
        .current_dir(w.0.join("poison_cwd"))
        .env("CPATH", "../rel_cpath")
        .args([
            "cdb",
            "audit",
            w.0.join("ord.json").to_str().unwrap(),
            "--dir",
            w.0.join("repo").to_str().unwrap(),
            "--semantic",
            "--sample-by-config",
            "9",
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert_eq!(
        ord_out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&ord_out.stderr)
    );
    let ord_rep: Value = serde_json::from_slice(&ord_out.stdout).unwrap();
    assert_eq!(ord_rep["semantic"]["cleanUnits"], 9, "{ord_rep:#}");
    assert_eq!(ord_rep["semantic"]["errorUnits"], 0, "{ord_rep:#}");

    // A24: C_INCLUDE_PATH under -nostdinc / -nostdlibinc and CPLUS_INCLUDE_PATH under -nostdinc++
    // all resolve forced headers cleanly and cache with 0 missing_include.
    w.write("lang_env/lang_hdr.h", "#define LANG_OK 5\n");
    w.write("repo/lang/c1.c", "int main(void) { return LANG_OK; }\n");
    w.write("repo/lang/c2.c", "int c2(void) { return LANG_OK; }\n");
    w.write("repo/lang/cpp1.cpp", "int cpp1() { return LANG_OK; }\n");
    let lang_dir = w.0.join("repo/lang");
    let lang_cdb = json!([
        {"directory": &lang_dir, "file": "c1.c", "command": "cc -nostdinc -Wp,-include,lang_hdr.h -c c1.c"},
        {"directory": &lang_dir, "file": "c2.c", "command": "cc -nostdlibinc -Wp,-include,lang_hdr.h -c c2.c"},
        {"directory": &lang_dir, "file": "cpp1.cpp", "command": "c++ -nostdinc++ -Wp,-include,lang_hdr.h -c cpp1.cpp"}
    ]);
    w.write("lang.json", lang_cdb.to_string());
    let lang_build = Command::new(env!("CARGO_BIN_EXE_repo-atlas"))
        .current_dir(&w.0)
        .env("C_INCLUDE_PATH", "lang_env")
        .env("CPLUS_INCLUDE_PATH", "lang_env")
        .args([
            "build",
            "repo",
            "--lang",
            "cpp",
            "--compile-commands",
            "lang.json",
            "--cache-dir",
            "lang-cache",
            "--out",
            "lang-out.json",
        ])
        .output()
        .unwrap();
    assert_eq!(
        lang_build.status.code(),
        Some(0),
        "{}\n{}",
        String::from_utf8_lossy(&lang_build.stdout),
        String::from_utf8_lossy(&lang_build.stderr)
    );
    let lang_inspect = Command::new(env!("CARGO_BIN_EXE_repo-atlas"))
        .current_dir(&w.0)
        .env("C_INCLUDE_PATH", "lang_env")
        .env("CPLUS_INCLUDE_PATH", "lang_env")
        .args([
            "cache",
            "inspect",
            "repo",
            "--compile-commands",
            "lang.json",
            "--cache-dir",
            "lang-cache",
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert_eq!(lang_inspect.status.code(), Some(0));
    let lang_hit: Value = serde_json::from_slice(&lang_inspect.stdout).unwrap();
    assert_eq!(lang_hit["hits"], 3, "{lang_hit:#}");
    w.write("lang_env/lang_hdr.h", "#define LANG_OK 6\n");
    let lang_inspect_mod = Command::new(env!("CARGO_BIN_EXE_repo-atlas"))
        .current_dir(&w.0)
        .env("C_INCLUDE_PATH", "lang_env")
        .env("CPLUS_INCLUDE_PATH", "lang_env")
        .args([
            "cache",
            "inspect",
            "repo",
            "--compile-commands",
            "lang.json",
            "--cache-dir",
            "lang-cache",
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert_eq!(lang_inspect_mod.status.code(), Some(0));
    let lang_miss: Value = serde_json::from_slice(&lang_inspect_mod.stdout).unwrap();
    assert_eq!(lang_miss["hits"], 0, "{lang_miss:#}");
    assert_eq!(lang_miss["misses"], 3, "{lang_miss:#}");

    // A24 + A25: CPATH forced header AND already-absolute `-Wp,-include,<abs>` are cached cleanly
    // and invalidate when the forced header changes.
    w.write("abs_hdr/forced.h", "#define ABS_N 3\n");
    w.write(
        "repo/env/main.c",
        "int main(void) { return ENV_OK + ABS_N; }\n",
    );
    let env_dir = w.0.join("repo/env");
    let abs_hdr = w.0.join("abs_hdr/forced.h");
    let abs_str = abs_hdr.to_string_lossy().replace('\\', "/");
    let env_cdb = json!([
        {
            "directory": &env_dir,
            "file": "main.c",
            "command": format!("cc -Wp,-include,envconf.h -Wp,-include,{abs_str} -c main.c")
        }
    ]);
    w.write("env.json", env_cdb.to_string());
    let build = Command::new(env!("CARGO_BIN_EXE_repo-atlas"))
        .current_dir(&w.0)
        .env("CPATH", "rel_cpath")
        .args([
            "build",
            "repo",
            "--lang",
            "cpp",
            "--compile-commands",
            "env.json",
            "--cache-dir",
            "env-cache",
            "--out",
            "env-out.json",
        ])
        .output()
        .unwrap();
    assert_eq!(
        build.status.code(),
        Some(0),
        "{}\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let inspect_env = || -> Value {
        let out = Command::new(env!("CARGO_BIN_EXE_repo-atlas"))
            .current_dir(&w.0)
            .env("CPATH", "rel_cpath")
            .args([
                "cache",
                "inspect",
                "repo",
                "--compile-commands",
                "env.json",
                "--cache-dir",
                "env-cache",
                "--format",
                "json",
            ])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(0));
        serde_json::from_slice(&out.stdout).unwrap()
    };
    let hit = inspect_env();
    assert_eq!(hit["hits"], 1, "{hit:#}");
    // Modifying the CPATH-resolved forced header invalidates the cache
    w.write("rel_cpath/envconf.h", "#define ENV_OK 2\n");
    let mod1 = inspect_env();
    assert_eq!(mod1["hits"], 0, "{mod1:#}");
    assert_eq!(mod1["missReasons"], json!({"depModified": 1}), "{mod1:#}");
    // Restore envconf.h -> hits again, then modify already-absolute `-Wp,-include,<abs>` -> depModified
    w.write("rel_cpath/envconf.h", "#define ENV_OK 1\n");
    assert_eq!(inspect_env()["hits"], 1);
    w.write("abs_hdr/forced.h", "#define ABS_N 4\n");
    let mod2 = inspect_env();
    assert_eq!(mod2["hits"], 0, "{mod2:#}");
    assert_eq!(mod2["missReasons"], json!({"depModified": 1}), "{mod2:#}");

    // A27: freestanding cross-target must NOT pick up host system headers (`stdc-predef.h` / `errno.h`).
    w.write("repo/target/wasm.c", "int w_fn(void) { return 0; }\n");
    let target_dir = w.0.join("repo/target");
    let host_hdr = if cfg!(target_os = "linux") {
        "stdc-predef.h"
    } else {
        "errno.h"
    };
    let wasm_cdb = json!([
        {
            "directory": &target_dir,
            "file": "wasm.c",
            "command": format!("cc --target=wasm32-unknown-unknown -Wp,-imacros,{host_hdr} -c wasm.c")
        }
    ]);
    w.write("wasm.json", wasm_cdb.to_string());
    let wasm_out = Command::new(env!("CARGO_BIN_EXE_repo-atlas"))
        .current_dir(&w.0)
        .args([
            "cdb",
            "audit",
            "wasm.json",
            "--dir",
            "repo",
            "--semantic",
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert_eq!(wasm_out.status.code(), Some(0));
    let wasm_rep: Value = serde_json::from_slice(&wasm_out.stdout).unwrap();
    assert_eq!(wasm_rep["semantic"]["cleanUnits"], 0, "{wasm_rep:#}");
    assert_eq!(wasm_rep["semantic"]["errorUnits"], 1, "{wasm_rep:#}");

    // A27 (Linux): `--sysroot=/` resolves multiarch `/usr/include/<arch>-linux-gnu/bits/wordsize.h`
    // ahead of `-idirafter fallback`.
    #[cfg(target_os = "linux")]
    {
        w.write(
            "repo/target/fallback/bits/wordsize.h",
            "#error wrong_fallback\n",
        );
        w.write(
            "repo/target/multiarch.c",
            "int ma_fn(void) { return __WORDSIZE; }\n",
        );
        let ma_cdb = json!([
            {
                "directory": &target_dir,
                "file": "multiarch.c",
                "command": "cc --sysroot=/ -idirafter fallback -Wp,-imacros,bits/wordsize.h -c multiarch.c"
            }
        ]);
        w.write("multiarch.json", ma_cdb.to_string());
        let ma_out = Command::new(env!("CARGO_BIN_EXE_repo-atlas"))
            .current_dir(&w.0)
            .args([
                "cdb",
                "audit",
                "multiarch.json",
                "--dir",
                "repo",
                "--semantic",
                "--format",
                "json",
            ])
            .output()
            .unwrap();
        assert_eq!(ma_out.status.code(), Some(0));
        let ma_rep: Value = serde_json::from_slice(&ma_out.stdout).unwrap();
        assert_eq!(ma_rep["semantic"]["cleanUnits"], 1, "{ma_rep:#}");
        assert_eq!(ma_rep["semantic"]["errorUnits"], 0, "{ma_rep:#}");
    }

    // A28: `#include_next` inside both `-I` and `-resource-dir` forced-header wrappers works
    // (definitions from wrapper + next header compile cleanly, even under conflicting `poison_cwd`
    // and relative `CPATH`, both with workers and `--jobs 1` in-process), and modifying the
    // `#include_next` target invalidates the cache.
    w.write(
        "repo/next/wrap/wrap_chain.h",
        "#ifndef WRAP_CHAIN\n#define WRAP_CHAIN 10\n#include_next <wrap_chain.h>\n#endif\n",
    );
    w.write("repo/next/real/wrap_chain.h", "#define NEXT_CHAIN 20\n");
    w.write(
        "sdk_next/include/res_chain.h",
        "#ifndef RES_WRAP\n#define RES_WRAP 30\n#include_next <res_chain.h>\n#endif\n",
    );
    w.write("repo/next/next_sys/res_chain.h", "#define RES_NEXT 40\n");
    w.write("poison_cwd/wrap_chain.h", "#error poison_wrap\n");
    w.write("poison_cwd/res_chain.h", "#error poison_res\n");
    w.write(
        "repo/next/a.c",
        "int main(void) { return WRAP_CHAIN + NEXT_CHAIN; }\n",
    );
    w.write(
        "repo/next/b.c",
        "int next_b(void) { return RES_WRAP + RES_NEXT; }\n",
    );
    let next_dir = w.0.join("repo/next");
    let sdk_next_str = w.0.join("sdk_next").to_string_lossy().replace('\\', "/");
    #[cfg_attr(not(target_os = "linux"), allow(unused_mut))]
    let mut next_entries = vec![
        json!({
            "directory": &next_dir,
            "file": "a.c",
            "command": "cc -Iwrap -Ireal -Wp,-include,wrap_chain.h -c a.c"
        }),
        json!({
            "directory": &next_dir,
            "file": "b.c",
            "command": format!("cc -resource-dir {sdk_next_str} -idirafter next_sys -Wp,-include,res_chain.h -c b.c")
        }),
    ];
    #[cfg(target_os = "linux")]
    {
        w.write(
            "sdk_next/include/stdc-predef.h",
            "#ifndef SDK_STDC_WRAP\n#define SDK_STDC_WRAP 1\n#include_next <stdc-predef.h>\n#endif\n",
        );
        w.write("poison_cwd/stdc-predef.h", "#error poison_stdc\n");
        w.write(
            "repo/next/c.c",
            "int next_c(void) { return SDK_STDC_WRAP + __STDC_IEC_559__ * 0; }\n",
        );
        next_entries.push(json!({
            "directory": &next_dir,
            "file": "c.c",
            "command": format!("cc -resource-dir {sdk_next_str} -Wp,-include,stdc-predef.h -c c.c")
        }));
    }
    let expected_next = next_entries.len();
    w.write("next.json", Value::Array(next_entries).to_string());
    // Run from `poison_cwd` with relative `CPATH=../rel_cpath` (worker path; in-process
    // `worker: None` Row 4 `EmptyWorkDir` is covered directly in `stage3_cdb.rs`).
    let next_build = Command::new(env!("CARGO_BIN_EXE_repo-atlas"))
        .current_dir(w.0.join("poison_cwd"))
        .env("CPATH", "../rel_cpath")
        .args([
            "build",
            w.0.join("repo").to_str().unwrap(),
            "--lang",
            "cpp",
            "--jobs",
            "1",
            "--compile-commands",
            w.0.join("next.json").to_str().unwrap(),
            "--cache-dir",
            w.0.join("next-cache").to_str().unwrap(),
            "--out",
            w.0.join("next-out.json").to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(
        next_build.status.code(),
        Some(0),
        "{}\n{}",
        String::from_utf8_lossy(&next_build.stdout),
        String::from_utf8_lossy(&next_build.stderr)
    );
    let next_out_json: Value =
        serde_json::from_str(&std::fs::read_to_string(w.0.join("next-out.json")).unwrap()).unwrap();
    assert_eq!(
        next_out_json["stats"]["errorUnits"].as_u64().unwrap_or(0),
        0,
        "{next_out_json:#}"
    );
    let inspect_next = || -> Value {
        let out = Command::new(env!("CARGO_BIN_EXE_repo-atlas"))
            .current_dir(w.0.join("poison_cwd"))
            .env("CPATH", "../rel_cpath")
            .args([
                "cache",
                "inspect",
                w.0.join("repo").to_str().unwrap(),
                "--compile-commands",
                w.0.join("next.json").to_str().unwrap(),
                "--cache-dir",
                w.0.join("next-cache").to_str().unwrap(),
                "--format",
                "json",
            ])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(0));
        serde_json::from_slice(&out.stdout).unwrap()
    };
    assert_eq!(inspect_next()["hits"], expected_next);
    // Modifying the `#include_next` target headers (not the wrappers!) invalidates their cached entries.
    w.write("repo/next/real/wrap_chain.h", "#define NEXT_CHAIN 21\n");
    w.write("repo/next/next_sys/res_chain.h", "#define RES_NEXT 41\n");
    let next_after = inspect_next();
    assert_eq!(next_after["misses"], 2, "{next_after:#}");
    assert_eq!(
        next_after["missReasons"],
        json!({"depModified": 2}),
        "{next_after:#}"
    );

    // A29 + A32 + A35 + A36 + A39 + A40 + A41 + A42:
    // - A29: creating a higher-priority `-resource-dir` header invalidates a cached `-idirafter`
    //   build (`shadowed`), even when `-Xclang -nobuiltininc` was forwarded.
    // - A32: editing an UNSELECTED `-resource-dir` header when `-Ireal` won does NOT produce a
    //   false `depModified` miss.
    // - A35: creating a header in `-Wp,-internal-isystem,second` ahead of `-Xclang -internal-isystem first`
    //   invalidates a transitive `#include <nested.h>` (`shadowed`).
    // - A36: creating a LOWER-priority `-resource-dir` header or a header in `second_rep` under
    //   repeated `-Ireal -Isecond_rep -Ireal` does NOT produce a false `shadowed` miss.
    // - A39: inactive `-isystem-after` does NOT remove `-Iearly_sa` (`shadowed` when created).
    // - A40: `#include_next <next_leaf.h>` watches `next_leaf.h` (not `next_hdr.h`) in `second_next`.
    // - A41: `--sysroot=sr_a41 -I=/custom` watches `sr_a41/custom/eq_choice.h`.
    // - A42: direct `-include only_real.h` resolves via `-Ireal`.
    w.write("sdk_a29/include/.keep", "");
    w.write("sr_a41/custom/.keep", "");
    w.write("repo/a29/fallback/choice.h", "#define CHOICE 1\n");
    w.write("repo/a29/fallback/eq_choice.h", "#define EQ_CHOICE 1\n");
    w.write("repo/a29/fallback/next_leaf.h", "#define NEXT_LEAF 1\n");
    w.write("repo/a29/real/selected.h", "#define SEL 10\n");
    w.write("repo/a29/real/only_real.h", "#define ONLY_REAL 20\n");
    w.write("repo/a29/real/sa_choice.h", "#define SA_CHOICE 30\n");
    w.write(
        "repo/a29/real/next_hdr.h",
        "#define NEXT_HDR 1\n#include_next <next_leaf.h>\n",
    );
    w.write("sdk_a29/include/selected.h", "#define SEL 99\n");
    w.write("repo/a29/wrap/wrapper.h", "#include <nested.h>\n");
    w.write("repo/a29/first/nested.h", "#define NESTED 1\n");
    w.write("repo/a29/second/.keep", "");
    w.write("repo/a29/second_rep/.keep", "");
    w.write("repo/a29/second_next/.keep", "");
    w.write("repo/a29/early_sa/.keep", "");
    w.write("repo/a29/u1.c", "int main(void) { return CHOICE; }\n");
    w.write("repo/a29/u2.c", "int u2(void) { return SEL; }\n");
    w.write("repo/a29/u3.c", "int u3(void) { return ONLY_REAL; }\n");
    w.write("repo/a29/u4.c", "int u4(void) { return NESTED; }\n");
    w.write("repo/a29/u5.c", "int u5(void) { return SA_CHOICE; }\n");
    w.write(
        "repo/a29/u6.c",
        "int u6(void) { return NEXT_HDR + NEXT_LEAF; }\n",
    );
    w.write("repo/a29/u7.c", "int u7(void) { return EQ_CHOICE; }\n");
    let a29_dir = w.0.join("repo/a29");
    let sdk_a29_str = w.0.join("sdk_a29").to_string_lossy().replace('\\', "/");
    let sr_a41_str = w.0.join("sr_a41").to_string_lossy().replace('\\', "/");
    let a29_cdb = json!([
        {
            "directory": &a29_dir,
            "file": "u1.c",
            "command": format!("cc -resource-dir {sdk_a29_str} -Xclang -nobuiltininc -idirafter fallback -Wp,-include,choice.h -c u1.c")
        },
        {
            "directory": &a29_dir,
            "file": "u2.c",
            "command": format!("cc -Ireal -resource-dir {sdk_a29_str} -Wp,-include,selected.h -c u2.c")
        },
        {
            "directory": &a29_dir,
            "file": "u3.c",
            "command": format!("cc -Ireal -Isecond_rep -Ireal -resource-dir {sdk_a29_str} -include only_real.h -c u3.c")
        },
        {
            "directory": &a29_dir,
            "file": "u4.c",
            "command": "cc -Xclang -internal-isystem -Xclang first -Wp,-internal-isystem,second -Iwrap -Wp,-include,wrapper.h -c u4.c"
        },
        {
            "directory": &a29_dir,
            "file": "u5.c",
            "command": "cc -Iearly_sa -Ireal -isystem-after early_sa -Wp,-include,sa_choice.h -c u5.c"
        },
        {
            "directory": &a29_dir,
            "file": "u6.c",
            "command": "cc -Ireal -Isecond_next -idirafter fallback -Wp,-include,next_hdr.h -c u6.c"
        },
        {
            "directory": &a29_dir,
            "file": "u7.c",
            "command": format!("cc -nostdinc --sysroot={sr_a41_str} -I=/custom -idirafter fallback -Wp,-include,eq_choice.h -c u7.c")
        }
    ]);
    w.write("a29.json", a29_cdb.to_string());
    let a29_build = Command::new(env!("CARGO_BIN_EXE_repo-atlas"))
        .current_dir(&w.0)
        .args([
            "build",
            "repo",
            "--lang",
            "cpp",
            "--compile-commands",
            "a29.json",
            "--cache-dir",
            "a29-cache",
            "--out",
            "a29-out.json",
        ])
        .output()
        .unwrap();
    assert_eq!(
        a29_build.status.code(),
        Some(0),
        "{}\n{}",
        String::from_utf8_lossy(&a29_build.stdout),
        String::from_utf8_lossy(&a29_build.stderr)
    );
    let inspect_a29 = || -> Value {
        let out = Command::new(env!("CARGO_BIN_EXE_repo-atlas"))
            .current_dir(&w.0)
            .args([
                "cache",
                "inspect",
                "repo",
                "--compile-commands",
                "a29.json",
                "--cache-dir",
                "a29-cache",
                "--format",
                "json",
            ])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(0));
        serde_json::from_slice(&out.stdout).unwrap()
    };
    assert_eq!(inspect_a29()["hits"], 7);
    // A32 + A36 + A40: editing unselected `sdk_a29/include/selected.h`, creating lower-priority
    // `sdk_a29/include/only_real.h`, creating `second_rep/only_real.h` (repeated `-Ireal`), AND
    // creating `second_next/next_hdr.h` (A40: `#include_next` targeted `next_leaf.h`, not `next_hdr.h`)
    // all keep all 7 entries hitting!
    w.write("sdk_a29/include/selected.h", "#define SEL 100\n");
    w.write("sdk_a29/include/only_real.h", "#define ONLY_REAL 99\n");
    w.write("repo/a29/second_rep/only_real.h", "#define ONLY_REAL 88\n");
    w.write("repo/a29/second_next/next_hdr.h", "#define NEXT_HDR 88\n");
    assert_eq!(inspect_a29()["hits"], 7);
    // A29 + A35 + A39 + A40 + A41: creating higher-priority headers invalidates u1, u4, u5, u6, u7!
    w.write("sdk_a29/include/choice.h", "#define CHOICE 2\n");
    w.write("repo/a29/second/nested.h", "#define NESTED 2\n");
    w.write("repo/a29/early_sa/sa_choice.h", "#define SA_CHOICE 2\n");
    w.write("repo/a29/second_next/next_leaf.h", "#define NEXT_LEAF 2\n");
    w.write("sr_a41/custom/eq_choice.h", "#define EQ_CHOICE 2\n");
    let after_shadow = inspect_a29();
    assert_eq!(after_shadow["hits"], 2, "{after_shadow:#}");
    assert_eq!(
        after_shadow["missReasons"],
        json!({"shadowed": 5}),
        "{after_shadow:#}"
    );
    // A32: editing the SELECTED `real/selected.h` invalidates u2.c (`depModified`)!
    w.write("repo/a29/real/selected.h", "#define SEL 11\n");
    let after_sel = inspect_a29();
    assert_eq!(after_sel["hits"], 1, "{after_sel:#}");
    assert_eq!(
        after_sel["missReasons"],
        json!({"depModified": 1, "shadowed": 5}),
        "{after_sel:#}"
    );
}

#[test]
fn relative_resource_dir_and_cpath_stay_process_relative() {
    let w = Workspace::new("v090-rel-res-cpath");
    w.write(
        "rel_res/include/stddef.h",
        "typedef unsigned long my_res_size_t;\n",
    );
    w.write("rel_cpath/env_hdr.h", "#define ENV_OK 1\n");
    w.write(
        "repo/sub/u.c",
        "#include <stddef.h>\n#include <env_hdr.h>\nint main(void) { my_res_size_t x = ENV_OK; return (int)x; }\n",
    );
    let sub = w.0.join("repo/sub");
    w.write(
        "cdb.json",
        json!([{"directory": &sub, "file": "u.c", "command": "cc -nostdlibinc -c u.c"}])
            .to_string(),
    );

    // Relative --clang-resource-dir and relative CPATH both resolve against the process CWD
    let out = Command::new(env!("CARGO_BIN_EXE_repo-atlas"))
        .current_dir(&w.0)
        .env("CPATH", "rel_cpath")
        .args([
            "cdb",
            "audit",
            "cdb.json",
            "--dir",
            "repo",
            "--semantic",
            "--clang-resource-dir",
            "rel_res",
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    let stdout = String::from_utf8(out.stdout).unwrap();
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let report: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(report["semantic"]["cleanUnits"], 1, "{report:#}");
    assert_eq!(report["semantic"]["errorUnits"], 0, "{report:#}");

    let build = Command::new(env!("CARGO_BIN_EXE_repo-atlas"))
        .current_dir(&w.0)
        .env("CPATH", "rel_cpath")
        .args([
            "build",
            "repo",
            "--lang",
            "cpp",
            "--compile-commands",
            "cdb.json",
            "--cache-dir",
            "cache",
            "--clang-resource-dir",
            "rel_res",
            "--out",
            "out.json",
        ])
        .output()
        .unwrap();
    assert_eq!(
        build.status.code(),
        Some(0),
        "{}\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
}

/// [`log_events`] of a build that succeeded.
fn events(w: &Workspace, file: &str, lang: &str) -> Vec<Value> {
    let events = log_events(w, file, lang);
    let last = events.last().unwrap();
    assert_eq!(last["event"], "done", "{events:?}");
    assert!(last.get("message").is_none(), "{last}");
    assert_eq!(phases(&events, "phase_start"), phases(&events, "phase_end"));
    events
}

/// The events of a progress file, whose first is the `build_start` of `lang` and whose only
/// `done` or `error` is the last.
fn log_events(w: &Workspace, file: &str, lang: &str) -> Vec<Value> {
    let text = fs::read_to_string(w.0.join(file)).unwrap();
    assert!(text.ends_with('\n'));
    let events: Vec<Value> = text
        .lines()
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("{e}: {l}")))
        .collect();
    let first = &events[0];
    assert_eq!(first["schema"], "repo-atlas-progress/1");
    assert_eq!(first["event"], "build_start");
    assert_eq!(first["lang"], lang);
    let ends = |e: &Value| e["event"] == "done" || e["event"] == "error";
    assert_eq!(
        events.iter().position(ends),
        Some(events.len() - 1),
        "{text}"
    );
    let mut elapsed = 0;
    for e in &events {
        assert!(e["ts"].is_u64(), "{e}");
        let at = e["elapsedMs"].as_u64().unwrap();
        assert!(at >= elapsed, "{text}");
        elapsed = at;
    }
    events
}

/// The phases of the events named `event`, sorted.
fn phases<'a>(events: &'a [Value], event: &str) -> Vec<&'a str> {
    let named = events.iter().filter(|e| e["event"] == event);
    let mut phases: Vec<_> = named.map(|e| e["phase"].as_str().unwrap()).collect();
    phases.sort();
    phases
}

/// Without the words that are times, such as `0.1s)`.
fn without_times(text: &str) -> Vec<&str> {
    let time = |w: &str| {
        let w = w.trim_start_matches('(');
        w.starts_with(|c: char| c.is_ascii_digit()) && w.contains('.')
    };
    text.split_whitespace().filter(|w| !time(w)).collect()
}

#[test]
fn build_progress_of_c_is_a_log_beside_the_usual_output() {
    let w = c_repo("v090-progress-c");
    let base = ["--cache-dir", "cache", "--overwrite", "--out", "o.json"];
    w.cli(&build_c("cdb.json", &base), 0);
    let (out, err) = run(&w, &build_c("cdb.json", &base), 0);
    let atlas = w.json("o.json");
    let logged = [&base[..], &["--progress-jsonl", "p.jsonl"]].concat();
    let (out_logged, err_logged) = run(&w, &build_c("cdb.json", &logged), 0);
    assert_eq!(without_times(&out_logged), without_times(&out));
    assert_eq!(without_times(&err_logged), without_times(&err));
    assert_eq!(w.json("o.json")["base"], atlas["base"]);

    let log = events(&w, "p.jsonl", "cpp");
    for phase in ["parse", "assemble", "write"] {
        assert!(phases(&log, "phase_end").contains(&phase), "{phase}");
    }
    let parsed = log.iter().rfind(|e| e["event"] == "parse_progress");
    let parsed = parsed.unwrap();
    assert_eq!(
        json!([
            parsed["done"],
            parsed["total"],
            parsed["hits"],
            parsed["parsed"]
        ]),
        json!([2, 2, 2, 0])
    );

    // a shard writes no atlas
    let args = [
        "--cache-dir",
        "cache",
        "--shard",
        "0/2",
        "--progress-jsonl",
        "s.jsonl",
    ];
    w.cli(&build_c("cdb.json", &args), 0);
    let log = events(&w, "s.jsonl", "cpp");
    let parsed = log.iter().rfind(|e| e["event"] == "parse_progress");
    assert_eq!(parsed.unwrap()["total"], 1);
    assert!(!phases(&log, "phase_end").contains(&"write"));

    let args = ["--estimate", "--progress-jsonl", "e.jsonl"];
    w.cli(&build_c("cdb.json", &args), 0);
    let log = events(&w, "e.jsonl", "cpp");
    assert_eq!(phases(&log, "phase_end"), ["estimate"]);
}

/// `git` in the folder `repo` of the workspace.
fn git(w: &Workspace, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(w.0.join("repo"))
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?}: {out:?}");
}

#[test]
fn build_progress_of_a_queue_a_pch_warm_up_and_a_history() {
    let w = c_repo("v090-progress-modes");
    let queue = ["--shard-queue", "queue", "--cache-dir", "cache"];
    let args = [&queue[..], &["--progress-jsonl", "q.jsonl"]].concat();
    w.cli(&build_c("cdb.json", &args), 0);
    let log = events(&w, "q.jsonl", "cpp");
    // each batch a worker claims counts from 0 to its own total
    let parsed = log.iter().filter(|e| e["event"] == "parse_progress");
    let ended = parsed.filter(|e| e["done"] == e["total"]);
    let units: u64 = ended.map(|e| e["total"].as_u64().unwrap()).sum();
    assert_eq!(units, 2, "{log:?}");
    assert!(!phases(&log, "phase_end").contains(&"write"));

    let warm = ["--pch-warm", "--cache-dir", "warm"];
    let args = [&warm[..], &["--progress-jsonl", "w.jsonl"]].concat();
    w.cli(&build_c("cdb.json", &args), 0);
    let log = events(&w, "w.jsonl", "cpp");
    assert!(log.iter().all(|e| e["event"] != "parse_progress"));

    // the commands of a history are those of each commit
    write_cdb(
        &w,
        "repo/compile_commands.json",
        &[("a.c", json!(["cc", "-Iinc", "-c", "a.c"]))],
    );
    git(&w, &["init", "-q"]);
    for (n, text) in ["int g(void) { return 1; }\n", "int g(void) { return 2; }\n"]
        .iter()
        .enumerate()
    {
        w.write("repo/a.c", text);
        git(&w, &["add", "-A"]);
        git(&w, &["commit", "-q", "-m", &format!("c{n}")]);
    }
    let mut args = vec!["build", "repo", "--lang", "cpp", "--library"];
    args.extend(["--jobs", "1", "--last", "1", "--out", "h.json"]);
    args.extend(["--no-cache", "--progress-jsonl", "h.jsonl"]);
    w.cli(&args, 0);
    let log = events(&w, "h.jsonl", "cpp");
    let commits: Vec<_> = log
        .iter()
        .filter(|e| e["event"] == "commit_progress")
        .collect();
    let last = commits.last().unwrap();
    assert_eq!(last["index"], last["total"], "{log:?}");
    assert_eq!(last["sha"].as_str().unwrap().len(), 40);
    let atlas = w.json("h.json");
    assert_eq!(atlas["commits"].as_array().unwrap().len(), 1);
}

#[test]
fn build_progress_of_a_build_that_fails_ends_with_the_error() {
    let w = c_repo("v090-progress-error");
    w.write("bad.json", "[{");
    let args = ["--out", "o.json", "--progress-jsonl", "p.jsonl"];
    let text = w.cli(&build_c("bad.json", &args), 2);
    let log = log_events(&w, "p.jsonl", "cpp");
    let last = log.last().unwrap();
    assert_eq!(last["event"], "error");
    let message = last["message"].as_str().unwrap();
    assert!(message.contains("bad.json"), "{message}");
    assert!(text.contains(message), "{text}");
    assert!(!w.0.join("o.json").exists());
}

/// What is wrong with the options or the configuration is said before the file is opened.
#[test]
fn refused_options_and_configurations_leave_the_progress_file() {
    let w = c_repo("v090-progress-refused");
    w.write(
        "repo/Cargo.toml",
        "[package]\nname = \"p\"\nversion = \"0.1.0\"\n",
    );
    w.write("repo/src/lib.rs", "pub fn a() {}\n");
    git(&w, &["init", "-q"]);
    git(&w, &["add", "-A"]);
    git(&w, &["commit", "-q", "-m", "one"]);
    w.write("bad.toml", "[repo\n");
    w.write("unknown.toml", "nonsense = 1\n");
    w.write("x.scip", "");
    let rust = ["build", "repo", "--lang", "rust", "--out", "o.json"];
    let mut cpp = vec!["build", "repo", "--lang", "cpp", "--no-cmake", "--out"];
    cpp.extend(["o.json", "--compile-commands", "cdb.json"]);
    let old = "{\"schema\":\"repo-atlas-progress/1\",\"event\":\"build_start\"}\nold\n";
    let refused = |base: &[&str], more: &[&str]| {
        let args = [base, more, &["--progress-jsonl", "p.jsonl"]].concat();
        w.cli(&args, 2);
        assert!(!w.0.join("p.jsonl").exists(), "{args:?}");
        w.write("p.jsonl", old);
        w.cli(&[&args[..], &["--overwrite"]].concat(), 2);
        let left = fs::read_to_string(w.0.join("p.jsonl")).unwrap();
        assert_eq!(left, old, "{args:?}");
        fs::remove_file(w.0.join("p.jsonl")).unwrap();
        assert!(!w.0.join("o.json").exists(), "{args:?}");
    };
    for more in [
        &["--scip", "x.scip", "--last", "1"][..],
        &["--commits", "nothing"],
        &["--commits", "gone..HEAD"],
        &["--config", "bad.toml"],
        &["--config", "unknown.toml"],
        &["--append", "none.json"],
        &["--features", "gone"],
    ] {
        refused(&rust, more);
    }
    for more in [
        &["--commits", "nothing"][..],
        &["--commits", "gone..HEAD"],
        &["--config", "bad.toml"],
        &["--config", "unknown.toml"],
        &["--estimate", "--config", "bad.toml"],
        &["--estimate", "--cost-profile", "none.json"],
        &["--shard-queue", "queue"],
    ] {
        refused(&cpp, more);
    }
}

/// A log where the commands are looked for first would be read as them by the next build.
#[test]
fn build_progress_never_takes_the_place_of_the_compile_commands() {
    let w = c_repo("v090-progress-cdb");
    fs::create_dir(w.0.join("repo/build")).unwrap();
    fs::rename(
        w.0.join("cdb.json"),
        w.0.join("repo/build/compile_commands.json"),
    )
    .unwrap();
    let mut args = vec!["build", "repo", "--lang", "cpp", "--no-git", "--no-cmake"];
    args.extend(["--library", "--jobs", "1", "--no-cache", "--out", "o.json"]);
    let before = tree(&w);
    for place in [
        "repo/compile_commands.json",
        "repo/build/compile_commands.json",
    ] {
        for more in [&[][..], &["--overwrite"], &["--estimate"]] {
            let args = [&args[..], &["--progress-jsonl", place], more].concat();
            let args: Vec<&str> = if more.contains(&"--estimate") {
                let out = args.iter().position(|a| *a == "--out").unwrap();
                [&args[..out], &args[out + 2..]].concat()
            } else {
                args
            };
            let text = w.cli(&args, 2);
            assert!(text.contains("compile_commands.json"), "{text}");
            assert_eq!(tree(&w), before, "{place} {more:?}");
        }
    }
    w.cli(&[&args[..], &["--progress-jsonl", "p.jsonl"]].concat(), 0);
    events(&w, "p.jsonl", "cpp");
    assert_eq!(
        w.json("o.json")["base"]["functions"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

/// A link to commands not made yet: a log made where it points would be read through it.
#[cfg(unix)]
#[test]
fn build_progress_never_fills_a_dangling_link_to_the_compile_commands() {
    use std::os::unix::fs::symlink;
    let w = c_repo("v090-progress-dangling");
    let at = |path: &str| w.0.join(path);
    fs::create_dir(at("repo/build")).unwrap();
    fs::rename(at("cdb.json"), at("repo/build/compile_commands.json")).unwrap();
    fs::create_dir(at("repo/alt")).unwrap();
    let (link, sink) = (
        at("repo/compile_commands.json"),
        at("repo/alt/compile_commands.json"),
    );
    let mut args = vec!["build", "repo", "--lang", "cpp", "--no-git", "--no-cmake"];
    args.extend(["--library", "--jobs", "1", "--no-cache", "--out", "o.json"]);
    args.extend(["--progress-jsonl", "repo/alt/compile_commands.json"]);
    let absolute = sink.to_str().unwrap();
    for target in [
        "alt/compile_commands.json",
        "build/../alt/compile_commands.json",
        "hop.json",
        absolute,
    ] {
        symlink(target, &link).unwrap();
        if target == "hop.json" {
            symlink("alt/compile_commands.json", at("repo/hop.json")).unwrap();
        }
        for more in [&[][..], &["--overwrite"]] {
            let text = w.cli(&[&args[..], more].concat(), 2);
            assert!(text.contains("자동으로 찾는 자리"), "{target}: {text}");
            assert!(sink.symlink_metadata().is_err(), "{target}");
            assert_eq!(fs::read_link(&link).unwrap(), Path::new(target));
            assert!(!at("o.json").exists());
        }
        fs::remove_file(&link).unwrap();
    }
    // links that go round are no path of the log
    symlink("compile_commands.json", &link).unwrap();
    w.cli(&args, 0);
    events(&w, "repo/alt/compile_commands.json", "cpp");
}

/// The folder of a Visual Studio preset may be a link, and CMake may be told where to build.
#[test]
fn build_progress_never_takes_the_place_of_commands_cmake_writes() {
    let w = c_repo("v090-progress-cmake");
    fs::create_dir_all(w.0.join("repo/out/build/x64")).unwrap();
    fs::create_dir(w.0.join("real")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(w.0.join("real"), w.0.join("repo/out/build/linked")).unwrap();
    let build = ["build", "repo", "--lang", "cpp", "--no-git", "--no-cache"];
    let refused = |place: &str, why: &str| {
        let before = tree(&w);
        for more in [&[][..], &["--overwrite"]] {
            let args = [&build[..], &["--progress-jsonl", place], more].concat();
            let text = w.cli(&args, 2);
            assert!(text.contains(why), "{text}");
            assert_eq!(tree(&w), before, "{place} {more:?}");
        }
    };
    let searched = "자동으로 찾는 자리";
    refused("repo/out/build/x64/compile_commands.json", searched);
    if cfg!(unix) {
        refused("repo/out/build/linked/compile_commands.json", searched);
        refused("real/compile_commands.json", searched);
    }

    w.write("repo/CMakeLists.txt", "project(p C)\n");
    let toml = json!(w.0.join("custom"));
    w.write("repo/atlas.toml", format!("[cpp]\nbuild_dir = {toml}\n"));
    fs::create_dir(w.0.join("custom")).unwrap();
    refused("custom/compile_commands.json", "입력");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("custom", w.0.join("alias")).unwrap();
        refused("alias/compile_commands.json", "입력");
    }
}

/// A log named as a shard in a folder of shards would be read as one of them.
#[test]
fn build_progress_is_never_a_shard_of_the_folder_merged() {
    let w = c_repo("v090-progress-shards");
    for k in 0..2 {
        let (shard, gathered) = (format!("{k}/2"), format!("shards/{k}.sg01"));
        fs::create_dir_all(w.0.join("shards")).unwrap();
        let more = ["--cache-dir", "cache", "--shard-by", "block", "--shard"];
        let more = [&more[..], &[&shard, "--shard-gather-out", &gathered]].concat();
        w.cli(&build_c("cdb.json", &more), 0);
    }
    let mut merge = build_c("cdb.json", &["--cache-dir", "cache", "--out", "o.json"]);
    merge.extend(["--merge-shards", "shards", "--progress-jsonl"]);
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut places = vec!["shards/progress.sg01", "shards/../shards/p.SG01"];
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("shards", w.0.join("linked")).unwrap();
        places.push("linked/progress.sg01");
    }
    let before = tree(&w);
    for place in places {
        for more in [&[][..], &["--overwrite"]] {
            let text = w.cli(&[&merge[..], &[place], more].concat(), 2);
            assert!(text.contains("--merge-shards 폴더"), "{text}");
            assert_eq!(tree(&w), before, "{place} {more:?}");
        }
    }
    // from within the folder, by its name alone
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_repo-atlas"));
    let within = ["build", "../repo", "--lang", "cpp", "--merge-shards", "."];
    cmd.args(within).args(["--progress-jsonl", "p.sg01"]);
    let out = cmd.current_dir(w.0.join("shards")).output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(tree(&w), before);

    // another name there, or the same elsewhere, is no shard of it
    for place in ["shards/p.jsonl", "p.sg01"] {
        w.cli(&[&merge[..], &[place, "--overwrite"]].concat(), 0);
        log_events(&w, place, "cpp");
    }
}

#[test]
fn build_progress_of_python_has_its_phases() {
    let w = Workspace::new("v090-progress-py");
    w.write(
        "repo/app.py",
        "def main():\n    helper()\n\n\ndef helper():\n    pass\n\n\nif __name__ == \"__main__\":\n    main()\n",
    );
    let base = [
        "build",
        "repo",
        "--lang",
        "py",
        "--overwrite",
        "--out",
        "o.json",
    ];
    let (_, err) = run(&w, &base, 0);
    let logged = [&base[..], &["--progress-jsonl", "p.jsonl"]].concat();
    let (_, err_logged) = run(&w, &logged, 0);
    assert_eq!(without_times(&err_logged), without_times(&err));
    let log = events(&w, "p.jsonl", "python");
    assert_eq!(phases(&log, "phase_end"), ["extract", "write"]);
}

#[test]
fn build_progress_replaces_only_a_progress_log() {
    let w = c_repo("v090-protect");
    w.write("repo/src/lib.rs", "pub fn a() {}\n");
    w.write("repo/empty.rs", "");
    w.write("repo/pkg/__init__.py", "");
    w.write("ext/e.h", "int e(void);\n");
    w.write(
        "nested.jsonl",
        "{\"a\":{\"schema\":\"repo-atlas-progress/1\"}}\n",
    );
    let include = format!("ext={}", w.0.join("ext").display());
    let before = tree(&w);
    let refused = |file: &str, more: &[&str]| {
        let mut args = vec!["--out", "o.json", "--progress-jsonl", file];
        args.extend(more);
        let text = w.cli(&build_c("cdb.json", &args), 2);
        assert!(text.contains(file), "{text}");
        assert_eq!(tree(&w), before, "{file}");
    };
    for file in [
        "repo/src/lib.rs",
        "repo/empty.rs",
        "repo/pkg/__init__.py",
        "ext/e.h",
        "nested.jsonl",
    ] {
        refused(file, &["--include-root", &include]);
        refused(file, &["--include-root", &include, "--overwrite"]);
    }
    assert_eq!(fs::read(w.0.join("repo/empty.rs")).unwrap(), b"");

    // the builds of the other languages refuse the same files
    for (lang, file) in [("rust", "repo/src/lib.rs"), ("py", "repo/pkg/__init__.py")] {
        let mut args = vec!["build", "repo", "--lang", lang, "--out", "o.json"];
        args.extend(["--overwrite", "--progress-jsonl", file]);
        let text = w.cli(&args, 2);
        assert!(text.contains(file), "{lang}: {text}");
        assert_eq!(tree(&w), before, "{lang}");
    }

    let old = "{\"schema\":\"repo-atlas-progress/1\",\"event\":\"build_start\"}\nold\n";
    w.write("p.jsonl", old);
    let args = ["--out", "o.json", "--progress-jsonl", "p.jsonl"];
    w.cli(&build_c("cdb.json", &args), 2);
    assert_eq!(fs::read_to_string(w.0.join("p.jsonl")).unwrap(), old);
    w.cli(
        &build_c("cdb.json", &[&args[..], &["--overwrite"]].concat()),
        0,
    );
    events(&w, "p.jsonl", "cpp");
}

/// Functions of ten lines each, given as (name, file, first line). Their ids are `app::<name>`.
fn atlas(functions: &[(&str, &str, u32)]) -> Value {
    let hash = atlas_model::hash::body_hash("");
    let root = format!("app::{}", functions[0].0);
    let command = json!({"id": "app", "group": "bin", "verb": "RUN", "label": "app", "root": root});
    let functions = functions.iter().map(|(name, file, line)| {
        let last = name.rsplit("::").next().unwrap();
        json!({"id": format!("app::{name}"), "crate": "app", "name": last, "file": file,
               "line": line, "endLine": line + 9, "code": "", "hash": hash})
    });
    json!({"schema": atlas_model::SCHEMA, "repo": {"name": "t"},
           "crates": [{"id": "app", "name": "app"}],
           "base": {"commit": {"sha": "abc"}, "functions": Value::from_iter(functions),
                    "edges": [], "commands": [command]}})
}

/// One function in each of four files, and a second in the first.
fn write_four_files(w: &Workspace) {
    let functions = [
        ("a1", "src/a.cc", 1),
        ("a2", "src/a.cc", 11),
        ("b1", "src/b.cc", 1),
        ("c1", "src/c.cc", 1),
        ("d1", "src/d.cc", 1),
    ];
    w.write("atlas.json", atlas(&functions).to_string());
}

/// The sidecar `out` that `ingest-coverage` makes of `input`.
fn ingest_coverage(w: &Workspace, input: &str, out: &str) -> Value {
    let mut args = vec!["ingest-coverage", "atlas.json", "--input", input];
    args.extend(["--strip-prefix", "/ci", "-o", out]);
    w.cli(&args, 0);
    let sidecar = w.json(out);
    assert_eq!(sidecar["schema"], "repo-atlas-coverage/1");
    let list = |key: &str| sidecar[key].as_array().cloned().unwrap_or_default();
    let observed = list("observedFiles");
    assert!(list("unmappedFiles").iter().all(|f| observed.contains(f)));
    sidecar
}

/// The `zeroTestsReason` of each function by `repo-atlas mcp`, null where it has tests.
fn reasons(w: &Workspace, coverage: Option<&str>, names: &[&str]) -> Vec<Value> {
    mcp(w, coverage, names)
        .iter()
        .map(|(tests, impact)| {
            assert_eq!(tests["zeroTestsReason"], impact["zeroTestsReason"]);
            // omitted, not null, exactly when there are tests
            for (answer, count) in [
                (tests, &tests["counts"]["total"]),
                (impact, &impact["counts"]["tests"]),
            ] {
                let given = answer.get("zeroTestsReason").is_some();
                assert_eq!(given, *count == 0, "{answer}");
            }
            tests["zeroTestsReason"].clone()
        })
        .collect()
}

/// The answers of `atlas_tests_for` and `atlas_impact` for each function from one server.
fn mcp(w: &Workspace, coverage: Option<&str>, names: &[&str]) -> Vec<(Value, Value)> {
    let mut args = vec!["mcp", "atlas.json"];
    args.extend(coverage.iter().flat_map(|c| ["--coverage", c]));
    let mut child = Command::new(env!("CARGO_BIN_EXE_repo-atlas"))
        .current_dir(&w.0)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut next = 0;
    let mut request = |method: &str, params: Value| {
        next += 1;
        let frame = json!({"jsonrpc": "2.0", "id": next, "method": method, "params": params});
        writeln!(stdin, "{frame}").unwrap();
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        let answer: Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line}"));
        assert_eq!(answer["id"], next, "{answer}");
        if method == "initialize" {
            let note = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
            writeln!(stdin, "{note}").unwrap();
        }
        answer["result"].clone()
    };
    request(
        "initialize",
        json!({"protocolVersion": "2025-03-26", "capabilities": {},
               "clientInfo": {"name": "v090-ops", "version": "0"}}),
    );
    let mut tool = |name: &str, arguments: Value| -> Value {
        let result = request("tools/call", json!({"name": name, "arguments": arguments}));
        assert_ne!(result["isError"], true, "{result}");
        let answer: Value =
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(answer["hasCoverageSidecar"], coverage.is_some(), "{answer}");
        answer
    };
    let answers = names
        .iter()
        .map(|name| {
            let target = format!("app::{name}");
            (
                tool("atlas_tests_for", json!({"target": target})),
                tool("atlas_impact", json!({"target": target, "change": "body"})),
            )
        })
        .collect();
    drop(stdin);
    assert!(child.wait().unwrap().success());
    answers
}

/// The points of the `no_tests` factor, 0 without it.
fn no_tests_points(impact: &Value) -> i64 {
    let factors = impact["risk"]["factors"].as_array().unwrap();
    let factor = factors.iter().find(|f| f["name"] == "no_tests");
    factor.map_or(0, |f| f["points"].as_f64().unwrap() as i64)
}

#[test]
fn lcov_separates_executed_from_measured_and_never_reached() {
    let w = Workspace::new("v090-lcov");
    write_four_files(&w);
    // the second section counts no functions, only lines
    w.write(
        "cov.info",
        "TN:suite\nSF:/ci/src/a.cc\nFN:1,a1\nFN:11,a2\nFNDA:3,a1\nFNDA:0,a2\nDA:2,3\nDA:12,0\nend_of_record\n\
         SF:/ci/src/b.cc\nFN:1,b1\nDA:2,0\nend_of_record\n",
    );
    let s = ingest_coverage(&w, "cov.info", "cov.json");
    assert_eq!(s["source"], "lcov");
    assert_eq!(s["symbols"], json!(["app::a1"]));
    assert_eq!(s["measuredZeroSymbols"], json!(["app::a2", "app::b1"]));
    assert_eq!(s["observedFiles"], json!(["src/a.cc", "src/b.cc"]));
    assert_eq!(s["tests"][0]["id"], "suite");
    assert_eq!(s["tests"][0]["symbolIndices"], json!([0]));

    let got = reasons(&w, Some("cov.json"), &["a1", "a2", "b1", "c1"]);
    let want = json!([null, "measured_zero", "measured_zero", "out_of_scope"]);
    assert_eq!(json!(got), want);

    w.write("empty.info", "TN:suite\n");
    let mut args = vec!["ingest-coverage", "atlas.json", "--format", "lcov"];
    args.extend(["--input", "empty.info", "-o", "none.json"]);
    w.cli(&args, 2);
    assert!(!w.0.join("none.json").exists());
}

#[test]
fn a_test_mapped_to_a_file_is_listed_but_lifts_no_risk() {
    let w = Workspace::new("v090-filemap");
    write_four_files(&w);
    let tests = json!({"tests": [
        {"id": "mapped", "files": ["/ci/src/a.cc"]},
        {"id": "ran", "functions": [{"file": "/ci/src/b.cc", "function": "b1", "count": 1}]},
    ]});
    w.write("in.json", tests.to_string());
    let s = ingest_coverage(&w, "in.json", "cov.json");
    assert_eq!(s["symbols"], json!(["app::b1"]));
    let mapped = s["tests"].as_array().unwrap().iter();
    let mapped = mapped.clone().find(|t| t["id"] == "mapped").unwrap();
    assert_eq!(mapped["mappedFiles"], json!(["src/a.cc"]));

    let answers = mcp(&w, Some("cov.json"), &["a1", "b1", "c1"]);
    let (tests, impact) = &answers[0];
    assert_eq!(tests["tests"][0]["source"], "file_map");
    assert_eq!(tests["counts"]["total"], 1);
    assert_eq!(tests["counts"]["fileMap"], 1);
    assert_eq!(no_tests_points(impact), 15, "{impact}");
    let (tests, impact) = &answers[1];
    assert_eq!(tests["tests"][0]["source"], "coverage");
    assert_eq!(no_tests_points(impact), 0, "{impact}");
    assert_eq!(no_tests_points(&answers[2].1), 15);
    let got = reasons(&w, Some("cov.json"), &["a1", "b1"]);
    assert_eq!(got, [Value::Null, Value::Null]);
}

#[test]
fn a_file_whose_only_record_is_unmapped_is_observed() {
    let w = Workspace::new("v090-unmapped");
    write_four_files(&w);
    let functions = json!({"functions": [
        {"file": "/ci/src/a.cc", "function": "a1", "count": 1},
        {"file": "/ci/src/b.cc", "function": "gone", "line": 90, "count": 1},
    ]});
    w.write("in.json", functions.to_string());
    let s = ingest_coverage(&w, "in.json", "cov.json");
    assert_eq!(s["observedFiles"], json!(["src/a.cc", "src/b.cc"]));
    assert_eq!(s["unmappedFiles"], json!(["src/b.cc"]));
    assert_eq!(s["stats"]["unmappedRecords"], 1);
    let got = reasons(&w, Some("cov.json"), &["a1", "a2", "b1", "c1"]);
    let want = json!([null, "no_coverage", "unmapped", "out_of_scope"]);
    assert_eq!(json!(got), want);

    // the same from two reports of a folder: llvm-cov without "files", and generic
    let function = |name: &str, file: &str, line: u32| {
        json!({"name": name, "count": 1, "filenames": [format!("/ci/{file}")],
               "regions": [[line, 1, line + 1, 2, 1, 0, 0, 0]]})
    };
    let llvm = json!({"type": "llvm.coverage.json.export", "version": "2.0.1", "data": [{
        "files": [],
        "functions": [function("a1", "src/a.cc", 1), function("gone", "src/b.cc", 90)],
    }]});
    w.write("both/llvm.json", llvm.to_string());
    let generic = json!({"tests": [
        {"id": "g", "functions": [{"file": "src/c.cc", "function": "c1", "count": 1}]},
    ]});
    w.write("both/generic.json", generic.to_string());
    let s = ingest_coverage(&w, "both", "both.json");
    assert_eq!(
        s["observedFiles"],
        json!(["src/a.cc", "src/b.cc", "src/c.cc"])
    );
    assert_eq!(s["unmappedFiles"], json!(["src/b.cc"]));
    assert_eq!(s["symbols"], json!(["app::a1", "app::c1"]));
    let got = reasons(&w, Some("both.json"), &["a1", "a2", "b1", "c1", "d1"]);
    let want = json!([null, "no_coverage", "unmapped", null, "out_of_scope"]);
    assert_eq!(json!(got), want);
}

#[test]
fn without_a_sidecar_the_reason_comes_from_the_atlas() {
    let w = Workspace::new("v090-static");
    write_four_files(&w);
    assert_eq!(reasons(&w, None, &["a1"]), ["none"]);
    let mut with_test = w.json("atlas.json");
    with_test["tests"] = json!([{"name": "t", "crate": "app", "entry": ["app::a1"]}]);
    w.write("atlas.json", with_test.to_string());
    let got = reasons(&w, None, &["a1", "b1"]);
    assert_eq!(json!(got), json!([null, "no_coverage"]));
}

#[test]
fn the_share_of_an_external_leaf_goes_to_its_nearest_caller() {
    let w = Workspace::new("v090-profile");
    let functions = [
        ("outer", "src/a.cc", 1),
        ("inner", "src/a.cc", 11),
        ("X::get", "src/b.cc", 1),
        ("Y::get", "src/c.cc", 1),
    ];
    w.write("atlas.json", atlas(&functions).to_string());
    w.write(
        "in.folded",
        "outer;inner;foreign 40\nouter;inner 10\nouter;inner;get 20\nouter 30\n",
    );
    let mut args = vec!["ingest-profile", "atlas.json", "--format", "folded"];
    args.extend(["--input", "in.folded", "-o", "m.json"]);
    w.cli(&args, 0);
    let m = w.json("m.json");
    assert_eq!(m["schema"], "repo-atlas-metrics/1");
    let profile = m["profile"].as_object().unwrap();
    assert_eq!(profile.len(), 2, "{m}");
    let (outer, inner) = (&profile["app::outer"], &profile["app::inner"]);
    assert_eq!(inner["selfPct"], 10.0);
    assert_eq!(inner["externalSelfPct"], 40.0);
    assert_eq!(
        inner["externalCallees"],
        json!([{"symbol": "foreign", "pct": 40.0}])
    );
    assert_eq!(inner["totalPct"], 70.0);
    assert_eq!(outer["selfPct"], 30.0);
    assert!(outer.get("externalSelfPct").is_none(), "{outer}");
    assert!(outer.get("externalCallees").is_none(), "{outer}");
    assert_eq!(outer["totalPct"], 100.0);
    // the 20 % of the ambiguous leaf belong to no function
    assert_eq!(m["profileStats"]["ambiguousRecords"], 1);
    let share = |p: &Value, key: &str| p[key].as_f64().unwrap_or_default();
    let sum: f64 = profile
        .values()
        .map(|p| share(p, "selfPct") + share(p, "externalSelfPct"))
        .sum();
    assert!((sum - 80.0).abs() < 1e-9, "{sum}");
}
