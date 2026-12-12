//! Build condition provenance (D5): separates requested Cargo feature options from observed
//! indexer/compiler conditions (rust-analyzer command & version, target triple, active `cfg`,
//! per-package and per-target effective features across product vs dev/test scopes) and marks
//! unobservable fields as unknown (for example, when reading an external `--scip` file).
use crate::cfg::TargetCfg;
use crate::workspace::{FeatureRequest, ResolvedFeatures, Target, Workspace};
use atlas_common::config::Config;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Parsed `[build].target` setting from a Cargo configuration file (`.cargo/config.toml`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CargoConfigTarget {
    /// A single target triple (string or 1-element array).
    Single(String),
    /// Multiple target triples configured at once; no single target triple can be claimed.
    Multiple(Vec<String>),
    /// `[build].target` is not set (or empty).
    Unset,
}

#[derive(Deserialize)]
struct CargoConfigFile {
    build: Option<CargoConfigBuild>,
}

#[derive(Deserialize)]
struct CargoConfigBuild {
    target: Option<CargoConfigTargetRaw>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum CargoConfigTargetRaw {
    Single(String),
    Multiple(Vec<String>),
}

/// Parses `[build].target` from a Cargo config TOML document using the workspace-pinned `toml`
/// parser (handles single-quoted, double-quoted, dotted-key, and array forms). Returns `None` if
/// the file is not valid TOML.
pub fn parse_cargo_config_target(text: &str) -> Option<CargoConfigTarget> {
    let parsed: CargoConfigFile = toml::from_str(text).ok()?;
    let Some(target) = parsed.build.and_then(|b| b.target) else {
        return Some(CargoConfigTarget::Unset);
    };
    match target {
        CargoConfigTargetRaw::Single(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Some(CargoConfigTarget::Unset)
            } else {
                Some(CargoConfigTarget::Single(trimmed.to_string()))
            }
        }
        CargoConfigTargetRaw::Multiple(list) => {
            let clean: Vec<String> = list
                .into_iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            match clean.len() {
                0 => Some(CargoConfigTarget::Unset),
                1 => Some(CargoConfigTarget::Single(
                    clean.into_iter().next().expect("one"),
                )),
                _ => Some(CargoConfigTarget::Multiple(clean)),
            }
        }
    }
}

/// How the SCIP index used for extraction was obtained.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum IndexSource {
    RustAnalyzer,
    ExternalScip,
    #[default]
    Direct,
}

/// Where the requested Cargo feature options came from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum RequestSource {
    #[default]
    Default,
    Cli,
    #[serde(rename = "atlas.toml")]
    AtlasToml,
}

/// Observation status of a build condition field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ConditionStatus {
    Observed,
    Estimated,
    Unknown,
}

/// Build environment observed by the caller (CLI) and passed into extraction.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BuildEnv {
    pub index_source: IndexSource,
    pub requested_source: RequestSource,
    pub rust_analyzer_command: Option<String>,
    pub rust_analyzer_version: Option<String>,
    pub scip_cache_hit: Option<bool>,
    pub target_triple: Option<String>,
    pub target_source: Option<String>,
    /// Populated when `.cargo/config.toml` sets multiple `[build].target` triples so we do not
    /// mislabel the target as host.
    pub target_multi: Option<Vec<String>>,
    pub target_cfg: Option<TargetCfg>,
    pub cfg_source: Option<String>,
}

impl BuildEnv {
    /// Default environment when `atlas_extract::extract` is called directly without CLI probing.
    pub fn direct(config: &Config) -> Self {
        let req = FeatureRequest::from_index_config(config.index.as_ref());
        let requested_source = if req.is_default() {
            RequestSource::Default
        } else {
            RequestSource::AtlasToml
        };
        Self {
            index_source: IndexSource::Direct,
            requested_source,
            ..Self::default()
        }
    }
}

/// Requested feature options recorded in the report.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestedFeaturesReport {
    pub source: RequestSource,
    pub features: Vec<String>,
    pub all_features: bool,
    pub no_default_features: bool,
}

/// Observed rust-analyzer command and version (unknown for external `--scip`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RustAnalyzerReport {
    pub status: ConditionStatus,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_hit: Option<bool>,
}

/// Observed target triple (unknown for external `--scip` or unprobed runs).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetReport {
    pub status: ConditionStatus,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub triple: Option<String>,
}

/// Observed compiler/target cfg flags and key-value pairs (from `rustc --print=cfg` and any
/// `--cfg` flags in `RUSTFLAGS`). Does not assert unprobed indexer defaults such as `cfg(test)`
/// or dev-dependency unification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CfgReport {
    pub status: ConditionStatus,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flags: Option<BTreeSet<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub values: Option<BTreeMap<String, BTreeSet<String>>>,
}

/// Target scope classification for reporting per-target feature activation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum TargetScope {
    Product,
    Test,
    Example,
    Bench,
    Other,
}

/// Per-target effective feature summary inside a workspace package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetFeatureReport {
    pub name: String,
    pub kind: Vec<String>,
    pub src_path: String,
    pub scope: TargetScope,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub required_features: Vec<String>,
    pub product_features: Vec<String>,
    pub dev_features: Vec<String>,
    pub active_in_product: bool,
    pub active_in_dev: bool,
}

/// Per-package effective feature summary separating product builds from dev/test builds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PackageFeatureReport {
    pub package: String,
    pub dev_only: bool,
    pub declared_features: Vec<String>,
    pub product_features: Vec<String>,
    pub dev_features: Vec<String>,
    pub dev_only_features: Vec<String>,
    pub targets: Vec<TargetFeatureReport>,
}

/// Workspace-wide effective features report with provenance status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceFeaturesReport {
    pub status: ConditionStatus,
    pub source: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub packages: Vec<PackageFeatureReport>,
}

/// Complete build condition provenance attached to [`crate::BuildReport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildConditions {
    pub index_source: IndexSource,
    pub requested: RequestedFeaturesReport,
    pub rust_analyzer: RustAnalyzerReport,
    pub target: TargetReport,
    pub cfg: CfgReport,
    /// Effective workspace features: `estimated` from `--no-deps` workspace resolution for normal
    /// and direct runs, `unknown` for external `--scip` (where the actual index features cannot be
    /// verified).
    pub workspace_features: WorkspaceFeaturesReport,
    /// Present only for external `--scip` when workspace metadata is available: a separate
    /// request-based estimate computed from `--no-deps` metadata and requested options, kept
    /// distinct from the `unknown` actual external SCIP feature set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requested_feature_estimate: Option<WorkspaceFeaturesReport>,
    pub unknowns: Vec<String>,
}

fn target_scope(target: &Target, dev_only_pkg: bool) -> TargetScope {
    if target.kind.iter().any(|k| k == "test") {
        return TargetScope::Test;
    }
    if target.kind.iter().any(|k| k == "example") {
        return TargetScope::Example;
    }
    if target.kind.iter().any(|k| k == "bench") {
        return TargetScope::Bench;
    }
    let is_prod_kind = target.kind.iter().any(|k| {
        matches!(
            k.as_str(),
            "lib" | "rlib" | "dylib" | "cdylib" | "staticlib" | "proc-macro" | "bin"
        )
    });
    if is_prod_kind {
        if dev_only_pkg {
            TargetScope::Test
        } else {
            TargetScope::Product
        }
    } else {
        TargetScope::Other
    }
}

/// Builds the D5 provenance record from the observed [`BuildEnv`], [`Workspace`], requested
/// [`FeatureRequest`], and resolved workspace features.
pub fn build_report(
    env: &BuildEnv,
    ws: &Workspace,
    req: &FeatureRequest,
    resolved: Option<&ResolvedFeatures>,
) -> BuildConditions {
    let mut unknowns = Vec::new();
    let requested = RequestedFeaturesReport {
        source: env.requested_source,
        features: req.features.clone(),
        all_features: req.all_features,
        no_default_features: req.no_default_features,
    };

    let rust_analyzer = analyzer_report(env, &mut unknowns);
    let target = target_report(env, &mut unknowns);
    let cfg = cfg_report(env, &mut unknowns);
    let (workspace_features, requested_feature_estimate) = match (env.index_source, resolved) {
        (IndexSource::ExternalScip, res) => {
            unknowns.push("workspaceFeatures: 외부 --scip 파일 생성 시 실제 적용된 cargo feature와 dev-dependency 범위를 확인할 수 없음".into());
            let actual = WorkspaceFeaturesReport {
                status: ConditionStatus::Unknown,
                source: "external-scip".into(),
                packages: Vec::new(),
            };
            let estimate = res.map(|r| WorkspaceFeaturesReport {
                status: ConditionStatus::Estimated,
                source: "workspace-resolver (cargo metadata --no-deps + requested options; external --scip unverified)".into(),
                packages: build_packages(ws, r),
            });
            (actual, estimate)
        }
        (IndexSource::RustAnalyzer, Some(res)) => (
            WorkspaceFeaturesReport {
                status: ConditionStatus::Estimated,
                source: "workspace-resolver (cargo metadata --no-deps + requested options)".into(),
                packages: build_packages(ws, res),
            },
            None,
        ),
        (IndexSource::Direct, Some(res)) => (
            WorkspaceFeaturesReport {
                status: ConditionStatus::Estimated,
                source: "workspace-resolver (cargo metadata --no-deps + config)".into(),
                packages: build_packages(ws, res),
            },
            None,
        ),
        (_, None) => {
            unknowns.push(
                "workspaceFeatures: workspace 메타데이터에 feature/의존성 정보가 없음".into(),
            );
            (
                WorkspaceFeaturesReport {
                    status: ConditionStatus::Unknown,
                    source: "missing-workspace-metadata".into(),
                    packages: Vec::new(),
                },
                None,
            )
        }
    };

    BuildConditions {
        index_source: env.index_source,
        requested,
        rust_analyzer,
        target,
        cfg,
        workspace_features,
        requested_feature_estimate,
        unknowns,
    }
}

fn analyzer_report(env: &BuildEnv, unknowns: &mut Vec<String>) -> RustAnalyzerReport {
    match env.index_source {
        IndexSource::RustAnalyzer => {
            if env.rust_analyzer_version.is_none() {
                unknowns
                    .push("rustAnalyzer.version: rust-analyzer --version을 확인하지 못함".into());
            }
            RustAnalyzerReport {
                status: ConditionStatus::Observed,
                source: "rust-analyzer".into(),
                command: env.rust_analyzer_command.clone(),
                version: env.rust_analyzer_version.clone(),
                cache_hit: env.scip_cache_hit,
            }
        }
        IndexSource::ExternalScip => {
            unknowns.push("rustAnalyzer: 외부 --scip 파일의 색인기와 버전을 알 수 없음".into());
            RustAnalyzerReport {
                status: ConditionStatus::Unknown,
                source: "external-scip".into(),
                command: None,
                version: None,
                cache_hit: None,
            }
        }
        IndexSource::Direct => {
            unknowns.push("rustAnalyzer: 직접 추출 호출이라 색인기 실행 정보를 알 수 없음".into());
            RustAnalyzerReport {
                status: ConditionStatus::Unknown,
                source: "direct".into(),
                command: None,
                version: None,
                cache_hit: None,
            }
        }
    }
}

fn target_report(env: &BuildEnv, unknowns: &mut Vec<String>) -> TargetReport {
    match (&env.index_source, &env.target_triple, &env.target_multi) {
        (IndexSource::ExternalScip, _, _) => {
            unknowns
                .push("target: 외부 --scip 파일 생성 시 사용한 target triple을 알 수 없음".into());
            TargetReport {
                status: ConditionStatus::Unknown,
                source: "external-scip".into(),
                triple: None,
            }
        }
        (_, Some(triple), _) => TargetReport {
            status: ConditionStatus::Observed,
            source: env
                .target_source
                .clone()
                .unwrap_or_else(|| "rustc -vV".into()),
            triple: Some(triple.clone()),
        },
        (IndexSource::RustAnalyzer, None, Some(targets)) => {
            let joined = targets.join(", ");
            unknowns.push(format!(
                "target: .cargo/config.toml에 복수 target이 설정되어 단일 target triple을 특정할 수 없음 ({joined})"
            ));
            TargetReport {
                status: ConditionStatus::Unknown,
                source: format!(".cargo/config.toml (multi-target: {joined})"),
                triple: None,
            }
        }
        (IndexSource::RustAnalyzer, None, None) => {
            unknowns.push(
                "target: 실행한 rust-analyzer에 대응하는 rustc target triple을 확인하지 못함"
                    .into(),
            );
            TargetReport {
                status: ConditionStatus::Unknown,
                source: "unprobed".into(),
                triple: None,
            }
        }
        (IndexSource::Direct, None, _) => {
            unknowns.push("target: 직접 추출 호출이라 target triple을 알 수 없음".into());
            TargetReport {
                status: ConditionStatus::Unknown,
                source: "direct".into(),
                triple: None,
            }
        }
    }
}

fn cfg_report(env: &BuildEnv, unknowns: &mut Vec<String>) -> CfgReport {
    match (&env.index_source, &env.target_cfg, &env.target_multi) {
        (IndexSource::ExternalScip, _, _) => {
            unknowns.push(
                "cfg: 외부 --scip 파일 생성 시 활성 cfg(플랫폼·rustc 플래그)를 알 수 없음".into(),
            );
            CfgReport {
                status: ConditionStatus::Unknown,
                source: "external-scip".into(),
                flags: None,
                values: None,
            }
        }
        (_, Some(tc), _) => CfgReport {
            status: ConditionStatus::Observed,
            source: env
                .cfg_source
                .clone()
                .unwrap_or_else(|| "rustc --print=cfg".into()),
            flags: Some(tc.flags.clone()),
            values: Some(tc.values.clone()),
        },
        (IndexSource::RustAnalyzer, None, Some(_)) => {
            unknowns.push(
                "cfg: .cargo/config.toml에 복수 target이 설정되어 단일 target cfg를 특정할 수 없음"
                    .into(),
            );
            CfgReport {
                status: ConditionStatus::Unknown,
                source: ".cargo/config.toml (multi-target)".into(),
                flags: None,
                values: None,
            }
        }
        (IndexSource::RustAnalyzer, None, None) => {
            unknowns.push(
                "cfg: 실행한 rust-analyzer에 대응하는 rustc --print=cfg를 확인하지 못함".into(),
            );
            CfgReport {
                status: ConditionStatus::Unknown,
                source: "unprobed".into(),
                flags: None,
                values: None,
            }
        }
        (IndexSource::Direct, None, _) => {
            unknowns.push("cfg: 직접 추출 호출이라 활성 target cfg를 알 수 없음".into());
            CfgReport {
                status: ConditionStatus::Unknown,
                source: "direct".into(),
                flags: None,
                values: None,
            }
        }
    }
}

fn build_packages(ws: &Workspace, res: &ResolvedFeatures) -> Vec<PackageFeatureReport> {
    let dev_only_set = ws.dev_only_crates();
    ws.packages
        .iter()
        .map(|p| {
            let dev_only = dev_only_set.contains(p.name.as_str());
            let declared_features: Vec<String> = p
                .features
                .as_ref()
                .map(|m| m.keys().cloned().collect())
                .unwrap_or_default();
            let prod_set = res.product.get(&p.name);
            let dev_set = res.dev.get(&p.name);
            let product_features: Vec<String> = prod_set
                .map(|s| s.iter().cloned().collect())
                .unwrap_or_default();
            let dev_features: Vec<String> = dev_set
                .map(|s| s.iter().cloned().collect())
                .unwrap_or_default();
            let dev_only_features: Vec<String> = dev_set
                .map(|ds| {
                    ds.iter()
                        .filter(|f| !prod_set.is_some_and(|ps| ps.contains(*f)))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            let targets = p
                .targets
                .iter()
                .map(|t| {
                    let scope = target_scope(t, dev_only);
                    let req_in_prod = t
                        .required_features
                        .iter()
                        .all(|f| prod_set.is_some_and(|ps| ps.contains(f)));
                    let req_in_dev = t
                        .required_features
                        .iter()
                        .all(|f| dev_set.is_some_and(|ds| ds.contains(f)));
                    TargetFeatureReport {
                        name: t.name.clone(),
                        kind: t.kind.clone(),
                        src_path: t.src_path.clone(),
                        scope,
                        required_features: t.required_features.clone(),
                        product_features: if scope == TargetScope::Product {
                            product_features.clone()
                        } else {
                            Vec::new()
                        },
                        dev_features: dev_features.clone(),
                        active_in_product: scope == TargetScope::Product && req_in_prod,
                        active_in_dev: req_in_dev,
                    }
                })
                .collect();
            PackageFeatureReport {
                package: p.name.clone(),
                dev_only,
                declared_features,
                product_features,
                dev_features,
                dev_only_features,
                targets,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cargo_config_target_with_toml_parser() {
        assert_eq!(
            parse_cargo_config_target("[build]\ntarget = \"wasm32-unknown-unknown\"\n"),
            Some(CargoConfigTarget::Single("wasm32-unknown-unknown".into()))
        );
        assert_eq!(
            parse_cargo_config_target("[build]\ntarget = 'x86_64-unknown-linux-gnu'\n"),
            Some(CargoConfigTarget::Single("x86_64-unknown-linux-gnu".into()))
        );
        assert_eq!(
            parse_cargo_config_target("build.target = 'aarch64-apple-darwin'\n"),
            Some(CargoConfigTarget::Single("aarch64-apple-darwin".into()))
        );
        assert_eq!(
            parse_cargo_config_target("[build]\ntarget = ['x86_64-unknown-linux-gnu']\n"),
            Some(CargoConfigTarget::Single("x86_64-unknown-linux-gnu".into()))
        );
        assert_eq!(
            parse_cargo_config_target(
                "[build]\ntarget = ['x86_64-unknown-linux-gnu', \"aarch64-unknown-linux-gnu\"]\n"
            ),
            Some(CargoConfigTarget::Multiple(vec![
                "x86_64-unknown-linux-gnu".into(),
                "aarch64-unknown-linux-gnu".into(),
            ]))
        );
        assert_eq!(
            parse_cargo_config_target("[build]\ntarget = []\n"),
            Some(CargoConfigTarget::Unset)
        );
        assert_eq!(
            parse_cargo_config_target("[net]\ngit-fetch-with-cli = true\n"),
            Some(CargoConfigTarget::Unset)
        );
        assert_eq!(parse_cargo_config_target("not valid = [toml"), None);
    }

    #[test]
    fn distinguishes_estimated_unknown_and_multi_target_provenance() {
        let ws = Workspace::from_metadata(
            r#"{
                "workspace_root": "/w",
                "packages": [{
                    "name": "app",
                    "manifest_path": "/w/Cargo.toml",
                    "description": null,
                    "features": {"sim": []},
                    "targets": [{"name": "app", "kind": ["bin"], "src_path": "/w/src/main.rs"}],
                    "dependencies": [{"name": "app", "kind": "dev", "features": ["sim"]}]
                }]
            }"#,
        )
        .expect("ws");
        let req = FeatureRequest::default();
        let resolved = ws.resolve_features(&req, None, None).expect("resolved");

        // Normal rust-analyzer run: workspaceFeatures is `estimated` (not `observed`), no
        // requestedFeatureEstimate, and cfg has no unprobed cfg(test)/dev-dep booleans.
        let ra_env = BuildEnv {
            index_source: IndexSource::RustAnalyzer,
            requested_source: RequestSource::Default,
            rust_analyzer_command: Some("rust-analyzer".into()),
            rust_analyzer_version: Some("rust-analyzer 1.99.1".into()),
            scip_cache_hit: Some(false),
            target_triple: Some("x86_64-pc-windows-msvc".into()),
            target_source: Some("rustc -vV".into()),
            target_multi: None,
            target_cfg: Some(TargetCfg::from_rustc_print_cfg("windows\n")),
            cfg_source: Some("rustc --print=cfg".into()),
        };
        let ra_rep = build_report(&ra_env, &ws, &req, Some(&resolved));
        assert_eq!(ra_rep.workspace_features.status, ConditionStatus::Estimated);
        assert!(ra_rep.requested_feature_estimate.is_none());
        let ra_json = serde_json::to_value(&ra_rep).unwrap();
        assert!(ra_json["cfg"].get("indexerSetsCfgTest").is_none());
        assert!(ra_json["cfg"].get("indexerIncludesDevDeps").is_none());

        // Direct run: workspaceFeatures is also `estimated`.
        let direct_rep = build_report(
            &BuildEnv::direct(&Config::default()),
            &ws,
            &req,
            Some(&resolved),
        );
        assert_eq!(
            direct_rep.workspace_features.status,
            ConditionStatus::Estimated
        );
        assert!(direct_rep.requested_feature_estimate.is_none());

        // External --scip: actual workspaceFeatures is `unknown` (empty packages), and the
        // request-based estimate is kept separate under `requestedFeatureEstimate`.
        let scip_env = BuildEnv {
            index_source: IndexSource::ExternalScip,
            requested_source: RequestSource::Default,
            ..BuildEnv::default()
        };
        let scip_rep = build_report(&scip_env, &ws, &req, Some(&resolved));
        assert_eq!(scip_rep.workspace_features.status, ConditionStatus::Unknown);
        assert!(scip_rep.workspace_features.packages.is_empty());
        let est = scip_rep
            .requested_feature_estimate
            .as_ref()
            .expect("separate request-based estimate");
        assert_eq!(est.status, ConditionStatus::Estimated);
        assert_eq!(est.packages.len(), 1);
        assert_eq!(est.packages[0].dev_only_features, ["sim"]);

        // Multi-target `.cargo/config.toml`: target and cfg stay `unknown` rather than host.
        let multi_env = BuildEnv {
            index_source: IndexSource::RustAnalyzer,
            requested_source: RequestSource::Default,
            rust_analyzer_command: Some("rust-analyzer".into()),
            rust_analyzer_version: Some("rust-analyzer 1.99.1".into()),
            scip_cache_hit: Some(false),
            target_triple: None,
            target_source: None,
            target_multi: Some(vec![
                "x86_64-unknown-linux-gnu".into(),
                "aarch64-unknown-linux-gnu".into(),
            ]),
            target_cfg: None,
            cfg_source: None,
        };
        let multi_rep = build_report(&multi_env, &ws, &req, Some(&resolved));
        assert_eq!(multi_rep.target.status, ConditionStatus::Unknown);
        assert_eq!(multi_rep.target.triple, None);
        assert!(multi_rep.target.source.contains("multi-target"));
        assert_eq!(multi_rep.cfg.status, ConditionStatus::Unknown);
        assert!(multi_rep.unknowns.iter().any(|u| u.contains("복수 target")));
    }
}
