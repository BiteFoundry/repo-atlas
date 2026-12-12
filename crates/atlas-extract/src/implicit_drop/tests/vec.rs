use super::*;

const VEC_MIR: &str = r#"
fn owns_vec_macro() -> () {
    let mut _0: ();
    let _1: std::vec::Vec<sub::Guard>;
    let mut _2: std::boxed::Box<std::mem::MaybeUninit<[sub::Guard; 1]>>;
    bb0: {
        _1 = std::boxed::box_assume_init_into_vec_unsafe::<Guard, 1>(copy _2) -> [return: bb1, unwind continue];
    }
    bb1: {
        drop(_1) -> [return: bb2, unwind continue];
    }
    bb2: {
        return;
    }
}

fn owns_vec_push_split_bb() -> () {
    let mut _0: ();
    let mut _1: std::vec::Vec<sub::Guard>;
    let _2: ();
    let mut _3: &mut std::vec::Vec<sub::Guard>;
    let mut _4: sub::Guard;
    bb0: {
        _1 = Vec::<sub::Guard>::new() -> [return: bb1, unwind continue];
    }
    bb1: {
        _3 = &mut _1;
        _4 = sub::Guard::new(const 1_u32) -> [return: bb2, unwind: bb4];
    }
    bb2: {
        _2 = Vec::<sub::Guard>::push(move _3, move _4) -> [return: bb3, unwind: bb4];
    }
    bb3: {
        drop(_1) -> [return: bb5, unwind continue];
    }
    bb4 (cleanup): {
        drop(_1) -> [return: bb6, unwind terminate(cleanup)];
    }
    bb5: {
        return;
    }
    bb6 (cleanup): {
        resume;
    }
}

fn vec_push_then_forget() -> () {
    let mut _0: ();
    let mut _1: std::vec::Vec<sub::Guard>;
    let _2: ();
    let mut _3: &mut std::vec::Vec<sub::Guard>;
    let mut _4: sub::Guard;
    let _5: ();
    let mut _6: std::vec::Vec<sub::Guard>;
    let mut _7: bool;
    bb0: {
        _7 = const true;
        _1 = Vec::<sub::Guard>::new() -> [return: bb1, unwind continue];
    }
    bb1: {
        _3 = &mut _1;
        _4 = sub::Guard(const 1_u32);
        _2 = Vec::<sub::Guard>::push(move _3, move _4) -> [return: bb2, unwind: bb6];
    }
    bb2: {
        _7 = const false;
        _6 = move _1;
        _5 = std::mem::forget::<Vec<sub::Guard>>(move _6) -> [return: bb3, unwind: bb6];
    }
    bb3: {
        return;
    }
    bb4 (cleanup): {
        resume;
    }
    bb5 (cleanup): {
        drop(_1) -> [return: bb4, unwind terminate(cleanup)];
    }
    bb6 (cleanup): {
        switchInt(copy _7) -> [0: bb4, otherwise: bb5];
    }
}

fn vec_empty_and_zero_len() -> () {
    let mut _0: ();
    let _1: std::vec::Vec<sub::Guard>;
    let _2: std::vec::Vec<sub::Guard>;
    let _3: std::vec::Vec<sub::Guard>;
    bb0: {
        _1 = Vec::<sub::Guard>::new() -> [return: bb1, unwind continue];
    }
    bb1: {
        _2 = Vec::<sub::Guard>::with_capacity(const 4_usize) -> [return: bb2, unwind continue];
    }
    bb2: {
        _3 = <Vec<sub::Guard> as From<[sub::Guard; 0]>>::from(const []) -> [return: bb3, unwind continue];
    }
    bb3: {
        drop(_3) -> [return: bb4, unwind continue];
    }
    bb4: {
        drop(_2) -> [return: bb5, unwind continue];
    }
    bb5: {
        drop(_1) -> [return: bb6, unwind continue];
    }
    bb6: {
        return;
    }
}

fn vec_push_then_pop() -> () {
    let mut _0: ();
    let mut _1: std::vec::Vec<sub::Guard>;
    let _2: ();
    let mut _3: &mut std::vec::Vec<sub::Guard>;
    let mut _4: sub::Guard;
    let mut _5: std::option::Option<sub::Guard>;
    let mut _6: &mut std::vec::Vec<sub::Guard>;
    bb0: {
        _1 = Vec::<sub::Guard>::new() -> [return: bb1, unwind continue];
    }
    bb1: {
        _3 = &mut _1;
        _4 = sub::Guard(const 1_u32);
        _2 = Vec::<sub::Guard>::push(move _3, move _4) -> [return: bb2, unwind continue];
    }
    bb2: {
        _6 = &mut _1;
        _5 = Vec::<sub::Guard>::pop(move _6) -> [return: bb3, unwind continue];
    }
    bb3: {
        drop(_1) -> [return: bb4, unwind continue];
    }
    bb4: {
        return;
    }
}

fn vec_push_then_panic_unwind_only() -> () {
    let mut _0: ();
    let mut _1: std::vec::Vec<sub::Guard>;
    let _2: ();
    let mut _3: &mut std::vec::Vec<sub::Guard>;
    let mut _4: sub::Guard;
    let _5: !;
    bb0: {
        _1 = Vec::<sub::Guard>::new() -> [return: bb1, unwind continue];
    }
    bb1: {
        _3 = &mut _1;
        _4 = sub::Guard(const 1_u32);
        _2 = Vec::<sub::Guard>::push(move _3, move _4) -> [return: bb2, unwind: bb3];
    }
    bb2: {
        _5 = core::panicking::panic(const "boom") -> unwind: bb3;
    }
    bb3 (cleanup): {
        drop(_1) -> [return: bb4, unwind terminate(cleanup)];
    }
    bb4 (cleanup): {
        resume;
    }
}
"#;

#[test]
fn vec_liveness_distinguishes_proven_live_from_empty_popped_and_push_unwind() {
    let mir = VEC_MIR;
    let fns = parse_mir_functions(mir);
    assert_eq!(fns.len(), 6);

    let a_macro = analyze_fn_drops(&fns[0]);
    assert_eq!(
        a_macro.live[0].proven_vec_elems,
        vec![("sub::Guard".to_string(), DropPathKind::NormalOnly)]
    );

    let a_push = analyze_fn_drops(&fns[1]);
    assert_eq!(
        a_push.live[0].proven_vec_elems,
        vec![("sub::Guard".to_string(), DropPathKind::NormalOnly)]
    );

    let a_forget = analyze_fn_drops(&fns[2]);
    assert!(
        a_forget.live.iter().all(|d| d.proven_vec_elems.is_empty()),
        "OOM unwind before push returns must not claim live vec contents: {:?}",
        a_forget.live
    );

    let a_empty = analyze_fn_drops(&fns[3]);
    assert!(
        a_empty.live.iter().all(|d| d.proven_vec_elems.is_empty()),
        "empty Vec constructors must not claim live vec contents: {:?}",
        a_empty.live
    );

    let a_pop = analyze_fn_drops(&fns[4]);
    assert!(
        a_pop.live.iter().all(|d| d.proven_vec_elems.is_empty()),
        "popped Vec must not claim live vec contents: {:?}",
        a_pop.live
    );

    let a_panic = analyze_fn_drops(&fns[5]);
    assert_eq!(
        a_panic.live[0].proven_vec_elems,
        vec![("sub::Guard".to_string(), DropPathKind::UnwindOnly)]
    );
}
