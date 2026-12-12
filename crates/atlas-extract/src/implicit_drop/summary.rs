use super::*;

type Paths = (bool, bool);

fn kind_of((n, u): Paths) -> Option<DropPathKind> {
    match (n, u) {
        (true, true) => Some(DropPathKind::NormalAndUnwind),
        (true, false) => Some(DropPathKind::NormalOnly),
        (false, true) => Some(DropPathKind::UnwindOnly),
        (false, false) => None,
    }
}

fn mark(slot: &mut Paths, is_cleanup: bool) {
    if is_cleanup {
        slot.1 = true;
    } else {
        slot.0 = true;
    }
}

#[derive(Default)]
struct LiveDrops {
    locals: FxHashMap<u32, Paths>,
    vectors: FxHashMap<u32, FxHashMap<usize, Paths>>,
    enums: FxHashMap<u32, [Paths; 2]>,
}

impl DropPlan {
    /// Aggregates live vs dead drops from the recorded pre-`drop(` terminator states.
    pub(super) fn summarize(
        self,
        func: &ParsedMirFn<'_>,
        pre_term_state: &FxHashMap<u32, DropFlowState>,
    ) -> FnDropAnalysis {
        let mut out = FnDropAnalysis::default();

        // Aggregate live vs dead local drops.
        let param_map: FxHashMap<u32, &str> = func
            .params
            .iter()
            .map(|(id, ty)| (*id, ty.as_str()))
            .collect();
        let mut live = LiveDrops::default();
        let mut dead_set: FxHashSet<u32> = FxHashSet::default();

        for &(bb_id, is_cleanup, local) in &self.all_local_drops {
            if let Some(st) = pre_term_state.get(&bb_id) {
                self.record_drop(&mut live, local, st, is_cleanup);
            } else {
                dead_set.insert(local);
            }
        }

        let mut live_locals: Vec<u32> = live.locals.keys().copied().collect();
        live_locals.sort_unstable();
        for local in live_locals {
            let (is_param, ty) = if let Some(&ty) = param_map.get(&local) {
                (true, ty.to_string())
            } else if let Some(ty) = func.locals.get(&local) {
                (false, ty.clone())
            } else {
                continue;
            };
            let Some(path_kind) = kind_of(live.locals[&local]) else {
                continue;
            };
            let proven_vec_elems = self.live_vecs(&live, local);
            let proven_enum_inners = self.live_enums(&live, local);
            out.live.push(LiveLocalDrop {
                local,
                is_param,
                ty,
                path_kind,
                proven_vec_elems,
                proven_enum_inners,
            });
        }
        self.record_projections(&mut out, pre_term_state);
        let mut dead: Vec<u32> = dead_set
            .into_iter()
            .filter(|id| !live.locals.contains_key(id))
            .collect();
        dead.sort_unstable();
        out.dead_drops = dead;
        out
    }

    fn record_drop(&self, live: &mut LiveDrops, local: u32, st: &DropFlowState, is_cleanup: bool) {
        mark(live.locals.entry(local).or_default(), is_cleanup);
        if let Some(&eidx) = self.tracked_enum_idx.get(&local)
            && (st.enum_wraps[eidx] & 0b11) != 0
        {
            let mask = st.enum_wraps[eidx];
            let slots = live.enums.entry(local).or_default();
            for (bit, slot) in slots.iter_mut().enumerate() {
                if (mask & (1u8 << bit)) != 0 {
                    mark(slot, is_cleanup);
                }
            }
        }
        if let Some(&vidx) = self.tracked_vec_idx.get(&local)
            && st.vecs[vidx]
            && let Some(pidx) = self.vec_elem_pool[vidx]
        {
            mark(
                live.vectors
                    .entry(local)
                    .or_default()
                    .entry(pidx)
                    .or_default(),
                is_cleanup,
            );
        }
        if let Some(&sidx) = self.struct_vec_idx.get(&local)
            && st.struct_vecs[sidx] != 0
        {
            let mask = st.struct_vecs[sidx];
            for pidx in 0..self.elem_ty_pool.len() {
                if (mask & (1u64 << pidx)) != 0 {
                    mark(
                        live.vectors
                            .entry(local)
                            .or_default()
                            .entry(pidx)
                            .or_default(),
                        is_cleanup,
                    );
                }
            }
        }
    }

    fn live_vecs(&self, live: &LiveDrops, local: u32) -> Vec<(String, DropPathKind)> {
        let mut proven_vec_elems = Vec::new();
        if let Some(map) = live.vectors.get(&local) {
            let mut idxs: Vec<usize> = map.keys().copied().collect();
            idxs.sort_unstable();
            for pidx in idxs {
                let Some(vkind) = kind_of(map[&pidx]) else {
                    continue;
                };
                proven_vec_elems.push((self.elem_ty_pool[pidx].clone(), vkind));
            }
        }
        proven_vec_elems
    }

    fn live_enums(&self, live: &LiveDrops, local: u32) -> Vec<(String, DropPathKind)> {
        let mut proven_enum_inners = Vec::new();
        if let Some(slots) = live.enums.get(&local)
            && let Some(&eidx) = self.tracked_enum_idx.get(&local)
        {
            match &self.enum_wrap_kinds[eidx] {
                EnumWrapKind::Option(inner) => {
                    if let Some(ekind) = kind_of(slots[0]) {
                        proven_enum_inners.push((inner.clone(), ekind));
                    }
                }
                EnumWrapKind::Result(ok_ty, err_ty) => {
                    if let Some(ekind) = kind_of(slots[0]) {
                        proven_enum_inners.push((ok_ty.clone(), ekind));
                    }
                    if let Some(ekind) = kind_of(slots[1]) {
                        proven_enum_inners.push((err_ty.clone(), ekind));
                    }
                }
            }
        }
        proven_enum_inners
    }

    fn record_projections(
        self,
        out: &mut FnDropAnalysis,
        pre_term_state: &FxHashMap<u32, DropFlowState>,
    ) {
        let mut live_proj_by_ty: HashMap<String, (bool, bool)> = HashMap::new();
        for proj in self.all_proj_drops {
            let Some(st) = pre_term_state.get(&proj.bb_id) else {
                continue;
            };
            if let Some((enum_local, bit)) = proj.variant_guard
                && let Some(&eidx) = self.tracked_enum_idx.get(&enum_local)
                && (st.enum_wraps[eidx] & (bit | ENUM_UNKNOWN)) == 0
            {
                continue;
            }
            mark(live_proj_by_ty.entry(proj.ty).or_default(), proj.is_cleanup);
        }
        let mut proj_tys: Vec<String> = live_proj_by_ty.keys().cloned().collect();
        proj_tys.sort_unstable();
        for ty in proj_tys {
            let Some(path_kind) = kind_of(live_proj_by_ty[&ty]) else {
                continue;
            };
            out.live_projections
                .push(LiveProjectionDrop { ty, path_kind });
        }
    }
}
