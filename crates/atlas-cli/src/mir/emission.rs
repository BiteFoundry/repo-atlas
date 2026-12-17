use super::*;

use super::{
    artifacts::{check_record, records},
    targets::product_args,
    wrapper::{cli_exe, fixed_wrapper},
};

fn write_requests(
    dir: &Path,
    targets: &[MirTarget],
    run_dir: &Path,
    requested: &[bool],
) -> anyhow::Result<()> {
    let root = std::path::absolute(dir)?;
    let requested: Vec<_> = targets
        .iter()
        .enumerate()
        .filter(|(i, _)| requested[*i])
        .map(|(index, t)| WrapperTarget {
            index,
            package: t.package.clone(),
            crate_name: t.target_name.replace('-', "_"),
            kind: t.kind,
            source: root.join(&t.root_file),
        })
        .collect();
    std::fs::write(
        run_dir.join("targets.json"),
        serde_json::to_vec(&requested)?,
    )?;

    Ok(())
}

/// A target's MIR kept between runs: `<target_dir>/atlas-mir/<check unit>.mir`, and beside it the
/// `.meta` it was emitted with (the check unit's `.rmeta` digest, rustc, the MIR format).
struct Sidecar {
    mir: PathBuf,
    meta_path: PathBuf,
    meta: Vec<u8>,
}

impl Sidecar {
    fn new(store: &Path, rustc_version: &str, rmeta: &Path) -> Option<Self> {
        let stem = rmeta.file_stem()?.to_str()?;
        let meta = serde_json::json!({
            "artifact_digest": crate::scip_cache::hex(&Sha256::digest(fs::read(rmeta).ok()?)),
            "rustc_version": rustc_version,
            "wrapper_version": MIR_FORMAT,
        });
        Some(Self {
            mir: store.join(format!("{stem}.mir")),
            meta_path: store.join(format!("{stem}.meta")),
            meta: serde_json::to_vec(&meta).ok()?,
        })
    }

    fn load(&self) -> Option<String> {
        (fs::read(&self.meta_path).ok()? == self.meta)
            .then(|| fs::read_to_string(&self.mir).ok())
            .flatten()
    }

    /// One that is not saved is emitted again by the next run.
    fn save(&self, emitted: &Path) {
        let _ = self
            .mir
            .parent()
            .map_or(Ok(()), fs::create_dir_all)
            .and_then(|()| fs::copy(emitted, &self.mir))
            .and_then(|_| fs::write(&self.meta_path, &self.meta));
    }
}

/// `rustc -vV` of the toolchain `cargo` runs (`cargo`, or `rustup run <toolchain> cargo`).
fn rustc_version(dir: &Path, (cargo, prefix): &(String, Vec<String>)) -> Option<String> {
    let mut cmd = match prefix.split_last() {
        Some((_, run)) => {
            let mut cmd = Command::new(cargo);
            cmd.args(run).arg("rustc");
            cmd
        }
        None => Command::new("rustc"),
    };
    let out = cmd.arg("-vV").current_dir(dir).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

impl Compiler<'_> {
    /// The MIR of each target without a `verified` text: in `verified` when its sidecar in
    /// `<own_target>/atlas-mir` is current, otherwise in `run_dir/<index>.mir`. Cargo keys
    /// workspace units by the wrapper path, so the fixed one keeps an unchanged workspace's check
    /// units fresh (rustc and the wrapper do not run for them); a fresh unit whose sidecar is gone
    /// or stale is checked again under a new wrapper path, which compiles it. Without
    /// `own_target` every target is checked under a new wrapper path. Cargo's output is the
    /// first check's when that failed, otherwise the last one's.
    pub(super) fn emit_mir(
        &self,
        cargo: &(String, Vec<String>),
        targets: &[MirTarget],
        run_dir: &Path,
        verified: &mut [Option<String>],
        own_target: Option<&Path>,
    ) -> anyhow::Result<std::process::Output> {
        let exe = cli_exe()?;
        let mut again: Vec<bool> = verified.iter().map(Option::is_none).collect();
        let mut missing = Vec::new();
        let mut first = None;
        if let Some(store) = own_target
            .map(|dir| dir.join("atlas-mir"))
            .zip(rustc_version(self.dir, cargo))
        {
            let out = self.check(cargo, targets, run_dir, &again, &fixed_wrapper(&exe)?)?;
            missing = self.reuse_sidecars(&out, targets, run_dir, verified, &store)?;
            if missing.is_empty() {
                return Ok(out);
            }
            again.fill(false);
            for (index, _) in &missing {
                again[*index] = true;
            }
            first = Some(out);
        }
        let wrapper = run_dir.join(format!("mir-wrapper{}", std::env::consts::EXE_SUFFIX));
        if fs::hard_link(&exe, &wrapper).is_err() {
            fs::copy(&exe, &wrapper)?;
        }
        let last = self.check(cargo, targets, run_dir, &again, &wrapper)?;
        for (index, sidecar) in missing {
            let emitted = run_dir.join(format!("{index}.mir"));
            if let Some(sidecar) = sidecar.filter(|_| emitted.is_file()) {
                sidecar.save(&emitted);
            }
        }
        Ok(first.filter(|out| !out.status.success()).unwrap_or(last))
    }

    /// Saves the MIR the wrapper emitted in the `first` check and reads the sidecars of the fresh
    /// units; returns the fresh targets that have none, with where theirs goes.
    fn reuse_sidecars(
        &self,
        first: &std::process::Output,
        targets: &[MirTarget],
        run_dir: &Path,
        verified: &mut [Option<String>],
        (store, rustc): &(PathBuf, String),
    ) -> anyhow::Result<Vec<(usize, Option<Sidecar>)>> {
        let records = records(&first.stdout);
        let root = std::path::absolute(self.dir)?;
        let mut missing = Vec::new();
        for (index, target) in targets.iter().enumerate() {
            let Some(record) = check_record(&records, target, &root.join(&target.root_file))
                .filter(|_| verified[index].is_none())
            else {
                continue;
            };
            let sidecar = Sidecar::new(store, rustc, &record.filenames[0]);
            let emitted = run_dir.join(format!("{index}.mir"));
            if emitted.is_file() {
                if let Some(sidecar) = &sidecar {
                    sidecar.save(&emitted);
                }
            } else if record.fresh {
                verified[index] = sidecar.as_ref().and_then(Sidecar::load);
                if verified[index].is_none() {
                    missing.push((index, sidecar));
                }
            }
        }
        Ok(missing)
    }

    fn check(
        &self,
        (cargo, prefix): &(String, Vec<String>),
        targets: &[MirTarget],
        run_dir: &Path,
        requested: &[bool],
        wrapper: &Path,
    ) -> anyhow::Result<std::process::Output> {
        write_requests(self.dir, targets, run_dir, requested)?;
        let mut cmd = Command::new(cargo);
        cmd.args(prefix)
            .args(["check", "--message-format=json-render-diagnostics"]);
        product_args(
            &mut cmd,
            self.dir,
            self.target_dir,
            self.features,
            self.workspace,
            targets,
        );
        cmd.env("RUSTC_WORKSPACE_WRAPPER", wrapper)
            .env(WRAPPER_DIR, run_dir);
        Ok(cmd.output()?)
    }
}
