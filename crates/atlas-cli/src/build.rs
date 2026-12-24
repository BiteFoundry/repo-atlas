//! `repo-atlas build`: a Rust workspace → atlas data, through `rust-analyzer scip`.
mod features;
mod history;
mod probe;
mod report;
mod scip;
mod snapshot;

#[cfg(test)]
mod tests;

use anyhow::{Context, bail};
use atlas_common::config::{Config, IndexConfig};
use atlas_extract::cfg::TargetCfg;
use atlas_extract::conditions::{
    BuildEnv, CargoConfigTarget, IndexSource, RequestSource, parse_cargo_config_target,
};
use atlas_extract::{BuildReport, Input, index::Index, workspace::Workspace};
use atlas_model::schema::{Atlas, BaseCommit, FileChange, FunctionMetrics, IndexSettings, Repo};
pub use features::Features;
pub use report::text;
pub(crate) use scip::resolve_ra;
use snapshot::{Snapshot, single_job_requested};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

pub struct Options {
    pub dir: PathBuf,
    pub scip: Option<PathBuf>,
    pub name: Option<String>,
    pub library: bool,
    pub rust_analyzer: Option<String>,
    /// atlas.toml; by default the one in `dir` if there is one
    pub config: Option<PathBuf>,
    /// `A..B`: snapshot A, then each first-parent commit up to B
    pub commits: Option<String>,
    /// the last N first-parent commits (`HEAD~N..HEAD`)
    pub last: Option<usize>,
    /// existing data with history: the first-parent commits after its last one are added
    pub append: Option<PathBuf>,
    /// with `append`: the last commit to add (HEAD by default)
    pub to: Option<String>,
    /// history: how many commits are indexed at the same time, each in its own worktree
    pub jobs: usize,
    /// the cargo feature options given on the command line; they replace atlas.toml's `[index]`
    pub features: Option<Features>,
    /// MIR alone, without the LLVM IR compile (`--no-ir`)
    pub no_ir: bool,
    /// the SCIP cache folder (`--cache-dir`), for a checkout the same as its commit; none: no
    /// cache unless `REPO_ATLAS_SCIP_CACHE` names one
    pub cache_dir: Option<PathBuf>,
}

/// `--no-code` (B8): every function body goes, and what the tools read from it stays as
/// `signature`, `metrics` and `endLine`. `hash` is still the body's.
pub(crate) fn strip_code(atlas: &mut Atlas) {
    let deltas =
        (atlas.commits.iter_mut().flatten()).filter_map(|c| c.delta.as_mut()?.functions.as_mut());
    let changed = deltas.flat_map(|d| d.added.iter_mut().chain(d.modified.iter_mut()).flatten());
    for f in atlas.base.functions.iter_mut().chain(changed) {
        if f.code.is_empty() {
            continue;
        }
        let m = atlas_engine::StaticMetrics::of(f);
        // the declaration ends at the body's `{`; code without one (Python, a plain script) would
        // go into the signature whole, so only its first line does
        let head = if f.file.ends_with(".py") || !f.code.contains('{') {
            f.code.lines().next().unwrap_or_default()
        } else {
            &f.code
        };
        f.signature
            .get_or_insert_with(|| atlas_engine::extract_signature(head));
        f.metrics.get_or_insert(FunctionMetrics {
            cyclomatic: m.cyclomatic,
            max_nesting: m.max_nesting,
            params: m.params,
            loop_depth: (m.loop_depth > 0).then_some(m.loop_depth),
        });
        // the line count was the code's when no end line was recorded
        f.end_line.get_or_insert(f.line + m.lines.max(1) - 1);
        f.code = String::new();
    }
    atlas.no_code = Some(true);
}

pub enum Outcome {
    Built(Box<Built>),
    /// `--append` found no commit after the data's last one
    UpToDate {
        last: String,
    },
}

pub struct Built {
    pub atlas: Atlas,
    /// the last snapshot's report
    pub report: BuildReport,
    /// the rust-analyzer command used to index (`None` when `--scip` was given)
    pub rust_analyzer: Option<String>,
    /// snapshots extracted (1 without history)
    pub snapshots: usize,
    /// with `--append`: the data's commits after it (snapshots is the commits added)
    pub commits_total: Option<usize>,
    /// (step, seconds)
    pub times: Vec<(&'static str, f64)>,
}

fn load_config(o: &Options) -> anyhow::Result<Config> {
    let path = match &o.config {
        Some(p) => p.clone(),
        None => {
            let p = o.dir.join("atlas.toml");
            if !p.exists() {
                return Ok(Config::default());
            }
            p
        }
    };
    let text =
        std::fs::read_to_string(&path).with_context(|| format!("{} 읽기 실패", path.display()))?;
    Ok(Config::from_toml(&text)?)
}

fn build_config(o: &Options) -> anyhow::Result<(Config, Features)> {
    let mut config = load_config(o)?;
    // the command line's feature options replace atlas.toml's as a whole
    if let Some(f) = &o.features {
        config.index = Some(f.to_config());
    }
    let features = Features::of(&config);
    if features.all && (features.no_default || !features.list.is_empty()) {
        bail!(
            "--all-features는 --features, --no-default-features와 함께 쓸 수 없음 (atlas.toml의 [index]도 같음)"
        );
    }
    Ok((config, features))
}

/// Options that hold ([`check`]) and what was read to tell.
pub struct Checked {
    config: Config,
    features: Features,
    work: Work,
}

enum Work {
    /// the checkout as it is, with the `--scip` index
    Current(Option<Vec<u8>>),
    /// the commits of `--commits` or `--last`
    Range(Vec<String>),
    Append(history::Append),
}

/// Every error of the options, the configuration and the files they name, before anything is
/// written or indexed.
pub fn check(o: &Options) -> anyhow::Result<Checked> {
    let (config, features) = build_config(o)?;
    let work = check_work(o, &config)?;
    Ok(Checked {
        config,
        features,
        work,
    })
}

fn check_work(o: &Options, config: &Config) -> anyhow::Result<Work> {
    if let Some(path) = &o.append {
        if o.commits.is_some() || o.last.is_some() || o.scip.is_some() {
            bail!("--append는 --commits, --last, --scip과 함께 쓸 수 없음");
        }
        return Ok(Work::Append(history::Append::read(o, config, path)?));
    }
    if o.to.is_some() {
        bail!("--to는 --append와 함께만 씀");
    }
    let range = match (&o.commits, o.last) {
        (Some(_), Some(_)) => bail!("--commits와 --last는 함께 쓸 수 없음"),
        (Some(r), None) => Some(r.clone()),
        (None, Some(n)) => Some(format!("HEAD~{n}..HEAD")),
        (None, None) => None,
    };
    if let Some(range) = range {
        return Ok(Work::Range(history::range_commits(o, &range)?));
    }
    let scip = (o.scip.as_ref())
        .map(|p| std::fs::read(p).with_context(|| format!("{} 읽기 실패", p.display())))
        .transpose()?;
    // of a history each commit has its own; the snapshot reads the metadata itself
    let features = Features::of(config);
    if !features.list.is_empty() {
        let (_, metadata) = Workspace::load_with_metadata(&o.dir)
            .with_context(|| format!("{} 의 cargo workspace", o.dir.display()))?;
        features::check_features(&metadata, &features)?;
    }
    Ok(Work::Current(scip))
}

pub fn run(o: &Options, checked: Checked) -> anyhow::Result<Outcome> {
    let Checked {
        config,
        features,
        work,
    } = checked;
    match work {
        Work::Current(scip) => build_current(o, &config, features, scip),
        Work::Range(shas) => history::build_range(o, &config, features, &shas),
        Work::Append(append) => history::append(o, &config, append),
    }
}

fn build_current(
    o: &Options,
    config: &Config,
    features: Features,
    scip: Option<Vec<u8>>,
) -> anyhow::Result<Outcome> {
    let mut times = Vec::new();
    let commit = crate::head_commit(&o.dir);
    let (mut atlas, report, rust_analyzer) = Snapshot {
        dir: &o.dir,
        o,
        config,
        ra_override: None,
        target_dir: None,
        allow_overlap: !single_job_requested(),
    }
    .extract(scip, commit, &mut times)?;
    atlas.index = features.settings();
    Ok(Outcome::Built(Box::new(Built {
        atlas,
        report,
        rust_analyzer,
        snapshots: 1,
        commits_total: None,
        times,
    })))
}

/// The working tree at `dir` as one snapshot for `repo-atlas update`, indexed with the cargo
/// feature options `base` was built with.
pub(crate) fn rust_snapshot_for_update(
    dir: &Path,
    base: &Atlas,
    config: Option<&Path>,
    no_ir: bool,
) -> anyhow::Result<Atlas> {
    let options = Options {
        dir: dir.into(),
        scip: None,
        name: Some(base.repo.name.clone()),
        library: base.repo.library == Some(true),
        rust_analyzer: None,
        config: config.map(Into::into),
        commits: None,
        last: None,
        append: None,
        to: None,
        jobs: 1,
        features: Some(Features::from_settings(base.index.as_ref())),
        no_ir,
        cache_dir: None,
    };
    match run(&options, check(&options)?)? {
        Outcome::Built(mut b) => {
            b.atlas.repo.library = base.repo.library;
            Ok(b.atlas)
        }
        Outcome::UpToDate { .. } => unreachable!("only --append is up to date"),
    }
}
