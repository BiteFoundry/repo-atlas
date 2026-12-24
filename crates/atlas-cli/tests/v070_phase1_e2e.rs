//! Phase 1 (`v0.7.0`) Wave 2 end-to-end CLI tests:
//! - 3-shard `--shard-by block --shard-gather-out` -> `--merge-shards` byte equivalence
//!   (`atlas-data.json` and `--diagnostics-out`) + deterministic `--report` fields + stale header
//!   regather + `--pch-warm` PCH telemetry
//! - `--estimate` (cold unprobed & warm probed) + `--shard-queue` + `--reclaim-claims` +
//!   global-indexed `--cost-profile-out`
//! - `--bin-cache` / `--no-bin-cache`, `update --no-code` mismatch rejection, duplicate-key early
//!   hint recovery, and explicit `.abin` input
//! - CLI mutual-exclusion matrix and output guards
#[path = "support/workspace.rs"]
mod workspace;

use serde_json::{Value, json};
use std::fs;
use workspace::Workspace;

/// Six C++ units sharing two headers, including one TU with a non-fatal error diagnostic and one
/// entry `main()` so the atlas validates cleanly.
fn cpp_project(name: &str) -> Workspace {
    let w = Workspace::new(name);
    w.write(
        "repo/common.h",
        "#pragma once\ninline int common_val(int x) { return x + 1; }\n",
    );
    w.write(
        "repo/extra.h",
        "#pragma once\ninline int extra_val(int x) { return x * 2; }\n",
    );
    let mut entries = Vec::new();
    for i in 0..5 {
        let file = format!("u{i}.cpp");
        let header = if i < 2 {
            "#include \"common.h\"\n"
        } else {
            "#include \"common.h\"\n#include \"extra.h\"\n"
        };
        let extra = if i == 2 {
            "int broken = missing_symbol;\n"
        } else {
            ""
        };
        let body = if i < 2 {
            format!("int fn{i}(int v) {{ return common_val(v) + {i}; }}\n")
        } else {
            format!("int fn{i}(int v) {{ return common_val(v) + extra_val(v) + {i}; }}\n")
        };
        w.write(&format!("repo/{file}"), format!("{header}{extra}{body}"));
        entries.push(json!({
            "directory": w.0.join("repo"),
            "file": file,
            "arguments": ["clang++", "-std=c++17", "-c", file],
        }));
    }
    w.write(
        "repo/main.cpp",
        "#include \"common.h\"\nint fn0(int);\nint main() { return fn0(1); }\n",
    );
    entries.push(json!({
        "directory": w.0.join("repo"),
        "file": "main.cpp",
        "arguments": ["clang++", "-std=c++17", "-c", "main.cpp"],
    }));
    w.write("repo/compile_commands.json", json!(entries).to_string());
    w
}

fn deterministic_report_fields(r: &Value) -> Value {
    json!({
        "lang": r["lang"],
        "translationUnits": r["translationUnits"],
        "skippedUnits": r["skippedUnits"],
        "unitCoverage": r["unitCoverage"],
        "failedUnits": r["failedUnits"],
        "unitsWithErrors": r["unitsWithErrors"],
        "errors": r["errors"],
        "errorCategories": r["errorCategories"],
        "files": r["files"],
        "functions": r["functions"],
        "templateFunctions": r["templateFunctions"],
        "edges": r["edges"],
        "commands": r["commands"],
        "unreached": r["unreached"],
        "callSites": r["callSites"],
    })
}

#[test]
fn three_shard_sg01_merge_matches_single_build_byte_for_byte_and_handles_stale_headers() {
    let w = cpp_project("v070-sg01");
    let base_flags = ["build", "repo", "--no-git", "--no-cmake", "--no-ir"];

    // 1. Baseline single build
    w.cli(
        &[
            &base_flags[..],
            &[
                "--no-cache",
                "--out",
                "single.json",
                "--report",
                "single-report.json",
                "--diagnostics-out",
                "single-diag.jsonl",
                "--cost-profile-out",
                "costs.json",
            ],
        ]
        .concat(),
        0,
    );
    let single_atlas = fs::read(w.0.join("single.json")).unwrap();
    let single_diag = fs::read(w.0.join("single-diag.jsonl")).unwrap();
    let single_report = w.json("single-report.json");
    assert!(
        !single_diag.is_empty(),
        "expected error diagnostic from u2.cpp"
    );

    // 2. Warm PCH first and verify PCH stats in report + stdout
    let pch_out = w.cli(
        &[
            &base_flags[..],
            &[
                "--pch-warm",
                "--cache-dir",
                "cache",
                "--report",
                "pch-report.json",
            ],
        ]
        .concat(),
        0,
    );
    let pch_report = w.json("pch-report.json");
    assert!(
        pch_report.get("pch").is_some(),
        "expected pch stats in --pch-warm report: {pch_report}"
    );
    assert!(pch_out.contains("PCH:"), "{pch_out}");

    // 3. Build 3 contiguous block shards with --shard-gather-out
    fs::create_dir_all(w.0.join("shards")).unwrap();
    for k in 0..3 {
        let shard_arg = format!("{k}/3");
        let sg_arg = format!("shards/s{k}.sg01");
        let rep_arg = format!("shards/r{k}.json");
        w.cli(
            &[
                &base_flags[..],
                &[
                    "--cache-dir",
                    "cache",
                    "--shard",
                    &shard_arg,
                    "--shard-by",
                    "block",
                    "--cost-profile",
                    "costs.json",
                    "--shard-gather-out",
                    &sg_arg,
                    "--report",
                    &rep_arg,
                ],
            ]
            .concat(),
            0,
        );
    }

    // 4. Merge shards directory and verify exact byte equivalence
    w.cli(
        &[
            &base_flags[..],
            &[
                "--cache-dir",
                "cache",
                "--merge-shards",
                "shards",
                "--out",
                "merged.json",
                "--report",
                "merged-report.json",
                "--diagnostics-out",
                "merged-diag.jsonl",
            ],
        ]
        .concat(),
        0,
    );
    assert_eq!(
        fs::read(w.0.join("merged.json")).unwrap(),
        single_atlas,
        "merged atlas-data.json must match single build byte-for-byte"
    );
    assert_eq!(
        fs::read(w.0.join("merged-diag.jsonl")).unwrap(),
        single_diag,
        "merged diagnostics JSONL must match single build byte-for-byte"
    );
    assert_eq!(
        deterministic_report_fields(&w.json("merged-report.json")),
        deterministic_report_fields(&single_report),
        "merged deterministic report fields must match single build"
    );

    // 5. Modify shared header so shards become stale -> --merge-shards regathers and matches fresh build
    w.write(
        "repo/extra.h",
        "#pragma once\ninline int extra_val(int x) { return x * 3 + 7; }\ninline int brand_new() { return 42; }\n",
    );
    w.cli(
        &[
            &base_flags[..],
            &[
                "--no-cache",
                "--out",
                "fresh.json",
                "--overwrite",
                "--diagnostics-out",
                "fresh-diag.jsonl",
            ],
        ]
        .concat(),
        0,
    );
    w.cli(
        &[
            &base_flags[..],
            &[
                "--cache-dir",
                "cache",
                "--merge-shards",
                "shards",
                "--out",
                "merged-stale.json",
                "--diagnostics-out",
                "merged-stale-diag.jsonl",
            ],
        ]
        .concat(),
        0,
    );
    assert_eq!(
        fs::read(w.0.join("merged-stale.json")).unwrap(),
        fs::read(w.0.join("fresh.json")).unwrap(),
        "stale shard regather must match fresh single build byte-for-byte"
    );
    assert_eq!(
        fs::read(w.0.join("merged-stale-diag.jsonl")).unwrap(),
        fs::read(w.0.join("fresh-diag.jsonl")).unwrap(),
    );
}

#[test]
fn estimate_and_shard_queue_record_global_costs_and_reclaim_claims() {
    let w = cpp_project("v070-queue-est");
    let base_flags = ["build", "repo", "--no-git", "--no-cmake", "--no-ir"];

    // 1. Cold --estimate without cache: must NOT create atlas-data.json
    let out = w.cli(
        &[
            &base_flags[..],
            &[
                "--estimate",
                "--report",
                "est-cold.json",
                "--cost-profile-out",
                "est-costs.json",
            ],
        ]
        .concat(),
        0,
    );
    assert!(out.contains("번역 단위 6"), "{out}");
    assert!(!w.0.join("atlas-data.json").exists());
    let cold = w.json("est-cold.json");
    assert_eq!(cold["totalUnits"], 6);
    assert_eq!(cold["cacheProbe"], "unprobed");
    assert!(cold["metaHits"].is_null());

    // 2. --shard-queue fills cache and writes global-indexed --cost-profile-out
    w.cli(
        &[
            &base_flags[..],
            &[
                "--shard-queue",
                "queue",
                "--cache-dir",
                "cache",
                "--cost-profile",
                "est-costs.json",
                "--cost-profile-out",
                "queue-costs.json",
                "--report",
                "queue-report.json",
            ],
        ]
        .concat(),
        0,
    );
    let q_costs = w.json("queue-costs.json");
    let units = q_costs["units"].as_object().unwrap();
    assert_eq!(units.len(), 6);
    assert!(
        units.values().all(|u| u["parseMs"].is_u64()),
        "every parsed unit in --shard-queue must record parseMs via global index: {q_costs}"
    );

    // 3. Warm --estimate probes cache metadata and scales measured parseMs
    let warm_out = w.cli(
        &[
            &base_flags[..],
            &[
                "--estimate",
                "--cache-dir",
                "cache",
                "--cost-profile",
                "queue-costs.json",
                "--report",
                "est-warm.json",
            ],
        ]
        .concat(),
        0,
    );
    assert!(warm_out.contains("캐시 메타데이터 적중 6"), "{warm_out}");
    let warm = w.json("est-warm.json");
    assert_eq!(warm["cacheProbe"], "probed");
    assert_eq!(warm["metaHits"], 6);
    assert_eq!(warm["metaMisses"], 0);
    assert!(warm["cachedPayloadBytes"].as_u64().unwrap() > 0);
    assert_eq!(warm["measuredUnits"], 6);
    assert!(warm["estimatedParseMs"].is_u64());

    // 4. Plant orphan claim and reclaim via --reclaim-claims
    fs::create_dir_all(w.0.join("queue/claims")).unwrap();
    fs::write(w.0.join("queue/claims/0.claim"), "stale").unwrap();
    w.cli(
        &[
            &base_flags[..],
            &[
                "--shard-queue",
                "queue",
                "--reclaim-claims",
                "--cache-dir",
                "cache",
            ],
        ]
        .concat(),
        0,
    );
    assert!(!w.0.join("queue/claims/0.claim").exists());
}

#[test]
fn bin_cache_and_update_no_code_and_abin_contracts() {
    let w = cpp_project("v070-update-abin");
    let base_flags = ["build", "repo", "--no-git", "--no-cmake", "--no-ir"];

    // 1. Build full atlas with --bin-cache
    w.cli(
        &[
            &base_flags[..],
            &["--cache-dir", "cache", "--out", "full.json", "--bin-cache"],
        ]
        .concat(),
        0,
    );
    let full_path = w.0.join("full.json");
    let kept = atlas_model::binary::cache_path(&full_path);
    if let Some(kept) = &kept {
        assert!(kept.is_file(), "--bin-cache must populate ABIN cache");
    }

    // 2. Build --no-code atlas
    w.cli(
        &[
            &base_flags[..],
            &["--cache-dir", "cache", "--no-code", "--out", "nocode.json"],
        ]
        .concat(),
        0,
    );

    // 3. `update --no-code` succeeds on noCode: true base with zero spurious changes
    w.cli(
        &[
            "update",
            "nocode.json",
            "repo",
            "--out",
            "delta-nocode.json",
            "--no-git",
            "--no-cmake",
            "--no-ir",
            "--no-code",
            "--cache-dir",
            "cache",
        ],
        0,
    );
    let d1 = w.json("delta-nocode.json");
    assert!(d1.get("functions").is_none(), "{d1}");
    assert!(d1.get("removed").is_none(), "{d1}");
    assert!(d1.get("edges").is_none(), "{d1}");

    // 4. `update --no-code` against full base MUST fail with exit 2 before writing delta
    let err = w.cli(
        &[
            "update",
            "full.json",
            "repo",
            "--out",
            "delta-bad.json",
            "--no-git",
            "--no-cmake",
            "--no-ir",
            "--no-code",
            "--cache-dir",
            "cache",
        ],
        2,
    );
    assert!(err.contains("--no-code"), "{err}");
    assert!(!w.0.join("delta-bad.json").exists());

    // 5. Duplicate-key early header hint (`noCode: true` before `base`, `noCode: false` after `base`)
    //    must rebuild head with bodies preserved and produce an empty delta.
    let full_text = fs::read_to_string(&full_path).unwrap();
    let trimmed = full_text.trim();
    assert!(trimmed.starts_with('{') && trimmed.ends_with('}'));
    let dup = format!(
        "{{\"noCode\":true,{},\"noCode\":false}}\n",
        &trimmed[1..trimmed.len() - 1]
    );
    w.write("dup.json", dup);
    w.cli(
        &[
            "update",
            "dup.json",
            "repo",
            "--out",
            "delta-dup.json",
            "--no-git",
            "--no-cmake",
            "--no-ir",
            "--cache-dir",
            "cache",
        ],
        0,
    );
    let d_dup = w.json("delta-dup.json");
    assert!(
        d_dup.get("functions").is_none() && d_dup.get("removed").is_none(),
        "duplicate-key early hint must rebuild with bodies and match base: {d_dup}"
    );

    // 6. Explicit `.abin` input works with `repo-atlas update`
    let abin_path = w.0.join("full.abin");
    let mut atlas = atlas_model::Atlas::from_json(&full_text).unwrap();
    let source = atlas_model::binary::Source::of(
        &mut fs::File::open(&full_path).unwrap(),
        env!("CARGO_PKG_VERSION"),
    )
    .unwrap();
    let mut abin_bytes = Vec::new();
    atlas_model::binary::write(&mut abin_bytes, &mut atlas, &source, true).unwrap();
    fs::write(&abin_path, abin_bytes).unwrap();
    w.cli(
        &[
            "update",
            "full.abin",
            "repo",
            "--out",
            "delta-abin.json",
            "--no-git",
            "--no-cmake",
            "--no-ir",
            "--cache-dir",
            "cache",
        ],
        0,
    );
    let d_abin = w.json("delta-abin.json");
    assert!(
        d_abin.get("functions").is_none() && d_abin.get("removed").is_none(),
        "{d_abin}"
    );

    // Clean up cache file created under user's cache dir
    if let Some(kept) = kept {
        let _ = fs::remove_file(kept);
    }
    for extra in [w.0.join("nocode.json"), w.0.join("dup.json")] {
        if let Some(p) = atlas_model::binary::cache_path(&extra) {
            let _ = fs::remove_file(p);
        }
    }
}

#[test]
fn v070_cli_mode_exclusions_and_output_guards() {
    let w = cpp_project("v070-guards");
    w.write("existing", "keep");
    w.write(
        "in-cost.json",
        r#"{"schema":"repo-atlas-cost/1","units":{}}"#,
    );
    w.write("dummy.sg01", "x");
    let base = ["build", "repo", "--no-git", "--no-cmake", "--no-ir"];

    let cases: &[(&[&str], &str)] = &[
        (
            &[
                "--cache-dir",
                "c",
                "--shard",
                "0/2",
                "--shard-gather-out",
                "s0.sg01",
            ],
            "--shard-by block",
        ),
        (&["--shard-queue", "q"], "--cache-dir"),
        (&["--shard-queue", "q", "--no-cache"], "--cache-dir"),
        (
            &["--merge-shards", "dummy.sg01", "--no-cache"],
            "--no-cache",
        ),
        (&["--shard", "0/2", "--shard-queue", "q"], "--shard-queue"),
        (&["--estimate", "--shard", "0/2"], "--estimate"),
        (
            &["--merge-shards", "dummy.sg01", "--estimate"],
            "--estimate",
        ),
        (&["--reclaim-claims"], "--shard-queue"),
        (
            &["--estimate", "--cost-profile-out", "existing"],
            "--overwrite",
        ),
        (
            &[
                "--estimate",
                "--cost-profile",
                "in-cost.json",
                "--cost-profile-out",
                "in-cost.json",
                "--overwrite",
            ],
            "입력",
        ),
        (
            &[
                "--shard-queue",
                "q",
                "--cache-dir",
                "c",
                "--report",
                "q/plan.json",
                "--overwrite",
            ],
            "입력",
        ),
        (
            &[
                "--shard-queue",
                "q",
                "--cache-dir",
                "c",
                "--report",
                "q/claims/0.claim",
                "--overwrite",
            ],
            "claims",
        ),
    ];
    for (extra, needle) in cases {
        let err = w.cli(&[&base[..], extra].concat(), 2);
        assert!(err.contains(needle), "{extra:?} -> {err}");
    }
    let py_err = w.cli(&["build", "repo", "--lang", "python", "--estimate"], 2);
    assert!(py_err.contains("--estimate"), "{py_err}");
    assert_eq!(fs::read_to_string(w.0.join("existing")).unwrap(), "keep");
}
