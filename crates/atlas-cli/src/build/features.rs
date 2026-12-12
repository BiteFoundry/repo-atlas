use super::*;

/// The cargo feature options the workspace is indexed with (`--features`, `--all-features`,
/// `--no-default-features`, or atlas.toml's `[index]`). The default is what cargo builds
/// without options.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Features {
    /// sorted, each once
    pub list: Vec<String>,
    pub all: bool,
    pub no_default: bool,
}

impl Features {
    /// `list` as cargo takes it: names separated by commas or spaces, in one value or several.
    pub fn new(list: &[String], all: bool, no_default: bool) -> Self {
        let mut list: Vec<String> = list
            .iter()
            .flat_map(|s| s.split(|c: char| c == ',' || c.is_whitespace()))
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect();
        list.sort();
        list.dedup();
        Self {
            list,
            all,
            no_default,
        }
    }

    pub fn is_default(&self) -> bool {
        self.list.is_empty() && !self.all && !self.no_default
    }

    /// The setting of `config` (atlas.toml's `[index]`, or the command line's put there).
    pub(super) fn of(config: &Config) -> Self {
        config.index.as_ref().map_or_else(Self::default, |c| {
            Self::new(&c.features, c.all_features, c.no_default_features)
        })
    }

    pub(super) fn to_config(&self) -> IndexConfig {
        IndexConfig {
            features: self.list.clone(),
            all_features: self.all,
            no_default_features: self.no_default,
        }
    }

    /// What the data records (`index`); none for the default.
    pub fn settings(&self) -> Option<IndexSettings> {
        (!self.is_default()).then(|| IndexSettings {
            features: (!self.list.is_empty()).then(|| self.list.clone()),
            all_features: self.all.then_some(true),
            no_default_features: self.no_default.then_some(true),
        })
    }

    pub fn from_settings(s: Option<&IndexSettings>) -> Self {
        s.map_or_else(Self::default, |s| {
            Self::new(
                s.features.as_deref().unwrap_or_default(),
                s.all_features == Some(true),
                s.no_default_features == Some(true),
            )
        })
    }

    /// As options of `repo-atlas build` and cargo: `--no-default-features --features a,b`.
    pub fn args(&self) -> String {
        let mut parts = Vec::new();
        if self.all {
            parts.push("--all-features".to_string());
        }
        if self.no_default {
            parts.push("--no-default-features".to_string());
        }
        if !self.list.is_empty() {
            parts.push(format!("--features {}", self.list.join(",")));
        }
        if parts.is_empty() {
            "기본 feature(옵션 없음)".into()
        } else {
            parts.join(" ")
        }
    }

    /// rust-analyzer's settings for `scip --config-path`. `cargo.features` and
    /// `cargo.noDefaultFeatures` go to its `cargo metadata` and to the `cargo check` it runs for
    /// the build scripts (OUT_DIR) and proc macros.
    pub(super) fn ra_config(&self) -> serde_json::Value {
        let features = if self.all {
            serde_json::json!("all")
        } else {
            serde_json::json!(self.list)
        };
        serde_json::json!({ "cargo": { "features": features, "noDefaultFeatures": self.no_default } })
    }
}

/// The names of `list` cargo refuses for the workspace of `metadata` (`cargo metadata --no-deps`,
/// so its packages are the members), with why. Like cargo on the workspace: a plain name is
/// turned on in every member that has it and must be in one; `pkg/name` with a member `pkg` must
/// be one of its features; `dep/name` otherwise needs a member depending on `dep` (the
/// dependency's own features are not in this output).
pub(super) fn unknown_features(metadata: &serde_json::Value, list: &[String]) -> Vec<String> {
    let packages = metadata["packages"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    let has = |p: &serde_json::Value, f: &str| p["features"].get(f).is_some();
    let mut out = Vec::new();
    for name in list {
        match name.split_once('/') {
            None => {
                if !packages.iter().any(|p| has(p, name)) {
                    out.push(format!("{name}: 이 feature가 있는 workspace 패키지가 없음"));
                }
            }
            Some((pkg, f)) => match packages.iter().find(|p| p["name"] == pkg) {
                Some(p) if !has(p, f) => {
                    out.push(missing_feature(name, pkg, f, p));
                }
                Some(_) => {}
                None => {
                    let depends = packages.iter().any(|p| {
                        p["dependencies"].as_array().into_iter().flatten().any(|d| {
                            d["rename"]
                                .as_str()
                                .unwrap_or(d["name"].as_str().unwrap_or(""))
                                == pkg
                        })
                    });
                    if !depends {
                        out.push(format!(
                            "{name}: {pkg}는 workspace 패키지도 그 의존성도 아님"
                        ));
                    }
                }
            },
        }
    }
    out
}

fn missing_feature(name: &str, pkg: &str, f: &str, p: &serde_json::Value) -> String {
    let mut known: Vec<&str> = p["features"]
        .as_object()
        .map(|m| m.keys().map(String::as_str).collect())
        .unwrap_or_default();
    known.retain(|k| *k != "default");
    format!(
        "{name}: 패키지 {pkg}에 feature {f}가 없음 (있는 것: {})",
        if known.is_empty() {
            "없음".to_string()
        } else {
            known.join(", ")
        }
    )
}

/// Checks the feature names before indexing. rust-analyzer does not stop on a name cargo refuses:
/// it indexes the workspace without its dependencies (`cargo metadata --no-deps`) and exits 0.
pub(super) fn check_features(dir: &Path, f: &Features) -> anyhow::Result<()> {
    if f.list.is_empty() {
        return Ok(());
    }
    let out = std::process::Command::new("cargo")
        .args([
            "metadata",
            "--format-version",
            "1",
            "--no-deps",
            "--offline",
        ])
        .current_dir(dir)
        .output()
        .context("cargo metadata 실행 실패")?;
    if !out.status.success() {
        bail!(
            "cargo metadata 실패: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let metadata: serde_json::Value =
        serde_json::from_slice(&out.stdout).context("cargo metadata 출력 형식")?;
    let bad = unknown_features(&metadata, &f.list);
    if !bad.is_empty() {
        bail!("cargo가 받지 않는 feature: {}", bad.join("; "));
    }
    Ok(())
}
