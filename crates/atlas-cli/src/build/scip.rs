use super::*;

/// rust-analyzer's warning that `cargo metadata` failed (a feature cargo refuses, a dependency it
/// cannot get) and it went on with `--no-deps`: the index then has no dependencies.
pub(super) fn metadata_fallback(log: &str) -> Option<String> {
    let at = log.find("returning succeeded result with `--no-deps`")?;
    let start = log[..at].rfind('\n').map_or(0, |i| i + 1);
    let end = log[at..].find("\n\n").map_or(log.len(), |i| at + i);
    Some(log[start..end].trim().to_string())
}

pub(super) const DEFAULT_RA: &str = "rust-analyzer";
pub(super) const PINNED_TOOLCHAIN: &str = "1.99.1";
const RA_HINT: &str = "대상 저장소의 툴체인에 rust-analyzer가 없으면 rustup component add rust-analyzer, 또는 --rust-analyzer \"rustup run <툴체인> rust-analyzer\"";

fn tail_lines(log: &str, n: usize) -> String {
    let mut tail: Vec<&str> = log.lines().rev().take(n).collect();
    tail.reverse();
    tail.join("\n")
}

/// True when rustup's proxy failed because `rust-analyzer` is missing from the active toolchain
/// (Windows writes `'rust-analyzer.exe'`, Linux writes `'rust-analyzer'`).
pub(super) fn is_rustup_missing_ra(stderr: &str) -> bool {
    stderr.contains("Unknown binary 'rust-analyzer")
        || (stderr.contains("rust-analyzer")
            && (stderr.contains("not installed for the toolchain")
                || stderr.contains("is not applicable")))
}

pub(super) fn parse_toolchain_list(out: &str) -> Vec<String> {
    out.lines()
        .filter_map(|line| line.split_whitespace().next())
        .filter(|name| !name.is_empty())
        .map(String::from)
        .collect()
}

pub(super) fn has_ra_component(out: &str) -> bool {
    out.lines()
        .map(str::trim)
        .any(|line| line == "rust-analyzer" || line.starts_with("rust-analyzer-"))
}

fn is_pinned_toolchain(tc: &str) -> bool {
    tc == PINNED_TOOLCHAIN
        || tc
            .strip_prefix(PINNED_TOOLCHAIN)
            .is_some_and(|rest| rest.starts_with('-'))
}

/// Orders fallback commands: the pinned toolchain (`1.99.1`) first when installed with
/// rust-analyzer, then the other installed toolchains that have the rust-analyzer component.
pub(super) fn order_fallback_toolchains(
    toolchains: &[String],
    mut has_ra: impl FnMut(&str) -> bool,
) -> Vec<String> {
    let mut out = Vec::new();
    let mut pinned_added = false;
    for tc in toolchains {
        if is_pinned_toolchain(tc) && !pinned_added && has_ra(tc) {
            out.push(format!("rustup run {PINNED_TOOLCHAIN} rust-analyzer"));
            pinned_added = true;
        }
    }
    for tc in toolchains {
        if is_pinned_toolchain(tc) {
            continue;
        }
        if has_ra(tc) {
            out.push(format!("rustup run {tc} rust-analyzer"));
        }
    }
    out
}

fn fallback_candidates() -> Vec<String> {
    let Ok(out) = std::process::Command::new("rustup")
        .args(["toolchain", "list"])
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    let toolchains = parse_toolchain_list(&String::from_utf8_lossy(&out.stdout));
    order_fallback_toolchains(&toolchains, |tc| {
        std::process::Command::new("rustup")
            .args(["component", "list", "--toolchain", tc, "--installed"])
            .output()
            .is_ok_and(|o| {
                o.status.success() && has_ra_component(&String::from_utf8_lossy(&o.stdout))
            })
    })
}

enum RaAttempt {
    Ok(Vec<u8>),
    MissingBinary(String),
    Failed(anyhow::Error),
}

/// Runs one `ra` command (`rust-analyzer` or `rustup run <toolchain> rust-analyzer`).
fn run_rust_analyzer_once(
    dir: &Path,
    ra: &str,
    target_dir: Option<&Path>,
    features: &Features,
) -> RaAttempt {
    static RUNS: AtomicUsize = AtomicUsize::new(0);
    let run = RUNS.fetch_add(1, Ordering::Relaxed);
    let tmp = std::env::temp_dir();
    let out_file = tmp.join(format!("repo-atlas-{}-{run}.scip", std::process::id()));
    let config_file = tmp.join(format!("repo-atlas-{}-{run}.json", std::process::id()));
    let mut words = ra.split_whitespace();
    let Some(program) = words.next() else {
        return RaAttempt::Failed(anyhow::anyhow!("--rust-analyzer가 비어 있음"));
    };
    let mut command = std::process::Command::new(program);
    if let Some(t) = target_dir {
        command.env("CARGO_TARGET_DIR", t);
    }
    command
        .args(words)
        .args(["scip", "."])
        .arg("--output")
        .arg(&out_file);
    if !features.is_default() {
        if let Err(e) = std::fs::write(&config_file, features.ra_config().to_string())
            .with_context(|| format!("{} 쓰기 실패", config_file.display()))
        {
            return RaAttempt::Failed(e);
        }
        command.arg("--config-path").arg(&config_file);
    }
    let status = command
        .current_dir(dir)
        .stdout(std::process::Stdio::null())
        .output();
    if !features.is_default() {
        let _ = std::fs::remove_file(&config_file);
    }
    let status = match status {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return RaAttempt::MissingBinary(format!("{ra} 실행 실패: {e}"));
        }
        Err(e) => {
            return RaAttempt::Failed(
                anyhow::Error::from(e).context(format!("{ra} 실행 실패. {RA_HINT}")),
            );
        }
    };
    if !status.status.success() {
        // rust-analyzer logs a lot; the end says what went wrong
        let log = String::from_utf8_lossy(&status.stderr);
        if is_rustup_missing_ra(&log) {
            return RaAttempt::MissingBinary(log.into_owned());
        }
        return RaAttempt::Failed(anyhow::anyhow!(
            "{ra} scip 실패 ({}). {RA_HINT}\n{}",
            status.status,
            tail_lines(&log, 20)
        ));
    }
    let bytes = match std::fs::read(&out_file)
        .with_context(|| format!("{} 읽기 실패", out_file.display()))
    {
        Ok(b) => b,
        Err(e) => return RaAttempt::Failed(e),
    };
    let _ = std::fs::remove_file(&out_file);
    if !features.is_default()
        && let Some(warning) = metadata_fallback(&String::from_utf8_lossy(&status.stderr))
    {
        return RaAttempt::Failed(anyhow::anyhow!(
            "{ra} scip이 {}로 cargo metadata를 읽지 못하고 의존성 없이 색인함. feature 이름과 의존성을 확인할 것\n{warning}",
            features.args()
        ));
    }
    RaAttempt::Ok(bytes)
}

/// `explicit_ra` is `--rust-analyzer` when given; only that command runs. When omitted, tries
/// `rust-analyzer` and, on a rustup missing-binary error, falls back to `1.99.1` and then any
/// installed toolchain with the `rust-analyzer` component. Returns `(scip_bytes, used_command)`.
fn index_with_rust_analyzer(
    dir: &Path,
    explicit_ra: Option<&str>,
    target_dir: Option<&Path>,
    features: &Features,
) -> anyhow::Result<(Vec<u8>, String)> {
    if let Some(ra) = explicit_ra {
        return match run_rust_analyzer_once(dir, ra, target_dir, features) {
            RaAttempt::Ok(bytes) => Ok((bytes, ra.to_string())),
            RaAttempt::MissingBinary(log) => {
                bail!("{ra} scip 실패. {RA_HINT}\n{}", tail_lines(&log, 20))
            }
            RaAttempt::Failed(e) => Err(e),
        };
    }
    match run_rust_analyzer_once(dir, DEFAULT_RA, target_dir, features) {
        RaAttempt::Ok(bytes) => Ok((bytes, DEFAULT_RA.to_string())),
        RaAttempt::Failed(e) => Err(e),
        RaAttempt::MissingBinary(first_log) => {
            for cand in fallback_candidates() {
                match run_rust_analyzer_once(dir, &cand, target_dir, features) {
                    RaAttempt::Ok(bytes) => return Ok((bytes, cand)),
                    RaAttempt::Failed(e) => return Err(e),
                    RaAttempt::MissingBinary(_) => continue,
                }
            }
            bail!(
                "rust-analyzer를 찾지 못함(기본 툴체인과 설치된 다른 툴체인 모두에 없음). rustup component add rust-analyzer 로 설치하거나 --rust-analyzer \"rustup run <툴체인> rust-analyzer\" 로 지정할 것\n{}",
                tail_lines(&first_log, 20)
            )
        }
    }
}

/// `ra --version` in `dir`: the version, `Ok(None)` when the command is not there (rustup's
/// missing-binary error, or no such program), `Err` on any other failure.
pub(super) fn ra_version(dir: &Path, ra: &str) -> Result<Option<String>, ()> {
    let mut words = ra.split_whitespace();
    let program = words.next().ok_or(())?;
    match std::process::Command::new(program)
        .args(words)
        .arg("--version")
        .current_dir(dir)
        .stdin(std::process::Stdio::null())
        .output()
    {
        Ok(o) if o.status.success() => Ok(Some(String::from_utf8_lossy(&o.stdout).into_owned())),
        Ok(o) if is_rustup_missing_ra(&String::from_utf8_lossy(&o.stderr)) => Ok(None),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        _ => Err(()),
    }
}

/// The command [`index_with_rust_analyzer`] would index `dir` with, found with `--version`
/// instead of indexing, and its version. None when that cannot be told without indexing.
pub(crate) fn resolve_ra(dir: &Path, explicit_ra: Option<&str>) -> Option<(String, String)> {
    if let Some(ra) = explicit_ra {
        return ra_version(dir, ra).ok()?.map(|v| (ra.to_string(), v));
    }
    if let Some(v) = ra_version(dir, DEFAULT_RA).ok()? {
        return Some((DEFAULT_RA.to_string(), v));
    }
    for cand in fallback_candidates() {
        if let Some(v) = ra_version(dir, &cand).ok()? {
            return Some((cand, v));
        }
    }
    None
}

/// Output of indexing with rust-analyzer (or hitting the SCIP cache).
pub(super) struct IndexedScip {
    pub(super) bytes: Vec<u8>,
    pub(super) ra: String,
    pub(super) version: Option<String>,
    pub(super) cache_hit: bool,
}

pub(super) fn is_standard_ra_cmd(ra: &str) -> bool {
    let words: Vec<&str> = ra.split_whitespace().collect();
    matches!(
        words[..],
        ["rust-analyzer"] | ["rustup", "run", _, "rust-analyzer"]
    )
}

/// [`index_with_rust_analyzer`] through the SCIP cache ([`crate::scip_cache`]) when it can be
/// used for the checkout at `dir` (the workspace of `members`): the same SCIP and command, and on
/// a miss the same run of rust-analyzer and the same errors. `cache_dir`: `--cache-dir`.
pub(super) fn index_cached(
    dir: &Path,
    explicit_ra: Option<&str>,
    target_dir: Option<&Path>,
    features: &Features,
    members: &[&str],
    resolved: Option<&(String, String)>,
    cache_dir: Option<&Path>,
) -> anyhow::Result<IndexedScip> {
    let cached = crate::scip_cache::Cache::new(cache_dir).and_then(|cache| {
        let source = crate::scip_cache::Source::read(dir, members)?;
        let (ra, version) = resolved.cloned().or_else(|| resolve_ra(dir, explicit_ra))?;
        let settings = if features.is_default() {
            String::new()
        } else {
            features.ra_config().to_string()
        };
        let key = source.key(&ra, &version, &settings)?;
        Some((cache, ra, version.trim().to_string(), key))
    });
    let Some((cache, ra, version, key)) = cached else {
        let (bytes, ra) = index_with_rust_analyzer(dir, explicit_ra, target_dir, features)?;
        return Ok(IndexedScip {
            bytes,
            ra,
            version: None,
            cache_hit: false,
        });
    };
    if let Some(bytes) = cache.get(&key) {
        return Ok(IndexedScip {
            bytes,
            ra,
            version: Some(version),
            cache_hit: true,
        });
    }
    match run_rust_analyzer_once(dir, &ra, target_dir, features) {
        RaAttempt::Ok(bytes) => {
            cache.put(&key, &bytes);
            Ok(IndexedScip {
                bytes,
                ra,
                version: Some(version),
                cache_hit: false,
            })
        }
        RaAttempt::Failed(e) => Err(e),
        RaAttempt::MissingBinary(_) => {
            let (bytes, ra) = index_with_rust_analyzer(dir, explicit_ra, target_dir, features)?;
            Ok(IndexedScip {
                bytes,
                ra,
                version: None,
                cache_hit: false,
            })
        }
    }
}
