use super::*;

use super::scip::{IndexedScip, is_standard_ra_cmd, ra_version};

pub(super) fn parse_rustc_host(vv: &str) -> Option<String> {
    vv.lines()
        .find_map(|l| l.strip_prefix("host:").map(|r| r.trim().to_string()))
        .filter(|s| !s.is_empty())
}

fn cargo_config_target(dir: &Path) -> CargoConfigTarget {
    let Some(paths) = crate::scip_cache::cargo_config_paths(dir) else {
        return CargoConfigTarget::Unset;
    };
    for path in paths {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        match parse_cargo_config_target(&text) {
            Some(CargoConfigTarget::Unset) | None => continue,
            Some(found) => return found,
        }
    }
    CargoConfigTarget::Unset
}

fn rustflags_args() -> Vec<String> {
    if let Ok(encoded) = std::env::var("CARGO_ENCODED_RUSTFLAGS")
        && !encoded.is_empty()
    {
        return encoded.split('\x1f').map(String::from).collect();
    }
    if let Ok(raw) = std::env::var("RUSTFLAGS")
        && !raw.is_empty()
    {
        return raw.split_whitespace().map(String::from).collect();
    }
    Vec::new()
}

pub(super) fn probe_build_env(
    dir: &Path,
    o: &Options,
    config: &Config,
    indexed: Option<&IndexedScip>,
) -> BuildEnv {
    let requested_source = if o.features.is_some() {
        RequestSource::Cli
    } else if !Features::of(config).is_default() {
        RequestSource::AtlasToml
    } else {
        RequestSource::Default
    };
    let Some(idx) = indexed else {
        return BuildEnv {
            index_source: IndexSource::ExternalScip,
            requested_source,
            ..BuildEnv::default()
        };
    };

    let ra_ver = idx.version.clone().or_else(|| {
        is_standard_ra_cmd(&idx.ra)
            .then(|| {
                ra_version(dir, &idx.ra)
                    .ok()
                    .flatten()
                    .map(|v| v.trim().to_string())
            })
            .flatten()
    });

    let host_triple = crate::scip_cache::rustc_for_ra(dir, &idx.ra, &["-vV"])
        .and_then(|vv| parse_rustc_host(&vv));
    let (target_triple, target_source, target_multi) = build_target(dir, host_triple.as_deref());
    let cfg_out = if target_multi.is_some() {
        None
    } else {
        match (&target_triple, &host_triple) {
            (Some(t), Some(h)) if t != h => {
                crate::scip_cache::rustc_for_ra(dir, &idx.ra, &["--print=cfg", "--target", t])
            }
            (Some(t), None) => {
                crate::scip_cache::rustc_for_ra(dir, &idx.ra, &["--print=cfg", "--target", t])
            }
            _ => crate::scip_cache::rustc_for_ra(dir, &idx.ra, &["--print=cfg"]),
        }
    };
    let (target_cfg, cfg_source) = match cfg_out {
        Some(out) => {
            let mut tc = TargetCfg::from_rustc_print_cfg(&out);
            let before = tc.clone();
            tc.apply_rustflags(rustflags_args());
            let src = if tc != before {
                "rustc --print=cfg + RUSTFLAGS"
            } else {
                "rustc --print=cfg"
            };
            (Some(tc), Some(src.to_string()))
        }
        None => (None, None),
    };

    BuildEnv {
        index_source: IndexSource::RustAnalyzer,
        requested_source,
        rust_analyzer_command: Some(idx.ra.clone()),
        rust_analyzer_version: ra_ver,
        scip_cache_hit: Some(idx.cache_hit),
        target_triple,
        target_source,
        target_multi,
        target_cfg,
        cfg_source,
    }
}

fn build_target(
    dir: &Path,
    host_triple: Option<&str>,
) -> (Option<String>, Option<String>, Option<Vec<String>>) {
    let env_target = std::env::var("CARGO_BUILD_TARGET")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if let Some(t) = env_target {
        (Some(t), Some("env:CARGO_BUILD_TARGET".to_string()), None)
    } else {
        match cargo_config_target(dir) {
            CargoConfigTarget::Single(t) => (Some(t), Some(".cargo/config.toml".to_string()), None),
            CargoConfigTarget::Multiple(ts) => (None, None, Some(ts)),
            CargoConfigTarget::Unset => match host_triple {
                Some(h) => (Some(h.to_owned()), Some("rustc -vV".to_string()), None),
                None => (None, None, None),
            },
        }
    }
}
