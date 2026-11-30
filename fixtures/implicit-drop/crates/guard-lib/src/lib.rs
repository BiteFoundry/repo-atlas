//! Compact reusable acceptance fixture for implicit `Drop::drop` extraction.
//!
//! Includes positive ownership controls, negative transfer/borrow/forget/ManuallyDrop controls,
//! same-name module disambiguation, cfg-gated `Drop` impls, local shadowing ambiguity, and
//! unwind-only panic controls, paired with runtime `AtomicUsize` drop counter tests.

use core::mem::ManuallyDrop;
use std::sync::atomic::{AtomicUsize, Ordering};

static SINGLE_INSTANCE_DROPS: AtomicUsize = AtomicUsize::new(0);
static GUARD_DROPS: AtomicUsize = AtomicUsize::new(0);
static ALPHA_TOKEN_DROPS: AtomicUsize = AtomicUsize::new(0);
static BETA_TOKEN_DROPS: AtomicUsize = AtomicUsize::new(0);
#[allow(dead_code)]
static DEFAULT_CFG_DROPS: AtomicUsize = AtomicUsize::new(0);
#[allow(dead_code)]
static ALT_CFG_DROPS: AtomicUsize = AtomicUsize::new(0);
static OUTER_AMBIGUOUS_DROPS: AtomicUsize = AtomicUsize::new(0);
static LOCAL_AMBIGUOUS_DROPS: AtomicUsize = AtomicUsize::new(0);

/// Closes the simulated OS mutex handle when `SingleInstanceGuard` is dropped.
pub fn close_handle() {
    SINGLE_INSTANCE_DROPS.fetch_add(1, Ordering::SeqCst);
}

/// Representative cross-crate guard mirroring RTT's `SingleInstanceGuard`.
pub struct SingleInstanceGuard {
    handle: u32,
}

impl SingleInstanceGuard {
    /// Acquires the process single-instance lock.
    pub fn acquire() -> Self {
        Self { handle: 1 }
    }

    /// Returns the underlying handle id.
    pub fn handle(&self) -> u32 {
        self.handle
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        let _ = self.handle;
        close_handle();
    }
}

/// Core guard type used across positive, negative, and panic controls.
pub struct Guard {
    pub id: u32,
}

impl Guard {
    /// Creates a guard without any fallible operations.
    pub fn new(id: u32) -> Self {
        Self { id }
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        GUARD_DROPS.fetch_add(1, Ordering::SeqCst);
    }
}

/// Type alias targeting `Guard`.
pub type GuardAlias = Guard;

/// Positive: owns a local `Guard` until scope exit.
pub fn local_guard() -> u32 {
    let g = Guard::new(1);
    g.id
}

/// Positive: takes an owned `Guard` parameter and drops it on exit.
pub fn take_and_drop(g: Guard) -> u32 {
    g.id
}

/// Positive: owns a local `Guard` across multiple early-return sites (must deduplicate to 1 edge).
pub fn early_return_guard(flag: u8) -> u32 {
    let g = Guard::new(2);
    if flag == 0 {
        return g.id;
    }
    if flag == 1 {
        return g.id + 1;
    }
    g.id + 2
}

/// Positive: moves `Guard` out on one branch and retains/drops it on the other branch.
pub fn branch_return_or_drop(give_back: bool) -> Option<Guard> {
    let g = Guard::new(3);
    if give_back {
        return Some(g);
    }
    let _ = g.id;
    None
}

/// Positive: owns a `Guard` via a type alias.
pub fn own_guard_alias() -> u32 {
    let g: GuardAlias = Guard::new(4);
    g.id
}

/// Negative: constructs and immediately returns `Guard` without dropping it.
pub fn return_new_guard() -> Guard {
    Guard::new(10)
}

/// Negative: receives and immediately returns `Guard` without dropping it.
pub fn passthrough_guard(g: Guard) -> Guard {
    g
}

/// Negative: unconditionally moves owned `Guard` parameter into `take_and_drop`.
pub fn forward_to_sink(g: Guard) -> u32 {
    take_and_drop(g)
}

/// Negative: creates a `Guard` and unconditionally moves it into `take_and_drop`.
pub fn create_and_forward() -> u32 {
    let g = Guard::new(11);
    take_and_drop(g)
}

/// Negative: moves `Guard` out in every branch, leaving no live drop path in this function.
pub fn move_in_all_branches(pick_first: bool) -> (Option<Guard>, Option<Guard>) {
    let g = Guard::new(14);
    if pick_first {
        (Some(g), None)
    } else {
        (None, Some(g))
    }
}

/// Negative: extracts `Guard` via `let Some(g)` and unconditionally moves it into `take_and_drop`
/// before a second `let Some(...) else { return; }` and fallible `expect`, leaving no live drop.
pub fn dead_drop_flag_after_move(opt: Option<Guard>) -> u32 {
    let Some(g) = opt else {
        return 0;
    };
    let Some(v) = take_and_drop(g).checked_add(1) else {
        return 0;
    };
    v.checked_add(1).expect("no overflow")
}

/// Negative: borrows `Guard` immutably and never owns or drops it.
pub fn borrow_guard(g: &Guard) -> u32 {
    g.id
}

/// Negative: borrows `Guard` mutably and never owns or drops it.
pub fn borrow_mut_guard(g: &mut Guard) -> u32 {
    g.id = g.id.wrapping_add(1);
    g.id
}

/// Negative: unconditionally forgets owned `Guard` parameter.
pub fn forget_owned_guard(g: Guard) {
    core::mem::forget(g);
}

/// Negative: creates a local `Guard` and unconditionally forgets it.
pub fn forget_local_guard() {
    let g = Guard::new(12);
    core::mem::forget(g);
}

/// Negative: wraps `Guard` in `ManuallyDrop` and returns it without dropping.
pub fn manually_drop_wrap(g: Guard) -> ManuallyDrop<Guard> {
    ManuallyDrop::new(g)
}

/// Negative: holds `ManuallyDrop<Guard>` locally without extracting or dropping the inner value.
pub fn manually_drop_hold_local() -> u32 {
    let m = ManuallyDrop::new(Guard::new(13));
    m.id
}

/// Panic control: holds `Guard` and unconditionally panics (drop exists only under `panic=unwind`).
pub fn hold_then_panic() -> ! {
    let _g = Guard::new(90);
    panic!("unwind cleanup drop only")
}

/// Panic control: returns `Guard` normally, so `Guard` drops only if the panic branch unwinds.
pub fn return_or_panic(should_panic: bool) -> Guard {
    let g = Guard::new(91);
    if should_panic {
        panic!("return on normal path, drop only on unwind");
    }
    g
}

pub mod alpha {
    use super::{ALPHA_TOKEN_DROPS, Ordering};

    /// Same-name token in module `alpha`.
    pub struct Token(pub u32);

    impl Drop for Token {
        fn drop(&mut self) {
            ALPHA_TOKEN_DROPS.fetch_add(1, Ordering::SeqCst);
        }
    }
}

pub mod beta {
    use super::{BETA_TOKEN_DROPS, Ordering};

    /// Same-name token in module `beta`.
    pub struct Token(pub u32);

    impl Drop for Token {
        fn drop(&mut self) {
            BETA_TOKEN_DROPS.fetch_add(1, Ordering::SeqCst);
        }
    }
}

/// Positive (disambiguation): owns only `alpha::Token`, never `beta::Token`.
pub fn own_alpha_token() -> u32 {
    let t = alpha::Token(1);
    t.0
}

/// Positive (disambiguation): owns only `beta::Token`, never `alpha::Token`.
pub fn own_beta_token() -> u32 {
    let t = beta::Token(2);
    t.0
}

/// Cleanup helper for the default `CfgGuard` `Drop` implementation.
#[cfg(not(feature = "alt_drop"))]
pub fn default_cfg_cleanup() {
    DEFAULT_CFG_DROPS.fetch_add(1, Ordering::SeqCst);
}

/// Cleanup helper for the `alt_drop` feature `CfgGuard` `Drop` implementation.
#[cfg(feature = "alt_drop")]
pub fn alt_cfg_cleanup() {
    ALT_CFG_DROPS.fetch_add(1, Ordering::SeqCst);
}

/// Guard whose `Drop` implementation depends on `feature = "alt_drop"`.
pub struct CfgGuard(pub u32);

#[cfg(not(feature = "alt_drop"))]
impl Drop for CfgGuard {
    fn drop(&mut self) {
        default_cfg_cleanup();
    }
}

#[cfg(feature = "alt_drop")]
impl Drop for CfgGuard {
    fn drop(&mut self) {
        alt_cfg_cleanup();
    }
}

/// Positive (cfg): owns `CfgGuard`; must link only to the active cfg `Drop::drop`.
pub fn own_cfg_guard() -> u32 {
    let g = CfgGuard(7);
    g.0
}

/// Feature-gated module inactive under default features.
#[cfg(feature = "alt_drop")]
pub mod gated {
    use super::{ALT_CFG_DROPS, Ordering};

    /// Guard only compiled when `feature = "alt_drop"` is enabled.
    pub struct GatedGuard(pub u32);

    impl Drop for GatedGuard {
        fn drop(&mut self) {
            ALT_CFG_DROPS.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// Owns `GatedGuard` when `alt_drop` is active.
    pub fn own_gated_guard() -> u32 {
        let g = GatedGuard(8);
        g.0
    }

    /// Same-name `Guard` inside a feature-gated module (inactive under default features).
    pub struct Guard(pub u32);

    impl Drop for Guard {
        fn drop(&mut self) {
            ALT_CFG_DROPS.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// Owns `gated::Guard` when `alt_drop` is active.
    pub fn own_gated_same_name_guard() -> u32 {
        let g = Guard(9);
        g.0
    }
}

/// Module-level `Ambiguous` type used to verify local shadowing does not mislink to the outer type.
pub struct Ambiguous(pub u32);

impl Drop for Ambiguous {
    fn drop(&mut self) {
        OUTER_AMBIGUOUS_DROPS.fetch_add(1, Ordering::SeqCst);
    }
}

/// Positive for outer `Ambiguous`.
pub fn own_outer_ambiguous() -> u32 {
    let a = Ambiguous(1);
    a.0
}

/// Ambiguity/shadowing control: drops a function-local `struct Ambiguous`, NOT `guard_lib::Ambiguous`.
pub fn local_shadow_ambiguous() -> u32 {
    struct Ambiguous(u32);
    impl Drop for Ambiguous {
        fn drop(&mut self) {
            LOCAL_AMBIGUOUS_DROPS.fetch_add(1, Ordering::SeqCst);
        }
    }
    let inner = Ambiguous(2);
    inner.0
}

#[cfg(test)]
mod runtime_controls {
    use super::*;
    use std::sync::Mutex;

    static SERIAL: Mutex<()> = Mutex::new(());

    fn reset_counters() {
        SINGLE_INSTANCE_DROPS.store(0, Ordering::SeqCst);
        GUARD_DROPS.store(0, Ordering::SeqCst);
        ALPHA_TOKEN_DROPS.store(0, Ordering::SeqCst);
        BETA_TOKEN_DROPS.store(0, Ordering::SeqCst);
        DEFAULT_CFG_DROPS.store(0, Ordering::SeqCst);
        ALT_CFG_DROPS.store(0, Ordering::SeqCst);
        OUTER_AMBIGUOUS_DROPS.store(0, Ordering::SeqCst);
        LOCAL_AMBIGUOUS_DROPS.store(0, Ordering::SeqCst);
    }

    #[test]
    fn runtime_positive_and_negative_drop_controls() {
        let _lock = SERIAL.lock().unwrap();
        reset_counters();

        // Positive controls: each increments its exact target drop counter by 1.
        assert_eq!(local_guard(), 1);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        assert_eq!(take_and_drop(Guard::new(5)), 5);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        for flag in [0u8, 1, 2] {
            let _ = early_return_guard(flag);
            assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);
        }

        // Conditional branch: returning moves out (0 drops inside), not returning drops (1 drop).
        let returned = branch_return_or_drop(true);
        assert_eq!(GUARD_DROPS.load(Ordering::SeqCst), 0);
        drop(returned);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        assert!(branch_return_or_drop(false).is_none());
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        assert_eq!(own_guard_alias(), 4);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        // Negative controls: return/passthrough/borrow/forget/ManuallyDrop cause 0 drops.
        let g = return_new_guard();
        assert_eq!(GUARD_DROPS.load(Ordering::SeqCst), 0);

        let mut g = passthrough_guard(g);
        assert_eq!(GUARD_DROPS.load(Ordering::SeqCst), 0);

        assert_eq!(borrow_guard(&g), 10);
        assert_eq!(GUARD_DROPS.load(Ordering::SeqCst), 0);

        assert_eq!(borrow_mut_guard(&mut g), 11);
        assert_eq!(GUARD_DROPS.load(Ordering::SeqCst), 0);

        // Moving into forget or ManuallyDrop causes 0 drops.
        forget_owned_guard(g);
        assert_eq!(GUARD_DROPS.load(Ordering::SeqCst), 0);

        forget_local_guard();
        assert_eq!(GUARD_DROPS.load(Ordering::SeqCst), 0);

        {
            let _wrapped = manually_drop_wrap(Guard::new(20));
            assert_eq!(GUARD_DROPS.load(Ordering::SeqCst), 0);
        }
        assert_eq!(GUARD_DROPS.load(Ordering::SeqCst), 0);

        assert_eq!(manually_drop_hold_local(), 13);
        assert_eq!(GUARD_DROPS.load(Ordering::SeqCst), 0);

        // Forward controls: drop happens in take_and_drop (1 total per call).
        assert_eq!(forward_to_sink(Guard::new(30)), 30);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        assert_eq!(create_and_forward(), 11);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        let moved_pair = move_in_all_branches(true);
        assert_eq!(GUARD_DROPS.load(Ordering::SeqCst), 0);
        drop(moved_pair);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        let moved_pair_b = move_in_all_branches(false);
        assert_eq!(GUARD_DROPS.load(Ordering::SeqCst), 0);
        drop(moved_pair_b);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        // Dead drop-flag control: `None` drops 0; `Some(g)` moves into `take_and_drop` (1 drop inside sink).
        assert_eq!(dead_drop_flag_after_move(None), 0);
        assert_eq!(GUARD_DROPS.load(Ordering::SeqCst), 0);
        assert_eq!(dead_drop_flag_after_move(Some(Guard::new(40))), 42);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        // Same-name disambiguation.
        assert_eq!(own_alpha_token(), 1);
        assert_eq!(ALPHA_TOKEN_DROPS.swap(0, Ordering::SeqCst), 1);
        assert_eq!(BETA_TOKEN_DROPS.load(Ordering::SeqCst), 0);

        assert_eq!(own_beta_token(), 2);
        assert_eq!(BETA_TOKEN_DROPS.swap(0, Ordering::SeqCst), 1);
        assert_eq!(ALPHA_TOKEN_DROPS.load(Ordering::SeqCst), 0);

        // Cfg-gated Drop impl.
        assert_eq!(own_cfg_guard(), 7);
        #[cfg(not(feature = "alt_drop"))]
        {
            assert_eq!(DEFAULT_CFG_DROPS.swap(0, Ordering::SeqCst), 1);
            assert_eq!(ALT_CFG_DROPS.load(Ordering::SeqCst), 0);
        }
        #[cfg(feature = "alt_drop")]
        {
            assert_eq!(ALT_CFG_DROPS.swap(0, Ordering::SeqCst), 1);
            assert_eq!(DEFAULT_CFG_DROPS.load(Ordering::SeqCst), 0);
            assert_eq!(gated::own_gated_guard(), 8);
            assert_eq!(ALT_CFG_DROPS.swap(0, Ordering::SeqCst), 1);
        }

        // Local shadowing ambiguity: outer vs local Ambiguous counters are strictly disjoint.
        assert_eq!(own_outer_ambiguous(), 1);
        assert_eq!(OUTER_AMBIGUOUS_DROPS.swap(0, Ordering::SeqCst), 1);
        assert_eq!(LOCAL_AMBIGUOUS_DROPS.load(Ordering::SeqCst), 0);

        assert_eq!(local_shadow_ambiguous(), 2);
        assert_eq!(LOCAL_AMBIGUOUS_DROPS.swap(0, Ordering::SeqCst), 1);
        assert_eq!(OUTER_AMBIGUOUS_DROPS.load(Ordering::SeqCst), 0);

        // Cross-crate representative SingleInstanceGuard.
        {
            let lock = SingleInstanceGuard::acquire();
            assert_eq!(lock.handle(), 1);
            assert_eq!(SINGLE_INSTANCE_DROPS.load(Ordering::SeqCst), 0);
        }
        assert_eq!(SINGLE_INSTANCE_DROPS.swap(0, Ordering::SeqCst), 1);
    }

    #[test]
    fn runtime_unwind_panic_drop_controls() {
        let _lock = SERIAL.lock().unwrap();
        reset_counters();

        // Normal path of return_or_panic returns Guard without dropping inside the function.
        let g = return_or_panic(false);
        assert_eq!(GUARD_DROPS.load(Ordering::SeqCst), 0);
        drop(g);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        // Unwind path of return_or_panic drops Guard during stack unwinding.
        let res = std::panic::catch_unwind(|| {
            let _ = return_or_panic(true);
        });
        assert!(res.is_err());
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        // Unwind path of hold_then_panic drops Guard during stack unwinding.
        let res = std::panic::catch_unwind(|| {
            hold_then_panic();
        });
        assert!(res.is_err());
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);
    }
}
