use super::*;

impl Eval<'_> {
    pub(super) fn inputs(&self, body: &Body, call: &Call, env: &[Input], depth: usize) -> Args {
        call.args
            .iter()
            .map(|local| Input {
                values: self.values(body, &local.flow, env, depth),
                arg: resolve_literal(&local.arg, env, |i| &i.arg),
                args: resolve_literal(&local.args, env, |i| &i.args),
            })
            .collect()
    }

    pub(super) fn values(
        &self,
        body: &Body,
        flows: &[Flow],
        env: &[Input],
        depth: usize,
    ) -> Vec<Value> {
        let mut result = Vec::new();
        for flow in flows {
            extend(&mut result, self.value(body, flow, env, depth));
        }
        result
    }

    fn value(&self, body: &Body, flow: &Flow, env: &[Input], depth: usize) -> Vec<Value> {
        let get = |child| self.values(body, child, env, depth);
        match flow {
            Flow::Exe(origin) => vec![Value::Exe(origin.clone())],
            Flow::Param(i) => env.get(*i).map_or_else(Vec::new, |i| i.values.clone()),
            Flow::Return(i) => self.return_values(body, *i, env, depth),
            Flow::Command(exe) => {
                let argv = self.summaries.is_none().then(|| vec![vec![]]);
                let mut origins: Vec<_> = get(exe)
                    .into_iter()
                    .filter_map(|v| match v {
                        Value::Exe(origin) => Some(origin),
                        _ => None,
                    })
                    .collect();
                if origins.is_empty() {
                    origins.push(Origin::Dynamic);
                }
                origins
                    .into_iter()
                    .map(|origin| Value::Command(origin, argv.clone(), false))
                    .collect()
            }
            Flow::Arg(receiver, step, local) => {
                let args = self.step_args(step, env);
                get(receiver)
                    .into_iter()
                    .filter_map(|v| match v {
                        Value::Command(origin, argv, _) => Some(Value::Command(
                            origin,
                            append_args(argv, args.clone()),
                            false,
                        )),
                        other => local.then_some(other),
                    })
                    .collect()
            }
            Flow::Factory(child) | Flow::Invoke(child) => get(child)
                .into_iter()
                .filter_map(|v| match v {
                    Value::Command(origin, argv, _) if matches!(flow, Flow::Factory(_)) => {
                        Some(Value::Factory(origin, argv))
                    }
                    Value::Factory(origin, argv) if matches!(flow, Flow::Invoke(_)) => {
                        Some(Value::Command(origin, argv, true))
                    }
                    _ => None,
                })
                .collect(),
            Flow::Record(fields) => {
                let fields: Vec<_> = fields
                    .iter()
                    .filter_map(|(key, flow)| {
                        let v = get(flow);
                        (!v.is_empty()).then(|| (key.clone(), v))
                    })
                    .collect();
                if fields.is_empty() {
                    vec![]
                } else {
                    vec![Value::Record(fields)]
                }
            }
            Flow::Field(flow, key) => get(flow)
                .into_iter()
                .flat_map(|value| match value {
                    Value::Record(fields) => {
                        fields.into_iter().find(|(k, _)| k == key).map(|(_, v)| v)
                    }
                    _ => None,
                })
                .flatten()
                .collect(),
            Flow::Filter(flow, command) => get(flow)
                .into_iter()
                .filter(|value| {
                    if *command {
                        matches!(value, Value::Command(..))
                    } else {
                        matches!(value, Value::Exe(_))
                    }
                })
                .collect(),
        }
    }

    fn return_values(&self, body: &Body, i: usize, env: &[Input], depth: usize) -> Vec<Value> {
        if depth >= CALL_DEPTH {
            return vec![];
        }
        let call = &body.calls[i];
        if let Some(summaries) = self.summaries {
            let Some(sum) = summaries
                .get(&call.callee)
                .filter(|s| !s.returns.is_empty())
            else {
                return vec![];
            };
            let args = self.inputs(body, call, env, depth + 1);
            return sum
                .returns
                .iter()
                .flat_map(|v| instantiate(v, &args))
                .collect();
        }
        let Some(next) = self.bodies.get(&call.callee) else {
            return vec![];
        };
        // A product wrapper must return a single proven executable or factory.
        if next.returns.is_empty() || (next.rule == Rule::CurrentExe && next.returns.len() > 1) {
            return vec![];
        }
        self.values(
            next,
            &next.returns,
            &self.inputs(body, call, env, depth + 1),
            depth + 1,
        )
    }

    fn step_args(&self, step: &Step, env: &[Input]) -> Argvs {
        if self.summaries.is_some() {
            None
        } else {
            match step {
                Step::Arg(lit) => strings_as_args(resolve_literal(lit, env, |i| &i.arg)),
                Step::Args(lit) => resolve_literal(lit, env, |i| &i.args),
                Step::Pass => Some(vec![vec![]]),
            }
        }
    }
}

fn instantiate(value: &Value, env: &[Input]) -> Vec<Value> {
    let (origin, cmd) = match value {
        Value::Exe(origin) => (origin, false),
        Value::Command(origin, ..) => (origin, true),
        _ => return vec![],
    };
    let &Origin::Param(i, from_command) = origin else {
        return vec![value.clone()];
    };
    env.get(i)
        .into_iter()
        .flat_map(|i| &i.values)
        .filter_map(|v| match v {
            Value::Exe(origin) if !from_command && cmd => {
                Some(Value::Command(origin.clone(), None, false))
            }
            Value::Exe(_) if !from_command => Some(v.clone()),
            Value::Command(..) if from_command => Some(v.clone()),
            _ => None,
        })
        .collect()
}

pub(super) fn test_summaries(
    bodies: &HashMap<usize, Body>,
    sorted: &[usize],
    ctx: &Ctx,
) -> HashMap<usize, Summary> {
    let tests: Vec<_> = sorted
        .iter()
        .copied()
        .filter(|&f| !ctx.is_graph(f))
        .collect();
    let mut summaries = HashMap::new();
    loop {
        let eval = Eval {
            bodies,
            summaries: Some(&summaries),
        };
        let mut next = summaries.clone();
        let mut changed = false;
        for &f in &tests {
            let body = &bodies[&f];
            let env: Vec<_> = (0..body.arity)
                .map(|i| Input {
                    values: vec![
                        Value::Exe(Origin::Param(i, false)),
                        Value::Command(Origin::Param(i, true), None, false),
                    ],
                    ..Input::default()
                })
                .collect();
            let sum = next.entry(f).or_insert_with(Summary::default);
            let count = sum.returns.len() + sum.execs.len();
            extend(
                &mut sum.returns,
                eval.values(body, &body.returns, &env, 0)
                    .into_iter()
                    .filter(|v| matches!(v, Value::Exe(_) | Value::Command(..))),
            );
            for (_, receiver, _) in &body.execs {
                extend(
                    &mut sum.execs,
                    eval.values(body, receiver, &env, 0)
                        .into_iter()
                        .filter(|v| matches!(v, Value::Command(..))),
                );
            }
            for call in &body.calls {
                let Some(callee) = summaries.get(&call.callee) else {
                    continue;
                };
                let mut through_param = callee
                    .execs
                    .iter()
                    .filter(|v| matches!(v, Value::Command(Origin::Param(..), ..)))
                    .peekable();
                if through_param.peek().is_some() {
                    let args = eval.inputs(body, call, &env, 0);
                    extend(
                        &mut sum.execs,
                        through_param.flat_map(|v| instantiate(v, &args)),
                    );
                }
            }
            changed |= count != sum.returns.len() + sum.execs.len();
        }
        if !changed {
            return next;
        }
        summaries = next;
    }
}
