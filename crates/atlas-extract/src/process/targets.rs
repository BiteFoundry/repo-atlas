use super::*;

struct Binary<'a> {
    name: &'a str,
    reach: HashSet<usize>,
}

struct Targets<'a> {
    configured: HashMap<(&'a str, &'a [String]), (usize, &'a str)>,
    auto: &'a [CliSubcommand],
    mains: BTreeMap<(&'a str, &'a str), usize>,
}

impl Targets<'_> {
    fn declared(&self, bin: &str, argv: &[String]) -> Option<(usize, &str)> {
        self.configured.get(&(bin, argv)).copied()
    }

    fn product<'a>(
        &'a self,
        bin: &Binary<'_>,
        argv: &[String],
        factory: bool,
    ) -> Option<(usize, &'a str)> {
        self.declared(bin.name, argv).or_else(|| {
            if !factory {
                return None;
            }
            let mut matches = self.auto.iter().filter(|s| {
                !s.subcommand.is_empty()
                    && argv.starts_with(&s.subcommand)
                    && s.dispatch_fn.is_some_and(|f| bin.reach.contains(&f))
            });
            let first = matches.next()?;
            matches
                .all(|s| s.root == first.root)
                .then_some((first.root, first.label.as_str()))
        })
    }

    fn product_value(
        &self,
        bins: &[Binary],
        f: usize,
        value: Value,
        mut found: impl FnMut(usize, &str),
    ) {
        let Value::Command(Origin::CurrentExe(origin), Some(rows), factory) = value else {
            return;
        };
        for bin in bins
            .iter()
            .filter(|b| b.reach.contains(&origin) && b.reach.contains(&f))
        {
            for row in &rows {
                if let Some((root, label)) = self.product(bin, row, factory) {
                    found(root, label);
                }
            }
        }
    }
}

fn site(to: usize, cond: Option<crate::SiteCond>, via: String) -> Site {
    Site {
        to,
        kind: EdgeKind::Spawn,
        cond,
        via: Some(via),
        inferred: true,
        site: None,
    }
}

#[derive(Default)]
struct Observations {
    roots: BTreeSet<usize>,
}

struct TestExecutions<'a, 'b> {
    eval: Eval<'a>,
    summaries: &'a HashMap<usize, Summary>,
    ctx: &'a Ctx<'a>,
    targets: &'b Targets<'b>,
}

impl TestExecutions<'_, '_> {
    fn collect_summary(
        &self,
        f: usize,
        observed: &mut HashMap<usize, Observations>,
        unresolved: &mut BTreeSet<(usize, Pos)>,
    ) {
        for value in &self.summaries[&f].execs {
            if let Value::Command(Origin::CargoBinExe(pkg, bin), ..) = value
                && let Some(main) = self.targets.mains.get(&(pkg.as_str(), bin.as_str()))
            {
                observed.entry(*main).or_default().roots.insert(*main);
            } else if matches!(value, Value::Command(origin, ..) if !matches!(origin, Origin::External))
            {
                unresolved.insert((self.ctx.defs[f].doc, self.ctx.defs[f].at));
            }
        }
    }

    fn collect(
        &self,
        f: usize,
        env: &[Input],
        depth: usize,
        observed: &mut HashMap<usize, Observations>,
        unresolved: &mut BTreeSet<(usize, Pos)>,
    ) {
        let Some(body) = self.eval.bodies.get(&f) else {
            return;
        };
        if depth > CALL_DEPTH {
            self.collect_summary(f, observed, unresolved);
            return;
        }
        for (at, receiver, verified) in &body.execs {
            let values = self.eval.values(body, receiver, env, depth);
            if *verified && !values.iter().any(|v| matches!(v, Value::Command(..))) {
                unresolved.insert((self.ctx.defs[f].doc, *at));
            }
            self.observe(f, *at, values, observed, unresolved);
        }
        for call in &body.calls {
            let args = self.eval.inputs(body, call, env, depth + 1);
            self.collect(call.callee, &args, depth + 1, observed, unresolved);
        }
    }

    fn observe(
        &self,
        f: usize,
        at: Pos,
        values: Vec<Value>,
        observed: &mut HashMap<usize, Observations>,
        unresolved: &mut BTreeSet<(usize, Pos)>,
    ) {
        for v in values {
            if let Value::Command(origin, rows, _) = v {
                if let Origin::CargoBinExe(ref pkg, ref bin) = origin
                    && let Some(main) = self.targets.mains.get(&(pkg.as_str(), bin.as_str()))
                {
                    let execution = observed.entry(*main).or_default();
                    if let Some(rows) = &rows {
                        execution.roots.extend(rows.iter().map(|row| {
                            self.targets
                                .declared(bin, row)
                                .map_or(*main, |(root, _)| root)
                        }));
                    } else {
                        execution.roots.insert(*main);
                    }
                } else if !matches!(origin, Origin::External) {
                    unresolved.insert((self.ctx.defs[f].doc, at));
                }
            }
        }
    }
}

fn test_edges(
    ctx: &Ctx,
    bodies: &HashMap<usize, Body>,
    sorted: &[usize],
    targets: &Targets<'_>,
    result: &mut ProcessResult,
) {
    let summaries = test_summaries(bodies, sorted, ctx);
    for f in sorted.iter().copied().filter(|f| summaries.contains_key(f)) {
        let bins: BTreeSet<_> = summaries[&f]
            .execs
            .iter()
            .filter_map(|v| {
                if let Value::Command(Origin::CargoBinExe(pkg, bin), ..) = v {
                    Some((pkg, bin))
                } else {
                    None
                }
            })
            .collect();
        for (pkg, bin) in bins {
            if let Some(&to) = targets.mains.get(&(pkg.as_str(), bin.as_str())) {
                result.exec_sites.insert((f, to));
                result
                    .test_edges
                    .push((f, site(to, None, format!("bin:{bin}"))));
            }
        }
    }
    let executions = TestExecutions {
        eval: Eval {
            bodies,
            summaries: None,
        },
        summaries: &summaries,
        ctx,
        targets,
    };
    for f in sorted
        .iter()
        .copied()
        .filter(|&f| ctx.defs[f].role == Role::Test)
    {
        let mut observed = HashMap::new();
        let mut test_unresolved = BTreeSet::new();
        executions.collect(f, &[], 0, &mut observed, &mut test_unresolved);
        if !test_unresolved.is_empty() {
            result.unresolved_tests.insert(f);
            result.unresolved.extend(test_unresolved);
        }
        for (main, execution) in observed {
            if execution.roots.iter().any(|&root| root != main) {
                result.test_dispatch.insert((f, main), execution.roots);
            }
        }
    }
}

fn binaries<'a>(
    ctx: &Ctx,
    mains: &BTreeMap<(&str, &'a str), usize>,
    out: &[Vec<Site>],
) -> Vec<Binary<'a>> {
    mains
        .iter()
        .map(|(&(_, name), &main)| {
            let mut reach = HashSet::from([main]);
            let mut stack = vec![main];
            while let Some(f) = stack.pop() {
                stack.extend(
                    out[f]
                        .iter()
                        .map(|s| s.to)
                        .filter(|&to| ctx.is_graph(to) && reach.insert(to)),
                );
            }
            Binary { name, reach }
        })
        .collect()
}

fn product_inputs(eval: &Eval<'_>, functions: &[usize]) -> HashMap<usize, Args> {
    let mut inputs: HashMap<_, _> = functions
        .iter()
        .map(|&f| (f, vec![Input::default(); eval.bodies[&f].arity]))
        .collect();
    loop {
        let mut changed = false;
        for f in functions {
            let body = &eval.bodies[f];
            for call in &body.calls {
                let actual = eval.inputs(body, call, &inputs[f], 0);
                let Some(formals) = inputs.get_mut(&call.callee) else {
                    continue;
                };
                for (to, from) in formals.iter_mut().zip(actual) {
                    changed |= merge_bounded(&mut to.values, from.values);
                    if let Some(arg) = from.arg {
                        changed |= merge_bounded(to.arg.get_or_insert_with(Vec::new), arg);
                    }
                    if let Some(args) = from.args {
                        changed |= merge_bounded(to.args.get_or_insert_with(Vec::new), args);
                    }
                }
            }
        }
        if !changed {
            return inputs;
        }
    }
}

fn merge_bounded<T: PartialEq>(dest: &mut Vec<T>, src: Vec<T>) -> bool {
    let before = dest.len();
    for item in src {
        if dest.len() < ARGV_MAX && !dest.contains(&item) {
            dest.push(item);
        }
    }
    dest.len() != before
}

fn product_edges(
    ctx: &Ctx,
    bodies: &HashMap<usize, Body>,
    sorted: &[usize],
    targets: &Targets<'_>,
    out: &[Vec<Site>],
    result: &mut ProcessResult,
) {
    let product: Vec<_> = sorted
        .iter()
        .copied()
        .filter(|&f| ctx.is_graph(f))
        .collect();
    let bins = binaries(ctx, &targets.mains, out);
    let eval = Eval {
        bodies,
        summaries: None,
    };
    let inputs = product_inputs(&eval, &product);
    let mut seen = HashSet::new();
    for f in product {
        let body = &bodies[&f];
        let doc = ctx.defs[f].doc;
        for (at, recv, _) in &body.execs {
            let mut resolved = false;
            for value in eval.values(body, recv, &inputs[&f], 0) {
                targets.product_value(&bins, f, value, |root, label| {
                    resolved = true;
                    let cond = ctx.cond_at(doc, *at, f);
                    if root != f && seen.insert((f, root, cond.clone())) {
                        result
                            .product_edges
                            .push((f, site(root, cond, format!("CLI {label} ⇢"))));
                    }
                });
            }
            if !resolved {
                result.unresolved.insert((doc, *at));
            }
        }
    }
}

pub(super) fn resolve(
    ctx: &Ctx,
    bodies: &HashMap<usize, Body>,
    sorted: &[usize],
    out: &[Vec<Site>],
    auto: &[CliSubcommand],
    commands: &[CommandConfig],
) -> ProcessResult {
    let targets = Targets {
        configured: commands
            .iter()
            .filter_map(|c| {
                let root = ctx
                    .ids
                    .iter()
                    .enumerate()
                    .position(|(f, id)| id == &c.root && ctx.is_graph(f))?;
                Some((
                    (c.bin.as_deref()?, c.argv.as_deref()?),
                    (root, c.label.as_str()),
                ))
            })
            .collect(),
        auto,
        mains: ctx
            .ws
            .packages
            .iter()
            .flat_map(|p| {
                p.targets
                    .iter()
                    .filter(|t| t.kind.iter().any(|k| k == "bin"))
                    .filter_map(|t| {
                        let (pkg, bin) = (p.name.as_str(), t.name.as_str());
                        crate::bin_main_def(ctx, ctx.defs, pkg, bin).map(|main| ((pkg, bin), main))
                    })
            })
            .collect(),
    };
    let mut result = ProcessResult::default();
    test_edges(ctx, bodies, sorted, &targets, &mut result);
    product_edges(ctx, bodies, sorted, &targets, out, &mut result);
    result
}
