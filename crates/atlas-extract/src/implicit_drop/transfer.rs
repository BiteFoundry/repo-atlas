use super::*;

impl DropPlan {
    /// Applies one MIR statement to `st`.
    pub(super) fn transfer_stmt(&self, st: &mut DropFlowState, stmt: &str) {
        let s = stmt.trim().trim_end_matches(';').trim();
        if let Some(inner) = s
            .strip_prefix("StorageDead(")
            .and_then(|r| r.strip_suffix(')'))
        {
            if let Some(id) = parse_local_id(inner.trim()) {
                self.storage_dead(st, id);
            }
            return;
        }
        if let Some((lhs_raw, rhs_raw)) = s.split_once('=') {
            let lhs = lhs_raw.trim();
            let rhs = rhs_raw.trim();
            if let Some(id) = parse_local_id(lhs) {
                self.assign_enum(st, id, rhs);
                if let Some(&idx) = self.tracked_idx.get(&id) {
                    st.bools[idx] = if rhs == "const false" {
                        BoolVal::False
                    } else if rhs == "const true" {
                        BoolVal::True
                    } else if let Some(src) = parse_copy_or_move_local(rhs) {
                        self.tracked_idx
                            .get(&src)
                            .map_or(BoolVal::Top, |&sidx| st.bools[sidx])
                    } else if let Some(inner) =
                        rhs.strip_prefix("Not(").and_then(|r| r.strip_suffix(')'))
                        && let Some(src) = parse_copy_or_move_local(inner)
                    {
                        self.tracked_idx
                            .get(&src)
                            .map_or(BoolVal::Top, |&sidx| st.bools[sidx].negate())
                    } else {
                        BoolVal::Top
                    };
                } else if let Some(&vidx) = self.tracked_vec_idx.get(&id) {
                    let live = parse_copy_or_move_local(rhs)
                        .and_then(|src| self.tracked_vec_idx.get(&src).copied())
                        .is_some_and(|src_vidx| {
                            let was = st.vecs[src_vidx];
                            if parse_move_local(rhs).is_some() {
                                st.vecs[src_vidx] = false;
                            }
                            was
                        });
                    st.vecs[vidx] = live;
                } else if let Some(&ridx) = self.tracked_ref_idx.get(&id) {
                    st.vec_refs[ridx] = self.vec_reference(st, rhs);
                } else if let Some(&sidx) = self.struct_vec_idx.get(&id) {
                    self.assign_aggregate(st, sidx, rhs);
                } else {
                    self.move_out(st, rhs);
                }
            }
        }
    }

    fn storage_dead(&self, st: &mut DropFlowState, id: u32) {
        if let Some(&idx) = self.tracked_idx.get(&id) {
            st.bools[idx] = BoolVal::Top;
        }
        if let Some(&vidx) = self.tracked_vec_idx.get(&id) {
            st.vecs[vidx] = false;
            for r in &mut st.vec_refs {
                if *r == VecRefTarget::LocalVec(vidx) {
                    *r = VecRefTarget::Unknown;
                }
            }
        }
        if let Some(&ridx) = self.tracked_ref_idx.get(&id) {
            st.vec_refs[ridx] = VecRefTarget::Unknown;
        }
        if let Some(&sidx) = self.struct_vec_idx.get(&id) {
            st.struct_vecs[sidx] = 0;
            for r in &mut st.vec_refs {
                if matches!(*r, VecRefTarget::StructVecField(o, _) if o == sidx) {
                    *r = VecRefTarget::Unknown;
                }
            }
        }
        if let Some(&eidx) = self.tracked_enum_idx.get(&id) {
            st.enum_wraps[eidx] = 0;
            for r in &mut st.enum_refs {
                if *r == LocalRefTarget::Local(eidx) {
                    *r = LocalRefTarget::Unknown;
                }
            }
        }
        if let Some(&eridx) = self.tracked_enum_ref_idx.get(&id) {
            st.enum_refs[eridx] = LocalRefTarget::Unknown;
        }
    }

    fn assign_enum(&self, st: &mut DropFlowState, id: u32, rhs: &str) {
        if let Some(&eidx) = self.tracked_enum_idx.get(&id) {
            let is_result = matches!(self.enum_wrap_kinds[eidx], EnumWrapKind::Result(_, _));
            let live_mask = if let Some(src) = parse_copy_or_move_local(rhs)
                && let Some(&src_eidx) = self.tracked_enum_idx.get(&src)
            {
                let was = st.enum_wraps[src_eidx];
                if parse_move_local(rhs).is_some() {
                    st.enum_wraps[src_eidx] = 0;
                }
                was
            } else {
                classify_enum_variant_ctor(rhs, is_result).unwrap_or(ENUM_UNKNOWN)
            };
            st.enum_wraps[eidx] = live_mask;
        } else if let Some(&eridx) = self.tracked_enum_ref_idx.get(&id) {
            st.enum_refs[eridx] = self.enum_reference(st, rhs);
        } else {
            if let Some(src) = parse_move_local(rhs)
                && let Some(&eidx) = self.tracked_enum_idx.get(&src)
            {
                st.enum_wraps[eidx] = 0;
            }
            for (op, moved) in extract_aggregate_operand_locals(rhs) {
                if moved && let Some(&eidx) = self.tracked_enum_idx.get(&op) {
                    st.enum_wraps[eidx] = 0;
                }
            }
        }
    }

    fn enum_reference(&self, st: &DropFlowState, rhs: &str) -> LocalRefTarget {
        if let Some(e_id) = parse_mut_ref_local(rhs)
            && let Some(&eidx) = self.tracked_enum_idx.get(&e_id)
        {
            LocalRefTarget::Local(eidx)
        } else if let Some(src_r) =
            parse_copy_or_move_local(rhs).or_else(|| parse_mut_reborrow_local(rhs))
            && let Some(&src_eridx) = self.tracked_enum_ref_idx.get(&src_r)
        {
            st.enum_refs[src_eridx]
        } else {
            LocalRefTarget::Unknown
        }
    }

    fn vec_reference(&self, st: &DropFlowState, rhs: &str) -> VecRefTarget {
        if let Some(v_id) = parse_mut_ref_local(rhs)
            && let Some(&vidx) = self.tracked_vec_idx.get(&v_id)
        {
            VecRefTarget::LocalVec(vidx)
        } else if let Some((owner, elem)) = parse_struct_vec_field_mut_ref(rhs)
            && let Some(&sidx) = self.struct_vec_idx.get(&owner)
            && let Some(&pidx) = self.elem_ty_idx.get(elem)
        {
            VecRefTarget::StructVecField(sidx, pidx)
        } else if let Some(src_r) =
            parse_copy_or_move_local(rhs).or_else(|| parse_mut_reborrow_local(rhs))
            && let Some(&src_ridx) = self.tracked_ref_idx.get(&src_r)
        {
            st.vec_refs[src_ridx]
        } else {
            VecRefTarget::Unknown
        }
    }

    fn assign_aggregate(&self, st: &mut DropFlowState, sidx: usize, rhs: &str) {
        if let Some(src) = parse_copy_or_move_local(rhs)
            && let Some(&src_sidx) = self.struct_vec_idx.get(&src)
        {
            let was = st.struct_vecs[src_sidx];
            if parse_move_local(rhs).is_some() {
                st.struct_vecs[src_sidx] = 0;
            }
            st.struct_vecs[sidx] = was;
        } else {
            let mut mask = 0u64;
            for (op, moved) in extract_aggregate_operand_locals(rhs) {
                if let Some(&vidx) = self.tracked_vec_idx.get(&op) {
                    if st.vecs[vidx]
                        && let Some(pidx) = self.vec_elem_pool[vidx]
                    {
                        mask |= 1u64 << pidx;
                    }
                    if moved {
                        st.vecs[vidx] = false;
                    }
                } else if let Some(&src_sidx) = self.struct_vec_idx.get(&op) {
                    mask |= st.struct_vecs[src_sidx];
                    if moved {
                        st.struct_vecs[src_sidx] = 0;
                    }
                }
            }
            st.struct_vecs[sidx] = mask;
        }
    }

    fn move_out(&self, st: &mut DropFlowState, rhs: &str) {
        // Moving a tracked `Vec` or struct local into any untracked destination
        // (e.g. a temporary before a call or return slot `_0`) transfers ownership
        // out of the source local.
        if let Some(src) = parse_move_local(rhs) {
            if let Some(&vidx) = self.tracked_vec_idx.get(&src) {
                st.vecs[vidx] = false;
            }
            if let Some(&sidx) = self.struct_vec_idx.get(&src) {
                st.struct_vecs[sidx] = 0;
            }
        }
        for (op, moved) in extract_aggregate_operand_locals(rhs) {
            if moved {
                if let Some(&vidx) = self.tracked_vec_idx.get(&op) {
                    st.vecs[vidx] = false;
                }
                if let Some(&sidx) = self.struct_vec_idx.get(&op) {
                    st.struct_vecs[sidx] = 0;
                }
            }
        }
    }

    /// Applies the block terminator `term` to `st` and returns the successor edge states.
    pub(super) fn transfer_terminator<'mir>(
        &self,
        func: &ParsedMirFn<'mir>,
        bb: &MirBasicBlock<'mir>,
        nounwind: Option<&NounwindSummary>,
        caller_crate: Option<&str>,
        st: DropFlowState,
        term: &'mir str,
    ) -> Vec<(u32, DropFlowState)> {
        let mut edges: Vec<(u32, DropFlowState)> = Vec::new();

        if let Some(rest) = term.strip_prefix("goto -> ") {
            if let Some(tgt) = parse_bb_id(rest.trim_end_matches(';')) {
                edges.push((tgt, st));
            }
        } else if let Some(rest) = term.strip_prefix("switchInt(") {
            self.switch_edges(rest, &st, &mut edges);
        } else if term.starts_with("falseEdge") || term.starts_with("falseUnwind") {
            real_edges(term, &st, &mut edges);
        } else if term == "return;"
            || term == "resume;"
            || term == "unreachable;"
            || term.starts_with("terminate(")
            || term.starts_with("tailcall ")
        {
            // No successors.
        } else if let Some((before_arrow, after_arrow)) = term.rsplit_once("->") {
            // Call, drop, assert, yield, inline asm.
            let (lhs, rhs) = mir_call_rhs(before_arrow);
            let call = bb.call_rhs(rhs);
            let infallible = call.is_some_and(|call| infallible_call(call, nounwind, caller_crate));
            return self.call_edges(func, &st, lhs, call, after_arrow, infallible);
        }
        edges
    }

    fn switch_edges(&self, rest: &str, st: &DropFlowState, edges: &mut Vec<(u32, DropFlowState)>) {
        if let Some((scrut, arrow_rest)) = rest.split_once(") -> ") {
            let scrut = scrut.trim();
            let arms = switch_arms(arrow_rest);
            let scrut_idx =
                parse_copy_or_move_local(scrut).and_then(|id| self.tracked_idx.get(&id).copied());
            let val = switch_value(scrut, scrut_idx, st);
            match val {
                BoolVal::False => constant_edges(&arms, ["0", "false"], st, edges),
                BoolVal::True => constant_edges(&arms, ["1", "true"], st, edges),
                BoolVal::Top => unknown_edges(&arms, scrut_idx, st, edges),
            }
        }
    }

    fn call_edges(
        &self,
        func: &ParsedMirFn,
        st: &DropFlowState,
        ret_lhs_id: Option<u32>,
        parsed_call: Option<&MirCall>,
        after_arrow: &str,
        infallible_call: bool,
    ) -> Vec<(u32, DropFlowState)> {
        let mut edges = Vec::new();
        let post_move_st = self.move_arguments(st, parsed_call);
        for (label, tgt) in parse_labeled_targets(after_arrow) {
            if label == "unwind" && infallible_call {
                continue;
            }
            let mut nst = post_move_st.clone();
            if matches!(label, "return" | "success" | "resume" | "target") {
                if let Some(id) = ret_lhs_id {
                    self.assign_return(func, st, &mut nst, id, parsed_call);
                }
                if let Some(call) = parsed_call {
                    self.option_effects(st, &mut nst, call);
                    self.vec_effects(st, &mut nst, call);
                }
            }
            edges.push((tgt, nst));
        }
        edges
    }

    fn move_arguments(&self, st: &DropFlowState, parsed_call: Option<&MirCall>) -> DropFlowState {
        // Any `Vec` or struct local moved as a call argument transfers ownership to the callee
        // before the call body executes (on both return and unwind paths).
        let mut post_move_st = st.clone();
        if let Some(MirCall { args, .. }) = parsed_call {
            for arg in args {
                if let Some(moved_id) = parse_move_local(arg) {
                    if let Some(&vidx) = self.tracked_vec_idx.get(&moved_id) {
                        post_move_st.vecs[vidx] = false;
                    }
                    if let Some(&sidx) = self.struct_vec_idx.get(&moved_id) {
                        post_move_st.struct_vecs[sidx] = 0;
                    }
                    if let Some(&eidx) = self.tracked_enum_idx.get(&moved_id) {
                        post_move_st.enum_wraps[eidx] = 0;
                    }
                }
            }
        }
        post_move_st
    }

    fn assign_return(
        &self,
        func: &ParsedMirFn,
        st: &DropFlowState,
        nst: &mut DropFlowState,
        lhs_id: u32,
        parsed_call: Option<&MirCall>,
    ) {
        if let Some(&idx) = self.tracked_idx.get(&lhs_id) {
            nst.bools[idx] = BoolVal::Top;
        }
        let (transferred_enum, transferred_struct_vec) = self.option_return(st, parsed_call);
        if let Some(&vidx) = self.tracked_vec_idx.get(&lhs_id) {
            let is_live = parsed_call
                .and_then(|call| classify_vec_ctor_call(call, &func.locals))
                .unwrap_or(false);
            nst.vecs[vidx] = is_live;
        }
        if let Some(&ridx) = self.tracked_ref_idx.get(&lhs_id) {
            nst.vec_refs[ridx] = VecRefTarget::Unknown;
        }
        if let Some(&sidx) = self.struct_vec_idx.get(&lhs_id) {
            nst.struct_vecs[sidx] = transferred_struct_vec;
        }
        if let Some(&eidx) = self.tracked_enum_idx.get(&lhs_id) {
            nst.enum_wraps[eidx] = transferred_enum.unwrap_or(ENUM_UNKNOWN);
        }
        if let Some(&eridx) = self.tracked_enum_ref_idx.get(&lhs_id) {
            nst.enum_refs[eridx] = LocalRefTarget::Unknown;
        }
    }

    fn option_return(
        &self,
        st: &DropFlowState,
        parsed_call: Option<&MirCall>,
    ) -> (Option<u8>, u64) {
        let mut transferred_enum: Option<u8> = None;
        let mut transferred_struct_vec: u64 = 0;
        if let Some(MirCall { callee, args, .. }) = parsed_call {
            let opt_op = classify_option_mut_callee(callee);
            if matches!(opt_op, OptionMutOp::Take | OptionMutOp::Replace)
                && let Some(arg0) = args.first()
                && let Some(arg0_id) = parse_copy_or_move_local(arg0)
                && let Some(&eridx) = self.tracked_enum_ref_idx.get(&arg0_id)
                && let LocalRefTarget::Local(src_eidx) = st.enum_refs[eridx]
            {
                transferred_enum = Some(st.enum_wraps[src_eidx]);
                if let Some(&src_sidx) = self.struct_vec_idx.get(&self.tracked_enum_ids[src_eidx]) {
                    transferred_struct_vec = st.struct_vecs[src_sidx];
                }
            }
        }
        (transferred_enum, transferred_struct_vec)
    }

    fn option_effects(&self, st: &DropFlowState, nst: &mut DropFlowState, call: &MirCall) {
        let MirCall { callee, args, .. } = call;
        let opt_op = classify_option_mut_callee(callee);
        for (aidx, arg) in args.iter().enumerate() {
            let Some(arg_id) = parse_copy_or_move_local(arg) else {
                continue;
            };
            let Some(&eridx) = self.tracked_enum_ref_idx.get(&arg_id) else {
                continue;
            };
            let LocalRefTarget::Local(target_eidx) = st.enum_refs[eridx] else {
                continue;
            };
            let eff = if aidx == 0 {
                opt_op
            } else {
                OptionMutOp::ClearOrUnknown
            };
            match eff {
                OptionMutOp::InsertLive | OptionMutOp::Replace => {
                    nst.enum_wraps[target_eidx] = 1;
                }
                OptionMutOp::Take | OptionMutOp::ClearOrUnknown => {
                    nst.enum_wraps[target_eidx] = if matches!(eff, OptionMutOp::Take) {
                        0
                    } else {
                        ENUM_UNKNOWN
                    };
                    if let Some(&sidx) =
                        self.struct_vec_idx.get(&self.tracked_enum_ids[target_eidx])
                    {
                        nst.struct_vecs[sidx] = 0;
                    }
                }
            }
        }
    }
    // Apply `&mut Vec` method effects on the normal return edge only (not on
    // unwind, so e.g. an OOM unwind during `Vec::push` on an empty Vec stays empty).
    fn vec_effects(&self, st: &DropFlowState, nst: &mut DropFlowState, call: &MirCall) {
        let MirCall { callee, args, .. } = call;
        let op = classify_vec_mut_callee(callee);
        if op != VecMutOp::Preserve {
            // If `arg0` is a `&mut Vec` ref local, apply `op` to its target; if any
            // other argument passes a `&mut Vec` ref local to an unknown callee,
            // conservatively clear its proven liveness.
            for (aidx, arg) in args.iter().enumerate() {
                let Some(arg_id) = parse_copy_or_move_local(arg) else {
                    continue;
                };
                let Some(&ridx) = self.tracked_ref_idx.get(&arg_id) else {
                    continue;
                };
                let eff = if aidx == 0 {
                    op
                } else {
                    VecMutOp::ClearOrUnknown
                };
                match (eff, st.vec_refs[ridx]) {
                    (VecMutOp::Insert, VecRefTarget::LocalVec(vidx)) => {
                        nst.vecs[vidx] = true;
                    }
                    (VecMutOp::Insert, VecRefTarget::StructVecField(sidx, pidx)) => {
                        nst.struct_vecs[sidx] |= 1u64 << pidx;
                    }
                    (VecMutOp::ClearOrUnknown, VecRefTarget::LocalVec(vidx)) => {
                        nst.vecs[vidx] = false;
                    }
                    (VecMutOp::ClearOrUnknown, VecRefTarget::StructVecField(sidx, pidx)) => {
                        nst.struct_vecs[sidx] &= !(1u64 << pidx);
                    }
                    _ => {}
                }
            }
        }
    }
}

fn infallible_call(
    call: &MirCall,
    nounwind: Option<&NounwindSummary>,
    caller_crate: Option<&str>,
) -> bool {
    let callee = call.callee;
    if let Some(nw) = nounwind {
        nw.is_infallible(callee, caller_crate)
    } else {
        is_infallible_vec_method(callee)
            || is_infallible_option_method(callee)
            || is_infallible_clone_callee_standalone(callee)
    }
}

fn real_edges(term: &str, st: &DropFlowState, edges: &mut Vec<(u32, DropFlowState)>) {
    if let Some((_, after)) = term.split_once("->") {
        for (label, tgt) in parse_labeled_targets(after) {
            if label == "real" {
                edges.push((tgt, st.clone()));
            }
        }
    }
}

fn switch_arms(arrow_rest: &str) -> Vec<(&str, u32)> {
    let arms_str = arrow_rest
        .trim()
        .trim_end_matches(';')
        .trim()
        .strip_prefix('[')
        .and_then(|r| r.strip_suffix(']'))
        .unwrap_or("");
    let mut arms: Vec<(&str, u32)> = Vec::new();
    for arm in arms_str.split(',') {
        if let Some((k, tgt)) = arm.split_once(':')
            && let Some(bb_t) = parse_bb_id(tgt.trim())
        {
            arms.push((k.trim(), bb_t));
        }
    }
    arms
}

fn switch_value(scrut: &str, scrut_idx: Option<usize>, st: &DropFlowState) -> BoolVal {
    if scrut == "const false" || scrut.starts_with("const 0_") || scrut == "const 0" {
        BoolVal::False
    } else if scrut == "const true" || scrut.starts_with("const 1_") || scrut == "const 1" {
        BoolVal::True
    } else {
        scrut_idx.map_or(BoolVal::Top, |idx| st.bools[idx])
    }
}

fn constant_edges(
    arms: &[(&str, u32)],
    labels: [&str; 2],
    st: &DropFlowState,
    edges: &mut Vec<(u32, DropFlowState)>,
) {
    let mut matched = false;
    for &(k, tgt) in arms {
        if labels.contains(&k) {
            edges.push((tgt, st.clone()));
            matched = true;
        }
    }
    if !matched {
        for &(k, tgt) in arms {
            if k == "otherwise" {
                edges.push((tgt, st.clone()));
            }
        }
    }
}

fn unknown_edges(
    arms: &[(&str, u32)],
    scrut_idx: Option<usize>,
    st: &DropFlowState,
    edges: &mut Vec<(u32, DropFlowState)>,
) {
    let has_false_arm = arms.iter().any(|(k, _)| *k == "0" || *k == "false");
    let has_true_arm = arms.iter().any(|(k, _)| *k == "1" || *k == "true");
    for &(k, tgt) in arms {
        let mut nst = st.clone();
        if let Some(idx) = scrut_idx {
            if k == "0" || k == "false" {
                nst.bools[idx] = BoolVal::False;
            } else if k == "1" || k == "true" {
                nst.bools[idx] = BoolVal::True;
            } else if k == "otherwise" {
                if has_false_arm && !has_true_arm {
                    nst.bools[idx] = BoolVal::True;
                } else if has_true_arm && !has_false_arm {
                    nst.bools[idx] = BoolVal::False;
                }
            }
        }
        edges.push((tgt, nst));
    }
}
