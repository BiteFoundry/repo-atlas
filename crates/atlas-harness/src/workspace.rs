//! Version 2 RSI. Candidates work on copies. Only the host can advance current.json.
pub(crate) mod adopt;
pub(crate) mod retry;
pub(crate) mod stage_run;
use crate::{
    MemoryFile, PlanFormat, RunArgs, agent,
    baseline::{self, BaselineError, Manifest},
    cdb_remap::{self, CandidateIdentity, Coverage, CoverageError, RemapPaths},
    config::{
        self, AtlasMode, CmdSpec, ConfigDiagnostic, ConfigV2, NewFilesPolicy, OracleV2, Sandbox,
        VcsArg, WorkloadV2,
    },
    context, cost_plan, cpp, export, gate, ledger, load_atlas,
    measure::{self, MeasureTimeMetric, MeasuredWorkloads, WorkloadBench},
    memory::{self, MemoryEntry, MemoryPolicy, MemorySnapshot, MemoryView},
    p4::{self, MappingStatus, P4Client, P4Error, P4ErrorKind, ScopeMappingSummary},
    patch::{self, PatchStats, Tree},
    progress::{self, Attempt, ProgressWriter},
    report,
    sandbox::{self, Invocation, Mount, ProtectedContext, RunOutput, SandboxError, Stage},
    test_runner::{self, TestOutcome, TestReport},
    triage::{self, Candidate},
};
use adopt::AtlasUse;
use anyhow::{Context, Error, Result, bail, ensure};
use atlas_engine::CoverageSidecar;
use retry::{CarryOver, CarryOverMap};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use stage_run::{Clock, S0Progress, S0Stage, StageInputs, StageStop};
use std::{
    cell::{Cell, OnceCell},
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

/// In S0 of `--atlas-mode candidates-only`: the supplied atlas, which candidates are picked from.
const TRIAGE_ATLAS: &str = "triage-atlas.json";

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunFingerprint {
    pub s0_snapshot_id: String,
    pub baseline_json_sha256: String,
    pub s0_config_sha256: String,
    pub agent_config_sha256: Option<String>,
    pub cdb_and_rsp_sha256: String,
    pub generated_inputs_sha256: String,
    pub corpus_sha256: String,
    pub workload_roles: BTreeMap<String, String>,
    pub validator_digests: BTreeMap<String, String>,
    /// Of the file that [rsi].coverage names. Without one the fingerprint is that of v0.8.0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coverage_sidecar_sha256: Option<String>,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Current {
    pub snapshot_id: String,
    pub parent_id: Option<String>,
    pub chain: Vec<String>,
    pub meta_sha256: String,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FsWorkspace {
    pub run_dir: PathBuf,
    /// The path given on the command line. A prepared copy is analyzed in original_root instead.
    pub cli_root: PathBuf,
    pub original_root: PathBuf,
    pub config: ConfigV2,
    /// What earlier runs learned. None with --no-memory.
    pub memory_file: Option<PathBuf>,
    /// What [rsi].coverage names and the digest of its bytes, read once: the file may change while
    /// the run goes on.
    #[serde(skip)]
    pub coverage: Option<(CoverageSidecar, String)>,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Slot {
    pub work: PathBuf,
    pub host: PathBuf,
    pub attempt: u32,
    pub tainted: bool,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrozenSource {
    pub source_sha256: String,
    pub changed_files: Vec<String>,
    pub unified_diff: Vec<u8>,
    pub stats: PatchStats,
}

fn discover_root(
    cfg: &ConfigV2,
    path: &Path,
    vcs: VcsArg,
    check: bool,
) -> Result<(PathBuf, Option<P4Client>)> {
    let connect = |e| baseline::with_mapping(e, None, "connect");
    let path = path.canonicalize().map_err(|e| connect(e.into()))?;
    let client = if cfg.vcs.baseline == config::Baseline::Have {
        Some(P4Client::connect(&path).map_err(connect)?)
    } else {
        None
    };
    config::resolve_vcs(
        vcs,
        Some(&cfg.vcs),
        path.ancestors().any(|d| d.join(".git").exists()),
        client.is_some(),
    )
    .map_err(|e| {
        e.downcast::<ConfigDiagnostic>()
            .unwrap_or_else(|e| ConfigDiagnostic::invalid("--vcs", &e.to_string()))
    })?;
    let root = client
        .as_ref()
        .map(|c| &c.active_root)
        .or(cfg.vcs.prepared_dir.as_ref())
        .context("missing prepared_dir")?
        .canonicalize()
        .map_err(|e| baseline::with_mapping(e.into(), None, "validate_root"))?;
    let diags = baseline::validate_paths(cfg, &root)?;
    if let Some(d) = diags
        .into_iter()
        .find(|d| !check || d.field != "cpp.compile_commands")
    {
        return Err(d.into());
    }
    Ok((root, client))
}

/// Read the [cpp] cache and report paths and [rsi].coverage against the configuration file.
fn resolve_config_paths(cfg: &mut ConfigV2, file: &Path) -> Result<()> {
    let file = std::path::absolute(file)?;
    let dir = file.parent().context("missing config folder")?;
    let paths = [
        &mut cfg.cpp.cache_dir,
        &mut cfg.cpp.base_report,
        &mut cfg.rsi.coverage,
    ];
    for path in paths.into_iter().flatten() {
        *path = crate::beam::lex_norm(&dir.join(&*path));
    }
    Ok(())
}

/// [cpp].cache_dir and the PCH store that repo-atlas keeps next to it.
fn cache_dirs(cfg: &ConfigV2) -> Vec<PathBuf> {
    let Some(dir) = &cfg.cpp.cache_dir else {
        return vec![];
    };
    let mut pch = dir.as_os_str().to_owned();
    pch.push("-pch");
    vec![dir.clone(), pch.into()]
}

/// The memory of earlier runs that the options name.
fn memory_file(cfg: &ConfigV2, options: &MemoryFile) -> Result<PathBuf> {
    memory::resolve_path(options.memory.as_deref(), &cfg.workspace.state_root)
}

fn protected_context(
    cfg: &ConfigV2,
    cli: &Path,
    root: Option<&Path>,
    memory_file: Option<&Path>,
) -> ProtectedContext {
    let prepared = cfg.vcs.baseline == config::Baseline::Prepared;
    ProtectedContext {
        original: root.filter(|_| !prepared).unwrap_or(cli).into(),
        prepared_dir: cfg.vcs.prepared_dir.clone().filter(|_| prepared),
        runs_dir: cfg.workspace.state_root.join("runs"),
        extra_private: None,
        memory_file: memory_file.map(Into::into),
    }
}

/// A path other than ro_paths that a sandbox stage would expose.
fn check_exposed(
    cfg: &ConfigV2,
    ctx: &ProtectedContext,
    stage: &Stage,
    what: &str,
    path: &Path,
) -> Result<()> {
    let protected = sandbox::protected_paths(&cfg.execution, ctx);
    sandbox::validate_path_against_protected(stage, path, &protected, true).map_err(|e| {
        let rule = e.protected_rule.unwrap_or_default();
        SandboxError {
            reason: format!("{what} overlaps protected {rule} path"),
            fix: format!("Move {what} out of the protected path."),
            ..e
        }
    })?;
    Ok(())
}

fn preflight(cfg: &ConfigV2, ctx: &ProtectedContext) -> Result<()> {
    sandbox::preflight_with_context(&cfg.execution, ctx)?;
    cache_dirs(cfg)
        .iter()
        .try_for_each(|dir| check_exposed(cfg, ctx, &Stage::Index, "cpp.cache_dir", dir))
}

#[derive(Default)]
struct PlanFailure {
    mapping: Option<ScopeMappingSummary>,
    fallback_status: Option<MappingStatus>,
    diagnostics: Vec<ConfigDiagnostic>,
    stderr: String,
}

impl From<Error> for PlanFailure {
    fn from(e: Error) -> Self {
        let mut failure = Self {
            stderr: format!("{e:#}"),
            ..Default::default()
        };
        let d;
        if let Some(diag) = e.downcast_ref::<ConfigDiagnostic>() {
            d = diag.clone();
        } else if let Some(error) = e.downcast_ref::<P4Error>() {
            return failure.p4(error, None, "connect");
        } else {
            use BaselineError::*;
            let unknown = Inspection {
                link_outcome: None,
                stage: "unknown",
                reason: String::new(),
                mapping: None,
            };
            let err = e.downcast_ref::<BaselineError>().unwrap_or(&unknown);
            let (mapping, field, code, reason, fix, details) = match err {
                P4LocalPathUnresolved {
                    field,
                    reason,
                    fix,
                    detail,
                    mapping,
                }
                | P4RecordInvalid {
                    field,
                    reason,
                    fix,
                    detail,
                    mapping,
                } => (
                    mapping.as_ref(),
                    *field,
                    if matches!(err, P4RecordInvalid { .. }) {
                        "p4_indeterminate"
                    } else {
                        "p4_local_path_unresolved"
                    },
                    *reason,
                    *fix,
                    Some(json!(detail)),
                ),
                Inspection { stage, mapping, .. } => (
                    mapping.as_ref(),
                    "workspace",
                    "baseline_inspection_failed",
                    "baseline inspection failed",
                    "inspect workspace files and P4 client state",
                    Some(json!({"stage":stage,"mappingResolved":mapping.is_some()})),
                ),
                NoHaveFiles { mapping } => (
                    Some(mapping),
                    "vcs.have",
                    "p4_no_have_files",
                    "mapped P4 scope contains 0 synced (#have) files",
                    "sync target modules in P4 or narrow workspace.source_subdir",
                    Some(json!({"stage":"collect_have","command":"have","mappingResolved":true})),
                ),
                ExternalLinks {
                    report, mapping, ..
                } => (
                    mapping.as_ref(),
                    "workspace.external_inputs",
                    "external_link",
                    "invalid workspace links",
                    "remove unsafe links or declare supported inputs",
                    Some(json!(report)),
                ),
                UnopenedChanges {
                    action,
                    path,
                    shelves_detected,
                    mapping,
                    ..
                } => (
                    mapping.as_ref(),
                    "vcs.unopened_changes",
                    "unopened_changes",
                    "unopened changes detected",
                    "review changes or select restore-have",
                    Some(json!({"action":action,"path":path,"shelvesDetected":shelves_detected})),
                ),
                UnsupportedFileType {
                    file_type,
                    path,
                    mapping,
                    ..
                } => (
                    mapping.as_ref(),
                    "vcs.view",
                    "unsupported_p4_type",
                    "unsupported P4 file type",
                    "exclude unsupported files",
                    Some(json!({"fileType":file_type,"path":path})),
                ),
                Drift { mapping, .. } => (
                    mapping.as_ref(),
                    "workspace",
                    "baseline_drift",
                    "client changed during inspection",
                    "retry on a stable client",
                    None,
                ),
                P4 {
                    error,
                    mapping,
                    stage,
                } => return failure.p4(error, mapping.clone(), stage),
            };
            failure.mapping = mapping.cloned();
            d = ConfigDiagnostic {
                field: field.into(),
                code: Some(code.into()),
                reason: Some(reason.into()),
                fix: fix.into(),
                details,
            };
        }
        failure.diagnostics.push(d);
        failure
    }
}

impl PlanFailure {
    fn p4(mut self, error: &P4Error, mapping: Option<ScopeMappingSummary>, stage: &str) -> Self {
        use P4ErrorKind::*;
        let (code, field, reason) = match error.kind {
            Unmapped => (
                "p4_unmapped",
                "vcs.view",
                "scope is outside the client view",
            ),
            Permission => ("p4_permission", "vcs.p4", "P4 permission denied"),
            ConnectionOrAuth => (
                "p4_connection",
                "vcs.p4",
                "P4 connection or authentication failed",
            ),
            UnsupportedView => ("p4_unsupported_view", "vcs.view", "unsupported P4 view"),
            Indeterminate => ("p4_indeterminate", "vcs.p4", "cannot determine P4 state"),
        };
        self.mapping = mapping;
        self.fallback_status = Some(if error.kind == Unmapped {
            MappingStatus::Unmapped
        } else {
            MappingStatus::Indeterminate
        });
        self.diagnostics.push(ConfigDiagnostic {
            field: field.into(),
            code: Some(code.into()),
            reason: Some(reason.into()),
            fix: "check P4 access and client mapping".into(),
            details: Some(json!({"stage":stage, "command":error.command,
                "mappingResolved":self.mapping.as_ref().is_some_and(|m|m.status==MappingStatus::Mapped),
                "severity":error.severity,"generic":error.generic})),
        });
        self
    }
}

pub(crate) struct PlanOptions {
    pub full: bool,
    pub redact: bool,
    pub check_execution: bool,
    pub external_links_out: Option<PathBuf>,
    pub atlas: Option<PathBuf>,
    pub cost_profile: Option<PathBuf>,
    pub workload: Vec<String>,
    pub memory: MemoryFile,
}

pub(crate) fn run_plan(
    path: &Path,
    file: &Path,
    vcs: VcsArg,
    format: PlanFormat,
    options: PlanOptions,
) -> Result<()> {
    let PlanOptions {
        full,
        redact,
        check_execution: check,
        external_links_out,
        atlas,
        cost_profile,
        workload,
        memory,
    } = options;
    let mut display = redact.then(Redactor::default);
    let mut parsed = None;
    let mut discovered = None;
    let mut links = None;
    let mut memory_path = None;
    let mut cost = None;
    let mut errors = vec![];
    let invalid = |field: &str, fix: &str| Error::from(ConfigDiagnostic::invalid(field, fix));
    let plan = (|| -> Result<Value, PlanFailure> {
        let cfg = parsed.insert(parse_plan_config(file)?);
        resolve_config_paths(cfg, file)?;
        if external_links_out.is_some() && !full && cfg.vcs.baseline == config::Baseline::Have {
            eprintln!("--external-links-out requires --full for P4");
            std::process::exit(2);
        }
        if !memory.no_memory {
            memory_path = Some(memory_file(cfg, &memory)?);
        }
        if let Some(r) = &mut display {
            // ahead of the state root, which it may lie in
            if let Some(path) = &memory_path {
                r.roots
                    .push((p4::slash(&string(path)), "<MEMORY_FILE>".into()));
            }
            let state = p4::slash(&string(&cfg.workspace.state_root));
            let output = p4::slash(&cfg.output.directory.replace("{state}", &state));
            r.register_output(state, output);
            for w in &cfg.workloads {
                r.id("wl", &w.name);
            }
        }
        config::select_train_workloads(&mut cfg.workloads, &workload)
            .map_err(|_| invalid("--workload", "name training workloads of the configuration"))?;
        measure::check_rss_platform(cfg!(windows), cfg.rsi.objective, &cfg.workloads)
            .map_err(|why| invalid("rsi.objective", &why))?;
        errors = plan_diagnostics(cfg, path, vcs, check)?;
        if errors
            .iter()
            .any(|d| !check || !d.field.starts_with("cpp."))
        {
            return Err(PlanFailure {
                stderr: errors
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("\n"),
                diagnostics: std::mem::take(&mut errors),
                ..Default::default()
            });
        }
        let (root, client) = discovered.insert(discover_root(cfg, path, vcs, check)?);
        if let Some(r) = &mut display {
            r.roots
                .push((p4::slash(&string(root)), "<CLIENT_ROOT>".into()));
        }
        if let Some(file) = &memory_path {
            memory::check_v2_path(file, &[path, root], cfg)
                .map_err(|_| invalid("--memory", "choose a file outside the sources"))?;
        }
        let atlas = atlas.as_deref().map(|p| {
            anyhow::Ok(cost_plan::AtlasSummary {
                file_bytes: p.metadata()?.len(),
                functions: Some(crate::read_atlas(p, true)?.base.functions.len()),
            })
        });
        let atlas = atlas.transpose().context("--atlas")?;
        let index = cost_profile.as_deref().map(cost_plan::read_cost_profile);
        let index = index.transpose()?;
        let mut result = baseline::snapshot_with_bytes(
            cfg,
            client.as_ref(),
            None,
            full,
            external_links_out.is_some(),
        );
        links = match &mut result {
            Ok((m, _)) => m.link_outcome.take(),
            Err(e) => e
                .downcast_mut::<BaselineError>()
                .and_then(BaselineError::links)
                .and_then(Option::take),
        };
        let (manifest, workspace_bytes) = result?;
        let estimate = cost.insert(cost_plan::estimate(
            cfg,
            cost_plan::CostInputs {
                workspace_bytes,
                available_bytes: cost_plan::available_bytes(&cfg.workspace.state_root),
                atlas,
                index,
            },
        ));
        let mut v = inspect_baseline(cfg, root, client.as_ref(), full, manifest);
        v["costEstimate"] = json!(estimate);
        if let Some(file) = &memory_path
            && !file.starts_with(config::normalized(&cfg.workspace.state_root)?)
        {
            v["writeScope"].as_array_mut().unwrap().push(json!(file));
        }
        Ok(v)
    })();
    let (mut v, mut stderr) = match plan {
        Ok(plan) => (plan, None),
        Err(f) => {
            let mapping = f.mapping.map(|m| json!(m)).unwrap_or_else(
                || json!({"status":f.fallback_status.unwrap_or(MappingStatus::Indeterminate)}),
            );
            (
                json!({"diagnostics":f.diagnostics,"mapping":mapping}),
                Some(f.stderr),
            )
        }
    };
    if let Some(cfg) = parsed {
        let root = discovered.as_ref().map(|(p, _)| p.as_path());
        if check {
            let memory = memory_path.as_deref();
            check_execution(&cfg, root, path, memory, full, &mut v, &mut errors);
        }
        if let (Some(out), Some(root), Some(scan)) =
            (external_links_out, root, links.filter(|l| l.completed))
        {
            let inputs = [
                Some(file),
                cfg.cpp.compile_commands.as_deref(),
                cfg.vcs.prepared_manifest.as_deref(),
                atlas.as_deref(),
                cost_profile.as_deref(),
                memory_path.as_deref(),
                cfg.rsi.coverage.as_deref(),
            ];
            match export_links(
                &cfg,
                root,
                path,
                &inputs,
                &out,
                &scan.all_items,
                display.as_mut(),
            ) {
                Ok(()) if v["diagnostics"][0]["code"] == "external_link" => {
                    let details = &mut v["diagnostics"][0]["details"];
                    details["exportedPath"] = json!(out);
                    details["exportedCount"] = json!(scan.all_items.len());
                }
                Ok(()) => (),
                Err(e) => {
                    stderr = Some(format!("{e:#}"));
                    errors.push(ConfigDiagnostic::invalid(
                        "--external-links-out",
                        "choose a writable file outside the source tree and input files",
                    ));
                }
            }
        }
        if !errors.is_empty() {
            stderr.get_or_insert_with(|| errors[0].to_string());
            v["diagnostics"]
                .as_array_mut()
                .unwrap()
                .extend(errors.into_iter().map(|e| json!(e)));
        }
    }
    if let Some(mut display) = display {
        display.apply(&mut v);
        if let Some(msg) = &mut stderr {
            let d = &v["diagnostics"][0];
            let field = |k: &str| d[k].as_str().unwrap_or_default();
            *msg = format!("{} {}: {}", field("code"), field("field"), field("reason"));
        }
    }
    match format {
        PlanFormat::Json => println!("{}", serde_json::to_string_pretty(&v)?),
        PlanFormat::Text => {
            for (k, x) in v.as_object().unwrap() {
                match &cost {
                    Some(cost) if k == "costEstimate" => print!("{k}:\n{cost}"),
                    _ => println!("{k} = {x}"),
                }
            }
        }
    }
    if let Some(msg) = stderr {
        bail!("{msg}")
    }
    Ok(())
}

/// The program a command runs: a path as given, a bare name on the execution PATH only.
fn executable(cfg: &ConfigV2, path: &Path) -> Option<PathBuf> {
    let valid = |p: PathBuf| {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            p.metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
                .then_some(p)
        }
        #[cfg(not(unix))]
        {
            let exe = p.with_extension("exe");
            if p.is_file() {
                Some(p)
            } else {
                (p.extension().is_none() && exe.is_file()).then_some(exe)
            }
        }
    };
    if path.components().count() > 1 {
        return valid(path.into());
    }
    let search = cfg
        .execution
        .env
        .get("PATH")
        .map(std::ffi::OsString::from)
        .or_else(|| std::env::var_os("PATH"))
        .unwrap_or_default();
    std::env::split_paths(&search).find_map(|d| valid(d.join(path)))
}

fn check_execution(
    cfg: &ConfigV2,
    root: Option<&Path>,
    path: &Path,
    memory: Option<&Path>,
    full: bool,
    v: &mut Value,
    errors: &mut Vec<ConfigDiagnostic>,
) {
    let pass = |e: Value| json!({"status":"pass","reason":"check passed","fix":"","evidence":e});
    let skip =
        |reason: &str| json!({"status":"not_checked","reason":reason,"fix":"","evidence":{}});
    let fail = |code: &str, reason: &str, fix: &str, e: Value| json!({"status":"fail","code":code,"reason":reason,"fix":fix,"evidence":e});
    let protected = protected_context(cfg, path, root, memory);
    let sandbox = match preflight(cfg, &protected) {
        Ok(()) => pass(json!({"sandbox":cfg.execution.sandbox})),
        Err(e) => {
            let err = e
                .downcast_ref::<SandboxError>()
                .expect("typed preflight error");
            fail(err.code, &err.reason, &err.fix, json!(err))
        }
    };
    // A sandbox that cannot start says nothing about the commands.
    let preview_root = root.filter(|_| {
        cfg!(target_os = "linux")
            && cfg.execution.sandbox == Sandbox::Bwrap
            && sandbox["status"] == "pass"
    });
    let copied = slot_paths(cfg, root, full, v);
    // Whether a slot gets this path of the root, links resolved. Paths outside the root are not copied.
    let in_slot = |path: &Path| {
        let (Some(copied), Some(root)) = (&copied, root) else {
            return true;
        };
        let real = path.canonicalize();
        let real = real.unwrap_or_else(|_| crate::beam::lex_norm(path));
        real.strip_prefix(root).map_or_else(
            |_| real.exists(),
            |rel| copied.entries.contains(&p4::local_key(&string(rel))),
        )
    };
    let dir_in_slot = |path: &Path| {
        let (Some(copied), Some(root)) = (&copied, root) else {
            return !path.is_file();
        };
        let real = path.canonicalize();
        let real = real.unwrap_or_else(|_| crate::beam::lex_norm(path));
        real.strip_prefix(root).map_or_else(
            |_| real.is_dir(),
            |rel| !real.is_file() && copied.dirs.contains(&p4::local_key(&string(rel))),
        )
    };
    let cmd = |stage: Stage, args: &[String], cwd: Option<&str>, empty: &str| {
        let Some(exe) = args.first().map(|s| s.trim()).filter(|s| !s.is_empty()) else {
            return fail(empty, "empty command", "set an executable", json!({}));
        };
        let mut evidence = json!({"executable":exe,"argv":args});
        let missing_cwd = |mut evidence: Value| {
            evidence["cwd"] = json!(cwd.unwrap_or(&cfg.execution.cwd));
            fail(
                "cwd_missing",
                "working folder is not in the workspace copy",
                "correct cwd or declare its folder in workspace.external_inputs",
                evidence,
            )
        };
        if let Some(root) = preview_root {
            let only = copied.as_ref().map(|c| &c.entries);
            let inv = preview(cfg, root, only, stage, exe, cwd);
            let known_cwd = !has_run_time_path(&inv.cwd.to_string_lossy());
            let cwd_is_dir = sandbox::preview_cwd_is_dir(&cfg.execution, &inv);
            if known_cwd
                && let (Some(copied), Ok(false)) = (&copied, &cwd_is_dir)
                // A folder that only restored files have is not on the disk; a copied regular file is not a directory.
                && !inv.cwd.strip_prefix(&inv.mounts[0].target).is_ok_and(|rel| {
                    let norm = crate::beam::lex_norm(rel);
                    !root.join(&norm).is_file()
                        && copied.dirs.contains(&p4::local_key(&string(&norm)))
                })
            {
                return missing_cwd(evidence);
            }
            if has_run_time_path(&inv.argv[0]) || !known_cwd || !cwd_is_dir.unwrap_or(false) {
                let mut item = skip("executable or working folder resolved at run time");
                item["evidence"] = evidence;
                return item;
            }
            let exe = Path::new(&inv.argv[0]);
            return match sandbox::verify_executable_in_sandbox(
                &cfg.execution,
                &protected,
                &inv,
                exe,
            ) {
                Ok(_) => pass(evidence),
                Err(e) => {
                    evidence["path"] = json!(e.path);
                    evidence["stage"] = json!(e.stage);
                    fail(e.code, &e.reason, &e.fix, evidence)
                }
            };
        }
        // Resolve relative program paths against the same cwd as invoke().
        let relative = Path::new(exe).is_relative() && Path::new(exe).components().count() > 1;
        let folder = root.map(|root| {
            let cwd = cwd.unwrap_or(&cfg.execution.cwd);
            root.join(
                cwd.replace("{workspace}", &string(root))
                    .replace('/', std::path::MAIN_SEPARATOR_STR),
            )
        });
        let static_folder = folder
            .as_ref()
            .filter(|p| !p.to_string_lossy().contains('{'));
        if static_folder.is_some_and(|p| !dir_in_slot(p)) {
            return missing_cwd(evidence);
        }
        let resolved = if relative {
            folder.map(|p| p.join(exe.replace('/', std::path::MAIN_SEPARATOR_STR)))
        } else {
            Some(PathBuf::from(exe))
        };
        let Some(resolved) = resolved.filter(|p| !p.to_string_lossy().contains('{')) else {
            let mut item = skip("executable resolved at run time");
            item["evidence"] = evidence;
            return item;
        };
        if executable(cfg, &resolved).is_some_and(|p| !relative || in_slot(&p)) {
            pass(evidence)
        } else {
            fail(
                "executable_missing",
                "executable unavailable",
                "check the path, execute permission and workspace.external_inputs",
                evidence,
            )
        }
    };
    let command = |stage: Stage, spec: Option<&CmdSpec>| {
        cmd(
            stage,
            spec.map_or(&[], CmdSpec::argv),
            spec.and_then(CmdSpec::cwd),
            "command_empty",
        )
    };
    let mapping = if cfg.vcs.baseline == config::Baseline::Prepared {
        skip("prepared workspace")
    } else if v["mapping"]["status"] == "mapped" {
        pass(json!({"status":"mapped"}))
    } else {
        fail(
            "mapping_failed",
            "mapping unavailable",
            "check client mapping",
            json!({"status":v["mapping"]["status"]}),
        )
    };
    let baseline = if root.is_none() {
        skip("workspace unavailable")
    } else if v["baseline"].is_null() {
        fail(
            "baseline_failed",
            "inspection failed",
            "resolve baseline diagnostics",
            json!({}),
        )
    } else if !full && cfg.vcs.baseline == config::Baseline::Have {
        skip("requires --full")
    } else {
        pass(json!({"snapshotId":v["baseline"]["snapshotId"]}))
    };
    let cdb = if let Some(spec) = &cfg.cpp.cdb_cmd {
        cmd(Stage::Cdb, spec.argv(), spec.cwd(), "cdb_cmd_empty")
    } else if let Some(input) = &cfg.cpp.compile_commands
        && input.is_file()
    {
        if let Some(root) = root {
            let mapped = config::normalized(&cfg.workspace.state_root).and_then(|state| {
                let slot = state.join("plan");
                let paths = RemapPaths {
                    original_root: root.into(),
                    workspace: slot.join("src"),
                    gen_dir: slot.join("gen"),
                    cdb_dir: slot.join("cdb"),
                    input: input.clone(),
                    response_roots: cdb_remap::static_response_roots(cfg, root, input),
                };
                cdb_remap::mapped_digest(cfg, &paths)
            });
            match mapped {
                Ok(digest) => pass(json!({"path":input,"digest":digest})),
                Err(_) => fail(
                    "cdb_remap_failed",
                    "CDB remap failed",
                    "check CDB entries, response files and path_map",
                    json!({"path":input}),
                ),
            }
        } else {
            skip("workspace unavailable")
        }
    } else {
        fail(
            "cdb_missing",
            "missing CDB",
            "provide a CDB or cdb_cmd",
            json!({"path":cfg.cpp.compile_commands}),
        )
    };
    let all = |checks: Vec<Value>, code: &str, reason: &str, fix: &str| {
        if checks.iter().any(|c| c["status"] == "fail") {
            fail(code, reason, fix, json!({"checks":checks}))
        } else {
            pass(json!({"checks":checks}))
        }
    };
    let mut checks = vec![];
    if !cfg.workloads.is_empty() {
        checks.push(match &cfg.execution.benchmark {
            Some(spec) => command(Stage::Measure, Some(spec)),
            None => cmd(Stage::Measure, &["hyperfine".into()], None, "command_empty"),
        });
    }
    for w in &cfg.workloads {
        checks.push(cmd(
            Stage::Measure,
            &measure::parse_direct_cmd(&w.cmd).unwrap_or_default(),
            w.cwd.as_deref(),
            "invalid_workload",
        ));
        if w.oracle == OracleV2::Custom {
            checks.push(command(Stage::Compare, w.comparator.as_ref()));
            if let Some(spec) = &w.comparator_version_cmd {
                checks.push(command(Stage::Compare, Some(spec)));
            }
        }
    }
    let workload = if checks.is_empty() {
        skip("no workloads")
    } else {
        all(
            checks,
            "workload_failed",
            "workload command unavailable",
            "check workload, benchmark and comparator commands",
        )
    };
    let mut readiness = json!({"mapping":mapping,"baseline":baseline,"snapshotCompatibility":skip("requires a base atlas"),
        "sandbox":sandbox,"cdb":cdb,"build":command(Stage::Build, cfg.execution.build.as_ref()),"test":command(Stage::Test, cfg.execution.test.as_ref()),
        "workload":workload,"agent":skip("agent selected at run time")});
    let mut stages = vec![
        "preflight",
        "agent",
        "generate",
        "cdb",
        "build",
        "test",
        "measure",
        "profile",
        "compare",
    ];
    if cfg.cpp.index_cmd.is_some() {
        readiness["index"] = command(Stage::Index, cfg.cpp.index_cmd.as_ref());
        stages.insert(4, "index");
    }
    if cfg.cpp.gen_cmd.is_some() {
        readiness["generate"] = command(Stage::Generate, cfg.cpp.gen_cmd.as_ref());
    }
    if cfg.execution.extra_check.is_some() {
        readiness["extraCheck"] = command(Stage::Test, cfg.execution.extra_check.as_ref());
    }
    let profile = cfg.profile.cpu_cmd.iter().chain(&cfg.profile.mem_cmd);
    let profile: Vec<_> = profile.map(|c| command(Stage::Profile, Some(c))).collect();
    if !profile.is_empty() {
        readiness["profile"] = all(
            profile,
            "profile_failed",
            "profile command unavailable",
            "check profile.cpu_cmd and profile.mem_cmd",
        );
    }
    if errors.is_empty()
        && v["diagnostics"][0].is_null()
        && let Some((field, item)) = readiness
            .as_object()
            .unwrap()
            .iter()
            .find(|(_, i)| i["status"] == "fail")
    {
        let checks = item["evidence"]["checks"].as_array();
        let failed = checks.and_then(|c| c.iter().find(|c| c["status"] == "fail"));
        // Only a SandboxError names a stage.
        let details = failed.unwrap_or(item)["evidence"].clone();
        errors.push(ConfigDiagnostic {
            field: field.clone(),
            code: item["code"].as_str().map(str::to_owned),
            reason: item["reason"].as_str().map(str::to_owned),
            fix: item["fix"].as_str().unwrap_or_default().into(),
            details: details["stage"].is_string().then_some(details),
        });
    }
    v["readiness"] = readiness;
    v["budgetScope"] = json!({"commandTimeoutSeconds":cfg.execution.command_timeout_seconds,"maxWallSeconds":cfg.rsi.max_wall_seconds,
        "commandTimeoutAppliesTo":stages});
}

/// A command as a bwrap stage would start it. The source is mounted where a slot has it, so that a path
/// into the original fails here too. `copied` is what `slot_paths` found.
fn preview(
    cfg: &ConfigV2,
    root: &Path,
    copied: Option<&Arc<BTreeSet<String>>>,
    stage: Stage,
    exe: &str,
    cwd: Option<&str>,
) -> Invocation {
    let state = &cfg.workspace.state_root;
    let state = config::normalized(state).unwrap_or_else(|_| state.clone());
    let src = state.join("plan/src");
    let vars = Vars::from([("workspace", src.clone())]);
    let mut inv = Invocation {
        cwd: src.join(render(cwd.unwrap_or(&cfg.execution.cwd), &vars)),
        argv: vec![render(exe, &vars)],
        env: Default::default(),
        stage,
        mounts: vec![],
        stdin: vec![],
    };
    bind(&mut inv, root, &src, false);
    inv.mounts[0].only = copied.cloned();
    inv
}

struct SlotPaths {
    entries: Arc<BTreeSet<String>>,
    dirs: BTreeSet<String>,
}

/// The `local_key` of every file and link that a full plan found for the slot of a P4 client, and of
/// the folders above them. None when the whole root is copied or the inspection did not finish.
fn slot_paths(cfg: &ConfigV2, root: Option<&Path>, full: bool, plan: &Value) -> Option<SlotPaths> {
    if !(full && cfg.vcs.baseline == config::Baseline::Have) {
        return None;
    }
    let baseline = &plan["baseline"];
    let files: Vec<&str> = baseline["files"]
        .as_array()?
        .iter()
        .filter_map(|f| f["workspaceRel"].as_str())
        .collect();
    let links: Vec<&str> = baseline["symlinks"]
        .as_object()?
        .keys()
        .map(String::as_str)
        .collect();
    let paths = files.iter().chain(&links).copied();
    let entries = paths
        .clone()
        .flat_map(|p| Path::new(p).ancestors())
        .map(|p| p4::local_key(&string(p)))
        .collect();
    let dir_links = links
        .iter()
        .copied()
        .filter(|l| root.is_some_and(|r| r.join(l).is_dir()))
        .map(Path::new);
    let dirs = paths
        .flat_map(|p| Path::new(p).ancestors().skip(1))
        .chain(dir_links)
        .map(|p| p4::local_key(&string(p)))
        .collect();
    Some(SlotPaths {
        entries: Arc::new(entries),
        dirs,
    })
}

/// Whether `invoke` or the measurement fills in part of the path.
fn has_run_time_path(path: &str) -> bool {
    path.split('{').skip(1).any(|s| s.contains('}'))
}

fn export_links(
    cfg: &ConfigV2,
    root: &Path,
    original: &Path,
    inputs: &[Option<&Path>],
    out: &Path,
    items: &[baseline::LinkIssue],
    mut redactor: Option<&mut Redactor>,
) -> Result<()> {
    let dest = config::normalized(out)?;
    let absolute = std::path::absolute(out)?;
    let parent = absolute.parent().context("missing output parent")?;
    let analysis = root.join(&cfg.workspace.source_subdir);
    for dir in [
        Some(root),
        Some(original),
        cfg.vcs.prepared_dir.as_deref(),
        Some(&analysis),
    ]
    .into_iter()
    .flatten()
    {
        let dir = config::normalized(dir)?;
        ensure!(
            !dest.starts_with(&dir) && !dir.starts_with(&dest),
            "export overlaps workspace"
        );
        // Check the directory entry too, including a symlink inside the client pointing out.
        for ancestor in parent.ancestors().filter(|p| p.is_absolute()) {
            ensure!(
                !config::normalized(ancestor)?.starts_with(&dir),
                "export inside workspace"
            );
        }
    }
    for input in inputs.iter().flatten() {
        ensure!(dest != config::normalized(input)?, "export overlaps input");
        ensure!(!config::same_file(out, input)?, "export aliases input");
    }
    let tmp = gate::Pending::new(out);
    let mut f = std::io::BufWriter::new(fs::File::create_new(&tmp.path)?);
    for item in items {
        let mut item = json!(item);
        if let Some(r) = &mut redactor {
            r.visit("", &mut item);
        }
        writeln!(f, "{item}")?;
    }
    f.flush()?;
    drop(f);
    tmp.publish().map_err(Error::msg)
}

fn parse_plan_config(file: &Path) -> Result<ConfigV2> {
    let invalid = |field, fix| Error::new(ConfigDiagnostic::invalid(field, fix));
    let text =
        crate::read(file).map_err(|_| invalid("config", "supply a readable configuration file"))?;
    if config::version(&text).ok() != Some(2) {
        return Err(invalid("version", "set version = 2"));
    }
    toml::from_str::<ConfigV2>(&text)
        .map_err(|_| invalid("config", "fix TOML syntax and configuration fields"))
}

fn plan_diagnostics(
    cfg: &ConfigV2,
    path: &Path,
    vcs: VcsArg,
    check: bool,
) -> Result<Vec<ConfigDiagnostic>> {
    let mut errors = baseline::validate_paths(cfg, path)?;
    if cfg.vcs.prepared_dir.as_ref().is_some_and(|p| !p.is_dir()) {
        errors.push(ConfigDiagnostic::invalid(
            "vcs.prepared_dir",
            "select an existing prepared directory",
        ));
    }
    if cfg.cpp.cdb_cmd.is_none()
        && cfg
            .cpp
            .compile_commands
            .as_ref()
            .is_some_and(|p| !p.is_file())
    {
        errors.push(ConfigDiagnostic::invalid(
            "cpp.compile_commands",
            "supply an existing file or cpp.cdb_cmd",
        ));
    }
    if vcs == VcsArg::Git {
        errors.push(ConfigDiagnostic::invalid(
            "--vcs",
            "use auto or p4 for version = 2",
        ));
    }
    if check
        && let Some(cmd) = &cfg.cpp.cdb_cmd
        && cmd.argv().first().is_none_or(|s| s.trim().is_empty())
    {
        errors.retain(|d| d.field != "cpp.compile_commands");
        errors.push(ConfigDiagnostic::invalid(
            "cpp.cdb_cmd",
            "provide an executable",
        ));
    }
    Ok(errors)
}

fn inspect_baseline(
    cfg: &ConfigV2,
    root: &Path,
    client: Option<&P4Client>,
    full: bool,
    m: Manifest,
) -> Value {
    let resolved_output = cfg
        .output
        .directory
        .replace("{state}", &string(&cfg.workspace.state_root));
    let scope = m.mapping.as_ref().map_or_else(
        || json!(cfg.workspace.source_subdir),
        |m| json!(m.query_scopes),
    );
    json!({
        "mapping":m.mapping,"workloads":cfg.workloads.iter().map(|w|json!({"name":w.name})).collect::<Vec<_>>(),
        "activeRoot":root,"analysisRoot":root.join(&cfg.workspace.source_subdir),
        "buildRoot":cfg.execution.cwd,"view":client.as_ref().map(|c|&c.view),
        "editable":cfg.workspace.editable,"readonly":m.effective_readonly,
        "externalInputs":cfg.workspace.external_inputs,
        "compileCommands":cfg.cpp.compile_commands,"hasCdbCmd":cfg.cpp.cdb_cmd.is_some(),
        "execution":{
            "sandbox":cfg.execution.sandbox,
            "build":cfg.execution.build,
            "test":cfg.execution.test,
            "benchmark":cfg.execution.benchmark,
        },
        "writeScope":[cfg.workspace.state_root, resolved_output],
        // Fast plans verify the client and view. Only a full scan verifies baseline revisions.
        "sandbox":cfg.execution.sandbox,"p4Verified":client.is_some(),
        "unopenedChanges":{"status":if full{"checked"}else{"unknown"},"scope":scope,
            "cost":"--full scans have, files, fstat and reconcile -n for the analysis tree","hash":m.reconcile_hash},
        "baseline":m,"rsi":cfg.rsi,"output":cfg.output,"diagnostics":[]
    })
}

// Transform only the presentation copy. Keep independent namespaces for unrelated identities.
#[derive(Default)]
struct Redactor {
    roots: Vec<(String, String)>,
    ids: BTreeMap<&'static str, BTreeMap<String, usize>>,
}
impl Redactor {
    fn register_output(&mut self, state: String, output: String) {
        self.roots.extend([
            (state, "<STATE_ROOT>".into()),
            (output, "<OUTPUT_DIR>".into()),
        ]);
    }
    fn apply(&mut self, plan: &mut Value) {
        if let Some(paths) = plan["writeScope"].as_array() {
            let output = p4::slash(paths[1].as_str().unwrap());
            plan["output"]["directory"] = json!(output);
        }
        self.visit("", plan);
        plan["redacted"] = json!(true);
    }
    fn id(&mut self, kind: &'static str, s: &str) -> String {
        let map = self.ids.entry(kind).or_default();
        let next = map.len() + 1;
        format!("{kind}{}", map.entry(s.into()).or_insert(next))
    }
    fn segment(&mut self, s: &str) -> String {
        if matches!(s, "" | "." | ".." | "...") {
            return s.into();
        }
        let ext = Path::new(s)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("");
        let suffix = match ext.to_ascii_lowercase().as_str() {
            "h" | "hpp" | "hh" | "c" | "cc" | "cpp" | "cxx" | "inl" | "json" | "toml" | "rsp"
            | "sh" | "exe" | "dll" | "so" | "bat" | "cmd" | "py" | "txt" | "bin" | "xml" | "a"
            | "lib" | "o" | "obj" | "md" | "tmp" => &s[s.len() - ext.len() - 1..],
            _ => "",
        };
        format!("{}{suffix}", self.id("seg", &s[..s.len() - suffix.len()]))
    }
    fn relative(&mut self, path: &str) -> String {
        path.split('/')
            .map(|s| self.segment(s))
            .collect::<Vec<_>>()
            .join("/")
    }
    fn path(&mut self, s: &str) -> String {
        let path = p4::slash(s);
        for (root, alias) in &self.roots {
            if baseline::matches_path_prefix(&path, root) {
                let rel = &path[root.trim_end_matches('/').len()..];
                return format!("{}{}", alias.clone(), self.relative(rel));
            }
        }
        // Treat a UNC share, drive or Unix filesystem root as one external anchor.
        let n = if path.starts_with("//") {
            4
        } else if path.starts_with('/') || path.as_bytes().get(1) == Some(&b':') {
            1
        } else {
            0
        };
        if n == 0 {
            return self.relative(&path);
        }
        let i = path
            .match_indices('/')
            .nth(n - 1)
            .map_or(path.len(), |(i, _)| i);
        format!(
            "<{}>{}",
            self.id("EXT_ROOT_", &path[..i]),
            self.relative(&path[i..])
        )
    }
    fn p4_path(&mut self, s: &str, client: bool) -> String {
        let rest = s.trim_start_matches(['+', '-', '&']);
        let sign = &s[..s.len() - rest.len()];
        let (name, tail) = rest
            .trim_start_matches('/')
            .split_once('/')
            .unwrap_or((rest, ""));
        let root = if client {
            "<P4_CLIENT>".into()
        } else {
            format!("<{}>", self.id("DEPOT_", name))
        };
        format!(
            "{sign}//{root}/{}",
            self.relative(&p4::unescape_p4_depot(tail))
        )
    }
    fn arg(&mut self, s: &str) -> String {
        let prefix = if let Some((flag, _)) = s.split_once('=')
            && flag.starts_with("--")
            && flag.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        {
            &s[..=flag.len()]
        } else {
            ["-I", "/I", "@"]
                .into_iter()
                .find(|p| s.starts_with(p))
                .unwrap_or("")
        };
        let arg = &s[prefix.len()..];
        let quote = if arg.starts_with('"') && arg.ends_with('"') {
            "\""
        } else {
            ""
        };
        let value = arg.trim_matches('"');
        let path = if let Some((var, tail)) = value.split_once('}')
            && matches!(
                var,
                "{workspace"
                    | "{gen_dir"
                    | "{tmp"
                    | "{reports"
                    | "{cdb_out"
                    | "{expected"
                    | "{actual"
                    | "{build_dir"
                    | "{bin"
                    | "{before_bin"
                    | "{after_bin"
                    | "{test_report"
                    | "{workload_argv_json"
                    | "{out"
                    | "{workload"
                    | "{measure_out"
                    | "{corpus"
                    | "{cdb"
                    | "{state"
                    | "{profile_bin"
                    | "{profile_out"
                    | "{stage"
                    | "{source_root"
                    | "{cdb_file"
                    | "{atlas_out"
                    | "{report_out"
                    | "{snapshot_id"
                    | "{cache_dir"
            ) {
            format!("{var}}}{}", self.relative(&p4::slash(tail)))
        } else {
            self.path(value)
        };
        format!("{prefix}{quote}{path}{quote}")
    }
    fn visit(&mut self, key: &str, v: &mut Value) {
        match v {
            Value::Object(_) if key == "budgetScope" => (),
            // The rest of RSI is numeric limits and enums (including scope).
            Value::Object(map) if key == "rsi" => {
                for (k, x) in map {
                    if matches!(
                        k.as_str(),
                        "seed" | "include_prefix" | "includePrefix" | "coverage"
                    ) {
                        self.visit(k, x);
                    }
                }
            }
            Value::Object(map) if key == "symlinks" => {
                for (path, target) in std::mem::take(map) {
                    map.insert(self.path(&path), json!(self.path(target.as_str().unwrap())));
                }
            }
            Value::Object(map) => {
                for (k, x) in map {
                    self.visit(k, x);
                }
            }
            Value::Array(a) => {
                for x in a {
                    self.visit(key, x);
                }
            }
            Value::String(s) => {
                *s = match key {
                    "userName" => "<P4_USER>".into(),
                    "clientName" => "<P4_CLIENT>".into(),
                    "serverAddress" => "<P4_SERVER>".into(),
                    "view" => p4::split_view_line(s)
                        .map(|(l, r)| {
                            format!("{} {}", self.p4_path(&l, false), self.p4_path(&r, true))
                        })
                        .unwrap_or_default(),
                    "depot" | "depotFile" => self.p4_path(s, false),
                    "name" => self.id("wl", s),
                    "field" => {
                        if let Some((name, k)) = s
                            .strip_prefix("workloads.")
                            .and_then(|v| v.rsplit_once('.'))
                        {
                            format!("workloads.{}.{k}", self.id("wl", name))
                        } else {
                            return;
                        }
                    }
                    "warnings" => {
                        if s.starts_with("unknown:") {
                            "use --full to verify revisions and changes".into()
                        } else {
                            "excluded unopened addition".into()
                        }
                    }
                    // [rsi].seed and [profile].root name functions or commands.
                    "seed" | "root" => self.id("seed", s),
                    "protectedRule" | "max_rss" | "maxRss" => return,
                    "build" | "test" | "benchmark" | "executable" | "argv" | "cwd"
                    | "buildRoot" | "index_cmd" => self.arg(s),
                    "queryScope" | "queryScopes" | "scope" => self.path(&p4::unescape_p4_depot(s)),
                    "presentFields" if is_standard_p4_field(s) => return,
                    "presentFields" => self.id("field", s),
                    "fileType" if is_standard_p4_file_type(s) => return,
                    "fileType" => self.id("type", s),
                    "otherOpen" | "shelvesDetected" => self.id("seg", s),
                    "stage" | "command" | "recordKind" | "pathKind" => return,
                    "code" | "reason" | "fix" | "status" | "kind" | "action" | "lineEnd"
                    | "sandbox" | "cost" => return,
                    "sha256" | "digest" | "createdAt" | "snapshotId" | "hash" | "viewHash"
                    | "haveHash" | "openedHash" | "reconcileHash" => return,
                    _ => self.path(s),
                }
            }
            _ => (),
        }
    }
}

fn is_standard_p4_field(s: &str) -> bool {
    match s {
        "depotFile" | "clientFile" | "path" | "haveRev" | "headRev" | "headType" | "headAction"
        | "headChange" | "headTime" | "headModTime" | "action" | "type" | "workRev" | "rev"
        | "change" | "client" | "user" | "movedFile" | "movedRev" | "syncTime" | "digest"
        | "fileSize" | "ourLock" | "isMapped" | "shelved" | "resolved" | "unresolved" | "data"
        | "level" | "severity" | "generic" | "code" | "unmap" | "overlay" | "andmap" | "time"
        | "desc" | "status" | "localFile" | "depotRev" => true,
        _ => matches!(
            s.trim_end_matches(|c: char| c.is_ascii_digit()),
            "otherOpen" | "otherAction" | "otherChange" | "otherLock"
        ),
    }
}

fn is_standard_p4_file_type(s: &str) -> bool {
    let (base, mods) = match s.split_once('+') {
        Some((_, "")) => return false,
        Some(parts) => parts,
        None => (s, ""),
    };
    match base {
        "text" | "binary" | "symlink" | "apple" | "resource" | "unicode" | "utf8" | "utf16"
        | "ctext" | "cxtext" | "ktext" | "kxtext" | "ltext" | "tempobj" | "ubinary"
        | "uresource" | "uxbinary" | "xbinary" | "xltext" | "xtempobj" | "xtext" | "xunicode"
        | "xutf8" | "xutf16" => (),
        _ => return false,
    }
    let mut mods = mods.chars().peekable();
    while let Some(m) = mods.next() {
        match m {
            'w' | 'x' | 'l' | 'k' | 'o' | 'C' | 'm' | 'D' | 'F' | 'X' => (),
            'S' => while mods.next_if(char::is_ascii_digit).is_some() {},
            _ => return false,
        }
    }
    true
}

/// The current time in UTC as RFC 3339 has it.
fn utc_now() -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    rfc3339(now.map_or(0, |d| d.as_secs()))
}
fn rfc3339(secs: u64) -> String {
    // The civil date of a day count, in 400-year eras that start on March 1st.
    let days = secs / 86400 + 719_468;
    let (era, day) = (days / 146_097, days % 146_097);
    let year = (day - day / 1460 + day / 36524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let date = day - (153 * month + 2) / 5 + 1;
    let month = if month < 10 { month + 3 } else { month - 9 };
    let year = era * 400 + year + u64::from(month <= 2);
    let (h, m, s) = (secs / 3600 % 24, secs / 60 % 60, secs % 60);
    format!("{year:04}-{month:02}-{date:02}T{h:02}:{m:02}:{s:02}Z")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
pub(crate) fn sha(data: &[u8]) -> String {
    hex(&Sha256::digest(data))
}
fn digest(path: &Path) -> Result<String> {
    Ok(sha(
        &fs::read(path).with_context(|| path.display().to_string())?
    ))
}
fn load<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    Ok(serde_json::from_str(&crate::read(path)?)?)
}
fn save(path: &Path, v: &impl Serialize) -> Result<()> {
    export::atomic(path, &serde_json::to_vec_pretty(v)?)
}
fn string(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}
fn simple(name: &str) -> bool {
    Path::new(name).file_name().is_some_and(|n| n == name) && !name.contains(['\\', '/'])
}

// Keep links and directories in the comparison, but only diff regular files.
#[derive(Default)]
struct TreeData {
    shape: BTreeMap<String, (String, u32)>,
    files: Tree,
}
impl TreeData {
    fn read(root: &Path) -> Result<Self> {
        let mut t = Self::default();
        let mut dirs = vec![root.to_owned()];
        ensure!(
            root.symlink_metadata()?.is_dir(),
            "invalid tree {}",
            root.display()
        );
        while let Some(d) = dirs.pop() {
            for e in fs::read_dir(d)? {
                let p = e?.path();
                let name = p
                    .strip_prefix(root)?
                    .to_str()
                    .context("invalid filename")?
                    .replace(std::path::MAIN_SEPARATOR, "/");
                let meta = p.symlink_metadata()?;
                let bits = 0;
                #[cfg(unix)]
                let mut bits = bits;
                let kind = if meta.is_dir() {
                    dirs.push(p.clone());
                    "dir".into()
                } else if meta.is_symlink() {
                    format!(
                        "link:{}",
                        fs::read_link(&p)?.to_str().context("invalid link")?
                    )
                } else {
                    ensure!(meta.is_file(), "unexpected type {name}");
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::MetadataExt;
                        bits = meta.mode() & 0o111;
                    }
                    t.files.insert(name.clone(), fs::read(&p)?);
                    "file".into()
                };
                t.shape.insert(name, (kind, bits));
            }
        }
        Ok(t)
    }
    /// Makes the files read-only too. Their executable bits stay.
    fn seal(&self, root: &Path) -> Result<()> {
        for file in self.files.keys() {
            let path = root.join(file);
            let mut perm = path.metadata()?.permissions();
            perm.set_readonly(true);
            fs::set_permissions(path, perm)?;
        }
        self.seal_dirs(root)
    }
    fn seal_dirs(&self, root: &Path) -> Result<()> {
        #[cfg(unix)]
        for (name, (kind, _)) in self.shape.iter().rev() {
            if kind == "dir" {
                permissions(&root.join(name), 0o555)?;
            }
        }
        permissions(root, 0o555)
    }
    fn hash(&self) -> Result<String> {
        let mut h = Sha256::new();
        h.update(serde_json::to_vec(&self.shape)?);
        for bytes in self.files.values() {
            h.update(Sha256::digest(bytes));
        }
        Ok(hex(&h.finalize()))
    }
    fn write(&self, root: &Path, editable: impl Fn(&str) -> bool) -> Result<()> {
        fs::create_dir(root)?;
        for (name, (kind, exec)) in &self.shape {
            let p = root.join(name);
            if kind == "dir" {
                fs::create_dir(p)?;
            } else if let Some(target) = kind.strip_prefix("link:") {
                #[cfg(unix)]
                std::os::unix::fs::symlink(target, p)?;
                #[cfg(windows)]
                if self
                    .shape
                    .get(&crate::p4::slash(&string(
                        crate::beam::lex_norm(&p.parent().unwrap().join(target))
                            .strip_prefix(root)?,
                    )))
                    .is_some_and(|(kind, _)| kind == "dir")
                {
                    std::os::windows::fs::symlink_dir(target, p)?;
                } else {
                    std::os::windows::fs::symlink_file(target, p)?;
                }
            } else {
                fs::write(&p, &self.files[name])?;
                permissions(&p, if editable(name) { 0o644 } else { 0o444 } | exec)?;
            }
        }
        Ok(())
    }
}
fn permissions(path: &Path, mode: u32) -> Result<()> {
    let mut p = path.metadata()?.permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        p.set_mode(mode);
    }
    #[cfg(windows)]
    p.set_readonly(mode & 0o200 == 0);
    Ok(fs::set_permissions(path, p)?)
}

impl FsWorkspace {
    fn private(&self) -> PathBuf {
        self.run_dir.join("private")
    }
    fn snapshot(&self, parent: &Current) -> PathBuf {
        self.private()
            .join("snapshots")
            .join(parent.chain.last().unwrap())
    }
    fn id(&self) -> &str {
        self.run_dir.file_name().unwrap().to_str().unwrap()
    }
    fn control(&self) -> PathBuf {
        self.private().join(format!(
            "control-bin/repo-atlas{}",
            std::env::consts::EXE_SUFFIX
        ))
    }
    fn control_cmd(&self) -> Command {
        let bin = self.control();
        let mut c = Command::new(&bin);
        if let Some(lib) = gate::frozen_libclang(bin.parent().unwrap()) {
            c.env("LIBCLANG_PATH", lib);
        }
        c
    }
    fn protected(&self) -> ProtectedContext {
        ProtectedContext {
            extra_private: Some(self.private()),
            ..protected_context(
                &self.config,
                &self.cli_root,
                Some(&self.original_root),
                self.memory_file.as_deref(),
            )
        }
    }
    /// What a run with the options `a` reads and writes, `more` included: no place for its progress.
    fn own_paths(&self, a: &RunArgs, more: &[&Path]) -> Vec<PathBuf> {
        let cfg = &self.config;
        let given = [
            &a.config,
            &a.atlas,
            &a.atlas_report,
            &a.queue.metrics,
            &cfg.rsi.coverage,
            &cfg.vcs.prepared_dir,
            &cfg.vcs.prepared_manifest,
            &cfg.cpp.base_report,
            &cfg.cpp.compile_commands,
        ];
        let mut paths = cache_dirs(cfg);
        paths.extend([self.cli_root.clone(), self.original_root.clone()]);
        paths.extend(given.into_iter().flatten().cloned());
        paths.extend(more.iter().map(|p| p.to_path_buf()));
        paths
    }
    fn slot(&self, id: &str, attempt: u32) -> Result<Slot> {
        ensure!(simple(id), "invalid slot");
        let work = self.run_dir.join("work").join(id);
        let host = self.private().join("work-host").join(id);
        for p in [&work, &host] {
            ensure!(config::normalized(p)? == *p, "slot path escapes run");
            fs::create_dir(p)?;
        }
        Ok(Slot {
            work,
            host,
            attempt,
            tainted: false,
        })
    }
    pub fn prepare_candidate(&self, parent: &Current, slot_id: &str, attempt: u32) -> Result<Slot> {
        self.prepare_candidate_from(&self.snapshot(parent).join("src"), slot_id, attempt)
    }
    /// A slot whose writable source is a copy of `source`: a parent's, or an earlier attempt's.
    fn prepare_candidate_from(&self, source: &Path, slot_id: &str, attempt: u32) -> Result<Slot> {
        let slot = self.slot(slot_id, attempt)?;
        let m = load(&self.private().join("baseline.json"))?;
        let allowed = baseline::editable_baseline_files(&self.config, &m)?;
        TreeData::read(source)?.write(&slot.work.join("src"), |p| allowed.contains_key(p))?;
        Ok(slot)
    }
    pub fn collect_and_freeze(
        &self,
        parent: &Current,
        slot: &Slot,
        baseline: &Manifest,
    ) -> Result<FrozenSource> {
        self.freeze(parent, slot, baseline, false, &mut vec![])
    }
    /// `discarded` gets the new files that workspace.new_files = "discard" removed, on an error too.
    fn freeze(
        &self,
        parent: &Current,
        slot: &Slot,
        m: &Manifest,
        is_macro: bool,
        discarded: &mut Vec<String>,
    ) -> Result<FrozenSource> {
        let mut base = TreeData::read(&self.snapshot(parent).join("src"))?;
        let src = slot.work.join("src");
        let mut edited = TreeData::read(&src)?;
        if self.config.workspace.new_files == NewFilesPolicy::Discard {
            let removed =
                stage_run::discard_new_files(&src, &base.shape, &edited.shape, discarded)?;
            if removed {
                edited = TreeData::read(&src)?;
            }
        }
        let diff = stage_run::diff_shape(&base.shape, &edited.shape);
        ensure!(diff.is_empty(), stage_run::format_shape_rejection(&diff));
        let allowed = baseline::editable_baseline_files(&self.config, m)?;
        let mut changed_files = Vec::new();
        for (name, bytes) in &edited.files {
            let old = &base.files[name];
            if old != bytes {
                ensure!(
                    !bytes.contains(&0) && !old.contains(&0),
                    "binary edit {name}"
                );
                changed_files.push(
                    allowed
                        .get(name.as_str())
                        .with_context(|| format!("read-only edit {name}"))?
                        .to_string(),
                );
            }
        }
        ensure!(!changed_files.is_empty(), "no changes");
        let (unified_diff, stats) = patch::diff_trees(&base.files, &edited.files)?;
        if let Some(limit) = self
            .config
            .gate
            .complexity
            .as_ref()
            .and_then(|c| c.loc_limit(is_macro))
        {
            ensure!(
                stats.added + stats.deleted <= limit,
                "max_changed_loc exceeded"
            );
        }
        base.files = edited.files;
        base.write(&slot.src(), |_| false)?;
        base.seal_dirs(&slot.src())?;
        Ok(FrozenSource {
            source_sha256: base.hash()?,
            changed_files,
            unified_diff,
            stats,
        })
    }
    pub fn discard(&self, slot: &Slot) -> Result<()> {
        for (path, dir) in [(&slot.host, "private/work-host"), (&slot.work, "work")] {
            ensure!(
                path.parent() == Some(self.run_dir.join(dir).as_path()),
                "foreign slot"
            );
            remove_tree(path)?;
        }
        Ok(())
    }
}

/// Let the owner delete a sealed tree. Links are not followed.
fn unseal_tree(root: &Path) -> Result<()> {
    let mut pending = vec![root.to_owned()];
    while let Some(path) = pending.pop() {
        let meta = path.symlink_metadata()?;
        #[cfg(windows)]
        if !meta.is_symlink() && meta.permissions().readonly() {
            permissions(&path, 0o644)?;
        }
        if meta.is_dir() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                permissions(&path, meta.permissions().mode() | 0o700)?;
            }
            for entry in fs::read_dir(path)? {
                pending.push(entry?.path());
            }
        }
    }
    Ok(())
}
fn remove_tree(root: &Path) -> Result<()> {
    unseal_tree(root)?;
    Ok(fs::remove_dir_all(root)?)
}
impl Slot {
    fn name(&self) -> String {
        string(Path::new(self.work.file_name().unwrap()))
    }
    fn attempt(&self) -> PathBuf {
        self.host.join(format!("attempt-{}", self.attempt))
    }
    fn reports(&self) -> PathBuf {
        self.work.join(format!("reports/attempt-{}", self.attempt))
    }
    fn src(&self) -> PathBuf {
        self.work.join(if self.attempt == 0 {
            "src"
        } else {
            "frozen-src"
        })
    }
    fn bin(&self) -> PathBuf {
        self.work.join(if self.attempt == 0 {
            "release-bin"
        } else {
            "frozen-bin/app"
        })
    }
    fn cdb(&self) -> PathBuf {
        if self.attempt == 0 {
            &self.work
        } else {
            &self.host
        }
        .join("cdb")
    }
    fn init(&self) -> Result<()> {
        for d in [
            self.attempt(),
            self.reports(),
            self.work.join("tmp"),
            self.work.join("build"),
            self.work.join("gen"),
            self.work.join("frozen-bin"),
        ] {
            fs::create_dir_all(d)?;
        }
        Ok(())
    }
    fn vars(&self) -> Vars {
        BTreeMap::from([
            ("workspace", self.src()),
            ("build_dir", self.work.join("build")),
            ("tmp", self.work.join("tmp")),
            ("gen_dir", self.work.join("gen")),
            ("cdb", self.cdb()),
            ("reports", self.reports()),
            ("cdb_out", self.reports().join("raw-cdb.json")),
            ("test_report", self.reports().join("tests.json")),
            ("bin", self.bin()),
        ])
    }
}
type Vars = BTreeMap<&'static str, PathBuf>;
fn render(s: &str, vars: &Vars) -> String {
    vars.iter().fold(s.to_owned(), |s, (k, v)| {
        s.replace(&format!("{{{k}}}"), &string(v))
    })
}
fn bind(inv: &mut Invocation, src: &Path, dest: &Path, writable: bool) {
    inv.mounts.push(Mount {
        source: src.into(),
        target: dest.into(),
        writable,
        only: None,
    });
}
fn invoke(fs: &FsWorkspace, stage: Stage, cmd: &CmdSpec, v: &Vars) -> Result<Invocation> {
    let cfg = &fs.config;
    let cwd = v["workspace"].join(render(cmd.cwd().unwrap_or(&cfg.execution.cwd), v));
    let mut inv = Invocation {
        cwd,
        argv: cmd.argv().iter().map(|a| render(a, v)).collect(),
        env: ["TMPDIR", "TEMP", "TMP"]
            .map(|k| (k.into(), string(&v["tmp"])))
            .into(),
        stage,
        mounts: vec![],
        stdin: vec![],
    };
    for key in [
        "workspace",
        "gen_dir",
        "cdb",
        "build_dir",
        "bin",
        "corpus",
        "tmp",
        "reports",
    ] {
        let Some(p) = v.get(key) else { continue };
        let writable = match key {
            "workspace" => matches!(inv.stage, Stage::Agent),
            "gen_dir" => matches!(inv.stage, Stage::Generate),
            "build_dir" => matches!(inv.stage, Stage::Build),
            "reports" | "tmp" => true,
            _ => false,
        };
        if matches!(inv.stage, Stage::Agent) && !matches!(key, "workspace" | "tmp") {
            continue;
        }
        if matches!(inv.stage, Stage::Generate) && !matches!(key, "workspace" | "gen_dir" | "tmp") {
            continue;
        }
        if key == "bin" && v.contains_key("after_bin")
            || key == "build_dir" && matches!(inv.stage, Stage::Index)
        {
            continue;
        }
        if p.exists() {
            bind(&mut inv, p, p, writable);
        }
    }
    if let Some(prog) = inv.argv.first().map(PathBuf::from)
        && prog.is_absolute()
        && prog.is_file()
        // The caller mounts the measured binaries itself.
        && !v.values().any(|p| *p == prog)
    {
        // Only bwrap mounts it.
        let bwrap = cfg.execution.sandbox == Sandbox::Bwrap;
        let needed = if bwrap && cfg!(target_os = "linux") {
            sandbox::needs_auto_bind(&cfg.execution, &inv, &prog)?
        } else {
            !inv.mounts.iter().any(|m| prog.starts_with(&m.target))
        };
        if needed {
            if bwrap {
                check_exposed(cfg, &fs.protected(), &inv.stage, "executable", &prog)?;
            }
            bind(&mut inv, &prog, &prog, false);
        }
    }
    Ok(inv)
}
fn execute(fs: &FsWorkspace, inv: &Invocation) -> Result<RunOutput> {
    let out = sandbox::run_with_context(&fs.config.execution, &fs.protected(), inv)?;
    check_exit(&inv.stage, &out)?;
    Ok(out)
}
fn check_exit(stage: &Stage, out: &RunOutput) -> Result<()> {
    let tail = || sandbox::format_output_tail(out);
    ensure!(!out.timed_out, "{stage:?} timed out ({})", tail());
    ensure!(out.exit_code == Some(0), "{stage:?} failed ({})", tail());
    Ok(())
}
/// Fails with `what` and the output of the command that left no regular file at `path`.
fn check_file(what: &str, path: &Path, out: &RunOutput) -> Result<()> {
    ensure!(
        path.symlink_metadata().is_ok_and(|m| m.is_file()),
        "{what} {} ({})",
        path.display(),
        sandbox::format_output_tail(out)
    );
    Ok(())
}
impl FsWorkspace {
    fn generate(&self, s: &Slot) -> Result<String> {
        let cfg = &self.config;
        let v = s.vars();
        if let Some(cmd) = &cfg.cpp.gen_cmd {
            execute(self, &invoke(self, Stage::Generate, cmd, &v)?)?;
        }
        let mut paths = RemapPaths {
            original_root: self.original_root.clone(),
            workspace: s.src(),
            gen_dir: v["gen_dir"].clone(),
            input: v["cdb_out"].clone(),
            cdb_dir: s.cdb(),
            response_roots: vec![],
        };
        let generated = TreeData::read(&paths.gen_dir)?;
        ensure!(
            generated
                .shape
                .values()
                .all(|(k, _)| !k.starts_with("link:")),
            "generated symlink"
        );
        let mut headers = Vec::new();
        for path in generated.files.keys() {
            let p = paths.gen_dir.join(path);
            permissions(&p, 0o444)?;
            headers.push(p);
        }
        generated.seal_dirs(&paths.gen_dir)?;
        for p in &cfg.workspace.static_generated_inputs {
            let dir = s.src().join(p);
            if dir.is_dir() {
                headers.extend(TreeData::read(&dir)?.files.keys().map(|n| dir.join(n)));
            } else {
                headers.push(dir);
            }
        }
        cdb_remap::check_generated(&paths, &headers)?;
        if let Some(cmd) = &cfg.cpp.cdb_cmd {
            measure::clear_output(&paths.input).map_err(Error::msg)?;
            execute(self, &invoke(self, Stage::Cdb, cmd, &v)?)?;
            // What the stage itself could read: a candidate can decide what the database names.
            let slot = ["workspace", "gen_dir", "reports", "tmp"];
            paths.response_roots = slot.map(|k| v[k].clone()).into();
            if cfg.execution.sandbox == Sandbox::Bwrap {
                let stage = cfg.execution.stage.get(&config::StageName::Cdb);
                let ro = stage.into_iter().flat_map(|s| &s.ro_paths);
                (paths.response_roots).extend(cfg.execution.ro_paths.iter().chain(ro).cloned());
            }
        } else {
            paths.input = cfg.cpp.compile_commands.clone().context("missing CDB")?;
            paths.response_roots =
                cdb_remap::static_response_roots(cfg, &self.original_root, &paths.input);
        }
        cdb_remap::remap(cfg, &paths).map_err(|e| anyhow::anyhow!("cdb_remap_failed ({e:#})"))
    }
    fn build(&self, s: &Slot) -> Result<()> {
        let cfg = &self.config;
        let v = s.vars();
        let bin = PathBuf::from(
            render(&cfg.execution.release_bin, &v).replace('/', std::path::MAIN_SEPARATOR_STR),
        );
        ensure!(
            bin.starts_with(&v["build_dir"]) && !bin.try_exists()?,
            "release_bin must be fresh under build_dir"
        );
        let out = execute(
            self,
            &invoke(
                self,
                Stage::Build,
                cfg.execution.build.as_ref().unwrap(),
                &v,
            )?,
        )?;
        check_file("invalid release_bin", &bin, &out)?;
        ensure!(
            bin.canonicalize()?
                .starts_with(v["build_dir"].canonicalize()?),
            "invalid release_bin {} ({})",
            bin.display(),
            sandbox::format_output_tail(&out)
        );
        fs::copy(bin, s.bin())?;
        permissions(&s.bin(), 0o555)
    }
    /// The exit code of the test command and what it reported.
    fn tests(&self, s: &Slot) -> Result<(Option<i32>, TestOutcome)> {
        let cfg = &self.config;
        let v = s.vars();
        if let Some(cmd) = &cfg.execution.extra_check {
            execute(self, &invoke(self, Stage::Test, cmd, &v)?)?;
        }
        let inv = invoke(self, Stage::Test, cfg.execution.test.as_ref().unwrap(), &v)?;
        test_runner::run_detailed(&cfg.execution, &self.protected(), &inv, &v["test_report"])
    }
    fn check_base(&self, base: &atlas_model::Atlas) -> Result<()> {
        if cpp::is_cpp(base) {
            cpp::check_cpp_base_compat(
                base,
                cpp::supports_compile_units(&cpp::update_help(&self.control())?),
            )?;
        }
        Ok(())
    }
    fn scope_args(&self, c: &mut Command, v: &Vars) {
        let cfg = &self.config.cpp;
        c.arg("--symlinks")
            .arg(if cfg.symlinks == config::Symlinks::Keep {
                "keep"
            } else {
                "resolve"
            });
        for (flag, values) in [
            ("--include-root", &cfg.include_roots),
            ("--path-map", &cfg.path_map),
        ] {
            for x in values {
                c.arg(flag).arg(render(x, v));
            }
        }
    }
    fn index(
        &self,
        s: &Slot,
        id: &str,
        parent: Option<&Path>,
        is_s0: bool,
        cache_errors: bool,
    ) -> Result<(PathBuf, Coverage)> {
        let cfg = &self.config.cpp;
        let v = s.vars();
        let s0_cache = self.s0().host.join("atlas-cache");
        let cache = match &cfg.cache_dir {
            Some(dir) => dir.clone(),
            None if s0_cache.is_dir() => s0_cache,
            None => s.host.join("atlas-cache"),
        };
        let mut base_report = None;
        if let Some(base) = parent
            && cpp::supports_v060_update(&cpp::update_help(&self.control())?)
        {
            base_report = Some(base.join("coverage.json"));
        }
        let command = || {
            let mut c = self.control_cmd();
            let src = s.src().join(&self.config.workspace.source_subdir);
            if let Some(base) = parent {
                c.arg("update")
                    .arg(base.join("base.json"))
                    .arg(src)
                    .arg("--changed-files-json")
                    .arg(s.attempt().join("changed-files.json"));
                if let Some(report) = &base_report {
                    c.arg("--base-report").arg(report);
                }
            } else {
                c.arg("build")
                    .arg(src)
                    .args(["--lang", "cpp", "--snapshot-id", id]);
                if cache_errors {
                    c.arg("--cache-errors");
                }
            }
            c.current_dir(&s.host)
                .args(["--no-git", "--no-cmake", "--compile-commands"])
                .arg(s.cdb().join("compile_commands.json"))
                .arg("--cache-dir")
                .arg(&cache);
            self.scope_args(&mut c, &v);
            for (on, flag) in [(cfg.no_ir, "--no-ir"), (cfg.fast_pch, "--fast-pch")] {
                if on {
                    c.arg(flag);
                }
            }
            if let Some(n) = cfg.jobs {
                c.arg("--jobs").arg(n.to_string());
            }
            if let Some(size) = &cfg.max_rss {
                c.arg("--max-rss").arg(size);
            }
            c
        };
        if cfg.pch_warm && is_s0 && parent.is_none() {
            gate::run(command().arg("--pch-warm")).map_err(Error::msg)?;
        }
        let (out, report) = if parent.is_some() {
            (
                s.attempt().join("delta.json"),
                s.attempt().join("update-report.json"),
            )
        } else {
            (
                s.attempt().join("build.json"),
                s.host.join("build-report.json"),
            )
        };
        let tmp = gate::Pending::new(&out);
        let report = gate::Pending::new(&report);
        gate::run(
            command()
                .arg("--report")
                .arg(&report.path)
                .arg("--out")
                .arg(&tmp.path),
        )
        .map_err(Error::msg)?;
        let coverage = load(&report.path)?;
        report.publish().map_err(Error::msg)?;
        tmp.publish().map_err(Error::msg)?;
        Ok((out, coverage))
    }
    fn index_vars(&self, s: &Slot, id: &str) -> Vars {
        let mut v = s.vars();
        let cache = self.config.cpp.cache_dir.clone();
        v.extend([
            (
                "source_root",
                s.src().join(&self.config.workspace.source_subdir),
            ),
            ("cdb_file", s.cdb().join("compile_commands.json")),
            ("atlas_out", s.reports().join("index-atlas.json")),
            ("report_out", s.reports().join("index-report.json")),
            ("snapshot_id", id.into()),
            (
                "cache_dir",
                cache.unwrap_or_else(|| s.work.join("tmp/atlas-cache")),
            ),
        ]);
        v
    }
    /// Index S0 with cpp.index_cmd in place of the frozen control binary.
    fn index_external(
        &self,
        s: &Slot,
        m: &Manifest,
        cmd: &CmdSpec,
    ) -> Result<(atlas_model::Atlas, Coverage)> {
        let v = self.index_vars(s, &m.snapshot_id);
        let (out, report) = (&v["atlas_out"], &v["report_out"]);
        for path in [out, report] {
            measure::clear_output(path).map_err(Error::msg)?;
        }
        let mut inv = invoke(self, Stage::Index, cmd, &v)?;
        for dir in cache_dirs(&self.config) {
            fs::create_dir_all(&dir)?;
            bind(&mut inv, &dir, &dir, true);
        }
        let ran = execute(self, &inv)?;
        check_file("cpp.index_cmd did not write", out, &ran)?;
        let has_report = report.symlink_metadata().is_ok();
        if has_report {
            check_file("cpp.index_cmd report is not a regular file", report, &ran)?;
        }
        let mut base = load_atlas(out)?;
        self.check_base(&base)?;
        let report = has_report.then_some(report.as_path());
        let diff = self.compare_atlas(s, m, &base, report, AtlasMode::Strict)?;
        let problems = diff.problems();
        ensure!(problems.is_empty(), "{}", problems.join("\n"));
        let cov = adopt_atlas(&mut base, report, diff)?;
        Ok((base, cov))
    }
    /// Compare an atlas made outside this run with S0.
    fn compare_atlas(
        &self,
        s: &Slot,
        m: &Manifest,
        base: &atlas_model::Atlas,
        report: Option<&Path>,
        mode: AtlasMode,
    ) -> Result<adopt::AdoptDiff> {
        let cfg = &self.config;
        let mut units: Vec<String> = vec![];
        if cpp::is_cpp(base) {
            let mut c = self.control_cmd();
            c.args(["cdb", "units"])
                .arg(s.src().join(&cfg.workspace.source_subdir))
                .arg("--compile-commands")
                .arg(s.cdb().join("compile_commands.json"));
            self.scope_args(&mut c, &s.vars());
            let out = gate::run(&mut c).map_err(|e| {
                Error::msg(format!(
                    "upgrade --control-bin to 0.5.7+ to verify supplied/index_cmd compile units: {e}"
                ))
            })?;
            units = serde_json::from_str(&out).context("cdb units output")?;
        }
        let strip = adopt::resolve_strip_prefix(
            mode,
            cfg.cpp.atlas_strip_prefix.as_deref(),
            &cfg.workspace.source_subdir,
            base,
            m,
        );
        Ok(adopt::analyze_adopt_diff(base, report, m, &units, strip))
    }
    /// S0's atlas and its coverage. `supplied` is --atlas.
    fn index_s0(
        &self,
        a: &RunArgs,
        m: &Manifest,
        supplied: Option<atlas_model::Atlas>,
        summary: &mut Value,
    ) -> Result<(atlas_model::Atlas, Coverage)> {
        let (s, cfg) = (self.s0(), &self.config.cpp);
        let mut cache_errors = cfg.cache_errors;
        summary["indexSource"] = json!("builtin");
        if let Some(mut atlas) = supplied {
            let report = self.supplied_report(a);
            let diff = self.compare_atlas(&s, m, &atlas, report, cfg.atlas_mode)?;
            eprint!("{}", adopt::format_adopt_diff_table(&diff));
            summary["atlasAdopt"] = json!(diff);
            // An atlas without units takes them from the report.
            if cfg.atlas_mode == AtlasMode::Strict
                && !(cpp::base_units(&atlas).is_empty() && report.is_some())
            {
                self.check_base(&atlas)
                    .map_err(|e| anyhow::anyhow!("{e:#}\n{}", adopt::MODE_HINT))?;
            }
            let used = adopt::decide_atlas_use(cfg.atlas_mode, &diff)?;
            summary["indexSkipped"] = json!(used == AtlasUse::Adopt);
            match used {
                AtlasUse::Adopt => {
                    summary["indexSource"] = json!("supplied");
                    let cov = adopt_atlas(&mut atlas, report, diff)?;
                    return Ok((atlas, cov));
                }
                AtlasUse::IndexS0 => (),
                AtlasUse::IndexS0AndTriage => save(
                    &s.work.join(TRIAGE_ATLAS),
                    &adopt::normalize_triage_atlas(atlas, &diff.strip_prefix)?,
                )?,
            }
            cache_errors = used.cache_errors(cache_errors);
        } else if let Some(cmd) = &cfg.index_cmd {
            summary["indexSource"] = json!("index_cmd");
            return self.index_external(&s, m, cmd);
        }
        let (built, cov) = self.index(&s, &m.snapshot_id, None, true, cache_errors)?;
        let base = load_atlas(&built)?;
        self.check_base(&base)?;
        check_snapshot(&base, m)?;
        Ok((base, cov))
    }
}
/// The coverage of an atlas that describes S0. The report fills in the compileConfig.units that an
/// atlas from 0.5.3 lacks.
fn adopt_atlas(
    base: &mut atlas_model::Atlas,
    report: Option<&Path>,
    diff: adopt::AdoptDiff,
) -> Result<Coverage> {
    if let Some((coverage, units)) = diff.legacy {
        base.compile_config.get_or_insert_default().units = units;
        return Ok(coverage);
    }
    match report {
        Some(path) => cdb_remap::load_full_report(path, base),
        None => Ok(cpp::assumed_coverage(base)),
    }
}
fn completed(outcome: TestOutcome) -> Result<TestReport> {
    match outcome {
        TestOutcome::Completed(t) => Ok(t),
        TestOutcome::RunnerError(e) => bail!("{e}"),
    }
}
fn check_snapshot(base: &atlas_model::Atlas, m: &Manifest) -> Result<()> {
    ensure!(
        base.snapshot
            .as_ref()
            .is_some_and(|v| v.id == m.snapshot_id),
        "S0 snapshot.id mismatch: name this S0 with repo-atlas migrate --snapshot-id {} or omit --atlas",
        m.snapshot_id
    );
    Ok(())
}

struct Bench<'a> {
    fs: &'a FsWorkspace,
    slot: &'a Slot,
    before: PathBuf,
    corpus: &'a Path,
    clock: Option<&'a Clock>,
    /// Set once hyperfine said that this host counts no instructions.
    wall_only: Cell<bool>,
}
impl Bench<'_> {
    fn requested(&self) -> MeasureTimeMetric {
        match self.fs.config.gate.time_metric {
            config::TimeMetric::Wall => MeasureTimeMetric::Wall,
            config::TimeMetric::Instructions => MeasureTimeMetric::Instructions,
        }
    }
    fn requires_rss(&self, w: &WorkloadV2) -> bool {
        let global = self.fs.config.rsi.objective;
        measure::requires_rss(measure::effective_objective(global, w.objective))
    }
    fn trial(
        &self,
        w: &WorkloadV2,
        after: bool,
        seq: usize,
        lock: Option<MeasureTimeMetric>,
        requested: MeasureTimeMetric,
    ) -> Result<Option<measure::RunMetrics>> {
        if let Some(clock) = self.clock {
            clock.check(self.fs)?;
        }
        let cfg = &self.fs.config;
        let s = self.slot;
        let dir = s.reports().join(format!("trial-{}-{seq}", w.name));
        fs::create_dir(&dir)?;
        let mut v = s.vars();
        let golden = self
            .fs
            .private()
            .join("baseline")
            .join(format!("{}.out", w.name));
        let mut mounts = Vec::new();
        for (key, path, alias) in [
            ("before_bin", self.before.clone(), "/bench/before-bin"),
            ("after_bin", s.bin(), "/bench/after-bin"),
        ] {
            let target = if cfg.execution.sandbox == Sandbox::Bwrap {
                PathBuf::from(alias)
            } else {
                path.clone()
            };
            v.insert(key, target.clone());
            if !mounts.iter().any(|m: &Mount| m.target == target) {
                mounts.push(Mount {
                    source: path,
                    target,
                    writable: false,
                    only: None,
                });
            }
        }
        v.extend([
            (
                "bin",
                v[if after { "after_bin" } else { "before_bin" }].clone(),
            ),
            ("corpus", self.corpus.into()),
            ("reports", dir.clone()),
            ("out", dir.join("out")),
            ("actual", dir.join("out")),
            ("expected", golden.clone()),
        ]);
        let argv: Vec<_> = measure::parse_direct_cmd(&w.cmd)
            .map_err(Error::msg)?
            .iter()
            .map(|x| render(x, &v))
            .collect();
        let json = dir.join("argv.json");
        let metrics = dir.join("metrics.json");
        let invocation = |stage, cmd: &CmdSpec| -> Result<Invocation> {
            let compare = matches!(stage, Stage::Compare);
            let mut inv = invoke(self.fs, stage, cmd, &v)?;
            if cmd.cwd().is_none()
                && let Some(cwd) = &w.cwd
            {
                inv.cwd = v["workspace"].join(render(cwd, &v));
            }
            for a in &mut inv.argv {
                *a = measure::render_workload(a, &w.name, &argv, &json, &metrics);
            }
            for m in &mounts {
                bind(&mut inv, &m.source, &m.target, false);
            }
            if compare {
                bind(&mut inv, &golden, &golden, false);
            }
            Ok(inv)
        };
        let run = |stage, cmd: &CmdSpec| execute(self.fs, &invocation(stage, cmd)?);
        let out = &v["out"];
        if seq == 0 {
            let result = run(Stage::Measure, &CmdSpec::Args(argv.clone()))?;
            let bytes = if w.oracle == OracleV2::StdoutEqual {
                result.stdout
            } else {
                check_file("invalid oracle output", out, &result)?;
                fs::read(out)?
            };
            if lock.is_none() {
                export::atomic(&golden, &bytes)?;
            } else if w.oracle == OracleV2::Custom {
                ensure!(
                    measure::run_custom_comparator(&s.src(), w, |cmd| run(Stage::Compare, cmd))?,
                    "custom oracle failed"
                );
            } else {
                measure::compare_oracle_bytes(&w.name, &fs::read(golden)?, &bytes)
                    .map_err(Error::msg)?;
            }
            return Ok(None);
        }
        measure::write_workload_argv_json(&json, &argv)?;
        let rss = self.requires_rss(w);
        let output = (w.oracle != OracleV2::StdoutEqual).then_some(out.as_path());
        let m = if let Some(cmd) = &cfg.execution.benchmark {
            measure::run_custom_measure_trial(&metrics, output, lock, rss, || {
                run(Stage::Measure, cmd)
            })?
        } else {
            // S0 finds out whether the host counts instructions. A lock on them allows no other metric.
            let probe = cfg!(unix)
                && lock.is_none()
                && requested == MeasureTimeMetric::Instructions
                && !self.wall_only.get();
            let hyperfine = |names: &str| {
                let options = [
                    "hyperfine",
                    "--runs",
                    "1",
                    "--shell=none",
                    "--metrics",
                    names,
                ];
                let files = ["--export-json", "{measure_out}", "{workload_cmd}"];
                let cmd = options.into_iter().chain(files).map(str::to_owned);
                let cmd = CmdSpec::Args(cmd.collect());
                measure::run_hyperfine_trial(&metrics, output, lock, rss, || {
                    let inv = invocation(Stage::Measure, &cmd)?;
                    let out =
                        sandbox::run_with_context(&cfg.execution, &self.fs.protected(), &inv)?;
                    let refused = probe
                        && !out.timed_out
                        && out.exit_code != Some(0)
                        && measure::is_metric_unsupported_error(&String::from_utf8_lossy(
                            &out.stderr,
                        ));
                    if refused {
                        self.wall_only.set(true);
                    }
                    check_exit(&inv.stage, &out)?;
                    Ok(out)
                })
            };
            let plain = if cfg!(windows) {
                "time_wall_clock"
            } else {
                "time_wall_clock,memory_peak_resident"
            };
            let locked = cfg!(unix) && lock == Some(MeasureTimeMetric::Instructions);
            if probe || locked {
                match hyperfine("instructions,time_wall_clock,memory_peak_resident") {
                    Err(_) if probe && self.wall_only.get() => hyperfine(plain)?,
                    result => result?,
                }
            } else {
                hyperfine(plain)?
            }
        };
        Ok(Some(m))
    }
    fn measure_baseline(&self) -> Result<Vec<Value>> {
        let cfg = &self.fs.config;
        let dir = self.fs.private().join("baseline");
        let mut locks = BTreeMap::new();
        let mut trials = vec![];
        let requested = self.requested();
        for w in &cfg.workloads {
            self.trial(w, true, 0, None, requested)?;
            let m = self.trial(w, true, 1, None, requested)?.unwrap();
            let instructions =
                measure::locked_metric(requested, m)? == MeasureTimeMetric::Instructions;
            locks.insert(w.name.clone(), instructions);
            trials.push(json!({"name":w.name, "metric":if instructions {"instructions"} else {"wall"},
                "requestedMetric":requested.name(),
                "initialTrial":{"timeWall":m.time_wall,"instructions":m.instructions,"rssBytes":m.rss_bytes},
                "oracleSha256":digest(&dir.join(format!("{}.out",w.name)))?}));
        }
        save(&dir.join("metrics.json"), &locks)?;
        Ok(trials)
    }

    fn pairs(
        &self,
        w: &WorkloadV2,
        instructions: bool,
        requested: MeasureTimeMetric,
    ) -> Result<WorkloadBench> {
        let lock = if instructions {
            MeasureTimeMetric::Instructions
        } else {
            MeasureTimeMetric::Wall
        };
        self.trial(w, true, 0, Some(lock), requested)?;
        let mut seq = 0;
        let pairs = self.fs.config.gate.ab_pairs;
        let rss = self.requires_rss(w);
        measure::measure_pairs_with_lock(&w.name, requested, Some(lock), pairs, rss, |after| {
            seq += 1;
            self.trial(w, after, seq, Some(lock), requested)
                .map(Option::unwrap)
                .map_err(|e| format!("{e:#}"))
        })
        .map_err(Error::msg)
    }
    /// Measures the training workloads into `row["workloads"]`, then the holdouts into
    /// `row["holdouts"]`, the only place that names a holdout or its error. What was measured need
    /// not have passed: see its verdict.
    fn measure(&self, row: &mut Value) -> Result<MeasuredWorkloads> {
        let cfg = &self.fs.config;
        let locks: BTreeMap<String, bool> = load(&self.fs.private().join("baseline/metrics.json"))?;
        let of = |holdout| cfg.workloads.iter().filter(move |w| w.holdout == holdout);
        let requested = self.requested();
        let train: Vec<_> = of(false)
            .map(|w| self.pairs(w, locks[&w.name], requested))
            .collect::<Result<_>>()?;
        let mut holdout = Vec::new();
        for w in of(true) {
            match self.pairs(w, locks[&w.name], requested) {
                Ok(b) => holdout.push(b),
                Err(e) => {
                    let mut all = json!(holdout);
                    let failed = json!({"name":w.name,"error":format!("{e:#}")});
                    all.as_array_mut().unwrap().push(failed);
                    row["workloads"] = json!(train);
                    row["holdouts"] = all;
                    bail!(ledger::HOLDOUT_FAILED);
                }
            }
        }
        let (obj, limits) = gate::thresholds(cfg.rsi.objective, &cfg.gate);
        let own = config::workload_objectives(&cfg.workloads);
        let measured = MeasuredWorkloads::new(obj, &own, &limits, train, holdout);
        row["workloads"] = json!(measured.train);
        if !measured.holdout.is_empty() {
            row["holdouts"] = json!(measured.holdout);
        }
        Ok(measured)
    }
}

fn tree_hash(dir: &Path) -> Result<String> {
    TreeData::read(dir)?.hash()
}
fn tuple(dir: &Path) -> Result<Value> {
    let mut v = json!({"source":tree_hash(&dir.join("src"))?,"gen":tree_hash(&dir.join("gen"))?,"cdb":tree_hash(&dir.join("cdb"))?,
        "binary":digest(&dir.join("release-bin"))?,"atlas":digest(&dir.join("base.json"))?,"coverage":digest(&dir.join("coverage.json"))?,"tests":digest(&dir.join("tests.json"))?});
    let triage = dir.join(TRIAGE_ATLAS);
    if triage.try_exists()? {
        v["triageAtlas"] = json!(digest(&triage)?);
    }
    Ok(v)
}
impl FsWorkspace {
    fn append(&self, v: &Value) -> Result<()> {
        let mut f = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.private().join("log.jsonl"))?;
        writeln!(f, "{v}")?;
        Ok(f.sync_all()?)
    }
    fn s0(&self) -> Slot {
        Slot {
            work: self.private().join("snapshots/s0"),
            host: self.private().join("work-host/s0"),
            attempt: 0,
            tainted: false,
        }
    }
    fn fingerprint(
        &self,
        a: &RunArgs,
        m: &Manifest,
        control: &Path,
        corpus: &Path,
    ) -> Result<Value> {
        let cfg = &self.config;
        let s = self.s0();
        let v = s.vars();
        let mut hashes = BTreeMap::from([
            ("control_bin".into(), digest(control)?),
            ("frozenControl".into(), digest(&self.control())?),
            (
                "golden".into(),
                tree_hash(&self.private().join("baseline"))?,
            ),
        ]);
        let mut validator = |key: String, stage: Stage, cmd: &CmdSpec| -> Result<()> {
            hashes.insert(key, self.validator_digest(stage, cmd, &v)?);
            Ok(())
        };
        validator(
            "test".into(),
            Stage::Test,
            cfg.execution.test.as_ref().unwrap(),
        )?;
        if !cfg.workloads.is_empty() {
            validator(
                "benchmark".into(),
                Stage::Measure,
                cfg.execution
                    .benchmark
                    .as_ref()
                    .unwrap_or(&CmdSpec::Args(vec!["hyperfine".into()])),
            )?;
        }
        for w in &cfg.workloads {
            if w.oracle == OracleV2::Custom {
                validator(
                    format!("comparator.{}", w.name),
                    Stage::Compare,
                    w.comparator.as_ref().unwrap(),
                )?;
            }
        }
        for w in &cfg.workloads {
            if w.oracle == OracleV2::Custom {
                let version = measure::verify_custom_comparator_version(&s.src(), w, |cmd| {
                    execute(self, &invoke(self, Stage::Compare, cmd, &v)?)
                })?;
                hashes.insert(format!("comparatorVersion.{}", w.name), version);
            }
        }
        if let Some([cdb, with_rsp]) = self.input_cdb()? {
            hashes.insert("inputCdb".into(), cdb);
            hashes.insert("inputCdbAndRsp".into(), with_rsp);
        }
        for (key, file) in [
            ("atlas", a.atlas.as_deref()),
            ("atlas_report", self.supplied_report(a)),
            ("metrics", a.queue.metrics.as_deref()),
        ] {
            if let Some(path) = file {
                hashes.insert(key.into(), digest(path)?);
            }
        }
        if let (None, Some(cmd)) = (&a.atlas, &cfg.cpp.index_cmd) {
            let v = self.index_vars(&s, &m.snapshot_id);
            hashes.insert(
                "index_cmd".into(),
                self.program_digest(Stage::Index, cmd, &v)?,
            );
        }
        let (s0_config, scope) = self.s0_config(a, corpus)?;
        let mut agent = vec![
            json!(a.target),
            json!(a.agent_cmd),
            json!(a.agent),
            json!(a.model),
        ];
        if !scope.is_empty() {
            agent.push(scope.into());
        }
        Ok(serde_json::to_value(RunFingerprint {
            s0_snapshot_id: baseline::s0_snapshot_id(m)?,
            baseline_json_sha256: digest(&self.private().join("baseline.json"))?,
            s0_config_sha256: s0_config,
            agent_config_sha256: (a.stage.stop().is_none())
                .then(|| sha(json!(agent).to_string().as_bytes())),
            cdb_and_rsp_sha256: tree_hash(&s.cdb())?,
            generated_inputs_sha256: tree_hash(&s.work.join("gen"))?,
            corpus_sha256: tree_hash(corpus)?,
            workload_roles: config::workload_roles(&cfg.workloads),
            validator_digests: hashes,
            coverage_sidecar_sha256: self.coverage.as_ref().map(|(_, sha)| sha.clone()),
        })?)
    }
    /// The digest of the settings that S0 depends on, and the seed scope. That picks candidates
    /// only, so it belongs to the agent settings.
    fn s0_config(
        &self,
        a: &RunArgs,
        corpus: &Path,
    ) -> Result<(String, serde_json::Map<String, Value>)> {
        let mut settings = json!([
            self.config,
            self.original_root,
            a.queue.exclude_prefix,
            a.atlas,
            a.queue.metrics,
            corpus
        ]);
        let mut scope = serde_json::Map::new();
        if let Some(rsi) = settings[0]["rsi"].as_object_mut() {
            rsi.retain(|k, v| {
                let agent = k.starts_with("seed") || k == "include_prefix";
                if agent {
                    scope.insert(k.clone(), v.take());
                }
                !agent
            });
        }
        // The configuration above has the path. Without a sidecar nothing here differs from v0.8.0.
        if let (Some((_, hash)), Some(list)) = (&self.coverage, settings.as_array_mut()) {
            list.push(json!({"coverageSidecarSha256": hash}));
        }
        Ok((sha(&serde_json::to_vec(&settings)?), scope))
    }
    /// The digests of a supplied CDB: the file, and what it maps to with its response files.
    fn input_cdb(&self) -> Result<Option<[String; 2]>> {
        let (cfg, s) = (&self.config, self.s0());
        let Some(cdb) = &cfg.cpp.compile_commands else {
            return Ok(None);
        };
        if cfg.cpp.cdb_cmd.is_some() {
            return Ok(None);
        }
        let paths = RemapPaths {
            original_root: self.original_root.clone(),
            workspace: s.src(),
            gen_dir: s.work.join("gen"),
            input: cdb.clone(),
            cdb_dir: s.cdb(),
            response_roots: cdb_remap::static_response_roots(cfg, &self.original_root, cdb),
        };
        Ok(Some([digest(cdb)?, cdb_remap::mapped_digest(cfg, &paths)?]))
    }
    /// The digest of the program of a validator, found as v0.7.0 does so that its fingerprints hold:
    /// a file in the command's folder, for a bare name too, and then on PATH.
    fn validator_digest(&self, stage: Stage, cmd: &CmdSpec, v: &Vars) -> Result<String> {
        let inv = invoke(self, stage, cmd, v)?;
        let exe = Path::new(inv.argv.first().context("empty validator")?);
        let local = inv.cwd.join(exe);
        let file = if local.is_file() {
            Some(local)
        } else if let Some(path) = self.config.execution.env.get("PATH") {
            let mut files = std::env::split_paths(path).map(|d| d.join(exe));
            files.find(|p| p.is_file())
        } else if exe.is_file() {
            Some(exe.into())
        } else {
            let suffixed = format!("{}{}", exe.display(), std::env::consts::EXE_SUFFIX);
            std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
                .flat_map(|d| [d.join(exe), d.join(&suffixed)])
                .find(|p| p.is_file())
        };
        digest(&file.with_context(|| format!("validator not found {}", exe.display()))?)
    }
    /// The digest of the program that `index_cmd` runs. A bare name is looked up on PATH only.
    fn program_digest(&self, stage: Stage, cmd: &CmdSpec, v: &Vars) -> Result<String> {
        let inv = invoke(self, stage, cmd, v)?;
        let exe = Path::new(inv.argv.first().context("empty command")?);
        let file = if exe.components().count() > 1 {
            let path = inv.cwd.join(exe);
            path.is_file()
                .then(|| path.clone())
                .or_else(|| executable(&self.config, &path))
        } else {
            executable(&self.config, exe)
        };
        digest(&file.with_context(|| format!("program not found {}", exe.display()))?)
    }
    /// The build report that belongs to --atlas.
    fn supplied_report<'a>(&'a self, a: &'a RunArgs) -> Option<&'a Path> {
        a.atlas.as_ref()?;
        (a.atlas_report.as_deref()).or(self.config.cpp.base_report.as_deref())
    }
    /// The folders of a new run and its copy of the control binary.
    fn create(&self, control: &gate::ResolvedControl) -> Result<()> {
        let p = self.private();
        fs::create_dir_all(p.join("baseline"))?;
        fs::create_dir_all(p.join("control-bin"))?;
        fs::create_dir(self.run_dir.join("work"))?;
        fs::copy(&control.bin, self.control())?;
        permissions(&self.control(), 0o555)?;
        if let Some(lib) = &control.libclang_path {
            fs::write(p.join("control-bin/libclang.path"), string(lib))?;
        }
        Ok(())
    }
    /// The stages of an interrupted S0 that need not run again, ready for the next one.
    fn resume_s0(&self, inputs: &StageInputs) -> Result<S0Progress> {
        let progress = stage_run::load_progress(self)?.context(
            "the last run ended in S0 and recorded no stages, start a new run without --resume",
        )?;
        let done = stage_run::verify_completed_stages(self, inputs, &progress)?;
        if let Some(next) = S0Stage::ALL.get(done.len()) {
            stage_run::cleanup_failed_stage_artifacts(self, *next)?;
        }
        // The finished stages are read-only again, whatever opened them since.
        let s = self.s0();
        for (stage, dir) in [
            (S0Stage::CollectS0, s.src()),
            (S0Stage::GenerateCdb, s.work.join("gen")),
        ] {
            if done.contains(&stage) {
                TreeData::read(&dir)?.seal(&dir)?;
            }
        }
        Ok(progress)
    }
    /// Runs the stages of S0 that `progress` lacks, through the last one that the options ask for.
    /// Only a run of single stages, or one resumed from it, records them: that hashes the build folder.
    fn run_s0(
        &self,
        inputs: &StageInputs,
        client: Option<&P4Client>,
        clock: &Clock,
        progress: &mut S0Progress,
        writer: Option<&ProgressWriter>,
    ) -> Result<()> {
        let a = inputs.args;
        let stop = a.stage.stop();
        let last = stop.map_or(S0Stage::MeasureBaseline, |stop| stop.last_stage());
        let record = a.resume || stop.is_some();
        let summary_file = self.private().join("baseline-summary.json");
        let mut summary = json!({"durationsMs":{}});
        if summary_file.is_file() {
            summary = load(&summary_file)?;
            let fields = summary
                .as_object_mut()
                .context("invalid baseline summary")?;
            fields.retain(|k, _| !k.starts_with("failed"));
        }
        if record {
            stage_run::save_progress(self, progress)?;
        }
        let pending =
            |stage: &S0Stage| *stage <= last && !progress.completed_stages.contains(stage);
        let stages: Vec<_> = S0Stage::ALL.into_iter().filter(pending).collect();
        let mut supplied = None;
        if stages.contains(&S0Stage::Index) {
            supplied = a.atlas.as_deref().map(load_atlas).transpose()?;
        }
        for stage in stages {
            let start = Instant::now();
            let name = json!(stage);
            let name = name.as_str().unwrap();
            if let Some(p) = writer {
                p.s0_stage_start(name);
            }
            let result =
                self.s0_stage(stage, inputs, client, &mut supplied, &mut summary, progress);
            let mut ms = start.elapsed().as_millis() as u64;
            if stage == S0Stage::Index && summary["indexSkipped"] == true {
                ms = 0;
            }
            summary["durationsMs"][name] = json!(ms);
            let failure = result.as_ref().err().map(|e| format!("{e:#}"));
            if let Some(detail) = &failure {
                summary["failedPhase"] = json!(name);
                summary["failedDetail"] = json!(detail);
            }
            if let Some(p) = writer {
                p.s0_stage_done(name, ms, failure.as_deref());
            }
            save(&summary_file, &summary)?;
            if record {
                if stage == S0Stage::Tests {
                    progress.record_test_added_build_files(self)?;
                }
                if result.is_ok() {
                    let digests = stage_run::stage_digests(self, inputs, stage)?;
                    progress.complete(stage, digests, ms);
                }
                progress.elapsed_seconds = clock.elapsed();
                stage_run::save_progress(self, progress)?;
            }
            result?;
        }
        Ok(())
    }
    fn s0_stage(
        &self,
        stage: S0Stage,
        inputs: &StageInputs,
        client: Option<&P4Client>,
        supplied: &mut Option<atlas_model::Atlas>,
        summary: &mut Value,
        progress: &mut S0Progress,
    ) -> Result<()> {
        let (s, p) = (self.s0(), self.private());
        match stage {
            S0Stage::CollectS0 => {
                let m = baseline::collect(&self.config, client, &s.src())?;
                save(&p.join("baseline.json"), &m)?;
                TreeData::read(&s.src())?.seal(&s.src())?;
                s.init()
            }
            S0Stage::GenerateCdb => self.generate(&s).map(drop),
            S0Stage::Index => {
                let m = load(&p.join("baseline.json"))?;
                let (base, cov) = self.index_s0(inputs.args, &m, supplied.take(), summary)?;
                save(&s.work.join("base.json"), &base)?;
                save(&s.work.join("coverage.json"), &cov)
            }
            S0Stage::Build => self.build(&s),
            S0Stage::Tests => {
                let (code, outcome) = self.tests(&s)?;
                progress.test_exit_code = code;
                summary["testExitCode"] = json!(code);
                summary["tests"] = match &outcome {
                    TestOutcome::Completed(t) => {
                        use test_runner::TestStatus::{Fail, Pass};
                        let count = |status| t.tests.iter().filter(|t| t.status == status).count();
                        json!({"outcome":"completed","pass":count(Pass),"fail":count(Fail)})
                    }
                    TestOutcome::RunnerError(e) => json!({"outcome":"runnerError","reason":e}),
                };
                let tests = completed(outcome)?;
                save(&s.work.join("tests.json"), &tests)?;
                save(&p.join("baseline/tests.json"), &tests)
            }
            S0Stage::MeasureBaseline => {
                let bench = Bench {
                    clock: None,
                    fs: self,
                    slot: &s,
                    before: s.bin(),
                    corpus: inputs.corpus,
                    wall_only: Cell::default(),
                };
                summary["workloads"] = json!(bench.measure_baseline()?);
                Ok(())
            }
        }
    }
    /// Makes a measured S0 the current snapshot. current.json comes last: without it, a resumed run
    /// does all of this again.
    fn finish_s0(&self, inputs: &StageInputs, clock: &Clock) -> Result<()> {
        let (s, p, a) = (self.s0(), self.private(), inputs.args);
        let m: Manifest = load(&p.join("baseline.json"))?;
        let meta = s.work.join("meta.json");
        save(
            &meta,
            &json!({"snapshotId":m.snapshot_id,"tuple":tuple(&s.work)?}),
        )?;
        save(
            &p.join("run_fingerprint.json"),
            &self.fingerprint(a, &m, inputs.control, inputs.corpus)?,
        )?;
        let budget = match a.stage.stop() {
            Some(stop) => clock.budget(stop),
            None => json!({"elapsedSeconds":clock.elapsed()}),
        };
        save(&p.join("budget.json"), &budget)?;
        if !self.log_rows()?.iter().any(|r| r["outcome"] == "baseline") {
            self.append(&json!({"ts":utc_now(),"run":self.id(),"outcome":"baseline",
                "snapshotId":m.snapshot_id,"elapsedSeconds":clock.elapsed()}))?;
        }
        save(
            &p.join("current.json"),
            &Current {
                snapshot_id: m.snapshot_id,
                parent_id: None,
                chain: vec!["s0".into()],
                meta_sha256: digest(&meta)?,
            },
        )
    }
    fn log_rows(&self) -> Result<Vec<Value>> {
        match fs::read_to_string(self.private().join("log.jsonl")) {
            Ok(text) => Ok(report::rows(&text)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
            Err(e) => Err(e.into()),
        }
    }
    /// The new snapshot and its log row.
    // The chain is durable before appending the ledger. Resume can replay the last record.
    pub fn promote(
        &self,
        parent: &Current,
        s: &Slot,
        id: &CandidateIdentity,
    ) -> Result<(Current, Value)> {
        let mut chain = parent.chain.clone();
        let name = format!("s{}", chain.len());
        let dir = self.private().join("snapshots").join(&name);
        chain.push(name);
        let tmp = dir.with_extension("tmp");
        fs::create_dir(&tmp)?;
        let mut cdb = TreeData::read(&s.cdb())?;
        let mut hash = Sha256::new();
        for data in cdb.files.values() {
            hash.update(data);
        }
        ensure!(
            hex(&hash.finalize()) == id.cdb_sha256,
            "CDB changed after validation"
        );
        let replacements = [
            (s.src(), dir.join("src")),
            (s.work.join("gen"), dir.join("gen")),
            (s.work.join("build"), dir.join("build")),
            (s.cdb(), dir.join("cdb")),
        ];
        for (name, data) in &mut cdb.files {
            let mut text = String::from_utf8(std::mem::take(data))?;
            let escape = |p: &Path| {
                if name.ends_with(".json") {
                    string(p).replace('\\', "\\\\")
                } else {
                    string(p)
                }
            };
            for (old, new) in &replacements {
                let (from, to) = (escape(old), escape(new));
                let mapped = text.replace(&from, &to);
                ensure!(
                    mapped.replace(&to, &from) == text,
                    "non-reproducible CDB {name}"
                );
                text = mapped;
            }
            ensure!(
                !text.contains(&string(&s.work))
                    && !text.contains(&escape(&s.work))
                    && !text.contains(&string(&s.host))
                    && !text.contains(&escape(&s.host)),
                "transient path in CDB {name}"
            );
            *data = text.into_bytes();
        }
        cdb.write(&tmp.join("cdb"), |_| false)?;
        for (from, key) in [
            (s.src(), "src"),
            (s.work.join("gen"), "gen"),
            (s.bin(), "release-bin"),
        ] {
            // Moving a directory across parents updates its .. entry on Unix.
            let directory = from.is_dir();
            if directory {
                permissions(&from, 0o755)?;
            }
            fs::rename(from, tmp.join(key))?;
            if directory {
                permissions(&tmp.join(key), 0o555)?;
            }
        }
        for key in ["base.json", "coverage.json", "tests.json"] {
            fs::copy(s.attempt().join(key), tmp.join(key))?;
        }
        let hashes = tuple(&tmp)?;
        ensure!(
            hashes["source"] == id.source_sha256
                && hashes["gen"] == id.gen_sha256
                && hashes["binary"] == id.binary_sha256
                && id.parent_snapshot_id == parent.snapshot_id,
            "candidate changed"
        );
        let mut row: Value = load(&s.attempt().join("row.json"))?;
        row["outcome"] = json!("commit");
        let meta = tmp.join("meta.json");
        save(
            &meta,
            &json!({"snapshotId":id.candidate_id,"identity":id,"tuple":hashes,"parentMeta":parent.meta_sha256,"record":row}),
        )?;
        let current = Current {
            snapshot_id: id.candidate_id.clone(),
            parent_id: Some(parent.snapshot_id.clone()),
            chain,
            meta_sha256: digest(&meta)?,
        };
        fs::rename(tmp, dir)?;
        save(&self.private().join("current.json"), &current)?;
        self.append(&row)?;
        Ok((current, row))
    }
    fn resume(&self, fingerprint: &Value, transition: bool) -> Result<Current> {
        let p = self.private();
        let mut saved: Value = load(&p.join("run_fingerprint.json"))?;
        if transition && saved.get("agentConfigSha256") == Some(&Value::Null) {
            saved["agentConfigSha256"] = fingerprint["agentConfigSha256"].clone();
        }
        ensure!(saved == *fingerprint, "run fingerprint mismatch");
        let current: Current = load(&p.join("current.json"))?;
        let dir = p.join("snapshots");
        let mut expected = current.meta_sha256.clone();
        let mut id = current.snapshot_id.clone();
        let mut record = Value::Null;
        ensure!(!current.chain.is_empty(), "empty chain");
        for (i, n) in current.chain.iter().enumerate().rev() {
            ensure!(n == &format!("s{i}"), "broken chain");
            let meta = dir.join(n).join("meta.json");
            ensure!(digest(&meta)? == expected, "meta hash mismatch {n}");
            let v: Value = load(&meta)?;
            ensure!(
                v["snapshotId"] == id && v["tuple"] == tuple(&dir.join(n))?,
                "snapshot mismatch {n}"
            );
            if i + 1 == current.chain.len() {
                record = v["record"].clone();
                ensure!(
                    record["parentId"] == json!(current.parent_id),
                    "invalid current parent"
                );
            }
            if i > 0 {
                expected = serde_json::from_value(v["parentMeta"].clone())?;
                id = serde_json::from_value(v["identity"]["parentSnapshotId"].clone())?;
            }
        }
        ensure!(fingerprint["s0SnapshotId"] == id, "different S0");
        let log = match fs::read_to_string(p.join("log.jsonl")) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e.into()),
        };
        if !record.is_null()
            && !report::rows(&log)
                .iter()
                .any(|r| r["outcome"] == "commit" && r["snapshotId"] == current.snapshot_id)
        {
            if !log.ends_with('\n') {
                fs::OpenOptions::new()
                    .append(true)
                    .open(p.join("log.jsonl"))?
                    .write_all(b"\n")?;
            }
            self.append(&record)?;
        }
        for e in fs::read_dir(dir)? {
            let e = e?;
            let n = string(Path::new(&e.file_name()));
            if !current.chain.contains(&n)
                && n.trim_end_matches(".tmp")
                    .strip_prefix('s')
                    .is_some_and(|s| s.parse::<usize>().is_ok())
            {
                remove_tree(&e.path())?;
            }
        }
        Ok(current)
    }
}

/// What a run learns from earlier ones, and what it leaves for later ones.
pub(crate) struct Learning {
    pub memory: MemoryView,
    /// How many entries of earlier runs the snapshot has.
    loaded: usize,
    roles: BTreeMap<String, String>,
    file: Option<PathBuf>,
}
impl Learning {
    /// The snapshot in `dir`, which a new run takes of the memory `file`.
    pub(crate) fn open<W: config::WorkloadSpec>(
        dir: &Path,
        policy: MemoryPolicy,
        file: PathBuf,
        resume: bool,
        workloads: &[W],
    ) -> Result<Self> {
        let snapshot =
            MemorySnapshot::open(&dir.join(memory::SNAPSHOT_FILE), policy, &file, resume)?;
        let roles = config::workload_roles(workloads);
        let memory = MemoryView::new(&snapshot, &roles);
        let loaded = snapshot.entries.len();
        let file = memory.policy.enabled.then_some(file);
        Ok(Self {
            memory,
            loaded,
            roles,
            file,
        })
    }
    /// The role of each workload, by name.
    pub(crate) fn roles(&self) -> &BTreeMap<String, String> {
        &self.roles
    }
    /// What the report says of the memory after a run that logged `rows`.
    fn summary(&self, rows: &[Value]) -> Value {
        let MemoryPolicy {
            enabled,
            retry_memory,
        } = self.memory.policy;
        let written = if enabled { self.entries(rows).len() } else { 0 };
        let ids = self.memory.by_candidate.keys();
        let demoted: Vec<_> = ids.filter(|id| self.memory.is_demoted(id)).collect();
        json!({"enabled": enabled, "retryMemory": retry_memory, "loadedEntries": self.loaded,
            "writtenEntries": written, "demotedCandidates": demoted})
    }
    /// Adds the finished arms among the log's rows to the memory, which takes each of them once.
    pub(crate) fn remember(&self, rows: &[Value]) -> Result<()> {
        if let Some(file) = &self.file {
            memory::append(file, &self.entries(rows))?;
        }
        Ok(())
    }
    /// Adds rows that this process has just logged, without reading the memory again.
    pub(crate) fn remember_new(&self, rows: &[Value]) -> Result<()> {
        if let Some(file) = &self.file {
            memory::append_new(file, &self.entries(rows))?;
        }
        Ok(())
    }
    fn entries(&self, rows: &[Value]) -> Vec<MemoryEntry> {
        let entry = |r| MemoryEntry::from_row(r, &self.roles);
        rows.iter().filter_map(entry).collect()
    }
    pub(crate) fn lessons(&self, candidate: &str) -> &[String] {
        let hint = self.memory.hint_for(candidate);
        hint.map_or(&[], |h| &h.lessons)
    }
}

struct Round<'a> {
    fs: &'a FsWorkspace,
    learning: &'a Learning,
    args: &'a RunArgs,
    manifest: &'a Manifest,
    parent: &'a Current,
    corpus: &'a Path,
    clock: &'a Clock,
    round: u32,
    progress: Option<&'a ProgressWriter>,
}
/// Tells `progress` of what `candidate` did in `round` and the slot `s`.
fn tell(
    progress: Option<&ProgressWriter>,
    round: u32,
    s: &Slot,
    candidate: &str,
    event: impl FnOnce(&ProgressWriter, &Attempt),
) {
    if let Some(progress) = progress {
        let attempt = Attempt {
            round,
            attempt: s.attempt,
            slot: &s.name(),
            candidate,
        };
        event(progress, &attempt);
    }
}
struct Pass {
    slot: Slot,
    identity: CandidateIdentity,
    patch: Vec<u8>,
    candidate: Candidate,
    score: f64,
    agent_log: Option<String>,
}
impl Round<'_> {
    /// What the run has tried so far, for the prompt of `c`: its own failures, then the rest.
    /// The edits of the failure in `carried` are in the slot.
    fn history(&self, c: &Candidate, carried: Option<&CarryOver>) -> Result<String> {
        let (fs, roles) = (self.fs, &self.learning.roles);
        let rows = fs.log_rows()?;
        let retry = match carried {
            Some(carry) => {
                ledger::v2_cumulative_retry_feedback(carry, &rows, roles, fs.id(), &c.id)
            }
            None => ledger::v2_retry_feedback(&rows, roles, fs.id(), &c.id),
        };
        let mut rows = ledger::project_v2_rows_for_learning(&rows, roles);
        rows.retain(|r| r["outcome"] != "reject" || ledger::candidate_id(r) != Some(&c.id));
        // The section reads the columns of a version 1 log.
        for row in &mut rows {
            let of = row["candidate"].take();
            for (key, from) in [
                ("candidate", "id"),
                ("file", "file"),
                ("members", "members"),
            ] {
                row[key] = of[from].clone();
            }
            if row["outcome"] == "reject" {
                row["outcome"] = json!("fail");
                let verifying = !row["identity"].is_null();
                row["stage"] = json!(if verifying { "verify" } else { "prepare" });
            }
            if let stats @ Value::Object(_) = &row["stats"] {
                row["diffStat"] = json!(format!("+{} -{}", stats["added"], stats["deleted"]));
            }
        }
        let ids: Vec<&str> = std::iter::once(&c.id)
            .chain(&c.members)
            .map(String::as_str)
            .collect();
        let others = ledger::prompt_section_for_cluster(&rows, fs.id(), &ids, &[&c.file]);
        Ok(format!("{}\n{others}", retry.trim_start())
            .trim_start()
            .into())
    }
    /// Under the run folder, where no sandbox stage can change it.
    fn agent_log(&self, s: &Slot) -> String {
        format!("reports/{}/attempt-{}/agent.log", s.name(), s.attempt)
    }
    fn agent(&self, s: &Slot, c: &Candidate, carried: Option<&CarryOver>) -> Result<()> {
        let cfg = &self.fs.config;
        let src = s.work.join("src");
        let parent = self.fs.snapshot(self.parent);
        let base = load_atlas(&parent.join("base.json"))?;
        let profile = |round: u32| {
            let mut queue = self.args.queue.clone();
            let file = self.fs.private().join(format!("metrics-{round}.json"));
            let measured = file.is_file();
            if measured {
                queue.metrics = Some(file);
            }
            anyhow::Ok((queue.sidecar()?, measured))
        };
        let (sidecar, measured) = profile(self.round)?;
        let previous = match self.round.checked_sub(1) {
            Some(round) if measured => profile(round)?,
            _ => (None, false),
        };
        let root = parent.join("src").join(&cfg.workspace.source_subdir);
        let mut briefed = c.clone();
        let briefs = std::slice::from_mut(&mut briefed);
        let coverage = self.fs.coverage.as_ref().map(|(sidecar, _)| sidecar);
        triage::attach_briefs_with_coverage(
            &base,
            briefs,
            sidecar.as_ref(),
            Some(&root),
            coverage,
        )?;
        let pack = context::pack_with_memory_with_coverage(
            &base,
            &root,
            &briefed,
            sidecar.as_ref(),
            previous.0.as_ref().filter(|_| previous.1),
            &self.history(c, carried)?,
            self.learning.lessons(&c.id),
            coverage,
        )?;
        let mut prompt = format!(
            "Optimize {:?} in {} {}:{} (analysis root {}). Preserve behavior, calls and tests. Edit existing writable files only. Arm {}.\n{}",
            cfg.rsi.objective,
            c.id,
            c.file,
            c.line,
            cfg.workspace.source_subdir.display(),
            s.name(),
            pack.map(|p| p.text).unwrap_or_default()
        );
        let host = s.attempt();
        let inside = if cfg.execution.sandbox == Sandbox::Bwrap {
            Path::new("/atlas")
        } else {
            &host
        };
        let bin = inside.join("bin/repo-atlas");
        if agent::has_mcp(self.args.agent) {
            prompt.push_str(agent::MCP_GUIDE);
            if inside == host {
                fs::create_dir(host.join("bin"))?;
                fs::copy(self.fs.control(), &bin)?;
                fs::copy(parent.join("base.json"), host.join("base.json"))?;
            }
        }
        let (cmd, stdin) = agent::command_paths_for_sandbox(
            self.args,
            inside,
            &src,
            Some(&bin),
            &host,
            cfg.execution.sandbox == Sandbox::Bwrap,
        )?;
        #[cfg(unix)]
        let argv = vec!["sh".into(), "-c".into(), cmd];
        #[cfg(windows)]
        let argv = vec!["cmd".into(), "/S".into(), "/C".into(), cmd];
        let mut vars = s.vars();
        vars.insert("workspace", src.clone());
        let mut inv = invoke(self.fs, Stage::Agent, &CmdSpec::Args(argv), &vars)?;
        inv.cwd = src.clone();
        let prompt_file = host.join("prompt.md");
        fs::write(&prompt_file, &prompt)?;
        if stdin {
            inv.stdin = prompt.into_bytes();
        } else {
            let tmp = s.work.join("tmp");
            let target = tmp.join("prompt.md");
            *inv.argv.last_mut().unwrap() = inv
                .argv
                .last()
                .unwrap()
                .replace(&string(&inside.join("prompt.md")), &string(&target))
                .replace(&string(inside), &string(&tmp));
            fs::copy(prompt_file, target)?;
        }
        if agent::has_mcp(self.args.agent) {
            let config = host.join("mcp-config.json");
            if !config.exists() {
                save(
                    &config,
                    &json!({"mcpServers":{"repo_atlas":{"command":bin,"args":["mcp",inside.join("base.json")]}}}),
                )?;
            }
            for (from, to) in [
                (self.fs.control(), bin),
                (parent.join("base.json"), inside.join("base.json")),
                (config, inside.join("mcp-config.json")),
            ] {
                bind(&mut inv, &from, &to, false);
            }
        }
        let allowed = baseline::editable_baseline_files(cfg, self.manifest)?;
        let ws = &cfg.workspace;
        let mut protected = Vec::new();
        for name in ws
            .external_inputs
            .iter()
            .chain(&ws.static_generated_inputs)
            .map(PathBuf::from)
            .chain(
                self.manifest
                    .effective_readonly
                    .iter()
                    .map(|p| ws.source_subdir.join(p)),
            )
            .chain(
                self.manifest
                    .files
                    .iter()
                    .filter(|f| !allowed.contains_key(f.workspace_rel.as_str()))
                    .map(|f| PathBuf::from(&f.workspace_rel)),
            )
        {
            let path = src.join(name);
            if path.starts_with(&src) && path.symlink_metadata().is_ok_and(|m| !m.is_symlink()) {
                protected.push(path);
            }
        }
        protected.sort();
        let mut last = None;
        for p in protected {
            if last.as_ref().is_none_or(|q: &PathBuf| !p.starts_with(q)) {
                bind(&mut inv, &p, &p, false);
                last = Some(p);
            }
        }
        let out = sandbox::run_with_context(&cfg.execution, &self.fs.protected(), &inv)?;
        let log = self.fs.run_dir.join(self.agent_log(s));
        fs::create_dir_all(log.parent().unwrap())?;
        let parts: [&[u8]; 4] = [
            b"== stdout ==\n",
            &out.stdout,
            b"\n== stderr ==\n",
            &out.stderr,
        ];
        fs::write(log, parts.concat())?;
        check_exit(&inv.stage, &out)
    }
    fn prepare(
        &self,
        s: &Slot,
        c: &Candidate,
        patch: Option<&[u8]>,
        carried: Option<&CarryOver>,
        discarded: &mut Vec<String>,
    ) -> Result<(FrozenSource, CandidateIdentity)> {
        s.init()?;
        if let Some(diff) = patch {
            let src = s.work.join("src");
            let tree = TreeData::read(&src)?;
            for (file, bytes) in patch::apply_patch(&tree.files, diff)? {
                if tree.files[&file] != bytes {
                    fs::write(src.join(file), bytes)?;
                }
            }
        } else {
            self.stage(s, c, "agent");
            self.agent(s, c, carried)?;
        }
        let is_macro = !c.members.is_empty();
        let frozen = (self.fs).freeze(self.parent, s, self.manifest, is_macro, discarded)?;
        self.clock.check(self.fs)?;
        let cdb = self.fs.generate(s)?;
        let generated = tree_hash(&s.work.join("gen"))?;
        self.clock.check(self.fs)?;
        self.stage(s, c, "build");
        self.fs.build(s)?;
        let id = CandidateIdentity::compute(
            &self.parent.snapshot_id,
            &frozen.source_sha256,
            &generated,
            &cdb,
            &digest(&s.bin())?,
        );
        Ok((frozen, id))
    }
    fn stage(&self, s: &Slot, c: &Candidate, name: &str) {
        let event = |p: &ProgressWriter, a: &Attempt| p.attempt_stage(a, name);
        tell(self.progress, self.round, s, &c.id, event);
    }
    /// `missed` gets the training measurements of a change that only they reject: the next attempt
    /// may go on from it.
    fn verify(
        &self,
        s: &Slot,
        c: &Candidate,
        (frozen, id): (&FrozenSource, &CandidateIdentity),
        row: &mut Value,
        missed: &mut Option<Vec<WorkloadBench>>,
    ) -> Result<()> {
        let p = self.fs.snapshot(self.parent);
        let host = s.attempt();
        let bench = Bench {
            clock: Some(self.clock),
            fs: self.fs,
            slot: s,
            before: p.join("release-bin"),
            corpus: self.corpus,
            wall_only: Cell::default(),
        };
        self.stage(s, c, "benchmark");
        let measured = bench.measure(row)?;
        if measured.carry_over_eligible {
            *missed = Some(measured.train);
        }
        measured.verdict.map_err(Error::msg)?;
        self.clock.check(self.fs)?;
        self.stage(s, c, "tests");
        let tests = completed(self.fs.tests(s)?.1)?;
        test_runner::compare(
            &load(&self.fs.private().join("baseline/tests.json"))?,
            &load(&p.join("tests.json"))?,
            &tests,
        )?;
        save(&host.join("tests.json"), &tests)?;
        save(&host.join("changed-files.json"), &frozen.changed_files)?;
        self.clock.check(self.fs)?;
        self.stage(s, c, "index");
        let base = load_atlas(&p.join("base.json"))?;
        let s0 = load(&self.fs.s0().work.join("coverage.json"))?;
        let parent = load(&p.join("coverage.json"))?;
        let check =
            |cov: &Coverage| cdb_remap::check_coverage_v2(&s0, &parent, cov, &frozen.changed_files);
        let (delta, mut cov) = self.fs.index(s, &id.candidate_id, Some(&p), false, false)?;
        let mut head = match check(&cov) {
            Ok(()) => cpp::apply_update(&base, &crate::read(&delta)?, &cov).map_err(Error::msg)?,
            // The same sources fail the same way in a full index.
            Err(e @ CoverageError::Regression(_)) => return Err(e.into()),
            Err(e) => {
                ensure!(
                    self.fs.config.cpp.allow_full_reindex,
                    "incomplete update coverage (cpp.allow_full_reindex = false): {e}"
                );
                let cache_errors = self.fs.config.cpp.cache_errors;
                let full = (self.fs).index(s, &id.candidate_id, None, false, cache_errors)?;
                cov = full.1;
                check(&cov)?;
                load_atlas(&full.0)?
            }
        };
        head.snapshot = Some(atlas_model::schema::SnapshotMeta {
            id: id.candidate_id.clone(),
            label: Some(format!("s{}", self.parent.chain.len())),
            tool_version: None,
        });
        row["graphCheck"] = json!("verified");
        gate::graph_gate(&base, &head, true).map_err(Error::msg)?;
        row["graphPreserved"] = json!(true);
        if let Some(limits) = &self.fs.config.gate.complexity {
            gate::complexity_gate(&base, &head, limits).map_err(Error::msg)?;
        }
        save(&host.join("base.json"), &head)?;
        save(&host.join("coverage.json"), &cov)
    }
    // Build in parallel, then measure one pair at a time to avoid competing benchmarks.
    // `reapply` puts an earlier pass on the current parent instead of calling the agent.
    // Each job has its arm of the group. One with a carry-over starts from what its last attempt
    // left. Returned with the passes: what this attempt leaves for the next one.
    fn batch(
        &self,
        jobs: &[(usize, Candidate)],
        attempt: u32,
        reapply: Option<&Pass>,
        carried: &[Option<CarryOver>],
    ) -> Result<(Vec<Pass>, Vec<CarryOver>)> {
        let patch = reapply.map(|p| p.patch.as_slice());
        let mut slots = Vec::new();
        let seq = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let roles = &self.learning.roles;
        let done = |s: &Slot, c: &Candidate, row: &Value| {
            let event = |p: &ProgressWriter, a: &Attempt| p.attempt_done(a, row, roles);
            tell(self.progress, self.round, s, &c.id, event);
        };
        let carry = |i: usize| carried.get(i).and_then(Option::as_ref);
        for (i, (arm, c)) in jobs.iter().enumerate() {
            let id = format!("slot-{arm}-{seq}");
            let s = match carry(i) {
                Some(last) => (self.fs).prepare_candidate_from(&last.frozen_src, &id, attempt)?,
                None => self.fs.prepare_candidate(self.parent, &id, attempt)?,
            };
            let start = |p: &ProgressWriter, a: &Attempt| p.attempt_start(a);
            tell(self.progress, self.round, &s, &c.id, start);
            slots.push(s);
        }
        disjoint(&slots)?;
        let mut passes = Vec::new();
        let mut rejected = Vec::new();
        let mut kept = Vec::new();
        std::thread::scope(|scope| -> Result<()> {
            let threads = slots
                .into_iter()
                .zip(jobs)
                .enumerate()
                .map(|(i, (s, (arm, c)))| {
                    scope.spawn(move || {
                        let start = Instant::now();
                        let mut discarded = vec![];
                        let result = self.prepare(&s, c, patch, carry(i), &mut discarded);
                        (s, *arm, c, discarded, result, start.elapsed())
                    })
                })
                .collect::<Vec<_>>();
            for thread in threads {
                let (mut s, arm_index, c, discarded, prepared, preparing) = thread
                    .join()
                    .map_err(|_| Error::msg("beam worker panicked"))?;
                let mut row = json!({
                    "run":self.fs.id(),"round":self.round,"attempt":attempt,"candidate":c,
                    "parentId":self.parent.snapshot_id,"graphCheck":"unverified",
                    "graphPreserved":false,"stack":patch.is_some(),"slot":s.name()
                });
                let log = self.agent_log(&s);
                let agent_log = match reapply {
                    Some(pass) => pass.agent_log.clone(),
                    None => self.fs.run_dir.join(&log).is_file().then_some(log),
                };
                if let Some(log) = &agent_log {
                    row["agentLog"] = json!(log);
                }
                if !discarded.is_empty() {
                    row["discardedFiles"] = json!(discarded);
                }
                let verifying = Instant::now();
                let (mut missed, mut diff_stat) = (None, String::new());
                let result = prepared.and_then(|(f, id)| {
                    row["identity"] = json!(id);
                    row["snapshotId"] = json!(id.candidate_id);
                    row["changedFiles"] = json!(f.changed_files);
                    row["stats"] = json!(f.stats);
                    diff_stat = retry::format_patch_stats(&f.stats);
                    self.verify(&s, c, (&f, &id), &mut row, &mut missed)?;
                    Ok((f, id))
                });
                row["ts"] = json!(utc_now());
                row["elapsedSeconds"] = json!((preparing + verifying.elapsed()).as_secs_f64());
                match result {
                    Ok((f, id)) => {
                        let cfg = &self.fs.config;
                        let score = crate::beam::score_workloads_weighted_objectives(
                            &row["workloads"],
                            cfg.rsi.objective,
                            Some(&config::workload_weights(&cfg.workloads)),
                            Some(&config::workload_objectives(&cfg.workloads)),
                        );
                        row["outcome"] = json!("pass");
                        done(&s, c, &row);
                        save(&s.attempt().join("row.json"), &row)?;
                        passes.push(Pass {
                            slot: s,
                            identity: id,
                            patch: f.unified_diff,
                            candidate: c.clone(),
                            score,
                            agent_log,
                        });
                    }
                    Err(e) => {
                        let reason = format!("{e:#}");
                        let holdouts = row["holdouts"].to_string();
                        s.tainted |= [&reason, &holdouts].iter().any(|t| t.contains("timed out"));
                        row["tainted"] = json!(s.tainted);
                        row["outcome"] = json!("reject");
                        row["reason"] = json!(reason);
                        self.fs.append(&row)?;
                        done(&s, c, &row);
                        rejected.push(row);
                        if let Some(workloads) = missed.filter(|_| !s.tainted && reapply.is_none())
                        {
                            kept.push(CarryOver {
                                parent_id: self.parent.snapshot_id.clone(),
                                round: self.round,
                                candidate_id: c.id.clone(),
                                arm_index,
                                attempt,
                                frozen_src: s.src(),
                                diff_stat,
                                workloads,
                            });
                        }
                    }
                }
                self.clock.save(self.fs, self.round)?;
            }
            Ok(())
        })?;
        passes.sort_by(|a, b| b.score.total_cmp(&a.score));
        self.learning.remember_new(&rejected)?;
        Ok((passes, kept))
    }
}
/// The arms of a group that `attempt` has still to try, each with its candidate. One candidate alone
/// has all `beam_width` arms, else an arm is the place in the whole group: a resumed run tries fewer
/// of them, and the next attempt finds its edits by the arm.
fn pending_arms(
    group: &[Candidate],
    beam_width: usize,
    rows: &[Value],
    round: u32,
    attempt: u32,
) -> Vec<(usize, Candidate)> {
    let tournament = group.len() == 1;
    let width = if tournament { beam_width } else { group.len() };
    let tried = |arm: usize, c: &Candidate| {
        // Only the arms of a tournament share a candidate. A reapplied pass has another's slot.
        let same_arm = |v: &Value| !tournament || slot_arm(v).is_none_or(|a| a == arm);
        rows.iter().any(|v| {
            v["round"] == round
                && v["candidate"]["id"] == c.id
                && (v["outcome"] == "commit" || v["attempt"] == attempt && same_arm(v))
        })
    };
    let arms = group.iter().cycle().take(width).enumerate();
    arms.filter(|(arm, c)| !tried(*arm, c))
        .map(|(arm, c)| (arm, c.clone()))
        .collect()
}
/// The arm in the name of a log row's slot, `slot-<arm>-<time>`.
fn slot_arm(row: &Value) -> Option<usize> {
    let name = row["slot"].as_str()?.strip_prefix("slot-")?;
    name.split('-').next()?.parse().ok()
}
fn disjoint(slots: &[Slot]) -> Result<()> {
    let mut paths = Vec::new();
    for s in slots {
        for dir in [
            "src",
            "frozen-src",
            "gen",
            "frozen-bin",
            "build",
            "tmp",
            "reports",
        ]
        .map(|k| s.work.join(k))
        .into_iter()
        .chain([s.cdb(), s.host.join("atlas-cache")])
        {
            let p = config::normalized(&dir)?;
            ensure!(
                paths
                    .iter()
                    .all(|q: &PathBuf| !q.starts_with(&p) && !p.starts_with(q)),
                "slot overlap {}",
                p.display()
            );
            paths.push(p);
        }
    }
    Ok(())
}

impl FsWorkspace {
    /// The root options of ingest-profile: the profile's own roots, else the seeds that candidates
    /// are reached from. A control binary from before v0.8.0 would refuse a profile without call
    /// stacks for a seed, so it gets none. `map` gives the parent's ids, whose atlas is profiled.
    fn profile_roots(&self, map: Option<&adopt::ParentMap>) -> Result<Vec<String>> {
        let (explicit, rsi) = (self.config.profile.effective_roots(), &self.config.rsi);
        let control = self.control();
        gate::check_multi_root(&control, &explicit)?;
        let callees = !matches!(rsi.seed_direction, Some(d) if d != triage::SeedDirection::Callees);
        let (flag, roots) = if !explicit.is_empty() {
            ("--root", explicit.as_slice())
        } else if callees
            && !rsi.seed.is_empty()
            && gate::Gate::control_bin_supports_multi_root(&control)?
        {
            ("--root-if-stacks", rsi.seed.as_slice())
        } else {
            return Ok(vec![]);
        };
        let id = |r| map.map_or(r, |m| m.to_parent(r)).to_owned();
        let args = roots.iter().flat_map(|r| [flag.to_owned(), id(r)]);
        Ok(args.collect())
    }
    fn queue(
        &self,
        learning: &Learning,
        a: &RunArgs,
        m: &Manifest,
        parent: &Current,
        corpus: &Path,
        round: u32,
    ) -> Result<Vec<Candidate>> {
        let p = self.snapshot(parent);
        let atlas = load_atlas(&p.join("base.json"))?;
        let allowed = baseline::editable_baseline_files(&self.config, m)?;
        let files = allowed
            .values()
            .copied()
            .collect::<std::collections::HashSet<_>>();
        let mut queue = a.queue.clone();
        // Use triage's component-aware exclusions for both manifest and indexed paths.
        // The legacy readonly filter would also exclude math.cpp for a locked math.c.
        let paths = m
            .files
            .iter()
            .filter_map(|f| f.analysis_rel.as_deref())
            .chain(atlas.base.functions.iter().map(|f| f.file.as_str()));
        let excluded = paths
            .filter(|file| !files.contains(file))
            .collect::<std::collections::BTreeSet<_>>();
        queue
            .exclude_prefix
            .extend(excluded.into_iter().map(str::to_owned));
        let supplied = self.s0().work.join(TRIAGE_ATLAS);
        let supplied = (supplied.is_file().then(|| load_atlas(&supplied))).transpose()?;
        let map = (supplied.as_ref()).map(|s| adopt::ParentMap::new(s, &atlas));
        let profile = &self.config.profile;
        let mut roots = vec![];
        if !(profile.cpu_cmd.is_empty() && profile.mem_cmd.is_empty()) {
            roots = self.profile_roots(map.as_ref())?;
        }
        let mut merge = false;
        let out = self.private().join(format!("metrics-{round}.json"));
        for (label, cmds) in [("cpu", &profile.cpu_cmd), ("mem", &profile.mem_cmd)] {
            if cmds.is_empty() {
                continue;
            }
            let s = self.slot(
                &format!(
                    "profile-{round}-{label}-{}",
                    SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
                ),
                1,
            )?;
            s.init()?;
            let mut v = s.vars();
            v.extend([
                ("workspace", p.join("src")),
                ("gen_dir", p.join("gen")),
                ("cdb", p.join("cdb")),
                ("bin", p.join("release-bin")),
                ("profile_bin", p.join("release-bin")),
                ("corpus", corpus.into()),
            ]);
            let mut ingest = self.control_cmd();
            ingest.arg("ingest-profile").arg(p.join("base.json"));
            for (i, cmd) in cmds.iter().enumerate() {
                let raw = s.reports().join(format!("profile-{i}.json"));
                v.insert("out", raw.clone());
                v.insert("profile_out", raw.clone());
                let ran = execute(self, &invoke(self, Stage::Profile, cmd, &v)?)?;
                check_file("invalid profile", &raw, &ran)?;
                ingest.arg("--input").arg(raw);
            }
            for prefix in &profile.strip_prefix {
                ingest.arg("--strip-prefix").arg(render(prefix, &v));
            }
            ingest
                .arg("--strip-prefix")
                .arg(p.join("src").join(&self.config.workspace.source_subdir));
            ingest.args(&roots);
            if merge {
                ingest.arg("--merge").arg(&out);
            }
            gate::run(ingest.arg("--out").arg(&out)).map_err(Error::msg)?;
            merge = true;
            queue.metrics = Some(out.clone());
            // Check before the next channel merges: DHAT input also fills an empty CPU profile.
            let sidecar = queue.sidecar()?.context("missing profile metrics")?;
            let mapped = if label == "cpu" {
                !sidecar.profile.is_empty()
            } else {
                !sidecar.memory.is_empty()
            };
            ensure!(
                mapped,
                "{label} profile maps to no atlas function, check profile.{label}_cmd, strip_prefix and root"
            );
        }
        let r = &self.config.rsi;
        // A target is a function of the parent.
        let chosen = map.as_ref().filter(|_| a.target.is_none());
        let seed = |s: &String| match (chosen, &map) {
            (Some(map), _) => map.to_triage(s).to_owned(),
            (None, Some(map)) => map.to_parent(s).to_owned(),
            (None, None) => s.clone(),
        };
        let seeds: Vec<_> = r.seed.iter().map(seed).collect();
        let mut sidecar = queue.sidecar()?;
        if let Some(map) = chosen {
            sidecar = sidecar.map(|s| map.metrics(s));
        }
        let mut coverage = self.coverage.as_ref().map(|(sidecar, _)| sidecar.clone());
        if let Some(map) = chosen {
            coverage = coverage.map(|c| map.coverage(c));
        }
        let found = triage::rsi_candidates_scoped_with_memory_with_coverage(
            supplied
                .as_ref()
                .filter(|_| chosen.is_some())
                .unwrap_or(&atlas),
            &queue,
            r.objective,
            sidecar.as_ref(),
            &[],
            &Default::default(),
            &Default::default(),
            a.target.as_deref(),
            r.scope,
            &p.join("src").join(&self.config.workspace.source_subdir),
            &triage::run_scope(&seeds, r.seed_direction, r.seed_depth, &r.include_prefix),
            Some(&learning.memory),
            chosen,
            coverage.as_ref(),
        )?;
        Ok(match chosen {
            Some(map) => found.into_iter().filter_map(|c| map.candidate(c)).collect(),
            None => found,
        })
    }
    #[allow(clippy::too_many_arguments)]
    fn optimize(
        &self,
        learning: &Learning,
        a: &RunArgs,
        m: &Manifest,
        current: &mut Current,
        corpus: &Path,
        clock: &Clock,
        progress: Option<&ProgressWriter>,
    ) -> Result<&'static str> {
        let r = &self.config.rsi;
        let budget: Value = load(&self.private().join("budget.json"))?;
        let first = budget["round"].as_u64().unwrap_or(1) as u32;
        let expired = || clock.elapsed() >= r.max_wall_seconds;
        // What an interrupted run logged last may not be in the memory yet.
        learning.remember(&self.log_rows()?)?;
        // Of this process alone: a resumed run starts every attempt from the parent.
        let mut kept = CarryOverMap::default();
        for round in first..=r.max_rounds {
            clock.save(self, round)?;
            if expired() {
                return Ok("max_wall_seconds");
            }
            let path = self.private().join(format!("round-{round}.json"));
            let candidates: Vec<Candidate> = if path.is_file() {
                load(&path)?
            } else {
                let list = self.queue(learning, a, m, current, corpus, round)?;
                save(&path, &list)?;
                list
            };
            if candidates.is_empty() {
                return Ok("no_candidates");
            }
            let rows = report::rows(&crate::read(&self.private().join("log.jsonl"))?);
            let mut promoted = rows
                .iter()
                .filter(|v| v["round"] == round && v["outcome"] == "commit")
                .count();
            if let Some(p) = progress {
                p.round_start(round, candidates.len());
            }
            for group in candidates.chunks(r.beam_width) {
                for attempt in 1..=r.max_attempts {
                    let jobs = pending_arms(group, r.beam_width, &rows, round, attempt);
                    if jobs.is_empty() {
                        continue;
                    }
                    if expired() {
                        return Ok("max_wall_seconds");
                    }
                    let ctx = Round {
                        clock,
                        fs: self,
                        learning,
                        args: a,
                        manifest: m,
                        parent: current,
                        corpus,
                        round,
                        progress,
                    };
                    let parent = current.snapshot_id.clone();
                    let carried: Vec<_> = (jobs.iter())
                        .map(|(arm, c)| kept.take_for_attempt(&parent, round, &c.id, *arm, attempt))
                        .collect();
                    let (passes, missed) = ctx.batch(&jobs, attempt, None, &carried)?;
                    for carry in missed {
                        kept.insert(carry);
                    }
                    let mut passes = passes.into_iter();
                    let Some(best) = passes.next() else {
                        if expired() {
                            return Ok("max_wall_seconds");
                        }
                        continue;
                    };
                    if expired() {
                        return Ok("max_wall_seconds");
                    }
                    let row;
                    (*current, row) = self.promote(current, &best.slot, &best.identity)?;
                    kept.clear_for_parent(&parent);
                    learning.remember_new(&[row])?;
                    promoted += 1;
                    tell(progress, round, &best.slot, &best.candidate.id, |p, a| {
                        p.candidate_promote(a, &current.snapshot_id);
                    });
                    // One candidate alone: only the best of its arms is wanted.
                    if group.len() > 1 {
                        for next in passes {
                            if expired() {
                                return Ok("max_wall_seconds");
                            }
                            let ctx = Round {
                                clock,
                                fs: self,
                                learning,
                                args: a,
                                manifest: m,
                                parent: current,
                                corpus,
                                round,
                                progress,
                            };
                            let job = [(0, next.candidate.clone())];
                            if let Some(pass) = ctx.batch(&job, attempt, Some(&next), &[])?.0.pop()
                            {
                                if expired() {
                                    return Ok("max_wall_seconds");
                                }
                                let row;
                                (*current, row) =
                                    self.promote(current, &pass.slot, &pass.identity)?;
                                learning.remember_new(&[row])?;
                                promoted += 1;
                                tell(progress, round, &pass.slot, &pass.candidate.id, |p, a| {
                                    p.candidate_promote(a, &current.snapshot_id);
                                });
                            }
                        }
                    }
                    break;
                }
            }
            clock.save(self, round.saturating_add(1))?;
            if let Some(p) = progress {
                p.round_end(round, promoted);
            }
            if expired() {
                return Ok("max_wall_seconds");
            }
            if promoted == 0 {
                return Ok("no_winner");
            }
            if a.target.is_some() {
                return Ok("target");
            }
        }
        Ok("max_rounds")
    }
    fn final_verify(&self, current: &Current, corpus: &Path, row: &mut Value) -> Result<()> {
        let dir = self.private().join("final-verify");
        if dir.exists() {
            remove_tree(&dir)?;
        }
        let mut before = PathBuf::new();
        for (name, src) in [("s0", self.s0().work), ("final", self.snapshot(current))] {
            let s = Slot {
                work: dir.join(name),
                host: dir.join(format!("{name}-host")),
                attempt: 0,
                tainted: false,
            };
            fs::create_dir_all(&s.work)?;
            for sub in ["src", "gen", "cdb"] {
                let mut tree = TreeData::read(&src.join(sub))?;
                if sub == "cdb" {
                    for (file, bytes) in &mut tree.files {
                        let escape = |p: &Path| {
                            if file.ends_with(".json") {
                                string(p).replace('\\', "\\\\")
                            } else {
                                string(p)
                            }
                        };
                        *bytes = String::from_utf8(std::mem::take(bytes))?
                            .replace(&escape(&src), &escape(&s.work))
                            .into_bytes();
                    }
                }
                tree.write(&s.work.join(sub), |_| false)?;
            }
            s.init()?;
            self.build(&s)?;
            if name == "final" {
                return Bench {
                    clock: None,
                    fs: self,
                    slot: &s,
                    before,
                    corpus,
                    wall_only: Cell::default(),
                }
                .measure(row)?
                .verdict
                .map_err(Error::msg);
            }
            before = s.bin();
        }
        unreachable!()
    }
    fn finish(
        &self,
        m: Manifest,
        current: &Current,
        output: &Path,
        reason: &str,
        verification: Value,
        learning: &Learning,
    ) -> Result<()> {
        let drift = baseline::inspect(&self.config, m.client.as_ref(), true)
            .ok()
            .is_none_or(|v| {
                v.have_hash != m.have_hash
                    || v.view_hash != m.view_hash
                    || v.opened_hash != m.opened_hash
                    || v.reconcile_hash != m.reconcile_hash
                    || (!v.snapshot_id.is_empty() && v.snapshot_id != m.snapshot_id)
            });
        let rows = report::rows(&crate::read(&self.private().join("log.jsonl"))?);
        let base = TreeData::read(&self.s0().src())?;
        let head = TreeData::read(&self.snapshot(current).join("src"))?;
        let (accepted_patch, stats) = patch::diff_trees(&base.files, &head.files)?;
        let by_path: BTreeMap<&str, &baseline::ManifestEntry> = m
            .files
            .iter()
            .map(|f| (f.workspace_rel.as_str(), f))
            .collect();
        let changes: Vec<_> = base
            .files
            .iter()
            .filter(|(k, b)| head.files[*k] != **b)
            .map(|(k, b)| {
                let entry = by_path.get(k.as_str()).copied();
                let analysis_rel = entry.and_then(|e| e.analysis_rel.as_deref());
                let accepted = rows.iter().rev().find(|r| {
                    r["outcome"] == "commit"
                        && r["changedFiles"].as_array().is_some_and(|fs| {
                            fs.iter().any(|f| {
                                f.as_str()
                                    .is_some_and(|s| s == k || analysis_rel == Some(s))
                            })
                        })
                });
                json!({
                    "action": "edit",
                    "path": k,
                    "analysisPath": analysis_rel,
                    "depotFile": entry.and_then(|e| e.depot_file.as_deref()),
                    "haveRev": entry.and_then(|e| e.have_rev),
                    "beforeSha256": sha(b),
                    "afterSha256": sha(&head.files[k]),
                    "acceptedRound": accepted.and_then(|r| r["round"].as_u64()),
                    "acceptedCandidate": accepted.and_then(|r| r["candidate"]["id"].as_str()),
                    "acceptedSnapshotId": accepted.and_then(|r| r["snapshotId"].as_str()),
                })
            })
            .collect();
        let report_json = json!({
            "runId":self.id(),"s0SnapshotId":m.snapshot_id,"snapshotId":current.snapshot_id,
            "chain":current.chain,"sandbox":self.config.execution.sandbox,"p4Verified":m.p4_verified,
            "originalClientDrifted":drift,"stopReason":reason,
            "baselineSummary":load::<Value>(&self.private().join("baseline-summary.json"))?,
            "finalVerify":verification,"stats":stats,"memory":learning.summary(&rows),"rows":rows
        });
        let report_md = report::markdown(&report_json);
        save(&self.private().join("report.json"), &report_json)?;
        ensure!(
            base.shape == head.shape
                && patch::apply_patch(&base.files, &accepted_patch)? == head.files,
            "export patch mismatch"
        );
        export::publish(
            output,
            self.id(),
            &export::Bundle {
                baseline: m,
                accepted_patch,
                changes: json!(changes),
                report_json,
                report_md,
            },
        )?;
        println!("{}", output.join("report.json").display());
        Ok(())
    }
}

pub fn run_v2(a: RunArgs, config: ConfigV2) -> Result<()> {
    let progress = OnceCell::new();
    let result = run_isolated(a, config, &progress);
    if let Some(p) = progress.get() {
        p.run_end(result.as_ref().map_or("error", String::as_str));
    }
    if let Err(e) = &result
        && let Some(d) = e.downcast_ref::<SandboxError>()
    {
        eprintln!("{:#}", json!(d));
    }
    result.map(drop)
}

/// Runs the stages and rounds and says why they ended. `progress` is filled in once the options and
/// paths are checked.
fn run_isolated(
    a: RunArgs,
    mut config: ConfigV2,
    progress: &OnceCell<ProgressWriter>,
) -> Result<String> {
    let start = Instant::now();
    if let Some(file) = &a.config {
        resolve_config_paths(&mut config, file)?;
    }
    // From here on, also in the fingerprints, the configuration has what the options override.
    if let Some(mode) = a.atlas_mode {
        config.cpp.atlas_mode = mode;
    }
    if let Some(prefix) = &a.atlas_strip_prefix {
        config.cpp.atlas_strip_prefix = Some(prefix.clone());
    }
    if let Some(file) = &a.queue.coverage {
        config.rsi.coverage = Some(std::path::absolute(file)?);
    }
    let coverage = config.rsi.coverage.as_deref();
    let coverage = coverage.map(crate::load_coverage_with_digest).transpose()?;
    config::select_train_workloads(&mut config.workloads, &a.workload)?;
    measure::check_rss_platform(cfg!(windows), config.rsi.objective, &config.workloads)
        .map_err(Error::msg)?;
    for arg in [&a.target, &a.agent_cmd, &a.model].into_iter().flatten() {
        ensure!(
            !arg.trim().is_empty(),
            "empty target, agent command or model"
        );
    }
    let (original_root, client) = discover_root(&config, &a.repo, a.vcs, false)?;
    let policy = MemoryPolicy {
        enabled: !a.memory.no_memory,
        retry_memory: a.retry_memory,
    };
    let memory_path = memory_file(&config, &a.memory)?;
    if policy.enabled {
        memory::check_v2_path(&memory_path, &[&a.repo, &original_root], &config)?;
    }
    let memory_file = policy.enabled.then(|| memory_path.clone());
    let protected = protected_context(
        &config,
        &a.repo,
        Some(&original_root),
        memory_file.as_deref(),
    );
    let r = &config.rsi;
    ensure!(
        r.beam_width > 0
            && r.max_attempts > 0
            && r.candidates_per_round > 0
            && config.gate.ab_pairs > 0,
        "beam width, limit, attempts and ab_pairs must be positive"
    );
    for p in &config.workspace.readonly {
        ensure!(
            Path::new(p).components().all(|c| matches!(
                c,
                std::path::Component::Normal(_) | std::path::Component::CurDir
            )),
            "invalid readonly path {p}"
        );
    }
    let mut names = std::collections::HashSet::new();
    for w in &config.workloads {
        ensure!(
            simple(&w.name) && names.insert(&w.name),
            "invalid or duplicate workload name {}",
            w.name
        );
    }
    preflight(&config, &protected)?;
    let state = config::normalized(&config.workspace.state_root)?;
    let output = config::normalized(Path::new(
        &config
            .output
            .directory
            .replace("{state}", &string(&config.workspace.state_root)),
    ))?;
    let runs = state.join("runs");
    ensure!(
        config::normalized(&runs)? == runs && !output.starts_with(&runs),
        "invalid runs or output path"
    );
    let control =
        gate::resolve_control_bin(a.control_bin.as_deref().unwrap_or(Path::new("repo-atlas")))?;
    let corpus = a.corpus.as_ref().map(fs::canonicalize).transpose()?;
    if let Some(c) = &corpus {
        ensure!(c.is_dir(), "invalid corpus");
        sandbox::check_corpus(
            &config.execution,
            &protected,
            &original_root.join(&config.workspace.source_subdir),
            c,
        )?;
    }
    config.workspace.state_root = state.clone();
    let run_dir = if a.resume {
        report::latest(&state, None)?
    } else {
        runs.join(format!(
            "{:020}-{}",
            SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos(),
            std::process::id()
        ))
    };
    let ws = FsWorkspace {
        run_dir,
        cli_root: a.repo.clone(),
        config,
        original_root,
        memory_file,
        coverage,
    };
    let p = ws.private();
    for dir in [
        &p,
        &p.join("snapshots"),
        &p.join("work-host"),
        &ws.run_dir.join("work"),
    ] {
        ensure!(config::normalized(dir)? == *dir, "invalid run directory");
    }
    for ro in &ws.config.execution.ro_paths {
        let path = config::normalized(ro)?;
        ensure!(
            !p.starts_with(&path) && !path.starts_with(&p),
            "ro_paths exposes private directory"
        );
    }
    let corpus = corpus.unwrap_or_else(|| p.join("corpus"));
    let inputs = StageInputs {
        args: &a,
        control: &control.bin,
        corpus: &corpus,
    };
    let stop = a.stage.stop();
    let partial = stop.filter(|stop| stage_run::is_partial_stop(*stop));
    // current.json says that S0 is finished, whatever s0-progress.json has.
    let finished = a.resume && p.join("current.json").is_file();
    progress::check_ledger(&p.join("log.jsonl"))?;
    if let Some(file) = &a.progress_jsonl {
        let forbidden: [&Path; 6] = [
            &state,
            &output,
            &corpus,
            &memory_path,
            &control.bin,
            &p.join("log.jsonl"),
        ];
        let forbidden = ws.own_paths(&a, &forbidden);
        let writer = ProgressWriter::open(file, ws.id(), a.resume, &forbidden)?;
        progress.get_or_init(|| writer);
    }
    let progress = progress.get();
    export::recover(&output, ws.id())?;
    if !a.resume {
        fs::create_dir_all(&runs)?;
        fs::create_dir(&ws.run_dir)?;
        fs::create_dir(&p)?;
        if a.corpus.is_none() {
            fs::create_dir(&corpus)?;
        }
    }
    let workloads = &ws.config.workloads;
    let learning = Learning::open(&p, policy, memory_path, a.resume, workloads)?;
    let mut s0 = S0Progress::default();
    let clock = if finished {
        let m = load(&p.join("baseline.json"))?;
        let mut budget: Value = load(&p.join("budget.json"))?;
        let measured = [StageStop::BaselineOnly, StageStop::BenchmarkOnly]
            .map(stage_run::stage_stop_reason)
            .contains(&budget["stopReason"].as_str().unwrap_or_default());
        let transition = measured && stop.is_none();
        let fingerprint = ws.fingerprint(&a, &m, &control.bin, &corpus)?;
        let current = ws.resume(&fingerprint, transition)?;
        ws.check_base(&load_atlas(&ws.snapshot(&current).join("base.json"))?)?;
        if transition {
            save(&p.join("run_fingerprint.json"), &fingerprint)?;
            budget["stopReason"] = Value::Null;
            budget["round"] = json!(1);
            save(&p.join("budget.json"), &budget)?;
        }
        let elapsed = budget["elapsedSeconds"]
            .as_u64()
            .context("invalid budget")?;
        if partial.is_some() {
            s0 = S0Progress::finished(&ws, elapsed)?;
        }
        Clock::from_elapsed(elapsed, start)
    } else {
        if a.resume {
            s0 = ws.resume_s0(&inputs)?;
        }
        let clock = Clock::from_elapsed(s0.elapsed_seconds, start);
        let mut run = || {
            if !a.resume {
                ws.create(&control)?;
            }
            ws.run_s0(&inputs, client.as_ref(), &clock, &mut s0, progress)?;
            if partial.is_none() {
                ws.finish_s0(&inputs, &clock)?;
            }
            Ok(())
        };
        if let Err(e) = run() {
            // Partial-stage and resumed runs keep completed stages sealed for the next `--resume`.
            if (!a.resume && partial.is_none()) || s0.completed_stages.is_empty() {
                let _ = unseal_tree(&ws.run_dir);
            }
            return Err(e);
        }
        clock
    };
    if let Some(stop) = partial {
        let tests = (stop == StageStop::TestOnly)
            .then(|| load(&ws.s0().work.join("tests.json")))
            .transpose()?;
        let summary = stage_run::partial_summary(&ws, stop, &s0, tests.as_ref());
        println!("{}", serde_json::to_string_pretty(&summary)?);
        return Ok(stage_run::stage_stop_reason(stop).into());
    }
    let mut current = load(&p.join("current.json"))?;
    let budget: Value = load(&p.join("budget.json"))?;
    let m = load(&p.join("baseline.json"))?;
    let reason = if let Some(stop) = stop {
        stage_run::stage_stop_reason(stop).to_owned()
    } else if let Some(reason) = budget["stopReason"].as_str() {
        reason.to_owned()
    } else {
        ws.optimize(&learning, &a, &m, &mut current, &corpus, &clock, progress)?
            .into()
    };
    let mut budget: Value = load(&p.join("budget.json"))?;
    budget["stopReason"] = json!(reason);
    budget["elapsedSeconds"] = json!(clock.elapsed());
    save(&p.join("budget.json"), &budget)?;
    let verify = if stop.is_none() && ws.config.gate.final_verify {
        if let Some(p) = progress {
            p.final_verify_start();
        }
        let v = if current.chain.len() <= 1 {
            json!({"passed":null,"skipped":true,"reason":"no_winner"})
        } else {
            let mut v = json!({});
            let result = ws.final_verify(&current, &corpus, &mut v);
            v["passed"] = json!(result.is_ok());
            if let Err(e) = result {
                v["reason"] = json!(format!("{e:#}"));
            }
            v
        };
        if let Some(p) = progress {
            p.final_verify_done(v["passed"].as_bool());
        }
        v
    } else {
        Value::Null
    };
    ws.finish(m, &current, &output, &reason, verify, &learning)?;
    Ok(reason)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::temp;

    #[test]
    fn redact_arguments_and_path_relationships() {
        let mut r = Redactor::default();
        let mut plan = json!({
            "writeScope":[r"C:\state", "C:/state2/reports"],
            "output":{"directory":"C:/state2/reports"},
            "execution":{"build":{"argv":[r#"-I"C:\state\lib\foo.h""#,"/IC:/state/lib/foo.h","--flag=C:/state/lib/foo.h","@{workspace}/lib/foo.rsp"],"cwd":"{workspace}/lib"}},
            "symlinks":{"lib/link.h":"../lib/foo.h"},
            "view":[r#"-"//secret/lib with spaces/..." "//demo/lib with spaces/...""#],
            "mapping":{"rules":[{"depot":"//secret/lib with spaces/..."}]},
            "rsi":{"scope":"hybrid"}
        });
        r.register_output("C:/state".into(), "C:/state2/reports".into());
        r.apply(&mut plan);
        assert_eq!(plan["output"]["directory"], "<OUTPUT_DIR>");
        assert_eq!(plan["rsi"]["scope"], "hybrid");
        let path = r.path("lib/foo.h");
        let base = format!("<STATE_ROOT>/{path}");
        let argv = &plan["execution"]["build"]["argv"];
        assert_eq!(argv[0], format!("-I\"{base}\""));
        assert_eq!(argv[1], format!("/I{base}"));
        assert_eq!(argv[2], format!("--flag={base}"));
        assert_eq!(
            argv[3],
            format!("@{{workspace}}/{}", path.replace(".h", ".rsp"))
        );
        assert_eq!(plan["symlinks"][r.path("lib/link.h")], format!("../{path}"));
        let depot = plan["mapping"]["rules"][0]["depot"].as_str().unwrap();
        assert_eq!(
            plan["view"][0],
            format!("-{depot} {}", depot.replace("<DEPOT_1>", "<P4_CLIENT>"))
        );
        let unc = r.path(r"\\host\share\lib\foo.h");
        assert_eq!(unc, format!("<EXT_ROOT_1>/{path}"));
        assert_eq!(unc, r.path("//host/share/lib/foo.h"));
        assert_ne!(unc, r.path("//host/other/lib/foo.h"));
    }

    #[test]
    fn redact_keeps_rsi_enums_and_hides_v057_names() {
        let mut r = Redactor::default();
        let mut plan = json!({
            "rsi": {"scope":"hybrid","objective":"runtime","seed":["cmd:a","fn b"],
                "seed_direction":"callees","seed_depth":2,"include_prefix":["corp/secret"]},
            "unopenedChanges": {"scope":"corp/secret"},
            "profile": {"root":"fn b"},
            "cpp": {"max_rss":"24G","cache_dir":"/corp/cache","base_report":"/corp/report.json",
                "index_cmd":["/corp/idx.sh","{source_root}"]},
            "detailed": {"index_cmd":{"argv":["/corp/idx.sh"],"cwd":"/corp"}},
            "execution": {"stage":{"agent":{"network":true,"ro_paths":["/corp/tools"]}}},
            "evidence": {"protectedRule":"HOME","path":"/corp"},
        });
        r.apply(&mut plan);
        assert_eq!(
            plan["rsi"],
            json!({"scope":"hybrid","objective":"runtime","seed":["seed1","seed2"],
                "seed_direction":"callees","seed_depth":2,"include_prefix":["seg1/seg2"]})
        );
        assert_eq!(plan["unopenedChanges"]["scope"], "seg1/seg2");
        assert_eq!(plan["profile"]["root"], "seed2");
        assert_eq!(plan["cpp"]["max_rss"], "24G");
        assert_eq!(plan["cpp"]["index_cmd"][1], "{source_root}");
        assert_eq!(plan["evidence"]["protectedRule"], "HOME");
        assert!(!plan.to_string().contains("corp"), "{plan}");
    }

    #[test]
    fn bwrap_binds_no_program_from_a_protected_path() -> Result<()> {
        let (mut ws, _, _) = setup("bind-program")?;
        ws.config.execution.sandbox = Sandbox::Bwrap;
        ws.config.workspace.state_root = ws.run_dir.join("state");
        let tools = ws.run_dir.join("tools");
        fs::create_dir_all(&ws.original_root)?;
        fs::create_dir(&tools)?;
        let v = ws.s0().vars();
        for (dir, ok) in [(&tools, true), (&ws.original_root, false)] {
            let prog = dir.join("run.sh");
            fs::write(&prog, "")?;
            #[cfg(unix)]
            permissions(&prog, 0o755)?;
            let cmd = CmdSpec::Args(vec![string(&prog)]);
            match invoke(&ws, Stage::Test, &cmd, &v) {
                Ok(inv) => {
                    assert!(ok && inv.mounts.iter().any(|m| m.target == prog && !m.writable))
                }
                Err(e) => {
                    let e = e.downcast_ref::<SandboxError>().unwrap();
                    assert!(!ok && e.protected_rule == Some("original"), "{e}");
                }
            }
        }
        if cfg!(target_os = "linux") {
            // The system folders are mounted already, and a second bind fails on a link.
            let cmd = CmdSpec::Args(vec!["/bin/sh".into()]);
            let inv = invoke(&ws, Stage::Test, &cmd, &v)?;
            assert!(inv.mounts.iter().all(|m| m.target != Path::new("/bin/sh")));
        }
        remove_tree(&ws.run_dir)
    }

    #[test]
    fn redact_p4_record_scopes_and_fields() {
        let mut r = Redactor::default();
        r.roots.push(("C:/client".into(), "<CLIENT_ROOT>".into()));
        let scopes = [
            "C:/client/src/...",
            "C:/client/single.h",
            "C:/client/a%40b.cc",
        ];
        let mut plan = json!({
            "mapping": {"queryScopes": scopes},
            "diagnostics": scopes.map(|scope| json!({"details": {
                "stage": "collect_reconcile", "command": "reconcile -n", "recordKind": "file",
                "queryScope": scope,
                "presentFields": ["depotFile", "clientFile", "otherOpen0", "otherAction12",
                    "otherChange3", "otherLock", "corp_secret_key", "otherLock１", "otherOpen0x"]
            }}))
        });
        r.apply(&mut plan);
        for (i, path) in ["src/...", "single.h", "a@b.cc"].iter().enumerate() {
            let details = &plan["diagnostics"][i]["details"];
            assert_eq!(details["stage"], "collect_reconcile");
            assert_eq!(details["command"], "reconcile -n");
            assert_eq!(details["recordKind"], "file");
            assert_eq!(details["queryScope"], plan["mapping"]["queryScopes"][i]);
            assert_eq!(
                details["queryScope"],
                format!("<CLIENT_ROOT>/{}", r.path(path))
            );
            assert_eq!(
                details["presentFields"],
                json!([
                    "depotFile",
                    "clientFile",
                    "otherOpen0",
                    "otherAction12",
                    "otherChange3",
                    "otherLock",
                    "field1",
                    "field2",
                    "field3"
                ])
            );
        }
    }

    #[test]
    fn redact_p4_file_types() {
        let mut r = Redactor::default();
        for t in [
            "text",
            "text+k",
            "binary+lS16",
            "symlink",
            "ubinary+x",
            "xutf16+SxS1",
        ] {
            let mut file = json!({"fileType": t});
            r.apply(&mut file);
            assert_eq!(file["fileType"], t);
        }
        for (t, token) in [
            ("binary+corp_secret", "type1"),
            ("custom_type", "type2"),
            ("text+", "type3"),
            ("text+x1", "type4"),
            ("binary+S１", "type5"),
            ("text+k+x", "type6"),
            ("binary+corp_secret", "type1"),
        ] {
            let mut file = json!({"fileType": t});
            r.apply(&mut file);
            assert_eq!(file["fileType"], token, "{t}");
        }
    }

    #[test]
    fn legacy_diagnostic_round_trip_and_typed_errors() -> Result<()> {
        let legacy = json!({"field":"vcs.kind","fix":"select p4"});
        let d: ConfigDiagnostic = serde_json::from_value(legacy.clone())?;
        assert_eq!(json!(d), legacy);
        let failure = PlanFailure::from(Error::new(BaselineError::UnsupportedFileType {
            link_outcome: None,
            file_type: "binary".into(),
            path: "secret".into(),
            mapping: None,
        }));
        assert_eq!(
            failure.diagnostics[0].code.as_deref(),
            Some("unsupported_p4_type")
        );
        let mut cfg = ConfigV2::default();
        cfg.vcs.baseline = config::Baseline::Have;
        let e = config::resolve_vcs(VcsArg::Auto, Some(&cfg.vcs), true, true).unwrap_err();
        assert_eq!(
            PlanFailure::from(e).diagnostics[0].code.as_deref(),
            Some("vcs_ambiguous")
        );
        Ok(())
    }

    fn setup(name: &str) -> Result<(FsWorkspace, Manifest, Current)> {
        let run_dir = config::normalized(&temp(name))?;
        let mut config = ConfigV2::default();
        config.workspace.source_subdir = "product".into();
        config.workspace.editable = vec!["core/".into()];
        let ws = FsWorkspace {
            cli_root: run_dir.join("original"),
            original_root: run_dir.join("original"),
            run_dir,
            config,
            memory_file: None,
            coverage: None,
        };
        let s = ws.s0();
        fs::create_dir_all(s.src().join("product/core"))?;
        fs::create_dir_all(s.src().join("shared"))?;
        fs::create_dir_all(ws.run_dir.join("work"))?;
        s.init()?;
        let mut m = Manifest {
            snapshot_id: "S0".into(),
            effective_readonly: vec!["core/locked.h".into()],
            ..Default::default()
        };
        for path in [
            "product/core/f.cpp",
            "product/core/locked.h",
            "product/other.cpp",
            "shared/data",
        ] {
            fs::write(s.src().join(path), b"old\r\n")?;
            m.files.push(baseline::ManifestEntry {
                workspace_rel: path.into(),
                analysis_rel: path.strip_prefix("product/").map(str::to_owned),
                ..Default::default()
            });
        }
        save(&ws.private().join("baseline.json"), &m)?;
        let parent = Current {
            chain: vec!["s0".into()],
            snapshot_id: m.snapshot_id.clone(),
            parent_id: None,
            meta_sha256: String::new(),
        };
        Ok((ws, m, parent))
    }

    #[test]
    fn a_resumed_group_keeps_the_arms_of_its_candidates() -> Result<()> {
        let candidate = |id: &str| -> Result<Candidate> {
            Ok(serde_json::from_value(
                json!({"id":id,"kind":"profile","file":"f","line":1,
                "score":1.0,"reason":"","commands":0,"tests":0}),
            )?)
        };
        let group = [candidate("A")?, candidate("B")?];
        let row = |id: &str, outcome: &str| json!({"round":1,"attempt":1,"candidate":{"id":id},"outcome":outcome});
        let arms = |rows: &[Value], attempt| -> Vec<(usize, String)> {
            let arms = pending_arms(&group, 2, rows, 1, attempt).into_iter();
            arms.map(|(arm, c)| (arm, c.id)).collect()
        };
        let [a, b] = [(0, "A".to_owned()), (1, "B".to_owned())];
        // Interrupted once A was tried: B alone has its first attempt, then both their second.
        let rows = [row("A", "reject")];
        assert_eq!(arms(&rows, 1), std::slice::from_ref(&b));
        assert_eq!(arms(&rows, 2), [a, b.clone()]);
        assert_eq!(arms(&[row("A", "commit")], 2), std::slice::from_ref(&b));

        let mut kept = CarryOverMap::default();
        for (arm_index, c) in pending_arms(&group, 2, &rows, 1, 1) {
            kept.insert(CarryOver {
                parent_id: "p".into(),
                round: 1,
                candidate_id: c.id,
                arm_index,
                attempt: 1,
                frozen_src: PathBuf::new(),
                diff_stat: String::new(),
                workloads: vec![],
            });
        }
        let taken: Vec<_> = pending_arms(&group, 2, &rows, 1, 2)
            .iter()
            .map(|(arm, c)| kept.take_for_attempt("p", 1, &c.id, *arm, 2).is_some())
            .collect();
        assert_eq!(taken, [false, true]);

        // A pass reapplied in the first slot is still the attempt of its own candidate.
        let mut stacked = row("B", "reject");
        stacked["slot"] = json!("slot-0-9");
        stacked["stack"] = json!(true);
        assert_eq!(arms(&[row("A", "commit"), stacked], 1), []);

        // One candidate alone has all the arms, told apart by their slots.
        let one = |rows: &[Value], attempt| -> Vec<usize> {
            let arms = pending_arms(&group[..1], 3, rows, 1, attempt).into_iter();
            arms.map(|(arm, _)| arm).collect()
        };
        let in_slot = |slot: &str, outcome| {
            let mut v = row("A", outcome);
            v["slot"] = json!(slot);
            v
        };
        let rows = [
            in_slot("slot-0-17", "reject"),
            in_slot("slot-2-17", "reject"),
        ];
        assert_eq!(one(&[], 1), [0, 1, 2]);
        assert_eq!(one(&rows[..1], 1), [1, 2]);
        assert_eq!(one(&rows, 1), [1]);
        assert_eq!(one(&rows, 2), [0, 1, 2]);
        assert!(one(&[in_slot("slot-1-17", "commit")], 1).is_empty());
        Ok(())
    }

    #[test]
    fn stage_zero_checks_whole_tree_and_freezes_independent_bytes() -> Result<()> {
        let (ws, m, parent) = setup("stage-zero")?;
        let s = ws.prepare_candidate(&parent, "slot-0", 1)?;
        let src = s.work.join("src");
        for path in ["product/core/locked.h", "product/other.cpp", "shared/data"] {
            let file = src.join(path);
            assert!(file.metadata()?.permissions().readonly());
            permissions(&file, 0o644)?;
            fs::write(&file, "changed")?;
            assert!(ws.collect_and_freeze(&parent, &s, &m).is_err());
            fs::write(file, b"old\r\n")?;
        }
        let file = src.join("product/core/f.cpp");
        fs::write(&file, b"text\0")?;
        assert!(ws.collect_and_freeze(&parent, &s, &m).is_err());
        fs::write(&file, b"new\r\n")?;
        fs::write(src.join("extra"), "")?;
        assert!(ws.collect_and_freeze(&parent, &s, &m).is_err());
        fs::remove_file(src.join("extra"))?;
        #[cfg(unix)]
        {
            permissions(&file, 0o755)?;
            assert!(ws.collect_and_freeze(&parent, &s, &m).is_err());
            permissions(&file, 0o644)?;
            std::os::unix::fs::symlink("shared", src.join("link"))?;
            assert!(ws.collect_and_freeze(&parent, &s, &m).is_err());
            fs::remove_file(src.join("link"))?;
        }
        let frozen = ws.collect_and_freeze(&parent, &s, &m)?;
        assert_eq!(frozen.changed_files, ["core/f.cpp"]);
        fs::write(file, "later")?;
        assert_eq!(fs::read(s.src().join("product/core/f.cpp"))?, b"new\r\n");
        assert_eq!(
            fs::read(ws.s0().src().join("product/core/f.cpp"))?,
            b"old\r\n"
        );
        ws.discard(&s)?;
        remove_tree(&ws.run_dir)?;
        Ok(())
    }

    #[test]
    fn a_time_is_told_as_in_rfc_3339() {
        for (secs, want) in [
            (0, "1970-01-01T00:00:00Z"),
            (951_782_400, "2000-02-29T00:00:00Z"),
            (1_798_761_599, "2026-12-31T23:59:59Z"),
            (4_107_542_400, "2100-03-01T00:00:00Z"),
        ] {
            assert_eq!(rfc3339(secs), want);
        }
    }

    #[test]
    fn a_new_empty_folder_is_discarded_and_the_edit_kept() -> Result<()> {
        let (mut ws, m, parent) = setup("discard-folder")?;
        let s = ws.prepare_candidate(&parent, "slot-0", 1)?;
        let src = s.work.join("src");
        fs::write(src.join("product/core/f.cpp"), "new")?;
        fs::create_dir(src.join("probe"))?;
        let err = ws.collect_and_freeze(&parent, &s, &m).unwrap_err();
        assert!(err.to_string().contains("created_dir: probe"), "{err}");
        ws.config.workspace.new_files = NewFilesPolicy::Discard;
        let mut discarded = vec![];
        let frozen = ws.freeze(&parent, &s, &m, false, &mut discarded)?;
        assert_eq!(frozen.changed_files, ["core/f.cpp"]);
        assert!(discarded.is_empty() && !s.src().join("probe").exists());
        remove_tree(&ws.run_dir)?;
        Ok(())
    }

    #[test]
    fn beam_rejects_contained_host_and_work_paths() -> Result<()> {
        let (ws, _, _) = setup("beam-paths")?;
        let mut slots = [ws.slot("slot-0", 1)?, ws.slot("slot-1", 1)?];
        disjoint(&slots)?;
        slots[1].host = slots[0].work.join("build/nested");
        assert!(disjoint(&slots).is_err());
        remove_tree(&ws.run_dir)?;
        Ok(())
    }

    #[test]
    fn promotion_recovery_validates_ancestors_and_repairs_once() -> Result<()> {
        let (ws, m, mut parent) = setup("promote-recover")?;
        let p = ws.private();
        let s0 = ws.s0();
        fs::create_dir(s0.cdb())?;
        fs::write(s0.bin(), "baseline")?;
        for name in ["base.json", "coverage.json", "tests.json"] {
            save(&s0.work.join(name), &json!({}))?;
        }
        let meta = s0.work.join("meta.json");
        save(&meta, &json!({"snapshotId":"S0","tuple":tuple(&s0.work)?}))?;
        parent.meta_sha256 = digest(&meta)?;
        let s = ws.prepare_candidate(&parent, "slot-0", 1)?;
        s.init()?;
        fs::write(s.work.join("src/product/core/f.cpp"), "new")?;
        let frozen = ws.collect_and_freeze(&parent, &s, &m)?;
        fs::create_dir(s.cdb())?;
        fs::write(s.bin(), "candidate")?;
        let id = CandidateIdentity::compute(
            "S0",
            &frozen.source_sha256,
            &tree_hash(&s.work.join("gen"))?,
            &sha(b""),
            &digest(&s.bin())?,
        );
        for name in ["base.json", "coverage.json", "tests.json"] {
            save(&s.attempt().join(name), &json!({}))?;
        }
        save(
            &s.attempt().join("row.json"),
            &json!({"snapshotId":id.candidate_id,"parentId":"S0"}),
        )?;
        let fingerprint = json!({"s0SnapshotId":"S0"});
        save(&p.join("run_fingerprint.json"), &fingerprint)?;
        ws.promote(&parent, &s, &id)?;
        let log = p.join("log.jsonl");
        fs::write(&log, "")?;
        fs::create_dir(p.join("snapshots/s2.tmp"))?;
        fs::create_dir(p.join("snapshots/s2"))?;
        assert!(ws.resume(&json!({}), false).is_err());
        assert!(p.join("snapshots/s2").exists());
        for _ in 0..2 {
            assert_eq!(ws.resume(&fingerprint, false)?.chain, ["s0", "s1"]);
        }
        assert_eq!(report::rows(&crate::read(&log)?).len(), 1);
        assert_eq!(fs::read_dir(p.join("snapshots"))?.count(), 2);
        fs::write(meta, "corrupt")?;
        assert!(ws.resume(&fingerprint, false).is_err());
        remove_tree(&ws.run_dir)?;
        Ok(())
    }

    #[test]
    fn promote_rewrites_build_dir_in_cdb_and_clears_readonly_on_discard() -> Result<()> {
        let (ws, m, mut parent) = setup("promote-build-dir")?;
        let s0 = ws.s0();
        fs::create_dir(s0.cdb())?;
        fs::write(s0.bin(), "baseline")?;
        for name in ["base.json", "coverage.json", "tests.json"] {
            save(&s0.work.join(name), &json!({}))?;
        }
        let meta = s0.work.join("meta.json");
        save(&meta, &json!({"snapshotId":"S0","tuple":tuple(&s0.work)?}))?;
        parent.meta_sha256 = digest(&meta)?;
        let s = ws.prepare_candidate(&parent, "slot-0", 1)?;
        s.init()?;
        fs::write(s.work.join("src/product/core/f.cpp"), "new")?;
        let frozen = ws.collect_and_freeze(&parent, &s, &m)?;
        fs::create_dir(s.cdb())?;
        let cdb_bytes = serde_json::to_vec_pretty(&json!([{
            "directory": s.work.join("build"),
            "file": s.src().join("product/core/f.cpp"),
            "arguments": ["clang++", "-I", s.work.join("gen"), "-o", s.work.join("build/f.o")]
        }]))?;
        fs::write(s.cdb().join("compile_commands.json"), &cdb_bytes)?;
        fs::write(s.bin(), "candidate")?;
        let id = CandidateIdentity::compute(
            "S0",
            &frozen.source_sha256,
            &tree_hash(&s.work.join("gen"))?,
            &sha(&cdb_bytes),
            &digest(&s.bin())?,
        );
        for name in ["base.json", "coverage.json", "tests.json"] {
            save(&s.attempt().join(name), &json!({}))?;
        }
        save(
            &s.attempt().join("row.json"),
            &json!({"snapshotId":id.candidate_id,"parentId":"S0"}),
        )?;
        let (promoted, _) = ws.promote(&parent, &s, &id)?;
        assert_eq!(promoted.chain, ["s0", "s1"]);
        let saved_cdb = crate::read(&ws.snapshot(&promoted).join("cdb/compile_commands.json"))?;
        assert!(!saved_cdb.contains("slot-0"));
        assert!(saved_cdb.contains("build"));
        ws.discard(&s)?;
        remove_tree(&ws.run_dir)?;
        Ok(())
    }
}
