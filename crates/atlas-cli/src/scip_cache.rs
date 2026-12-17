//! The SCIP cache: rust-analyzer's index of a clean checkout kept on disk, so the same tree with
//! the same rust-analyzer, toolchain and settings is not indexed again (the next build of the
//! same commit, the commits two history ranges share, a history commit built before).
//!
//! - off unless `REPO_ATLAS_SCIP_CACHE` is set: a folder, or `1` for `repo-atlas-scip-cache` in
//!   the temporary folder. It is not on by default because rust-analyzer goes on without a word
//!   when a build script fails (a missing system library, no network): such an index would be
//!   kept and used again after the cause is gone, and the key cannot see it. Entries are gzip
//!   files; past [`LIMIT`] bytes the ones used longest ago are removed
//! - key: the cache format, the rust-analyzer command and its `--version`, the toolchain's
//!   `rustc -vV`, the rust-analyzer settings (cargo features), the git tree and the workspace's
//!   place in it, `Cargo.lock`, the cargo configuration files that apply (`.cargo/config.toml`
//!   of the folders above and of `CARGO_HOME`), the `CARGO*` and `RUST*` environment and the
//!   ignored `.rs`, `.toml` and `.lock` files in the checkout
//! - not used (rust-analyzer runs as without it) when the checkout has a change or an untracked
//!   file, there is no `Cargo.lock`, it has a path package that is not a workspace member (its
//!   source may be outside the repository), or the rust-analyzer command is not
//!   `rust-analyzer` or `rustup run <toolchain> rust-analyzer`
//!
//! rust-analyzer writes the same SCIP for the same inputs, and only the index's project root
//! holds the checkout's path, which extraction does not read: the data is the same with or
//! without the cache.
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Bumped when the entry layout or the meaning of a key changes.
const FORMAT: &str = "repo-atlas-scip-cache/1";
/// Bytes of entries kept.
const LIMIT: u64 = 4 << 30;
const ENV: &str = "REPO_ATLAS_SCIP_CACHE";
const SUFFIX: &str = ".scip.gz";

pub struct Cache {
    dir: PathBuf,
}

/// The part of a key that comes from the checkout, read before rust-analyzer is looked for.
pub struct Source {
    hash: Sha256,
    dir: PathBuf,
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// One labelled, length-prefixed value, so that no two different lists hash the same.
fn put(h: &mut Sha256, label: &str, value: &[u8]) {
    h.update(label.as_bytes());
    h.update((value.len() as u64).to_le_bytes());
    h.update(value);
}

/// Runs `rustc <args>` for the toolchain matching `ra` (`rust-analyzer` or
/// `rustup run <toolchain> rust-analyzer`). Returns `None` when `ra` is a custom command or
/// `rustc` fails.
pub fn rustc_for_ra(dir: &Path, ra: &str, args: &[&str]) -> Option<String> {
    let words: Vec<&str> = ra.split_whitespace().collect();
    match words[..] {
        ["rust-analyzer"] => output(dir, "rustc", args),
        ["rustup", "run", tc, "rust-analyzer"] => {
            let mut full = Vec::with_capacity(args.len() + 3);
            full.extend_from_slice(&["run", tc, "rustc"]);
            full.extend_from_slice(args);
            output(dir, "rustup", &full)
        }
        _ => None,
    }
}

/// Cargo configuration files that apply to `dir`: nearest ancestor `.cargo/config.toml` /
/// `.cargo/config` first, then `CARGO_HOME`'s `config.toml` / `config`.
pub fn cargo_config_paths(dir: &Path) -> Option<Vec<PathBuf>> {
    let abs = std::path::absolute(dir).ok()?;
    let home = std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::home_dir().map(|h| h.join(".cargo")));
    let mut configs: Vec<PathBuf> = Vec::new();
    for a in abs.ancestors() {
        for name in [".cargo/config.toml", ".cargo/config"] {
            configs.push(a.join(name));
        }
    }
    if let Some(home) = home {
        for name in ["config.toml", "config"] {
            configs.push(home.join(name));
        }
    }
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for c in configs {
        let Ok(real) = std::fs::canonicalize(&c) else {
            continue;
        };
        if seen.insert(real.clone()) {
            out.push(real);
        }
    }
    Some(out)
}

/// stdout of `program args` run in `dir`, none unless it succeeds.
fn output(dir: &Path, program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program)
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let mut all = vec!["-c", "core.hooksPath=/dev/null"];
    all.extend_from_slice(args);
    output(dir, "git", &all)
}

/// Whether `lock` (a `Cargo.lock`) has a package without a source (a path package) that is not
/// one of `members`.
fn outside_path_package(lock: &str, members: &[&str]) -> bool {
    lock.split("[[package]]").skip(1).any(|block| {
        let mut name = None;
        let mut source = false;
        for line in block.lines() {
            let line = line.trim();
            if line.starts_with('[') {
                break;
            }
            if let Some(v) = line.strip_prefix("name = ") {
                name = Some(v.trim_matches('"'));
            } else if line.starts_with("source = ") {
                source = true;
            }
        }
        !source && name.is_none_or(|n| !members.contains(&n))
    })
}

/// The ignored files of a `git status --porcelain -z --ignored` listing that can change what
/// rust-analyzer reads, none when it lists a change or an untracked file.
fn ignored_inputs(status: &str) -> Option<Vec<&str>> {
    let mut out = Vec::new();
    for entry in status.split('\0').filter(|e| !e.is_empty()) {
        let path = entry.strip_prefix("!! ")?;
        if [".rs", ".toml", ".lock"].iter().any(|s| path.ends_with(s)) {
            out.push(path);
        }
    }
    out.sort_unstable();
    Some(out)
}

impl Source {
    /// The checkout at `dir` of the workspace whose packages are `members`; none when the cache
    /// cannot be used for it.
    pub fn read(dir: &Path, members: &[&str]) -> Option<Self> {
        let status = git(dir, &["status", "--porcelain=v1", "-z", "--ignored"])?;
        let ignored = ignored_inputs(&status)?;
        let top = PathBuf::from(git(dir, &["rev-parse", "--show-toplevel"])?.trim());
        let tree = git(dir, &["rev-parse", "HEAD^{tree}"])?;
        let prefix = git(dir, &["rev-parse", "--show-prefix"])?;
        let mut h = Sha256::new();
        put(&mut h, "format", FORMAT.as_bytes());
        put(&mut h, "tree", tree.trim().as_bytes());
        put(&mut h, "prefix", prefix.trim().as_bytes());
        for path in ignored {
            put(&mut h, "ignored", path.as_bytes());
            put(&mut h, "content", &std::fs::read(top.join(path)).ok()?);
        }
        // the lock file of the workspace: the nearest one at or above `dir` in the repository
        // Git reports the physical worktree. Resolve both paths before comparing their ancestors,
        // including when a build or CI workspace is reached through a symlink.
        let abs = std::fs::canonicalize(dir).ok()?;
        let top = std::fs::canonicalize(top).ok()?;
        let lock = abs
            .ancestors()
            .take_while(|a| a.starts_with(&top))
            .map(|a| a.join("Cargo.lock"))
            .find(|p| p.is_file())?;
        let lock = std::fs::read_to_string(lock).ok()?;
        if outside_path_package(&lock, members) {
            return None;
        }
        put(&mut h, "lock", lock.as_bytes());
        // cargo's configuration: the folders above, nearest first, then CARGO_HOME's
        for real in cargo_config_paths(dir)? {
            put(&mut h, "config", &std::fs::read(&real).ok()?);
        }
        let mut env: Vec<(String, String)> = std::env::vars_os()
            .filter_map(|(k, v)| Some((k.into_string().ok()?, v.to_string_lossy().into_owned())))
            .filter(|(k, _)| k.starts_with("CARGO") || k.starts_with("RUST"))
            .collect();
        env.sort();
        for (k, v) in env {
            put(&mut h, "env", format!("{k}={v}").as_bytes());
        }
        Some(Self {
            hash: h,
            dir: dir.to_path_buf(),
        })
    }

    /// The key of indexing with `ra` (whose `--version` printed `version`) and the
    /// rust-analyzer settings `settings` ("" for the default).
    pub fn key(&self, ra: &str, version: &str, settings: &str) -> Option<String> {
        let rustc = rustc_for_ra(&self.dir, ra, &["-vV"])?;
        let mut h = self.hash.clone();
        put(&mut h, "ra", ra.as_bytes());
        put(&mut h, "version", version.trim().as_bytes());
        put(&mut h, "rustc", rustc.trim().as_bytes());
        put(&mut h, "settings", settings.as_bytes());
        Some(hex(&h.finalize()[..16]))
    }
}

impl Cache {
    /// The cache folder of this run: `--cache-dir`, else `REPO_ATLAS_SCIP_CACHE`'s; none when
    /// neither is given.
    pub fn new(dir: Option<&Path>) -> Option<Self> {
        dir.map(|dir| Self {
            dir: dir.to_path_buf(),
        })
        .or_else(Self::from_env)
    }

    /// The cache folder of this run, none unless turned on.
    pub fn from_env() -> Option<Self> {
        let v = std::env::var_os(ENV)?;
        let dir = match v.to_str() {
            Some("" | "0" | "off") => return None,
            Some("1" | "on") => std::env::temp_dir().join("repo-atlas-scip-cache"),
            _ => PathBuf::from(v),
        };
        Some(Self { dir })
    }

    fn path(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{key}{SUFFIX}"))
    }

    /// The SCIP stored under `key`; an entry that does not decode (gzip checks its length and
    /// CRC) is removed.
    pub fn get(&self, key: &str) -> Option<Vec<u8>> {
        let path = self.path(key);
        let file = std::fs::File::open(&path).ok()?;
        let mut out = Vec::new();
        if flate2::read::GzDecoder::new(std::io::BufReader::new(&file))
            .read_to_end(&mut out)
            .is_err()
        {
            let _ = std::fs::remove_file(&path);
            return None;
        }
        // the time of use, for removing the oldest first
        let _ = file.set_modified(std::time::SystemTime::now());
        Some(out)
    }

    /// Stores `bytes` under `key` through a temporary file and a rename, so a reader never sees
    /// half an entry. A failure only loses the entry.
    pub fn put(&self, key: &str, bytes: &[u8]) {
        static N: AtomicUsize = AtomicUsize::new(0);
        if std::fs::create_dir_all(&self.dir).is_err() {
            return;
        }
        let tmp = self.dir.join(format!(
            "{key}.tmp-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let written = (|| -> std::io::Result<()> {
            let file = std::fs::File::create(&tmp)?;
            let mut gz = flate2::write::GzEncoder::new(
                std::io::BufWriter::new(file),
                flate2::Compression::fast(),
            );
            gz.write_all(bytes)?;
            gz.finish()?.flush()?;
            std::fs::rename(&tmp, self.path(key))
        })();
        if written.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        self.trim();
    }

    /// Removes the entries used longest ago while they are over [`LIMIT`].
    fn trim(&self) {
        let Ok(dir) = std::fs::read_dir(&self.dir) else {
            return;
        };
        let mut entries: Vec<(std::time::SystemTime, u64, PathBuf)> = dir
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(SUFFIX))
            .filter_map(|e| {
                let m = e.metadata().ok()?;
                Some((m.modified().ok()?, m.len(), e.path()))
            })
            .collect();
        let mut total: u64 = entries.iter().map(|e| e.1).sum();
        entries.sort();
        for (_, len, path) in entries {
            if total <= LIMIT {
                break;
            }
            if std::fs::remove_file(path).is_ok() {
                total -= len;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_script_environment_changes_scip_under_the_same_key() {
        use std::fs;
        // Run Source::read in each real environment without mutating process-global env.
        const CHILD: &str = "ATLAS_SCOUT_KEY_CHILD";
        if let Some(path) = std::env::var_os(CHILD) {
            assert!(Cache::new(None).is_none());
            let source = Source::read(Path::new("."), &["scout"]).unwrap();
            let key = source.key("rust-analyzer", "test-version", "").unwrap();
            fs::write(path, key).unwrap();
            return;
        }
        let root = std::env::temp_dir().join(format!("atlas-scout-env-{}", std::process::id()));
        let repo = root.join("repo");
        fs::create_dir_all(repo.join("src")).unwrap();
        fs::write(
            repo.join("Cargo.toml"),
            "[package]\nname='scout'\nversion='0.1.0'\nedition='2024'\n[workspace]\n",
        )
        .unwrap();
        fs::write(repo.join(".gitignore"), "/target\n").unwrap();
        fs::write(repo.join("build.rs"), r#"fn main() {
            println!("cargo:rerun-if-env-changed=SCOUT_SWITCH");
            if std::env::var("SCOUT_SWITCH").as_deref() == Ok("1") { println!("cargo:rustc-cfg=switched"); }
        }"#).unwrap();
        fs::write(
            repo.join("src/lib.rs"),
            "#[cfg(switched)] pub fn enabled() {}\n#[cfg(not(switched))] pub fn disabled() {}\n",
        )
        .unwrap();
        let run = |cmd: &mut Command| {
            let out = cmd.current_dir(&repo).output().unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            out.stdout
        };
        run(Command::new("cargo").arg("generate-lockfile"));
        for args in [
            &["init", "-q"][..],
            &["add", "."],
            &[
                "-c",
                "user.name=test",
                "-c",
                "user.email=test@localhost",
                "commit",
                "-qm",
                "fixture",
            ],
        ] {
            run(Command::new("git").args(args));
        }
        let (ra_cmd, _) = crate::build::resolve_ra(&repo, None)
            .expect("a working rust-analyzer toolchain must be installed");
        let ra_parts: Vec<&str> = ra_cmd.split_whitespace().collect();
        let key = root.join("key");
        let scip = root.join("index.scip");
        let snapshot = |switch| {
            run(Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "scip_cache::tests::build_script_environment_changes_scip_under_the_same_key",
                ])
                .env_remove(ENV)
                .env(CHILD, &key)
                .env("SCOUT_SWITCH", switch));
            run(Command::new(ra_parts[0])
                .args(&ra_parts[1..])
                .args(["scip", ".", "--output"])
                .arg(&scip)
                .env("SCOUT_SWITCH", switch));
            (fs::read(&key).unwrap(), fs::read(&scip).unwrap())
        };
        let (off_key, off) = snapshot("0");
        let (on_key, on) = snapshot("1");
        assert_eq!(off_key, on_key);
        assert!(off.windows(9).any(|w| w == b"disabled("));
        assert!(on.windows(8).any(|w| w == b"enabled("));
        assert!(!off.windows(8).any(|w| w == b"enabled("));
        assert!(!on.windows(9).any(|w| w == b"disabled("));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn path_packages_outside_the_workspace_are_found() {
        let lock = "version = 4\n\n[[package]]\nname = \"app\"\nversion = \"0.1.0\"\ndependencies = [\n \"serde\",\n]\n\n[[package]]\nname = \"serde\"\nversion = \"1.0.0\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\nchecksum = \"00\"\n";
        assert!(!outside_path_package(lock, &["app"]));
        assert!(outside_path_package(lock, &["other"]));
        let with_path = format!("{lock}\n[[package]]\nname = \"vendored\"\nversion = \"0.1.0\"\n");
        assert!(outside_path_package(&with_path, &["app"]));
        assert!(!outside_path_package(&with_path, &["app", "vendored"]));
    }

    #[test]
    fn only_a_clean_checkout_is_cached() {
        assert_eq!(
            ignored_inputs("!! target/\0!! b.rs\0!! a.lock\0!! notes.txt\0"),
            Some(vec!["a.lock", "b.rs"])
        );
        assert_eq!(ignored_inputs(""), Some(vec![]));
        assert_eq!(ignored_inputs(" M src/lib.rs\0!! target/\0"), None);
        assert_eq!(ignored_inputs("?? new.rs\0"), None);
    }

    #[test]
    fn entries_round_trip_and_bad_ones_are_dropped() {
        let dir =
            std::env::temp_dir().join(format!("repo-atlas-scip-cache-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cache = Cache::new(Some(&dir)).unwrap();
        assert_eq!(cache.get("k"), None);
        let bytes: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
        cache.put("k", &bytes);
        assert_eq!(cache.get("k").as_deref(), Some(&bytes[..]));
        std::fs::write(cache.path("bad"), b"not gzip").unwrap();
        assert_eq!(cache.get("bad"), None);
        assert!(!cache.path("bad").exists());
        let left: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(left, [format!("k{SUFFIX}")]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
