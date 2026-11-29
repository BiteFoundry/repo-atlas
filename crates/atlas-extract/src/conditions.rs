//! Build condition provenance (D5): separates requested Cargo feature options from observed
//! indexer/compiler conditions (rust-analyzer command & version, target triple, active `cfg`,
//! per-package and per-target effective features across product vs dev/test scopes) and marks
//! unobservable fields as unknown (for example, when reading an external `--scip` file).
use crate::cfg::TargetCfg;
use crate::config::Config;
use crate::workspace::{FeatureRequest, ResolvedFeatures, Target, Workspace};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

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

/// Observed compiler/target cfg flags and key-value pairs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CfgReport {
    pub status: ConditionStatus,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flags: Option<BTreeSet<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub values: Option<BTreeMap<String, BTreeSet<String>>>,
    /// Whether the indexer sets `cfg(test)` on local crates during indexing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub indexer_sets_cfg_test: Option<bool>,
    /// Whether the indexer unifies dev-dependencies during indexing (`cargo metadata` default).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub indexer_includes_dev_deps: Option<bool>,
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
    pub workspace_features: WorkspaceFeaturesReport,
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

    let rust_analyzer = match env.index_source {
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
    };

    let target = match (&env.index_source, &env.target_triple) {
        (IndexSource::ExternalScip, _) => {
            unknowns
                .push("target: 외부 --scip 파일 생성 시 사용한 target triple을 알 수 없음".into());
            TargetReport {
                status: ConditionStatus::Unknown,
                source: "external-scip".into(),
                triple: None,
            }
        }
        (_, Some(triple)) => TargetReport {
            status: ConditionStatus::Observed,
            source: env
                .target_source
                .clone()
                .unwrap_or_else(|| "rustc -vV".into()),
            triple: Some(triple.clone()),
        },
        (IndexSource::RustAnalyzer, None) => {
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
        (IndexSource::Direct, None) => {
            unknowns.push("target: 직접 추출 호출이라 target triple을 알 수 없음".into());
            TargetReport {
                status: ConditionStatus::Unknown,
                source: "direct".into(),
                triple: None,
            }
        }
    };

    let cfg = match (&env.index_source, &env.target_cfg) {
        (IndexSource::ExternalScip, _) => {
            unknowns.push("cfg: 외부 --scip 파일 생성 시 활성 cfg(플랫폼·rustc 플래그·test 여부)를 알 수 없음".into());
            CfgReport {
                status: ConditionStatus::Unknown,
                source: "external-scip".into(),
                flags: None,
                values: None,
                indexer_sets_cfg_test: None,
                indexer_includes_dev_deps: None,
            }
        }
        (_, Some(tc)) => CfgReport {
            status: ConditionStatus::Observed,
            source: env
                .cfg_source
                .clone()
                .unwrap_or_else(|| "rustc --print=cfg".into()),
            flags: Some(tc.flags.clone()),
            values: Some(tc.values.clone()),
            indexer_sets_cfg_test: (env.index_source == IndexSource::RustAnalyzer).then_some(true),
            indexer_includes_dev_deps: (env.index_source == IndexSource::RustAnalyzer)
                .then_some(true),
        },
        (IndexSource::RustAnalyzer, None) => {
            unknowns.push(
                "cfg: 실행한 rust-analyzer에 대응하는 rustc --print=cfg를 확인하지 못함".into(),
            );
            CfgReport {
                status: ConditionStatus::Unknown,
                source: "unprobed".into(),
                flags: None,
                values: None,
                indexer_sets_cfg_test: Some(true),
                indexer_includes_dev_deps: Some(true),
            }
        }
        (IndexSource::Direct, None) => {
            unknowns.push("cfg: 직접 추출 호출이라 활성 target cfg를 알 수 없음".into());
            CfgReport {
                status: ConditionStatus::Unknown,
                source: "direct".into(),
                flags: None,
                values: None,
                indexer_sets_cfg_test: None,
                indexer_includes_dev_deps: None,
            }
        }
    };

    let workspace_features = match resolved {
        Some(res) => {
            let dev_only_set = ws.dev_only_crates();
            let packages = ws
                .packages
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
                .collect();
            let (status, source) = match env.index_source {
                IndexSource::RustAnalyzer => (
                    ConditionStatus::Observed,
                    "cargo metadata + requested options".into(),
                ),
                IndexSource::ExternalScip => {
                    unknowns.push("workspaceFeatures: 외부 --scip 파일 생성 시 실제 적용된 cargo feature와 dev-dependency 범위를 확인할 수 없음".into());
                    (
                        ConditionStatus::Estimated,
                        "cargo metadata + requested options (external --scip unverified)".into(),
                    )
                }
                IndexSource::Direct => {
                    (ConditionStatus::Observed, "cargo metadata + config".into())
                }
            };
            WorkspaceFeaturesReport {
                status,
                source,
                packages,
            }
        }
        None => {
            unknowns.push(
                "workspaceFeatures: workspace 메타데이터에 feature/의존성 정보가 없음".into(),
            );
            WorkspaceFeaturesReport {
                status: ConditionStatus::Unknown,
                source: "missing-workspace-metadata".into(),
                packages: Vec::new(),
            }
        }
    };

    BuildConditions {
        index_source: env.index_source,
        requested,
        rust_analyzer,
        target,
        cfg,
        workspace_features,
        unknowns,
    }
}
