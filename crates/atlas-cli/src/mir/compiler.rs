use super::*;

use super::{
    artifacts::{build_dirs, records},
    targets::product_args,
    wrapper::{cli_exe, fixed_wrapper},
};

fn concise_error(text: &str) -> String {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.trim().is_empty())
        .collect();
    let start = lines
        .iter()
        .position(|line| line.starts_with("error"))
        .unwrap_or_else(|| lines.len().saturating_sub(8));
    let mut joined = lines[start..]
        .iter()
        .take(8)
        .copied()
        .collect::<Vec<_>>()
        .join("\n");
    if joined.len() > 500 {
        let mut cut = 500;
        while cut > 0 && !joined.is_char_boundary(cut) {
            cut -= 1;
        }
        joined.truncate(cut);
        joined.push_str("...");
    }
    joined
}

fn dev_debuginfo_compatible(value: &serde_json::Value) -> bool {
    matches!(value.as_u64(), Some(1 | 2))
        || matches!(
            value.as_str(),
            Some("line-tables-only" | "limited" | "full")
        )
}

impl Compiler<'_> {
    pub(super) fn plan(
        &self,
        (cargo, prefix): &(String, Vec<String>),
        targets: &[MirTarget],
        env: &BuildEnv,
    ) -> Option<UnitPlan> {
        let triple = env.target_triple.clone()?;
        // Let Cargo resolve workspace, per-package, config and environment profile
        // overrides, including quoted/dotted TOML keys. This does not run rustc.
        let mut cmd = Command::new(cargo);
        cmd.args(prefix)
            .args(["build", "--unit-graph", "-Zunstable-options"]);
        product_args(
            &mut cmd,
            self.dir,
            self.target_dir,
            self.features,
            self.workspace,
            targets,
        );
        let out = cmd.env("RUSTC_BOOTSTRAP", "1").output().ok()?;
        if !out.status.success() {
            return None;
        }
        #[derive(serde::Deserialize)]
        struct Graph {
            units: Vec<PlannedUnit>,
            roots: Vec<usize>,
        }
        let graph: Graph = serde_json::from_slice(&out.stdout).ok()?;
        let roots = graph
            .roots
            .iter()
            .map(|&idx| graph.units.get(idx))
            .collect::<Option<Vec<_>>>()?;
        let root = std::path::absolute(self.dir).ok()?;
        let mut units = Vec::new();
        for target in targets {
            let source = root.join(&target.root_file);
            let mut candidates = roots
                .iter()
                .copied()
                .filter(|u| u.mode == "build" && u.target.matches(target, &source));
            let unit = candidates.next()?;
            if candidates.next().is_some()
                || unit.profile["name"] != "dev"
                || unit.profile["opt_level"] != "0"
                || !dev_debuginfo_compatible(&unit.profile["debuginfo"])
                || unit.profile["debug_assertions"] != true
                || unit.profile["overflow_checks"] != true
                || unit.profile["panic"] != "unwind"
                || unit.profile["lto"] != "false"
                || !unit.profile["codegen_units"].is_null()
            {
                return None;
            }
            units.push(unit.clone());
        }
        Some(UnitPlan { triple, units })
    }

    /// `no_ir`: MIR alone, no LLVM IR compile (`build --no-ir`). `metadata`: the workspace's
    /// `cargo metadata` output, for the target and build folders.
    pub fn collect(
        &self,
        env: &BuildEnv,
        ra: Option<&str>,
        default_flags: bool,
        no_ir: bool,
        metadata: &serde_json::Value,
    ) -> Collected {
        use std::time::Instant;
        let start = Instant::now();
        let empty_ir = || {
            Some(atlas_common::mono_ir::Input {
                workspace: std::path::absolute(self.dir).ok()?,
                ..Default::default()
            })
        };
        let cargo = match collection_cargo(env, ra) {
            Ok(cargo) => cargo,
            Err(reason) => {
                return Collected {
                    mir: unavailable(reason),
                    ir: empty_ir(),
                    times: vec![],
                };
            }
        };
        let req = FeatureRequest::from_index_config(self.config.index.as_ref());
        let resolved = self.workspace.resolve_features(
            &req,
            env.target_cfg.as_ref(),
            env.target_triple.as_deref(),
        );
        let targets = select_product_targets(self.workspace, self.config, resolved.as_ref());
        let dirs = build_dirs(metadata, self.target_dir);
        // Checkouts of one repository give their units the same hashes, so in a shared target
        // folder cargo can take another checkout's units for fresh: the MIR of units is kept
        // between runs only in a target folder inside this checkout.
        let own_target = dirs
            .as_ref()
            .map(|(target, _)| target.as_path())
            .filter(|target| {
                std::path::absolute(self.dir).is_ok_and(|root| target.starts_with(root))
            });
        let mut times = Vec::new();
        if no_ir {
            let mir = self.collect_mir(&targets, &cargo, vec![None; targets.len()], own_target);
            times.push(("MIR", start.elapsed().as_secs_f64()));
            return Collected {
                mir,
                ir: empty_ir(),
                times,
            };
        }
        if default_flags
            && env.index_source == IndexSource::RustAnalyzer
            && !targets.is_empty()
            && let Some(plan) = self.plan(&cargo, &targets, env)
            && let Ok((ir, verified)) =
                self.collect_mono_ir(&targets, &cargo, Some(&plan), dirs.as_ref())
        {
            let mir = self.collect_mir(&targets, &cargo, verified, own_target);
            times.push(("MIR + LLVM IR", start.elapsed().as_secs_f64()));
            return Collected {
                mir,
                ir: Some(ir),
                times,
            };
        }

        let mir = self.collect_mir(&targets, &cargo, vec![None; targets.len()], own_target);
        times.push(("MIR", start.elapsed().as_secs_f64()));
        let start = Instant::now();
        let ir = if targets.is_empty() {
            empty_ir()
        } else {
            let ir = self
                .collect_mono_ir(&targets, &cargo, None, dirs.as_ref())
                .inspect_err(|err| eprintln!("LLVM IR: {err}"))
                .ok()
                .map(|(ir, _)| ir);
            if ir.is_some() {
                times.push(("LLVM IR", start.elapsed().as_secs_f64()));
            }
            ir
        };
        Collected { mir, ir, times }
    }

    pub(super) fn collect_mono_ir(
        &self,
        targets: &[MirTarget],
        cargo: &(String, Vec<String>),
        plan: Option<&UnitPlan>,
        build_dirs: Option<&(PathBuf, PathBuf)>,
    ) -> anyhow::Result<(atlas_common::mono_ir::Input, Vec<Option<String>>)> {
        let mut ir = atlas_common::mono_ir::Input {
            workspace: std::path::absolute(self.dir)?,
            ..Default::default()
        };
        let mut cmd = Command::new(&cargo.0);
        cmd.args(&cargo.1)
            .args(["build", "--message-format=json-render-diagnostics"]);
        product_args(
            &mut cmd,
            self.dir,
            self.target_dir,
            self.features,
            self.workspace,
            targets,
        );
        let exe = cli_exe()?;
        let run;
        if let Some(plan) = plan {
            run = TempDirGuard::new("repo-atlas-unit-plan")?;
            let path = run.path().join("units.json");
            fs::write(&path, serde_json::to_vec(plan)?)?;
            cmd.env(COMBINED_WRAPPER, fixed_wrapper(&exe)?)
                .env(WRAPPER_DIR, path);
        }
        let out = cmd
            .env("RUSTC_WORKSPACE_WRAPPER", exe)
            .env(MONO_WRAPPER, "1")
            .output()?;
        let records: Vec<CargoArtifact> = records(&out.stdout);
        let mut verified = Vec::with_capacity(targets.len());
        for target in targets {
            let source = ir.workspace.join(&target.root_file);
            let mut text = None;
            if let Some(record) = root_record(&records, target, &source, build_dirs)
                && let Some(file) = record.llvm_ir(build_dirs).filter(|p| p.is_file())
            {
                text = plan.and_then(|plan| record.verified_mir(plan, &file));
                ir.files.push(file);
            }
            verified.push(text);
        }
        ir.files.sort();
        ir.files.dedup();
        ir.complete = out.status.success() && ir.files.len() == targets.len();
        if !ir.complete {
            let error = concise_error(&String::from_utf8_lossy(&out.stderr));
            eprintln!("LLVM IR {}/{}: {error}", ir.files.len(), targets.len());
        }
        ir.expected_targets = targets.len();
        Ok((ir, verified))
    }
}

fn unavailable(reason: impl Into<String>) -> (Vec<MirUnit>, ImplicitDropMirReport) {
    (
        Vec::new(),
        ImplicitDropMirReport {
            status: MirCollectionStatus::Unavailable,
            reason: Some(reason.into()),
            targets_expected: 0,
            targets_collected: 0,
            collected_targets: Vec::new(),
            targets_failed: Vec::new(),
            total_bytes: 0,
        },
    )
}

fn collection_cargo(env: &BuildEnv, ra: Option<&str>) -> Result<(String, Vec<String>), String> {
    if env.index_source == IndexSource::ExternalScip {
        return Err("external-scip: 외부 --scip 입력은 컴파일러 MIR을 수집하지 않음".into());
    }
    if let Some(multi) = &env.target_multi {
        return Err(format!(
            "multi-target: .cargo/config.toml에 복수 target이 설정되어 단일 target으로 MIR을 수집할 수 없음 ({})",
            multi.join(", ")
        ));
    }
    let ra = ra.ok_or("rust-analyzer 명령 정보가 없어 대응하는 cargo 툴체인을 확인할 수 없음")?;
    cargo_for_ra(ra).ok_or_else(|| format!("custom-rust-analyzer: 사용자 지정 --rust-analyzer 명령({ra})에 대응하는 cargo/rustc 툴체인을 확인할 수 없음"))
}

impl Compiler<'_> {
    /// `own_target`: this checkout's own target folder, where the MIR of cargo's check units is
    /// kept between runs (`atlas-mir`).
    fn collect_mir(
        &self,
        targets: &[MirTarget],
        cargo: &(String, Vec<String>),
        mut verified: Vec<Option<String>>,
        own_target: Option<&Path>,
    ) -> (Vec<MirUnit>, ImplicitDropMirReport) {
        let mut run_dir = None;
        let mut batch_error = None;
        if verified.iter().any(Option::is_none) {
            match TempDirGuard::new("repo-atlas-mir") {
                Ok(dir) => {
                    batch_error = match self.emit_mir(
                        cargo,
                        targets,
                        dir.path(),
                        &mut verified,
                        own_target,
                    ) {
                        Ok(out) if out.status.success() => None,
                        Ok(out) => Some(concise_error(&String::from_utf8_lossy(&out.stderr))),
                        Err(err) => Some(format!("cargo check 실행 실패: {err}")),
                    };
                    run_dir = Some(dir);
                }
                Err(_) => batch_error = Some("MIR 임시 폴더를 만들지 못함".into()),
            }
        }
        let mut units = Vec::with_capacity(targets.len());
        let mut collected_targets = Vec::with_capacity(targets.len());
        let mut targets_failed = Vec::new();
        let mut total_bytes: u64 = 0;

        for (idx, target) in targets.iter().enumerate() {
            let text = verified[idx].take().map_or_else(
                || {
                    let path = run_dir.as_ref().ok_or(std::io::ErrorKind::NotFound)?.path();
                    fs::read_to_string(path.join(format!("{idx}.mir")))
                },
                Ok,
            );
            match text {
                Ok(text) => {
                    total_bytes += text.len() as u64;
                    collected_targets.push(target.label());
                    units.push(MirUnit {
                        package: target.package.clone(),
                        target_name: target.target_name.clone(),
                        root_file: target.root_file.clone(),
                        text,
                    });
                }
                Err(err) => {
                    let error = batch_error
                        .clone()
                        .unwrap_or_else(|| format!("MIR 파일 읽기 실패: {err}"));
                    targets_failed.push(MirTargetFailure {
                        package: target.package.clone(),
                        target_name: target.target_name.clone(),
                        kind: target.kind.as_str().into(),
                        root_file: target.root_file.clone(),
                        error,
                    });
                }
            }
        }

        let expected = targets.len();
        let collected = units.len();
        let (status, reason) = if targets_failed.is_empty() {
            (MirCollectionStatus::Complete, None)
        } else if collected > 0 {
            (
                MirCollectionStatus::Partial,
                Some(format!(
                    "일부 타깃({}/{expected})의 MIR 생성에 실패함",
                    targets_failed.len()
                )),
            )
        } else {
            let first_err = targets_failed
                .first()
                .map(|f| f.error.clone())
                .unwrap_or_else(|| format!("모든 타깃({expected}개)의 MIR 생성에 실패함"));
            (MirCollectionStatus::Failed, Some(first_err))
        };

        (
            units,
            ImplicitDropMirReport {
                status,
                reason,
                targets_expected: expected,
                targets_collected: collected,
                collected_targets,
                targets_failed,
                total_bytes,
            },
        )
    }
}
