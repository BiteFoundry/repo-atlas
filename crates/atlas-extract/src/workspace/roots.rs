use super::{Package, Workspace};
use std::collections::{HashMap, HashSet};

fn has_root_target(p: &Package) -> bool {
    p.targets.iter().any(|t| {
        t.kind
            .iter()
            .any(|k| matches!(k.as_str(), "bin" | "cdylib" | "staticlib"))
    })
}

pub(crate) struct BinaryClosures<'a> {
    pub linked: Vec<HashSet<&'a str>>,
    pub bin_src: HashMap<(&'a str, &'a str), u16>,
}

fn normal_closure<'a>(
    deps: &HashMap<&str, &'a [String]>,
    roots: impl IntoIterator<Item = &'a str>,
) -> HashSet<&'a str> {
    let mut seen: HashSet<_> = roots.into_iter().collect();
    let mut stack: Vec<_> = seen.iter().copied().collect();
    while let Some(n) = stack.pop() {
        for d in deps.get(n).into_iter().flat_map(|v| v.iter()) {
            if seen.insert(d.as_str()) {
                stack.push(d);
            }
        }
    }
    seen
}

impl Workspace {
    /// Packages with a `bin`, `cdylib` or `staticlib` target, and every workspace package they
    /// reach through normal dependencies. `None` when dependencies are not known.
    fn linked_from_roots(&self) -> Option<std::collections::HashSet<&str>> {
        let deps = self.normal_deps()?;
        let roots = self.packages.iter().filter(|p| has_root_target(p));
        Some(normal_closure(&deps, roots.map(|p| p.name.as_str())))
    }

    fn normal_deps(&self) -> Option<HashMap<&str, &[String]>> {
        self.packages
            .iter()
            .map(|p| Some((p.name.as_str(), p.deps.as_deref()?)))
            .collect()
    }

    /// Distinct sets of workspace packages linked by product roots. Only a binary main
    /// seeds propagation; a library root can also be called inside another binary.
    pub(crate) fn binary_closures(&self) -> Option<BinaryClosures<'_>> {
        let roots = self.packages.iter().filter(|p| has_root_target(p));
        roots.clone().nth(1)?;
        let deps = self.normal_deps()?;
        let mut linked = Vec::new();
        let mut bin_src = HashMap::new();
        for p in roots {
            let set = normal_closure(&deps, [p.name.as_str()]);
            let idx = linked.iter().position(|s| *s == set).unwrap_or_else(|| {
                linked.push(set);
                linked.len() - 1
            });
            let cid = u16::try_from(idx).ok()?;
            for t in p
                .targets
                .iter()
                .filter(|t| t.kind.iter().any(|k| k == "bin"))
            {
                bin_src.insert((p.name.as_str(), t.src_path.as_str()), cid);
            }
        }
        (linked.len() > 1).then_some(BinaryClosures { linked, bin_src })
    }

    /// Workspace library crates (no `bin`, `cdylib` or `staticlib` target) that are only used
    /// through dev-dependencies inside the workspace (including helper crates depended on only by
    /// other dev-only crates). Empty when `deps` or `dev_deps` are not known.
    pub fn dev_only_crates(&self) -> std::collections::HashSet<&str> {
        let Some(linked) = self.linked_from_roots() else {
            return HashSet::new();
        };
        if self.packages.iter().any(|p| p.dev_deps.is_none()) {
            return HashSet::new();
        }
        let candidates = self
            .packages
            .iter()
            .filter(|p| !has_root_target(p) && !linked.contains(p.name.as_str()))
            .map(|p| p.name.as_str());
        let mut norm_rdeps: HashMap<&str, Vec<&str>> = HashMap::new();
        let mut dev_rdeps: HashMap<&str, Vec<&str>> = HashMap::new();
        let mut dev_of: HashMap<&str, HashSet<&str>> = HashMap::new();
        for p in &self.packages {
            let from = p.name.as_str();
            for d in p.deps.iter().flatten() {
                norm_rdeps.entry(d.as_str()).or_default().push(from);
            }
            for d in p.dev_deps.iter().flatten() {
                dev_rdeps.entry(d.as_str()).or_default().push(from);
                dev_of.entry(from).or_default().insert(d.as_str());
            }
        }
        let mut dev_only: HashSet<&str> = HashSet::new();
        loop {
            let mut added = false;
            for name in candidates.clone() {
                if dev_only.contains(name) {
                    continue;
                }
                let nr = norm_rdeps.get(name).map_or(&[][..], Vec::as_slice);
                if !nr.iter().all(|q| dev_only.contains(q)) {
                    continue;
                }
                let has_dev = dev_rdeps.get(name).is_some_and(|v| !v.is_empty());
                let only_dev_helper = !nr.is_empty()
                    && !dev_of
                        .get(name)
                        .is_some_and(|ds| nr.iter().any(|q| ds.contains(q)));
                if has_dev || only_dev_helper {
                    dev_only.insert(name);
                    added = true;
                }
            }
            if !added {
                break;
            }
        }
        dev_only
    }

    /// Workspace library crates (no `bin`, `cdylib` or `staticlib` target) that are neither linked
    /// into any root target nor dev-only: libraries meant to be used outside the workspace.
    /// Empty when `deps` or `dev_deps` are not known.
    pub fn outside_workspace_crates(&self) -> std::collections::HashSet<&str> {
        let Some(linked) = self.linked_from_roots() else {
            return std::collections::HashSet::new();
        };
        if self.packages.iter().any(|p| p.dev_deps.is_none()) {
            return std::collections::HashSet::new();
        }
        let dev_only = self.dev_only_crates();
        self.packages
            .iter()
            .map(|p| p.name.as_str())
            .filter(|n| !linked.contains(n) && !dev_only.contains(n))
            .collect()
    }

    /// For each package, the packages one program can hold together with it: some workspace
    /// package depends on both (directly or not), or one is the other. `None` when a package's
    /// dependencies are not known.
    pub fn linkable(
        &self,
    ) -> Option<std::collections::HashMap<&str, std::collections::HashSet<&str>>> {
        let deps = self.normal_deps()?;
        let mut out: HashMap<&str, HashSet<&str>> = HashMap::new();
        for p in &self.packages {
            // everything this package's program holds
            let seen = normal_closure(&deps, [p.name.as_str()]);
            for &a in &seen {
                out.entry(a).or_default().extend(seen.iter().copied());
            }
        }
        Some(out)
    }
}
