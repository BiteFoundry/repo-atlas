use super::*;

use super::{targets::product_args, wrapper::cli_exe};

fn write_requests(
    dir: &Path,
    targets: &[MirTarget],
    run_dir: &Path,
    verified: &[Option<String>],
) -> anyhow::Result<()> {
    let root = std::path::absolute(dir)?;
    let requested: Vec<_> = targets
        .iter()
        .enumerate()
        .filter(|(i, _)| verified[*i].is_none())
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

impl Compiler<'_> {
    pub(super) fn emit_workspace_mir(
        &self,
        mut cmd: Command,
        targets: &[MirTarget],
        run_dir: &Path,
        verified: &[Option<String>],
    ) -> anyhow::Result<std::process::Output> {
        write_requests(self.dir, targets, run_dir, verified)?;
        // Cargo keys workspace artifacts by the wrapper path. A fresh wrapper
        // path re-emits this run's MIR while ordinary dependencies stay cached.
        let exe = cli_exe()?;
        let wrapper = run_dir.join(format!("mir-wrapper{}", std::env::consts::EXE_SUFFIX));
        if std::fs::hard_link(&exe, &wrapper).is_err() {
            std::fs::copy(&exe, &wrapper)?;
        }
        cmd.arg("check");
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
