use super::*;

/// A typed projection `drop((p: T))` site found in a basic block terminator.
pub(super) struct ProjDropSite {
    pub(super) bb_id: u32,
    pub(super) is_cleanup: bool,
    pub(super) ty: String,
    pub(super) variant_guard: Option<(u32, u8)>,
}

/// Immutable per-function tracking plan for [`analyze_fn_drops_with`]: drop sites plus the
/// interned indices of tracked `bool`, `Vec`, `&mut Vec`, struct and enum-wrap locals.
#[derive(Default)]
pub(super) struct DropPlan {
    pub(super) all_local_drops: Vec<(u32, bool, u32)>,
    pub(super) all_proj_drops: Vec<ProjDropSite>,
    pub(super) tracked_idx: FxHashMap<u32, usize>,
    pub(super) elem_ty_pool: Vec<String>,
    pub(super) elem_ty_idx: HashMap<String, usize>,
    pub(super) tracked_vec_idx: FxHashMap<u32, usize>,
    pub(super) vec_elem_pool: Vec<Option<usize>>,
    pub(super) tracked_ref_idx: FxHashMap<u32, usize>,
    pub(super) struct_vec_idx: FxHashMap<u32, usize>,
    pub(super) tracked_enum_ids: Vec<u32>,
    pub(super) tracked_enum_idx: FxHashMap<u32, usize>,
    pub(super) enum_wrap_kinds: Vec<EnumWrapKind>,
    pub(super) tracked_enum_ref_idx: FxHashMap<u32, usize>,
}

impl DropPlan {
    pub(super) fn build(func: &ParsedMirFn<'_>) -> Option<(Self, DropFlowState)> {
        let mut plan = Self::default();
        plan.collect_drop_sites(func);
        if (plan.all_local_drops.is_empty() && plan.all_proj_drops.is_empty())
            || !func.blocks.contains_key(&0)
        {
            return None;
        }
        let param_ids: FxHashSet<u32> = func.params.iter().map(|(id, _)| *id).collect();
        plan.track_bools(func, &param_ids);
        plan.track_vectors(func, &param_ids);
        let mut owners = plan.vector_owners(func, &param_ids);
        plan.track_enums(func, &param_ids, &mut owners);
        let mut ids: Vec<_> = owners.into_iter().collect();
        ids.sort_unstable();
        plan.struct_vec_idx = local_indices(&ids);
        let state = plan.initial_state();
        Some((plan, state))
    }

    fn collect_drop_sites(&mut self, func: &ParsedMirFn) {
        // Collect every basic block that executes a local `drop(_N)` or typed projection `drop((p: T))`.
        for bb in func.blocks.values() {
            if let Some(term) = bb.terminator {
                if let Some(local) = parse_local_drop_terminator(term) {
                    self.all_local_drops.push((bb.id, bb.is_cleanup, local));
                } else if let Some((ty, variant_guard)) =
                    parse_typed_projection_drop_terminator(term)
                {
                    self.all_proj_drops.push(ProjDropSite {
                        bb_id: bb.id,
                        is_cleanup: bb.is_cleanup,
                        ty,
                        variant_guard,
                    });
                }
            }
        }
    }

    fn track_bools(&mut self, func: &ParsedMirFn, param_ids: &FxHashSet<u32>) {
        // Track non-address-taken `bool` locals (never parameters).
        let mut addr_taken = FxHashSet::default();
        for bb in func.blocks.values() {
            for stmt in &bb.stmts {
                line_takes_addr_of_local(stmt, &mut addr_taken);
            }
            if let Some(term) = bb.terminator {
                line_takes_addr_of_local(term, &mut addr_taken);
            }
        }
        let mut tracked_ids: Vec<u32> = func
            .locals
            .iter()
            .filter(|(id, ty)| {
                ty.as_str() == "bool" && !param_ids.contains(id) && !addr_taken.contains(id)
            })
            .map(|(id, _)| *id)
            .collect();
        tracked_ids.sort_unstable();
        self.tracked_idx = local_indices(&tracked_ids);
    }

    fn intern_elem(&mut self, elem: &str) -> Option<usize> {
        if let Some(&idx) = self.elem_ty_idx.get(elem) {
            return Some(idx);
        }
        if self.elem_ty_pool.len() >= 64 {
            return None;
        }
        let idx = self.elem_ty_pool.len();
        self.elem_ty_pool.push(elem.to_string());
        self.elem_ty_idx.insert(elem.to_string(), idx);
        Some(idx)
    }

    fn track_vectors(&mut self, func: &ParsedMirFn, param_ids: &FxHashSet<u32>) {
        // Track non-param `Vec<Elem>` locals, `&mut Vec<Elem>` ref locals, and struct locals that
        // receive a tracked `Vec` or have a `&mut (_N.k: Vec<Elem>)` field borrow.
        let mut tracked_vec_ids: Vec<u32> = func
            .locals
            .iter()
            .filter(|(id, ty)| !param_ids.contains(id) && parse_vec_elem_type(ty).is_some())
            .map(|(id, _)| *id)
            .collect();
        tracked_vec_ids.sort_unstable();
        self.tracked_vec_idx = local_indices(&tracked_vec_ids);
        self.vec_elem_pool.reserve(tracked_vec_ids.len());
        for id in tracked_vec_ids {
            let elem = parse_vec_elem_type(&func.locals[&id]).and_then(|e| self.intern_elem(e));
            self.vec_elem_pool.push(elem);
        }
        let mut tracked_ref_ids: Vec<u32> = func
            .locals
            .iter()
            .filter(|(id, ty)| !param_ids.contains(id) && parse_mut_ref_vec_elem(ty).is_some())
            .map(|(id, _)| *id)
            .collect();
        tracked_ref_ids.sort_unstable();
        self.tracked_ref_idx = local_indices(&tracked_ref_ids);
    }

    fn can_hold_vector(&self, func: &ParsedMirFn, param_ids: &FxHashSet<u32>, id: u32) -> bool {
        !param_ids.contains(&id)
            && !self.tracked_vec_idx.contains_key(&id)
            && !self.tracked_ref_idx.contains_key(&id)
            && !self.tracked_idx.contains_key(&id)
            && func.locals.contains_key(&id)
    }

    fn vector_owners(&mut self, func: &ParsedMirFn, param_ids: &FxHashSet<u32>) -> FxHashSet<u32> {
        // Pre-scan for struct locals that may hold a proven-live `Vec` (either initialized via an
        // aggregate referencing a tracked `Vec`, or mutated via `&mut (_owner.k: Vec<Elem>)`).
        let mut struct_vec_set: FxHashSet<u32> = FxHashSet::default();
        if self.tracked_vec_idx.is_empty() && self.tracked_ref_idx.is_empty() {
            return struct_vec_set;
        }
        for (lhs_id, rhs) in assignments(func) {
            if let Some((owner, elem)) = parse_struct_vec_field_mut_ref(rhs) {
                if !param_ids.contains(&owner)
                    && !self.tracked_vec_idx.contains_key(&owner)
                    && func.locals.contains_key(&owner)
                {
                    struct_vec_set.insert(owner);
                    let _ = self.intern_elem(elem);
                }
            } else if self.can_hold_vector(func, param_ids, lhs_id)
                && extract_aggregate_operand_locals(rhs)
                    .iter()
                    .any(|(op, _)| self.tracked_vec_idx.contains_key(op))
            {
                struct_vec_set.insert(lhs_id);
            }
        }
        self.propagate_vector_owners(func, param_ids, &mut struct_vec_set);
        struct_vec_set
    }

    fn propagate_vector_owners(
        &self,
        func: &ParsedMirFn,
        param_ids: &FxHashSet<u32>,
        struct_vec_set: &mut FxHashSet<u32>,
    ) {
        // Include locals that receive copies/moves or outer aggregates from already-marked struct locals.
        loop {
            let before = struct_vec_set.len();
            for (lhs_id, rhs) in assignments(func) {
                if !self.can_hold_vector(func, param_ids, lhs_id) {
                    continue;
                }
                let from_struct = parse_copy_or_move_local(rhs)
                    .is_some_and(|op| struct_vec_set.contains(&op))
                    || extract_aggregate_operand_locals(rhs)
                        .iter()
                        .any(|(op, _)| struct_vec_set.contains(op));
                if from_struct {
                    struct_vec_set.insert(lhs_id);
                }
            }
            if struct_vec_set.len() == before {
                break;
            }
        }
    }

    fn track_enums(
        &mut self,
        func: &ParsedMirFn,
        param_ids: &FxHashSet<u32>,
        struct_vec_set: &mut FxHashSet<u32>,
    ) {
        let mut tracked_enum_ids: Vec<u32> = func
            .locals
            .iter()
            .filter(|(id, ty)| !param_ids.contains(id) && parse_enum_wrap_type(ty).is_some())
            .map(|(id, _)| *id)
            .collect();
        tracked_enum_ids.sort_unstable();
        self.tracked_enum_idx = local_indices(&tracked_enum_ids);
        let enum_wrap_kinds: Vec<EnumWrapKind> = tracked_enum_ids
            .iter()
            .map(|id| parse_enum_wrap_type(&func.locals[id]).expect("tracked enum wrap"))
            .collect();

        let mut tracked_enum_ref_ids: Vec<u32> = func
            .locals
            .iter()
            .filter(|(id, ty)| !param_ids.contains(id) && parse_mut_ref_enum_wrap(ty).is_some())
            .map(|(id, _)| *id)
            .collect();
        tracked_enum_ref_ids.sort_unstable();
        // Include `Option::take` / `Option::replace` receiver locals that hold a tracked `Vec` so
        // `struct_vecs` transfers cleanly on `Option<Vec<T>>::take`.
        if !struct_vec_set.is_empty() {
            for &eid in &tracked_enum_ids {
                if let EnumWrapKind::Option(inner) = &enum_wrap_kinds[self.tracked_enum_idx[&eid]]
                    && parse_vec_elem_type(inner).is_some()
                {
                    struct_vec_set.insert(eid);
                }
            }
        }
        self.tracked_enum_ids = tracked_enum_ids;
        self.enum_wrap_kinds = enum_wrap_kinds;
        self.tracked_enum_ref_idx = local_indices(&tracked_enum_ref_ids);
    }

    fn initial_state(&self) -> DropFlowState {
        DropFlowState {
            bools: vec![BoolVal::Top; self.tracked_idx.len()],
            vecs: vec![false; self.tracked_vec_idx.len()],
            vec_refs: vec![VecRefTarget::Unknown; self.tracked_ref_idx.len()],
            struct_vecs: vec![0; self.struct_vec_idx.len()],
            enum_wraps: vec![0; self.tracked_enum_ids.len()],
            enum_refs: vec![LocalRefTarget::Unknown; self.tracked_enum_ref_idx.len()],
        }
    }
}

fn local_indices(ids: &[u32]) -> FxHashMap<u32, usize> {
    ids.iter().enumerate().map(|(idx, &id)| (id, idx)).collect()
}

fn assignments<'a>(func: &'a ParsedMirFn<'_>) -> impl Iterator<Item = (u32, &'a str)> {
    func.blocks
        .values()
        .flat_map(|bb| &bb.stmts)
        .filter_map(|stmt| {
            let (lhs, rhs) = stmt.trim().trim_end_matches(';').trim().split_once('=')?;
            Some((parse_local_id(lhs.trim())?, rhs.trim()))
        })
}
