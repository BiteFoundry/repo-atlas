use super::{Case, Input, Project, ProjectTarget, Report, Role};
use crate::Targets;
use crate::parse::FnKind;
use atlas_model::fx::{FxHashMap, FxHashSet};

/// The CMake File API's target with the name of each target.
fn project_targets<'a>(project: &'a Project, targets: &Targets) -> Vec<Option<&'a ProjectTarget>> {
    let mut by_name: FxHashMap<&str, &'a ProjectTarget> = FxHashMap::default();
    for p in &project.targets {
        by_name.entry(p.name.as_str()).or_insert(p);
    }
    (targets.list.iter())
        .map(|t| by_name.get(t.name.as_str()).copied())
        .collect()
}

fn case_owners(i: &Input, cases: &[Case]) -> (Vec<bool>, Vec<bool>, Vec<bool>) {
    let mut has_cases = vec![false; i.targets.list.len()];
    for c in cases {
        has_cases[i.target_of[c.starts[0]]] = true;
    }
    let (test_target, test_owner) = test_owners(i.project, i.targets, &has_cases, false);
    (has_cases, test_target, test_owner)
}

/// The test programs, and the targets only tests compile, of the targets `has_cases` says have
/// framework tests. With `installed_only`, before the parse finds them: a library counts as the
/// tests' only when a target is installed, so that what the parse finds then takes in all of it.
fn test_owners(
    project: &Project,
    targets: &Targets,
    has_cases: &[bool],
    installed_only: bool,
) -> (Vec<bool>, Vec<bool>) {
    let ntargets = targets.list.len();
    let by_target = project_targets(project, targets);
    let programs: FxHashSet<_> = project.ctests.iter().map(|c| &c.program).collect();
    let run_by_ctest =
        |t: usize| by_target[t].is_some_and(|p| p.artifacts.iter().any(|a| programs.contains(a)));
    let installed = |t: usize| by_target[t].is_some_and(|p| p.installed);
    let test_target: Vec<bool> = (0..ntargets)
        .map(|t| {
            project.file_api
                && targets.list[t].executable
                && !installed(t)
                && (has_cases[t] || run_by_ctest(t))
        })
        .collect();
    // A library only tests link (C-1): not installed, in a test program's link closure and in no
    // installed target's or other program's. With neither of those, the library is what the
    // repository makes, unless its own files hold tests.
    let linked = targets.linked();
    let links = |from: usize, t: usize| linked.get(from).is_some_and(|l| l.contains(&t));
    let product = |t: usize| installed(t) || (targets.list[t].executable && !test_target[t]);
    let has_product = if installed_only {
        (0..ntargets).any(installed)
    } else {
        (0..ntargets).any(product)
    };
    let test_owner: Vec<bool> = (0..ntargets)
        .map(|t| {
            test_target[t]
                || (project.file_api
                    && !targets.list[t].executable
                    && !installed(t)
                    && (has_cases[t] || has_product)
                    && (0..ntargets).any(|e| test_target[e] && links(e, t))
                    && !(0..ntargets).any(|p| product(p) && links(p, t)))
        })
        .collect();
    (test_target, test_owner)
}

impl Project {
    /// The units whose IR no build keeps, known before the parse: those only the programs ctest
    /// runs, and the libraries only they link, compile. [`find_roles`] finds each a test unit.
    pub(crate) fn ir_skip_units(&self, targets: &Targets, unit_owners: &[Vec<usize>]) -> Vec<bool> {
        let none = vec![false; targets.list.len()];
        let (_, test_owner) = test_owners(self, targets, &none, true);
        (unit_owners.iter())
            .map(|owners| !owners.is_empty() && owners.iter().all(|&o| test_owner[o]))
            .collect()
    }
}

/// Test programs (executables not installed that have tests or that ctest runs; without the
/// File API, the units whose file holds a test body) and the role of each merged function.
/// Returns the roles, for each target whether it has framework tests, and for each unit whether
/// only test programs and the libraries only they link compile its file.
pub(super) fn find_roles(
    i: &Input,
    cases: &[Case],
    bodies: &FxHashSet<usize>,
    report: &mut Report,
) -> (Vec<Role>, Vec<bool>, Vec<bool>) {
    let m = i.merged;
    let ntargets = i.targets.list.len();
    let (has_cases, test_target, test_owner) = case_owners(i, cases);
    let body_units: FxHashSet<usize> = bodies
        .iter()
        .flat_map(|&b| m[b].units.iter().copied())
        .collect();
    let test_unit: Vec<bool> = i
        .unit_owners
        .iter()
        .enumerate()
        .map(|(u, owners)| {
            if i.project.file_api {
                // a compile variant owned by both a test and the product is the product's
                !owners.is_empty() && owners.iter().all(|&o| test_owner[o])
            } else {
                body_units.contains(&u)
            }
        })
        .collect();
    let roles: Vec<Role> = m
        .iter()
        .enumerate()
        .map(|(k, x)| {
            if bodies.contains(&k) {
                Role::Test
            } else if !x.units.is_empty() && x.units.iter().all(|&u| test_unit[u]) {
                Role::TestOnly
            } else {
                Role::Graph
            }
        })
        .collect();
    report.test_targets = (0..ntargets)
        .filter(|&t| test_target[t])
        .map(|t| i.targets.list[t].name.clone())
        .collect();
    (roles, has_cases, test_unit)
}

/// ctest: a test program without framework tests is one test, from its main; a program that
/// is not a test (installed) run by ctest is one test whose entry is its main.
pub(super) fn ctest_cases(i: &Input, has_cases: &[bool], roles: &[Role], cases: &mut Vec<Case>) {
    let mut mains = FxHashMap::default();
    for (k, x) in i.merged.iter().enumerate() {
        if x.def.name == "main" && x.def.scope.is_empty() && x.def.kind == FnKind::Function {
            mains.entry(i.target_of[k]).or_insert(k);
        }
    }
    let mut made_by = FxHashMap::default();
    for (t, p) in project_targets(i.project, i.targets)
        .into_iter()
        .enumerate()
    {
        for a in p.iter().flat_map(|p| &p.artifacts) {
            made_by.entry(a).or_insert(t);
        }
    }
    for c in &i.project.ctests {
        let Some(&t) = made_by.get(&c.program) else {
            continue;
        };
        if has_cases[t] {
            continue;
        }
        let Some(&main) = mains.get(&t) else { continue };
        cases.push(Case {
            name: c.name.clone(),
            framework: "ctest".into(),
            starts: vec![main],
            direct: (roles[main] == Role::Graph).then_some(main),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compdb;
    use crate::tests_api::CTest;

    #[test]
    fn ir_skipped_before_the_parse_is_what_the_parse_finds_test_units() {
        let target = |name: &str, executable, links: &[&str]| compdb::Target {
            name: name.into(),
            executable,
            id: name.into(),
            links: links.iter().map(|l| l.to_string()).collect(),
            ..Default::default()
        };
        let list = vec![
            target("t", true, &["lib"]),
            target("lib", false, &[]),
            target("app", true, &[]),
        ];
        let by_file = FxHashMap::default();
        let (from_cmake, from) = (true, "cmake");
        let targets = Targets {
            list,
            from_cmake,
            from,
            by_file,
        };
        let made = |name: &str| ProjectTarget {
            name: name.into(),
            executable: name != "lib",
            installed: false,
            artifacts: vec![format!("/b/{name}").into()],
        };
        let ctests = vec![CTest {
            name: "t".into(),
            program: "/b/t".into(),
        }];
        let mut project = Project {
            file_api: true,
            targets: ["t", "lib", "app"].map(made).into(),
            ctests,
            ..Project::default()
        };
        let owners = [vec![0], vec![1], vec![2], vec![0, 2]];
        // nothing installed: the library may be what the repository makes
        assert_eq!(
            project.ir_skip_units(&targets, &owners),
            [true, false, false, false]
        );
        project.targets[2].installed = true;
        let skip = project.ir_skip_units(&targets, &owners);
        assert_eq!(skip, [true, true, false, false]);
        let (_, after) = test_owners(&project, &targets, &[false; 3], false);
        let found = |u: usize| owners[u].iter().all(|&o| after[o]);
        assert!((0..owners.len()).all(|u| !skip[u] || found(u)));
    }
}
