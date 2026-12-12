//! Two snapshots compared: changed functions and edges, the commands
//! the change reaches, the tests to run, and the PR verdict. Results are plain data; the viewer and
//! the CLI turn them into sentences.

use crate::graph::{Graph, Ids, Node, Toward};
use crate::view::View;
use atlas_model::fx::FxIndexMap;
use atlas_model::schema::{Atlas, Coupling, Edge, EdgeKind, Function, Test, TestDepKind};
use atlas_model::{History, Lang, Snapshot};
use regex::Regex;
use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

mod changes;
mod compare;
mod coverage;
mod impact;
mod tests_for;
mod verdict;

pub use changes::{Merged, changes};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ImpactKind {
    /// A command added in the compared range
    New,
    /// Reaches a changed function without crossing a channel, spawn or network boundary
    Dir,
    /// Reaches it across at least one indirect boundary
    Ind,
    /// Reaches only a function that shares data with a changed one (a coupling group)
    Data,
}

impl ImpactKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::New => "new",
            Self::Dir => "dir",
            Self::Ind => "ind",
            Self::Data => "data",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Impact<'a> {
    pub command: String,
    pub kind: ImpactKind,
    pub d: u32,
    pub ind: u32,
    /// The changed (or coupled) function the command reaches
    pub via: String,
    pub path: Vec<String>,
    /// The edges along `path`, one fewer than its functions
    pub edges: Vec<&'a Edge>,
    pub group: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Reason {
    /// The test was added in the compared range
    New,
    /// An entry function reaches a changed function in `d` steps
    Call { function: String, d: u32 },
    /// A non-graph dependency (const/static, serde type, or test-only helper) changed
    Dep { id: String, kind: TestDepKind },
    /// A repository file directly read by the test (e.g. `include_str!`) changed in git
    InputFile { path: String },
    /// The test belongs to a scope widened by an analysis gap.
    Coverage,
    /// An entry function reaches an unchanged member of a coupling group that changed
    Data { group: String, function: String },
}

#[derive(Debug, Clone, PartialEq)]
pub struct SelectedTest<'a> {
    pub record: &'a Test,
    /// Position in the latest list, or in the head snapshot for a historical test.
    pub index: usize,
    /// Target-scoped test identifier when present on the test record
    pub id: Option<String>,
    pub name: String,
    pub reason: Reason,
}

/// A test the comparison does not select.
#[derive(Debug, Clone, PartialEq)]
pub struct SkippedTest<'a> {
    pub record: &'a Test,
    /// Position in the latest list, or in the head snapshot for a historical test.
    pub index: usize,
    /// Target-scoped test identifier when present on the test record
    pub id: Option<String>,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleId {
    Deps,
    Coupling,
    Hub,
    Coverage,
    Dyn,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleLevel {
    Full,
    Widen,
    Info,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Evidence {
    Deps {
        paths: Vec<String>,
    },
    Coupling {
        groups: Vec<String>,
    },
    Hub {
        functions: Vec<String>,
        crates: Vec<String>,
    },
    Coverage {
        gaps: Vec<String>,
        paths: Vec<String>,
        binaries: BTreeSet<String>,
        packages: BTreeSet<String>,
    },
    Dyn,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Rule {
    pub id: RuleId,
    pub level: RuleLevel,
    pub hit: bool,
    pub evidence: Evidence,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Run the selected tests
    Select,
    /// Run the selected tests plus what a rule adds
    Widen,
    /// Run everything
    Full,
}

impl Verdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Select => "select",
            Self::Widen => "widen",
            Self::Full => "full",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChangedFile {
    pub path: String,
    pub add: u64,
    pub del: u64,
    pub sha: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Diff<'a> {
    pub base: usize,
    pub head: usize,
    pub base_sha: String,
    pub head_sha: String,
    pub added: Vec<String>,
    pub modified: Vec<String>,
    pub removed: Vec<String>,
    /// `from>to:kind`
    pub edges_added: Vec<String>,
    pub edges_removed: Vec<String>,
    pub commands_added: Vec<String>,
    pub files: Vec<ChangedFile>,
    pub impact: Vec<Impact<'a>>,
    pub tests: Vec<SelectedTest<'a>>,
    pub skipped: Vec<SkippedTest<'a>>,
    pub rules: Vec<Rule>,
    pub verdict: Verdict,
    /// Crates of changed hub functions, for `rdeps(...)` when the verdict widens
    pub hub_crates: Vec<String>,
}

/// How a function changed between two snapshots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Added,
    Modified,
    Removed,
}

impl Change {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Added => "add",
            Self::Modified => "mod",
            Self::Removed => "del",
        }
    }
}

use Change::{Added as Add, Modified as Mod, Removed as Del};

struct TestDef<'a> {
    test: &'a Test,
    since: usize,
}

/// One atlas, ready to compare any two of its snapshots.
pub struct Engine<'a> {
    atlas: &'a Atlas,
    ids: Arc<Ids<'a>>,
    history: History<'a>,
    crate_names: HashMap<&'a str, &'a str>,
    tests: Vec<TestDef<'a>>,
    full_run: Vec<Regex>,
}

/// Cargo test binary filter shared by name disambiguation and coverage widening.
fn binary_filter(test: &Test) -> Option<String> {
    let (package, rest) = test.id.as_deref()?.split_once("::")?;
    let (target, _) = rest.split_once("::")?;
    let (kind, binary) = target.split_once(':')?;
    let kind = match kind {
        "proc-macro" => "lib",
        "lib" | "test" | "bin" | "example" | "bench" => kind,
        _ => return None,
    };
    Some(format!(
        "package(={package}) & kind({kind}) & binary(={binary})"
    ))
}

fn test_binary(test: &Test, lang: Lang) -> Option<String> {
    if lang.is_c_family() {
        test.krate.clone()
    } else {
        binary_filter(test)
    }
}

impl<'a> Engine<'a> {
    /// Fails only when a `policy.fullRunPaths` pattern does not compile, which validation reports
    /// as `policy_regex_invalid`.
    pub fn new(atlas: &'a Atlas) -> Result<Self, regex::Error> {
        let history = History::new(atlas);
        let sha_idx: HashMap<&str, usize> =
            (0..history.len()).map(|i| (history.sha(i), i)).collect();
        let tests = atlas
            .tests
            .iter()
            .flatten()
            .map(|t| TestDef {
                test: t,
                since: t
                    .since
                    .as_deref()
                    .and_then(|s| sha_idx.get(s).copied())
                    .unwrap_or(0),
            })
            .collect();
        let full_run = atlas
            .policy
            .iter()
            .flat_map(|p| &p.full_run_paths)
            .map(|s| Regex::new(s))
            .collect::<Result<_, _>>()?;
        let crate_names = atlas
            .crates
            .iter()
            .map(|c| (c.id.as_str(), c.name.as_str()))
            .collect();
        Ok(Self {
            atlas,
            ids: Arc::new(Ids::new(atlas)),
            history,
            crate_names,
            tests,
            full_run,
        })
    }

    pub fn atlas(&self) -> &'a Atlas {
        self.atlas
    }

    pub fn history(&self) -> &History<'a> {
        &self.history
    }

    /// Numbers for the atlas's ids, shared by the graphs this engine's views build.
    pub fn ids(&self) -> &Arc<Ids<'a>> {
        &self.ids
    }

    /// Snapshot `i` as a view.
    pub fn view(&self, i: usize) -> View<'a> {
        View::with_ids(self.history.snapshot(i), &self.ids, |_| false)
    }

    /// The merged snapshot of comparing `base` with `head`.
    pub fn merged(&self, base: usize, head: usize) -> Merged<'a> {
        Merged::with_ids(
            &self.history.snapshot(base),
            &self.history.snapshot(head),
            &self.ids,
        )
    }

    /// Index of a commit sha (0 is the base commit).
    pub fn index_of(&self, sha: &str) -> Option<usize> {
        (0..self.history.len()).find(|&i| self.history.sha(i) == sha)
    }

    fn couplings(&self) -> &'a [Coupling] {
        self.atlas.couplings.as_deref().unwrap_or_default()
    }
}

/// What the stages of `compare` share: the two snapshots, the head graph, and the changes found.
struct Compared<'c, 'a> {
    bi: usize,
    hi: usize,
    b: &'c Snapshot<'a>,
    h: &'c Snapshot<'a>,
    gh: Graph<'a>,
    status: FxIndexMap<&'a str, Change>,
    changed: Vec<&'a str>,
    gone: Vec<&'a str>,
    groups: Vec<&'a Coupling>,
    base_cmds: HashSet<&'c str>,
    commands_added: Vec<String>,
}

impl Diff<'_> {
    /// The nextest command for this verdict, as the viewer shows it.
    pub fn nextest(&self) -> String {
        if self.verdict == Verdict::Full {
            return "cargo nextest run --workspace".into();
        }
        let mut parts: Vec<String> = Vec::new();
        if self.verdict == Verdict::Widen {
            parts.extend(self.hub_crates.iter().map(|c| format!("rdeps({c})")));
        }
        for rule in &self.rules {
            if let Evidence::Coverage {
                binaries, packages, ..
            } = &rule.evidence
            {
                parts.extend(binaries.iter().map(|b| format!("({b})")));
                parts.extend(
                    packages
                        .iter()
                        .filter(|p| !self.hub_crates.contains(p))
                        .map(|p| format!("rdeps({p})")),
                );
            }
        }
        let mut seen = HashSet::new();
        let mut repeated = HashSet::new();
        for name in self
            .tests
            .iter()
            .map(|t| &t.name)
            .chain(self.skipped.iter().map(|t| &t.name))
        {
            if !seen.insert(name) {
                repeated.insert(name);
            }
        }
        for t in &self.tests {
            let by_name = format!("test(={})", t.name);
            if matches!(t.reason, Reason::Coverage) {
                continue;
            }
            if repeated.contains(&t.name)
                && let Some(binary) = binary_filter(t.record)
            {
                parts.push(format!("({binary} & {by_name})"));
            } else {
                parts.push(by_name);
            }
        }
        if parts.is_empty() {
            return "# 선택된 테스트 없음".into();
        }
        let workspace = if self.rules.iter().any(|r| r.id == RuleId::Coverage) {
            " --workspace"
        } else {
            ""
        };
        format!("cargo nextest run{workspace} -E '{}'", parts.join(" |\n  "))
    }

    /// The ctest command for this verdict (C and C++ data), as the viewer shows it: the selected
    /// tests by name (gtest and Catch2 tests are registered as `Suite.Name`). ctest cannot pick the
    /// tests of the targets that depend on another, so a widened selection runs them all.
    pub fn ctest(&self) -> String {
        const ALL: &str = "ctest --output-on-failure";
        if self.verdict == Verdict::Full {
            return ALL.into();
        }
        if self.verdict == Verdict::Widen && !self.hub_crates.is_empty() {
            return format!(
                "# 타깃 {}에 의존하는 테스트 전체\n{ALL}",
                self.hub_crates.join(", ")
            );
        }
        if self.tests.is_empty() {
            return "# 선택된 테스트 없음".into();
        }
        let names: Vec<String> = self.tests.iter().map(|t| regex_escape(&t.name)).collect();
        format!("{ALL} \\\n  -R '^({})$'", names.join("|"))
    }

    /// The command that runs the selected tests: [`Diff::nextest`] for Rust data, [`Diff::ctest`]
    /// for C and C++ data (`repo.lang`).
    pub fn test_command(&self, lang: Lang) -> String {
        if lang.is_c_family() {
            self.ctest()
        } else {
            self.nextest()
        }
    }
}

/// A test name as ctest's regular expression reads it literally.
fn regex_escape(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if r"\.^$|()[]{}*+?".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}
