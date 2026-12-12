use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BoolVal {
    False,
    True,
    Top,
}

impl BoolVal {
    fn join(self, other: Self) -> Self {
        if self == other { self } else { Self::Top }
    }

    pub(super) fn negate(self) -> Self {
        match self {
            Self::False => Self::True,
            Self::True => Self::False,
            Self::Top => Self::Top,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum VecRefTarget {
    Unknown,
    LocalVec(usize),
    StructVecField(usize, usize),
    Conflict,
}

impl VecRefTarget {
    fn join(self, other: Self) -> Self {
        match (self, other) {
            (Self::Unknown, x) | (x, Self::Unknown) => x,
            (a, b) if a == b => a,
            _ => Self::Conflict,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LocalRefTarget {
    Unknown,
    Local(usize),
    Conflict,
}

impl LocalRefTarget {
    fn join(self, other: Self) -> Self {
        match (self, other) {
            (Self::Unknown, x) | (x, Self::Unknown) => x,
            (a, b) if a == b => a,
            _ => Self::Conflict,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct DropFlowState {
    pub(super) bools: Vec<BoolVal>,
    pub(super) vecs: Vec<bool>,
    pub(super) vec_refs: Vec<VecRefTarget>,
    pub(super) struct_vecs: Vec<u64>,
    pub(super) enum_wraps: Vec<u8>,
    pub(super) enum_refs: Vec<LocalRefTarget>,
}

impl DropFlowState {
    fn join_from(&mut self, other: &Self) -> bool {
        let mut changed = false;
        for (c, n) in self.bools.iter_mut().zip(other.bools.iter()) {
            let joined = c.join(*n);
            if joined != *c {
                *c = joined;
                changed = true;
            }
        }
        for (c, n) in self.vecs.iter_mut().zip(other.vecs.iter()) {
            let joined = *c || *n;
            if joined != *c {
                *c = joined;
                changed = true;
            }
        }
        for (c, n) in self.vec_refs.iter_mut().zip(other.vec_refs.iter()) {
            let joined = c.join(*n);
            if joined != *c {
                *c = joined;
                changed = true;
            }
        }
        for (c, n) in self.struct_vecs.iter_mut().zip(other.struct_vecs.iter()) {
            let joined = *c | *n;
            if joined != *c {
                *c = joined;
                changed = true;
            }
        }
        for (c, n) in self.enum_wraps.iter_mut().zip(other.enum_wraps.iter()) {
            let joined = *c | *n;
            if joined != *c {
                *c = joined;
                changed = true;
            }
        }
        for (c, n) in self.enum_refs.iter_mut().zip(other.enum_refs.iter()) {
            let joined = c.join(*n);
            if joined != *c {
                *c = joined;
                changed = true;
            }
        }
        changed
    }
}

/// Runs forward CFG reachability with sound boolean drop-flag constant propagation and MIR-evidenced
/// `Vec` live-contents tracking on `func`.
#[cfg(test)]
pub(crate) fn analyze_fn_drops(func: &ParsedMirFn) -> FnDropAnalysis {
    analyze_fn_drops_with(func, None, None)
}

pub(super) fn analyze_fn_drops_with(
    func: &ParsedMirFn,
    nounwind: Option<&NounwindSummary>,
    caller_crate: Option<&str>,
) -> FnDropAnalysis {
    let Some((plan, init_state)) = DropPlan::build(func) else {
        return FnDropAnalysis::default();
    };
    let mut in_state: FxHashMap<u32, DropFlowState> = FxHashMap::default();
    let mut pre_term_state: FxHashMap<u32, DropFlowState> = FxHashMap::default();
    in_state.insert(0, init_state);
    let mut worklist: Vec<u32> = vec![0];

    while let Some(bb_id) = worklist.pop() {
        let Some(bb) = func.blocks.get(&bb_id) else {
            continue;
        };
        let mut st = in_state[&bb_id].clone();

        // Statement transfer.
        for stmt in &bb.stmts {
            plan.transfer_stmt(&mut st, stmt);
        }

        // Terminator transfer.
        let Some(term) = bb.terminator else {
            continue;
        };
        let term = term.trim();
        if term.starts_with("drop(") {
            pre_term_state.insert(bb_id, st.clone());
        }
        let edges = plan.transfer_terminator(func, bb, nounwind, caller_crate, st, term);

        for (tgt, nst) in edges {
            if !func.blocks.contains_key(&tgt) {
                continue;
            }
            match in_state.get_mut(&tgt) {
                None => {
                    in_state.insert(tgt, nst);
                    worklist.push(tgt);
                }
                Some(cur) => {
                    if cur.join_from(&nst) {
                        worklist.push(tgt);
                    }
                }
            }
        }
    }

    plan.summarize(func, &pre_term_state)
}
