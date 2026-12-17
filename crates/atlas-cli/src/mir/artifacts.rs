use super::*;

#[derive(serde::Deserialize)]
pub(super) struct CargoArtifact {
    pub(super) package_id: String,
    pub(super) profile: serde_json::Value,
    pub(super) features: Vec<String>,
    pub(super) target: ArtifactTarget,
    pub(super) filenames: Vec<PathBuf>,
    pub(super) executable: Option<PathBuf>,
    pub(super) fresh: bool,
}

/// The `compiler-artifact` messages of cargo's `--message-format=json` output.
pub(super) fn records(stdout: &[u8]) -> Vec<CargoArtifact> {
    stdout
        .split(|&b| b == b'\n')
        .filter_map(|line| serde_json::from_slice(line).ok())
        .collect()
}

/// The metadata-only check unit of `target`: a library that is also a build dependency has a
/// host unit too, with an rlib.
pub(super) fn check_record<'a>(
    records: &'a [CargoArtifact],
    target: &MirTarget,
    source: &Path,
) -> Option<&'a CargoArtifact> {
    records.iter().find(|r| {
        r.target.matches(target, source)
            && matches!(&r.filenames[..], [file] if file.extension() == Some(OsStr::new("rmeta")))
    })
}

impl CargoArtifact {
    fn rmeta(&self) -> Option<&PathBuf> {
        self.filenames
            .iter()
            .find(|file| file.extension().is_some_and(|ext| ext == "rmeta"))
    }

    fn promoted_rlib(&self, (target_dir, build_dir): &(PathBuf, PathBuf)) -> Option<PathBuf> {
        // Cargo leaves rmeta in build/<profile>/deps, including for explicit targets.
        let deps = self.rmeta()?.parent()?;
        let profile = deps.parent()?.strip_prefix(build_dir).ok()?;
        let name = self.target.name.replace('-', "_");
        (deps.ends_with("deps") && profile.ends_with("debug"))
            .then(|| target_dir.join(profile).join(format!("lib{name}.rlib")))
    }

    pub(super) fn llvm_ir(&self, build_dirs: Option<&(PathBuf, PathBuf)>) -> Option<PathBuf> {
        if let Some(meta) = self.rmeta() {
            let stem = meta.file_stem()?.to_str()?;
            return Some(
                meta.with_file_name(format!("{}.ll", stem.strip_prefix("lib").unwrap_or(stem))),
            );
        }
        // Binaries and standalone cdylib/staticlib products can have no .rmeta artifact.
        let linked = self
            .executable
            .as_ref()
            .or_else(|| self.filenames.first())?;
        let name = self.target.name.replace('-', "_");
        let profile = linked.parent()?;
        let build_profile = build_dirs.and_then(|(target, build)| {
            profile.strip_prefix(target).ok().map(|rel| build.join(rel))
        });
        let build_profile = build_profile.as_deref().filter(|&p| p != profile);
        linked_ir(linked, &name, build_profile.into_iter().chain([profile]))
    }
}

fn linked_ir<'a>(
    linked: &Path,
    name: &str,
    profiles: impl Iterator<Item = &'a Path>,
) -> Option<PathBuf> {
    let prefix = format!("{name}-");
    let linked_meta = linked.metadata().ok()?;
    let mut legacy = None;
    let mut saw_hashed = false;
    for dir in profiles {
        let deps = dir.join("deps");
        let entries = match fs::read_dir(&deps) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return None,
        };
        let mut same_size = Vec::new();
        for entry in entries {
            let entry = entry.ok()?;
            if !hashed_product(&entry.file_name(), &prefix) {
                continue;
            }
            let meta = entry.metadata().ok()?;
            if !meta.is_file() {
                continue;
            }
            saw_hashed = true;
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if (meta.dev(), meta.ino()) == (linked_meta.dev(), linked_meta.ino()) {
                    let ir = entry.path().with_extension("ll");
                    return ir.is_file().then_some(ir);
                }
            }
            if meta.len() == linked_meta.len() {
                same_size.push(entry.path());
            }
        }
        if let Some(path) = matching_binary(linked, same_size)? {
            let ir = path.with_extension("ll");
            return ir.is_file().then_some(ir);
        }
        let ir = deps.join(format!("{name}.ll"));
        if legacy.is_none() && ir.is_file() {
            legacy = Some(ir);
        }
    }
    legacy.filter(|_| !saw_hashed)
}

fn hashed_product(filename: &OsStr, prefix: &str) -> bool {
    let Some(hash) = filename
        .to_str()
        .and_then(|s| s.strip_prefix(prefix))
        .and_then(|s| s.strip_suffix(std::env::consts::EXE_SUFFIX))
    else {
        return false;
    };
    !hash.is_empty()
        && hash
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

// A missing match lets us try the next profile. An unreadable or ambiguous
// binary must stop the search, even when a legacy .ll file exists.
fn matching_binary(linked: &Path, same_size: Vec<PathBuf>) -> Option<Option<PathBuf>> {
    if same_size.is_empty() {
        return Some(None);
    }
    let bytes = fs::read(linked).ok()?;
    let mut matched = None;
    for path in same_size {
        if fs::read(&path).ok()? == bytes {
            if matched.is_some() {
                return None;
            }
            matched = Some(path);
        }
    }
    Some(matched)
}

/// The target and build folders cargo uses, from the `cargo metadata` output of the workspace
/// (`Workspace::load_with_metadata`). `target_dir` replaces the target folder, and the build
/// folder too unless the cargo configuration sets that apart.
pub(super) fn build_dirs(
    metadata: &serde_json::Value,
    target_dir: Option<&Path>,
) -> Option<(PathBuf, PathBuf)> {
    let dir = |key: &str| metadata.get(key)?.as_str().map(PathBuf::from);
    let configured = dir("target_directory")?;
    let build = dir("build_directory").filter(|b| *b != configured);
    let target = target_dir.map_or(configured, Path::to_path_buf);
    Some((target.clone(), build.unwrap_or(target)))
}

impl ArtifactTarget {
    pub(super) fn matches(&self, target: &MirTarget, source: &Path) -> bool {
        self.name == target.target_name
            && self.src_path == source
            && self.kind.iter().any(|k| match target.kind {
                MirTargetKind::Bin => k == "bin",
                MirTargetKind::Lib => LIB_KINDS.contains(&k.as_str()),
            })
    }
}

pub(super) fn root_record<'a>(
    records: &'a [CargoArtifact],
    target: &MirTarget,
    source: &Path,
    build_dirs: Option<&(PathBuf, PathBuf)>,
) -> Option<&'a CargoArtifact> {
    let mut matches = records
        .iter()
        .filter(|r| r.target.matches(target, source))
        .filter(|r| {
            if !r.target.kind.iter().any(|k| k == "lib" || k == "rlib") {
                return true;
            }
            build_dirs
                .and_then(|dirs| r.promoted_rlib(dirs))
                .is_some_and(|p| r.filenames.contains(&p))
        });
    let record = matches.next()?;
    matches.next().is_none().then_some(record)
}

impl CargoArtifact {
    pub(super) fn verified_mir(&self, plan: &UnitPlan, ir: &Path) -> Option<String> {
        let (emission, digest): (Emission, [u8; 32]) =
            serde_json::from_slice(&fs::read(ir.with_extension(MIR_FORMAT)).ok()?).ok()?;
        self.check_unit(plan, &emission)?;
        if emission.mir != ir.with_extension("mir")
            || arg_value(&emission.rustc_args, "--crate-name")?
                != self.target.name.replace('-', "_")
            || invocation_mir(&emission.rustc_args)? != emission.mir
            || emission.ir_modified != ir.metadata().ok()?.modified().ok()?
        {
            return None;
        }
        let text = fs::read_to_string(&emission.mir).ok()?;
        (text.len() as u64 == emission.size
            && emission_digest(&emission, text.as_bytes()).ok()? == digest)
            .then_some(text)
    }

    fn check_unit(&self, plan: &UnitPlan, emission: &Emission) -> Option<()> {
        let unit = &emission.unit;
        if unit.target != self.target
            || unit.pkg_id != self.package_id
            || unit.features != self.features
            || !plan.units.contains(unit)
            || plan.triple != emission.triple
            || !self.profile.as_object()?.iter().all(|(k, v)| {
                if k == "test" {
                    v.as_bool() == Some(false)
                } else {
                    unit.profile.get(k) == Some(v)
                }
            })
        {
            return None;
        }
        Some(())
    }
}
