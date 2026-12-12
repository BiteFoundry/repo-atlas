//! Batch span-aware MIR collection for workspace product libraries and binaries.
mod artifacts;
mod compiler;
mod emission;
mod targets;
mod wrapper;

#[cfg(test)]
mod tests;

use crate::build::Features;
use artifacts::{CargoArtifact, root_record};
use atlas_common::config::Config;
use atlas_extract::conditions::{BuildEnv, IndexSource};
use atlas_extract::implicit_drop::MirUnit;
use atlas_extract::workspace::{FeatureRequest, ResolvedFeatures, Workspace};
use atlas_extract::{ImplicitDropMirReport, MirCollectionStatus, MirTargetFailure};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::ffi::OsStr;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
pub use targets::cargo_for_ra;
use targets::{MirTarget, MirTargetKind, select_product_targets};
pub use wrapper::wrapper_entry;

const LIB_KINDS: &[&str] = &["lib", "rlib", "dylib", "cdylib", "staticlib"];
const WRAPPER_DIR: &str = "REPO_ATLAS_MIR_WRAPPER_DIR";
const MONO_WRAPPER: &str = "REPO_ATLAS_MONO_WRAPPER";

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> std::io::Result<Self> {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        loop {
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("{prefix}-{}-{n}", std::process::id()));
            match std::fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(err),
            }
        }
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
struct WrapperTarget {
    index: usize,
    package: String,
    crate_name: String,
    kind: MirTargetKind,
    source: PathBuf,
}

const COMBINED_WRAPPER: &str = "REPO_ATLAS_MIR_IR_WRAPPER";
// Bump when the emitter flags or sidecar contract changes.
const MIR_FORMAT: &str = "atlas-mir-v2";

#[derive(Clone, serde::Serialize, serde::Deserialize, PartialEq)]
struct PlannedUnit {
    pkg_id: String,
    mode: String,
    target: ArtifactTarget,
    platform: Option<String>,
    profile: serde_json::Value,
    features: Vec<String>,
}

#[derive(serde::Serialize, serde::Deserialize, PartialEq)]
struct UnitPlan {
    triple: String,
    units: Vec<PlannedUnit>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Emission {
    unit: PlannedUnit,
    triple: String,
    rustc_args: Vec<String>,
    mir: PathBuf,
    size: u64,
    ir_modified: std::time::SystemTime,
}

// Hash the invocation as well as its output. This detects corruption of fields
// which Cargo does not repeat in a fresh compiler-artifact message.
fn emission_digest(emission: &Emission, bytes: &[u8]) -> anyhow::Result<[u8; 32]> {
    let mut hash = Sha256::new();
    hash.update(serde_json::to_vec(emission)?);
    hash.update(bytes);
    Ok(hash.finalize().into())
}

fn arg_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.windows(2)
        .find(|a| a[0] == flag)
        .map(|a| a[1].as_str())
}

fn invocation_mir(args: &[String]) -> Option<PathBuf> {
    let name = arg_value(args, "--crate-name")?;
    let suffix = args
        .windows(2)
        .rev()
        .find_map(|a| {
            if a[0] == "-C" {
                a[1].strip_prefix("extra-filename=")
            } else {
                a[1].strip_prefix("-Cextra-filename=")
            }
        })
        .unwrap_or("");
    Some(Path::new(arg_value(args, "--out-dir")?).join(format!("{name}{suffix}.mir")))
}

#[derive(Clone, serde::Deserialize, serde::Serialize, PartialEq)]
struct ArtifactTarget {
    name: String,
    kind: Vec<String>,
    src_path: PathBuf,
}

pub struct Compiler<'a> {
    pub dir: &'a Path,
    pub workspace: &'a Workspace,
    pub config: &'a Config,
    pub features: &'a Features,
    pub target_dir: Option<&'a Path>,
}

pub struct Collected {
    pub mir: (Vec<MirUnit>, ImplicitDropMirReport),
    pub ir: Option<atlas_common::mono_ir::Input>,
    pub times: Vec<(&'static str, f64)>,
}
