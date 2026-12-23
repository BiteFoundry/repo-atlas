use super::{Case, Class, MacroVar, Reg, Report};
use crate::Merged;
use crate::parse::FnKind;
use atlas_model::fx::{FxHashMap, FxHashSet};
use std::cell::RefCell;

/// Finds merged functions by USR, by the class they are members of, and test bodies.
pub(super) struct Lookup<'a> {
    m: &'a [Merged],
    pub(super) by_usr: FxHashMap<&'a str, Vec<usize>>,
    classes: &'a FxHashMap<&'a str, Class>,
    /// class USR → its first `TestBody`
    test_bodies: FxHashMap<&'a str, usize>,
    /// file → its `TestBody`s, in order
    bodies_in: FxHashMap<&'a str, Vec<usize>>,
    /// class USR → its set-up and tear-down members, in order
    setups: FxHashMap<&'a str, Vec<usize>>,
    /// body → where the walk of its test starts
    starts: RefCell<FxHashMap<usize, Vec<usize>>>,
}

impl<'a> Lookup<'a> {
    pub(super) fn new(m: &'a [Merged], classes: &'a FxHashMap<&'a str, Class>) -> Self {
        let mut l = Self {
            m,
            by_usr: FxHashMap::default(),
            classes,
            test_bodies: FxHashMap::default(),
            bodies_in: FxHashMap::default(),
            setups: FxHashMap::default(),
            starts: RefCell::default(),
        };
        for (k, x) in m.iter().enumerate() {
            l.index(k, &x.def);
        }
        l
    }

    fn index(&mut self, k: usize, d: &'a crate::merge::MergedDef) {
        let u = d.usr.as_str();
        self.by_usr.entry(u).or_default().push(k);
        if d.name == "TestBody" {
            for (p, _) in u.match_indices("@F@TestBody") {
                self.test_bodies.entry(&u[..p]).or_insert(k);
            }
            self.bodies_in.entry(d.file.as_str()).or_default().push(k);
        }
        let setup = matches!(d.kind, FnKind::Constructor | FnKind::Destructor)
            || ["SetUp", "TearDown", "SetUpTestSuite", "TearDownTestSuite"]
                .contains(&d.name.as_str());
        if setup {
            for (p, _) in u.match_indices("@F") {
                self.setups.entry(&u[..p]).or_default().push(k);
            }
        }
    }

    /// The definition of USR `u`: the one in `file` if there is one, else the first.
    pub(super) fn def_of(&self, u: &str, file: &str) -> Option<usize> {
        let list = self.by_usr.get(u)?;
        list.iter()
            .find(|&&k| self.m[k].def.file == file)
            .or(list.first())
            .copied()
    }

    /// The USR of the class function `k` is a member of.
    fn class_of(&self, k: usize) -> Option<&'a str> {
        let u = self.m[k].def.usr.as_str();
        u.rfind("@F@").or_else(|| u.rfind("@FT@")).map(|p| &u[..p])
    }

    /// The `TestBody` member of `class`.
    fn test_body_of(&self, class: &str) -> Option<usize> {
        self.test_bodies.get(class).copied()
    }

    /// The `TestBody` in `file` whose scope ends with `scope`.
    fn body_named(&self, file: &str, scope: &[String]) -> Option<usize> {
        let bodies = self.bodies_in.get(file)?;
        (bodies.iter().copied()).find(|&k| self.m[k].def.scope.ends_with(scope))
    }

    /// A fixture's set-up and tear-down: constructors, destructors, SetUp, TearDown of the
    /// test's class and the repository classes it derives from.
    fn fixture(&self, body: usize) -> Vec<usize> {
        let Some(c) = self.class_of(body) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut stack = vec![c.to_string()];
        let mut done = FxHashSet::default();
        while let Some(c) = stack.pop() {
            if !done.insert(c.clone()) {
                continue;
            }
            let members = self.setups.get(c.as_str()).into_iter().flatten();
            out.extend(members.filter(|&&k| k != body));
            if let Some(cl) = self.classes.get(c.as_str()) {
                stack.extend(cl.bases.iter().cloned());
            }
        }
        out
    }

    /// Where the walk of a test with this body starts: the body, then its fixture's.
    fn starts(&self, body: usize) -> Vec<usize> {
        let mut cache = self.starts.borrow_mut();
        let starts = cache.entry(body).or_insert_with(|| {
            let mut starts = vec![body];
            starts.extend(self.fixture(body));
            starts
        });
        starts.clone()
    }
}

impl Reg {
    fn first_arg(&self, n: usize) -> Option<String> {
        self.args.get(n).and_then(|a| a.first()).cloned()
    }

    fn flat_args(&self) -> Vec<String> {
        self.args.iter().flatten().cloned().collect()
    }
}

#[derive(Default)]
struct Registrations {
    cases: Vec<Case>,
    bodies: FxHashSet<usize>,
    // TEST_P patterns by the suite classes their class derives from: (suite, name, body); and
    // TYPED_TEST_P names by suite: (name, body)
    patterns: FxHashMap<String, Vec<(String, String, usize)>>,
    typed_p: FxHashMap<String, Vec<(String, usize)>>,
}

impl Registrations {
    fn gtest(&mut self, r: &Reg, l: &Lookup, report: &mut Report, at: &str) {
        let (Some(s), Some(n)) = (r.first_arg(0), r.first_arg(1)) else {
            return;
        };
        match r.holder.as_deref().and_then(|h| l.test_body_of(h)) {
            Some(b) => {
                self.bodies.insert(b);
                self.cases.push(Case {
                    name: format!("{s}.{n}"),
                    framework: "gtest".into(),
                    starts: l.starts(b),
                    direct: None,
                });
            }
            None => report.unmatched.push(format!("gtest {s}.{n} {at}")),
        }
    }

    fn pattern(&mut self, r: &Reg, l: &Lookup, report: &mut Report, at: &str) {
        let (Some(s), Some(n)) = (r.first_arg(0), r.first_arg(1)) else {
            return;
        };
        match r.holder.as_deref().and_then(|h| l.test_body_of(h)) {
            Some(b) => {
                self.bodies.insert(b);
                let class = r.holder.as_deref().unwrap_or_default();
                let bases = l.classes.get(class).map_or(&[][..], |c| &c.bases);
                for (k, base) in bases.iter().enumerate() {
                    if !bases[..k].contains(base) {
                        let found = self.patterns.entry(base.clone()).or_default();
                        found.push((s.clone(), n.clone(), b));
                    }
                }
            }
            None => report.unmatched.push(format!("gtest TEST_P {s}.{n} {at}")),
        }
    }

    fn typed_pattern(&mut self, r: &Reg, l: &Lookup, report: &mut Report, at: &str) {
        let f = r.flat_args();
        let [.., s, n] = f.as_slice() else { return };
        let scope = [format!("gtest_suite_{s}_"), n.clone()];
        match l.body_named(&r.file, &scope) {
            Some(b) => {
                self.bodies.insert(b);
                let found = self.typed_p.entry(s.clone()).or_default();
                found.push((n.clone(), b));
            }
            None => report
                .unmatched
                .push(format!("gtest TYPED_TEST_P {s}.{n} {at}")),
        }
    }

    fn typed_test(&mut self, r: &Reg, l: &Lookup, report: &mut Report, at: &str) {
        let f = r.flat_args();
        let (Some(s), Some(n)) = (f.get(1), f.get(2)) else {
            return;
        };
        match l.body_named(&r.file, &[format!("{s}_{n}_Test")]) {
            Some(b) => {
                self.bodies.insert(b);
                self.cases.push(Case {
                    name: format!("{s}/*.{n}"),
                    framework: "gtest".into(),
                    starts: l.starts(b),
                    direct: None,
                });
            }
            None => report
                .unmatched
                .push(format!("gtest TYPED_TEST {s}.{n} {at}")),
        }
    }

    fn free_test(&mut self, r: &Reg, l: &Lookup, report: &mut Report, at: &str) {
        let catch = r.name == "AutoReg";
        let name = if catch {
            r.args.last().and_then(|a| a.first()).cloned()
        } else {
            r.first_arg(0)
        };
        let Some(name) = name else { return };
        match r.refs.iter().find_map(|u| l.def_of(u, &r.file)) {
            Some(b) => {
                self.bodies.insert(b);
                let starts = if catch { l.starts(b) } else { vec![b] };
                self.cases.push(Case {
                    name,
                    framework: if catch { "Catch2" } else { "doctest" }.into(),
                    starts,
                    direct: None,
                });
            }
            None => report.unmatched.push(format!("{} {name} {at}", r.name)),
        }
    }

    fn instantiate(&mut self, r: &Reg, l: &Lookup) {
        let prefix = r.first_arg(0).unwrap_or_default();
        let Some(suite) = r.targs.first() else {
            return;
        };
        let p = if prefix.is_empty() {
            String::new()
        } else {
            format!("{prefix}/")
        };
        for (s, n, b) in self.patterns.get(suite).into_iter().flatten() {
            self.cases.push(Case {
                name: format!("{p}{s}.{n}/*"),
                framework: "gtest".into(),
                starts: l.starts(*b),
                direct: None,
            });
        }
    }

    fn instantiate_typed(&mut self, r: &Reg, l: &Lookup) {
        let f = r.flat_args();
        let (Some(prefix), Some(suite)) = (f.first(), f.get(1)) else {
            return;
        };
        for (n, b) in self.typed_p.get(suite).into_iter().flatten() {
            self.cases.push(Case {
                name: format!("{prefix}/{suite}/*.{n}"),
                framework: "gtest".into(),
                starts: l.starts(*b),
                direct: None,
            });
        }
    }
}

/// The tests the frameworks' registrations name (gtest, Catch2, doctest) and their bodies; a
/// registration whose function is not found goes to `report.unmatched`.
pub(super) fn registered(
    regs: &[&Reg],
    l: &Lookup,
    report: &mut Report,
) -> (Vec<Case>, FxHashSet<usize>) {
    let mut found = Registrations::default();
    for r in regs {
        let at = format!("{}:{}", r.file, r.line);
        match (r.name.as_str(), r.class.as_str()) {
            ("MakeAndRegisterTestInfo", _) => found.gtest(r, l, report, &at),
            ("AddTestPattern", _) => found.pattern(r, l, report, &at),
            ("AddTestSuiteInstantiation", _) => found.instantiate(r, l),
            ("AddTestName", _) => found.typed_pattern(r, l, report, &at),
            ("Register", c) if c.starts_with("TypeParameterizedTestSuite") => {
                found.instantiate_typed(r, l)
            }
            ("Register", c) if c.starts_with("TypeParameterizedTest") => {
                found.typed_test(r, l, report, &at)
            }
            ("AutoReg", _) | ("regTest", _) => found.free_test(r, l, report, &at),
            _ => {}
        }
    }
    (found.cases, found.bodies)
}

/// The tests of the repository's own test macros (atlas.toml's `[cpp] test_macros`).
pub(super) fn macro_cases(
    macro_vars: &[&MacroVar],
    own: &[String],
    l: &Lookup,
    cases: &mut Vec<Case>,
    bodies: &mut FxHashSet<usize>,
) {
    for v in macro_vars {
        if !own.contains(&v.macro_name) {
            continue;
        }
        let Some(b) = v.refs.iter().find_map(|u| l.def_of(u, &v.file)) else {
            continue;
        };
        bodies.insert(b);
        let name = v
            .strings
            .first()
            .cloned()
            .unwrap_or_else(|| l.m[b].def.name.clone());
        cases.push(Case {
            name,
            framework: v.macro_name.clone(),
            starts: vec![b],
            direct: None,
        });
    }
}
