//! Compact reusable acceptance fixture for implicit `Drop::drop` extraction.
//!
//! Includes positive ownership controls, negative transfer/borrow/forget/ManuallyDrop controls,
//! same-name module disambiguation, cfg-gated `Drop` impls, local shadowing ambiguity, and
//! unwind-only panic controls, paired with runtime `AtomicUsize` drop counter tests.

use core::cell::{Cell, RefCell};
use core::mem::ManuallyDrop;
use core::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, RwLock};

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
static OUTER_HOOK_DROPS: AtomicUsize = AtomicUsize::new(0);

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

/// Struct owning a `Guard` field without its own manual `Drop` impl.
pub struct Envelope {
    pub inner: Guard,
}

/// Nested struct owning an `Envelope` (transitively owning `Guard`).
pub struct OuterEnvelope {
    pub env: Envelope,
}

/// Generic struct owning a field of type `T`.
pub struct Holder<T> {
    pub value: T,
}

/// Struct with BOTH its own manual `Drop` impl AND an owned `Guard` field.
pub struct OuterHook {
    pub inner: Guard,
}

impl Drop for OuterHook {
    fn drop(&mut self) {
        let _ = self.inner.id;
        OUTER_HOOK_DROPS.fetch_add(1, Ordering::SeqCst);
    }
}

/// Struct holding only a shared borrow of `Guard` (must not drop `Guard`).
pub struct BorrowHolder<'a> {
    pub borrowed: &'a Guard,
}

/// Struct holding `ManuallyDrop<Guard>` alone (must not drop `Guard`).
pub struct ManualHolder {
    pub skipped: ManuallyDrop<Guard>,
}

/// Struct holding BOTH `ManuallyDrop<Guard>` and a live owned `alpha::Token`:
/// dropping it drops `alpha::Token` ONLY and must NOT drop `Guard`.
pub struct MixedManualHolder {
    pub skipped: ManuallyDrop<Guard>,
    pub live: alpha::Token,
}

/// Struct holding an owned `Vec<Guard>`.
pub struct VecHolder {
    pub items: Vec<Guard>,
}

/// Struct holding an owned `Box<Guard>`.
pub struct BoxHolder {
    pub boxed: Box<Guard>,
}

/// Struct holding an owned `[Guard; 2]`.
pub struct ArrHolder {
    pub arr: [Guard; 2],
}

/// Struct holding an owned boxed slice `Box<[Guard]>` (may be empty).
pub struct SliceHolder {
    pub b: Box<[Guard]>,
}

/// Struct holding an owned zero-length array `[Guard; 0]`.
pub struct ZeroArrHolder {
    pub a: [Guard; 0],
}

/// Struct holding a dropping `String` alongside `[Guard; 0]` so rustc emits `drop(_1)`.
pub struct MixedZeroArrHolder {
    pub live: String,
    pub a: [Guard; 0],
}

/// Struct with two owned fields for partial-move projection drop controls.
pub struct GuardPair {
    pub first: String,
    pub second: Guard,
}

/// Struct with an `Envelope` second field for partial-move nested field drop controls.
pub struct EnvPair {
    pub first: String,
    pub env: Envelope,
}

/// Struct with a `ManuallyDrop<Guard>` second field for partial-move negative controls.
pub struct ManualPair {
    pub first: String,
    pub skipped: ManuallyDrop<Guard>,
}

/// Struct holding a concrete owned `Guard` field for overwrite projection controls.
pub struct GuardFieldHolder {
    pub guard: Guard,
}

impl GuardFieldHolder {
    /// Positive (`deref_field` concrete overwrite): drops the previous `self.guard`.
    pub fn replace(&mut self, g: Guard) {
        self.guard = g;
    }

    /// Positive (`local_field` concrete overwrite on `mut self`): drops the previous `self.guard`.
    pub fn with_guard(mut self, g: Guard) -> Self {
        self.guard = g;
        self
    }
}

/// Struct holding an `Option<Guard>` field for overwrite projection negative controls.
pub struct OptionFieldHolder {
    pub opt: Option<Guard>,
}

impl OptionFieldHolder {
    /// Negative (`deref_field` `Option` overwrite guarded by `is_none`): always overwrites `None`.
    pub fn init_if_none(&mut self) {
        if self.opt.is_none() {
            self.opt = Some(Guard { id: 283 });
        }
    }

    /// Negative (`local_field` `Option` builder overwrite): previous `self.opt` is unproven (`None`).
    pub fn with_opt(mut self, g: Guard) -> Self {
        self.opt = Some(g);
        self
    }
}

/// Positive (struct field): owns `Envelope { inner: Guard }` and drops `Guard` on exit.
pub fn owns_envelope() -> u32 {
    let env = Envelope {
        inner: Guard::new(201),
    };
    env.inner.id
}

/// Positive (struct field param): takes owned `Envelope` and drops `Guard` on exit.
pub fn take_envelope(env: Envelope) -> u32 {
    env.inner.id
}

/// Positive (nested struct field): owns `OuterEnvelope { env: Envelope { inner: Guard } }`.
pub fn owns_nested_envelope() -> u32 {
    let outer = OuterEnvelope {
        env: Envelope {
            inner: Guard::new(202),
        },
    };
    outer.env.inner.id
}

/// Positive (generic struct field): owns `Holder<Guard>` and drops `Guard` on exit.
pub fn owns_generic_holder() -> u32 {
    let h = Holder {
        value: Guard::new(203),
    };
    h.value.id
}

/// Positive (retained outer own Drop + owned field): drops BOTH `OuterHook` and inner `Guard`.
pub fn owns_outer_hook() -> u32 {
    let h = OuterHook {
        inner: Guard::new(204),
    };
    h.inner.id
}

/// Positive (mixed ManuallyDrop + live field): drops `alpha::Token` ONLY, never `Guard`.
pub fn own_mixed_manual_holder() -> u32 {
    let h = MixedManualHolder {
        skipped: ManuallyDrop::new(Guard::new(205)),
        live: alpha::Token(5),
    };
    h.skipped.id + h.live.0
}

/// Positive (`vec![Guard]`): drops live `Guard` element on exit.
pub fn owns_vec_macro() -> usize {
    let v = vec![Guard::new(210)];
    v.len()
}

/// Positive (`Vec::new()` + `push`): drops live `Guard` element on exit.
pub fn owns_vec_push() -> usize {
    let mut v = Vec::new();
    v.push(Guard::new(211));
    v.len()
}

/// Positive (`Vec::from([Guard])`): drops live `Guard` element on exit.
pub fn owns_vec_from_arr() -> usize {
    let v = Vec::from([Guard::new(212)]);
    v.len()
}

/// Positive (`vec![Envelope]`): descends from proven live `Vec` element into `Envelope::inner`.
pub fn owns_vec_envelope() -> usize {
    let v = vec![Envelope {
        inner: Guard::new(213),
    }];
    v.len()
}

/// Positive (`VecHolder` with non-empty `Vec`): drops live `Guard` element on exit.
pub fn owns_vec_holder_nonempty() -> usize {
    let h = VecHolder {
        items: vec![Guard::new(214)],
    };
    h.items.len()
}

/// Positive (`VecHolder` field push): drops live `Guard` element pushed into `h.items`.
pub fn owns_vec_holder_push() -> usize {
    let mut h = VecHolder { items: Vec::new() };
    h.items.push(Guard::new(215));
    h.items.len()
}

/// Panic control (struct field): returns `Envelope` normally, drops `Guard` only on unwind.
pub fn envelope_return_or_panic(should_panic: bool) -> Envelope {
    let env = Envelope {
        inner: Guard::new(220),
    };
    if should_panic {
        panic!("envelope unwind drop only");
    }
    env
}

/// Panic control (`Vec`): returns `vec![Guard]` normally, drops `Guard` only on unwind.
pub fn vec_return_or_panic(should_panic: bool) -> Vec<Guard> {
    let v = vec![Guard::new(221)];
    if should_panic {
        panic!("vec unwind drop only");
    }
    v
}

/// Panic control (`Vec::push`): pushes `Guard` then unconditionally panics (unwind-only drop).
pub fn vec_push_then_panic() -> ! {
    let mut v = Vec::new();
    v.push(Guard::new(222));
    panic!("vec push unwind drop only")
}

/// Negative (moved struct): constructs and returns `Envelope` without dropping `Guard`.
pub fn return_envelope() -> Envelope {
    Envelope {
        inner: Guard::new(230),
    }
}

/// Negative (moved struct): forwards `Envelope` into `take_envelope` without dropping locally.
pub fn forward_envelope() -> u32 {
    let env = Envelope {
        inner: Guard::new(231),
    };
    take_envelope(env)
}

/// Negative (moved struct field): moves `env.inner` into `take_and_drop`, leaving nothing to drop.
pub fn move_envelope_field() -> u32 {
    let env = Envelope {
        inner: Guard::new(232),
    };
    take_and_drop(env.inner)
}

/// Negative (borrowed struct field): holds `&Guard` inside a struct without owning or dropping it.
pub fn own_borrow_holder(g: &Guard) -> u32 {
    let b = BorrowHolder { borrowed: g };
    b.borrowed.id
}

/// Negative (`ManuallyDrop` struct field): holds `ManuallyDrop<Guard>` without dropping `Guard`.
pub fn own_manual_holder() -> u32 {
    let m = ManualHolder {
        skipped: ManuallyDrop::new(Guard::new(233)),
    };
    m.skipped.id
}

/// Negative (empty `Vec::new`): drops empty `Vec<Guard>` with 0 `Guard` elements.
pub fn own_empty_vec_new() -> usize {
    let v: Vec<Guard> = Vec::new();
    v.len()
}

/// Negative (empty `vec![]`): drops empty `Vec<Guard>` with 0 `Guard` elements.
pub fn own_empty_vec_macro() -> usize {
    let v: Vec<Guard> = vec![];
    v.len()
}

/// Negative (empty `Vec::with_capacity`): drops empty `Vec<Guard>` with 0 `Guard` elements.
pub fn own_empty_vec_with_capacity() -> usize {
    let v: Vec<Guard> = Vec::with_capacity(4);
    v.len()
}

/// Negative (empty `Vec::from([])`): drops empty `Vec<Guard>` with 0 `Guard` elements.
pub fn own_empty_vec_from_arr() -> usize {
    let v: Vec<Guard> = Vec::from([]);
    v.len()
}

/// Negative (`VecHolder` with empty `Vec`): drops `VecHolder { items: Vec::new() }` with 0 `Guard`s.
pub fn own_vec_holder_empty() -> usize {
    let h = VecHolder { items: Vec::new() };
    h.items.len()
}

/// Negative (empty `Vec` on panic): panics while holding an empty `Vec<Guard>` (0 `Guard` drops).
pub fn empty_vec_then_panic() -> ! {
    let _v: Vec<Guard> = Vec::new();
    panic!("empty vec unwind drops no Guard")
}

/// Negative (moved `Vec`): returns `vec![Guard]` without dropping locally.
pub fn return_vec_guard() -> Vec<Guard> {
    vec![Guard::new(234)]
}

/// Negative (forgotten `Vec`): pushes `Guard` then calls `mem::forget(v)` (0 drops).
pub fn forget_vec_guard() {
    let mut v = Vec::new();
    v.push(Guard::new(235));
    core::mem::forget(v);
}

/// Negative (`ManuallyDrop<Vec<Guard>>`): wraps non-empty `Vec<Guard>` in `ManuallyDrop` (0 drops).
pub fn manually_drop_vec_guard() -> usize {
    let m = ManuallyDrop::new(vec![Guard::new(236)]);
    m.len()
}

/// Negative (popped & forgotten `Vec`): pushes `Guard`, pops and forgets it, leaving empty `Vec`.
pub fn pop_and_forget_vec_guard() {
    let mut v = Vec::new();
    v.push(Guard::new(237));
    if let Some(g) = v.pop() {
        core::mem::forget(g);
    }
}

/// Positive (`Box<Guard>`): owns a boxed `Guard` and drops it on exit.
pub fn owns_box_guard() -> u32 {
    let b = Box::new(Guard { id: 240 });
    b.id
}

/// Positive (`Box<Guard>` param): receives boxed `Guard` by value (trimmed MIR param `Box<Guard>`).
pub fn take_box_guard(b: Box<Guard>) -> u32 {
    b.id
}

/// Positive (`BoxHolder`): owns `Box<Guard>` through a struct field.
pub fn owns_box_holder() -> u32 {
    let h = BoxHolder {
        boxed: Box::new(Guard { id: 241 }),
    };
    h.boxed.id
}

/// Positive (`[Guard; 2]`): owns a non-empty array of `Guard`s.
pub fn owns_array_guard() -> u32 {
    let a = [Guard { id: 242 }, Guard { id: 243 }];
    a[0].id
}

/// Positive (`ArrHolder`): owns `[Guard; 2]` through a struct field.
pub fn owns_arr_holder() -> u32 {
    let h = ArrHolder {
        arr: [Guard { id: 244 }, Guard { id: 245 }],
    };
    h.arr[0].id
}

/// Positive (`RefCell<Guard>`): owns `Guard` inside `RefCell`.
pub fn owns_refcell_guard() -> u32 {
    let c = RefCell::new(Guard { id: 246 });
    c.borrow().id
}

/// Positive (`Cell<Guard>`): owns `Guard` inside `Cell`.
pub fn owns_cell_guard() -> u32 {
    let c = Cell::new(Guard { id: 247 });
    let _ = &c;
    247
}

/// Positive (`Mutex<Guard>`): owns `Guard` inside `Mutex`.
pub fn owns_mutex_guard() -> u32 {
    let m = Mutex::new(Guard { id: 248 });
    m.lock().unwrap().id
}

/// Positive (`RwLock<Guard>`): owns `Guard` inside `RwLock`.
pub fn owns_rwlock_guard() -> u32 {
    let r = RwLock::new(Guard { id: 249 });
    r.read().unwrap().id
}

/// Positive (`Pin<Box<Guard>>`): owns `Guard` inside nested `Pin<Box<_>>`.
pub fn owns_pin_box_guard() -> u32 {
    let p = Pin::new(Box::new(Guard { id: 250 }));
    p.id
}

/// Negative (returned `Box<Guard>`): constructs and returns `Box<Guard>` without dropping locally.
pub fn return_box_guard() -> Box<Guard> {
    Box::new(Guard { id: 251 })
}

/// Negative (`Box<u8>`): owns a primitive inside `Box`, never dropping `Guard`.
pub fn own_box_u8() -> u8 {
    let b = Box::new(7u8);
    *b
}

/// Negative (`[Guard; 0]`): zero-length array drops 0 `Guard`s.
pub fn own_zero_array_guard() -> usize {
    let a: [Guard; 0] = [];
    a.len()
}

/// Negative (`SliceHolder` with empty `Box<[Guard]>`): empty boxed slice drops 0 `Guard`s.
pub fn own_empty_slice_holder() -> usize {
    let h = SliceHolder {
        b: Vec::new().into_boxed_slice(),
    };
    h.b.len()
}

/// Negative (`ZeroArrHolder`): zero-length array field drops 0 `Guard`s.
pub fn own_zero_arr_holder() -> usize {
    let h = ZeroArrHolder { a: [] };
    h.a.len()
}

/// Negative (`MixedZeroArrHolder`): `String` forces struct drop, `[Guard; 0]` field drops 0 `Guard`s.
pub fn own_mixed_zero_arr_holder() -> usize {
    let h = MixedZeroArrHolder {
        live: String::from("ok"),
        a: [],
    };
    h.live.len() + h.a.len()
}

/// Negative (`Pin<&mut Guard>`): pins a mutable borrow without owning `Guard`.
pub fn own_pin_mut_ref_guard(g: &mut Guard) -> u32 {
    let p = Pin::new(g);
    p.id
}

/// Positive (`Some(Guard)`): owns `Guard` inside a proven `Some` local.
pub fn owns_option_some() -> bool {
    let o = Some(Guard { id: 260 });
    o.is_some()
}

/// Positive (conditional `Some`): proven `Some` on at least one branch.
pub fn owns_option_conditional(flag: bool) -> bool {
    let o = if flag { Some(Guard { id: 261 }) } else { None };
    o.is_some()
}

/// Positive (`Option::take` dropped locally): `_taken` inherits `Some` state and drops `Guard`.
pub fn owns_option_take_drop_taken() -> bool {
    let mut opt = Some(Guard { id: 262 });
    let taken = opt.take();
    taken.is_some()
}

/// Positive (`Option::insert`): transitions `None` to proven `Some`.
pub fn owns_option_none_then_insert() -> u32 {
    let mut opt: Option<Guard> = None;
    opt.insert(Guard { id: 263 }).id
}

/// Positive (`Option::replace`): transitions `None` to proven `Some`.
pub fn owns_option_none_then_replace() -> bool {
    let mut opt: Option<Guard> = None;
    let _old = opt.replace(Guard { id: 264 });
    opt.is_some()
}

/// Positive (`Option::get_or_insert`): transitions `None` to proven `Some`.
pub fn owns_option_none_then_get_or_insert() -> u32 {
    let mut opt: Option<Guard> = None;
    opt.get_or_insert(Guard { id: 265 }).id
}

/// Positive (`Ok(Guard)`): `Result<Guard, u8>` with proven `Ok` variant.
pub fn owns_result_ok_guard() -> bool {
    let r: Result<Guard, u8> = Ok(Guard { id: 266 });
    r.is_ok()
}

/// Positive (`Err(Guard)`): `Result<u8, Guard>` with proven `Err` variant.
pub fn owns_result_err_guard() -> bool {
    let r: Result<u8, Guard> = Err(Guard { id: 267 });
    r.is_err()
}

/// Positive (`Some(Envelope)`): proven `Some` descends into owned struct fields.
pub fn owns_option_envelope() -> bool {
    let o = Some(Envelope {
        inner: Guard { id: 268 },
    });
    o.is_some()
}

/// Positive (`Some(Box<Guard>)`): proven `Some` composes with always-owning `Box`.
pub fn owns_option_box_guard() -> bool {
    let o = Some(Box::new(Guard { id: 269 }));
    o.is_some()
}

/// Helper returning `None::<Guard>` across a function boundary.
#[inline(never)]
pub fn make_none_guard() -> Option<Guard> {
    None
}

/// Negative (`None::<Guard>` local): drops empty `Option<Guard>` (0 `Guard` drops).
pub fn own_option_none_local() -> bool {
    let o: Option<Guard> = None;
    o.is_some()
}

/// Negative (callee-returned `None`): unproven `Option<Guard>` from another function (0 edges).
pub fn own_option_from_make_none() -> bool {
    let o = make_none_guard();
    o.is_some()
}

/// Negative (`Option::take` returned): `opt` is emptied before scope exit (0 drops in this fn).
#[inline(never)]
pub fn option_take_return_taken() -> Option<Guard> {
    let mut opt = Some(Guard { id: 270 });
    opt.take()
}

/// Negative (`if let Some(g)` moved to sink): `Guard` drops inside `take_and_drop`, not here.
pub fn option_if_let_move_to_sink() -> u32 {
    let opt = Some(Guard { id: 271 });
    if let Some(g) = opt {
        take_and_drop(g)
    } else {
        0
    }
}

/// Negative (`Err(1u8)` on `Result<Guard, u8>`): proven `Err`, so `Guard` never drops.
pub fn own_result_err_u8_for_guard() -> bool {
    let r: Result<Guard, u8> = Err(1u8);
    r.is_err()
}

/// Negative (`Ok(1u8)` on `Result<u8, Guard>`): proven `Ok`, so `Guard` never drops.
pub fn own_result_ok_u8_for_guard() -> bool {
    let r: Result<u8, Guard> = Ok(1u8);
    r.is_ok()
}

/// Negative (`None::<Envelope>`): empty `Option<Envelope>` drops 0 `Guard`s.
pub fn own_option_none_envelope() -> bool {
    let o: Option<Envelope> = None;
    o.is_some()
}

/// Negative (`None::<Box<Guard>>`): empty `Option<Box<Guard>>` drops 0 `Guard`s.
pub fn own_option_none_box_guard() -> bool {
    let o: Option<Box<Guard>> = None;
    o.is_some()
}

/// Negative (`Option<Guard>` param): variant is unproven in callee MIR (0 edges).
pub fn own_option_param(o: Option<Guard>) -> bool {
    o.is_some()
}

/// Helper that mutates `&mut Option<Guard>` to `None` (drops inside helper, not caller).
#[inline(never)]
pub fn clear_option_mut(o: &mut Option<Guard>) {
    *o = None;
}

/// Unwind-only control (unknown `&mut Option` mutator): clears proven liveness on the normal
/// return path (`panic=abort` -> 0 edges), while keeping the unwind cleanup path if the callee
/// panics before clearing `*o`.
pub fn option_cleared_by_unknown_mut() -> bool {
    let mut opt = Some(Guard { id: 272 });
    clear_option_mut(&mut opt);
    opt.is_some()
}

/// Positive (`local_field` partial move): moves `p.first` out and drops remaining `p.second: Guard`.
pub fn partial_move_drop_remaining() -> u32 {
    let p = GuardPair {
        first: String::from("a"),
        second: Guard { id: 280 },
    };
    drop(p.first);
    p.second.id
}

/// Negative (`local_field` dead drop-flag): conditionally initializes `GuardPair` and moves both
/// fields out on that branch, leaving only dead drop-flag-guarded drops in MIR.
pub fn partial_move_all_moved(flag: bool) -> u32 {
    let mut id = 0;
    let p: GuardPair;
    if flag {
        p = GuardPair {
            first: String::from("a"),
            second: Guard { id: 281 },
        };
        id = take_and_drop(p.second);
        drop(p.first);
    }
    id
}

/// Helper returning `Option<Guard>` across a function boundary for `variant_downcast` controls.
#[inline(never)]
pub fn maybe_guard(give_some: bool) -> Option<Guard> {
    if give_some {
        Some(Guard { id: 282 })
    } else {
        None
    }
}

#[inline(never)]
fn maybe_panic_proj(should_panic: bool) {
    if should_panic {
        panic!("trigger unwind projection drop");
    }
}

/// Positive (`variant_downcast` `as Some`, unwind-only): if `maybe_panic_proj` unwinds while
/// `opt` holds `Some(Guard)`, MIR drops `((_opt as Some).0: Guard)`.
pub fn variant_downcast_some_unwind(give_some: bool, should_panic: bool) -> u32 {
    let opt = maybe_guard(give_some);
    maybe_panic_proj(should_panic);
    if let Some(g) = opt {
        take_and_drop(g)
    } else {
        0
    }
}

/// Negative (`variant_downcast` on proven-local `None`): `opt` is provably `None`, so the
/// `((_opt as Some).0: Guard)` cleanup projection can never execute.
pub fn variant_downcast_local_none(should_panic: bool) -> u32 {
    let opt: Option<Guard> = None;
    maybe_panic_proj(should_panic);
    if let Some(g) = opt {
        take_and_drop(g)
    } else {
        0
    }
}

/// Positive (`local_field` partial move with nested struct): remaining `p.env: Envelope` drops `Guard`.
pub fn partial_move_remaining_envelope() -> u32 {
    let p = EnvPair {
        first: String::from("e"),
        env: Envelope {
            inner: Guard { id: 284 },
        },
    };
    drop(p.first);
    p.env.inner.id
}

/// Negative (`local_field` partial move with `ManuallyDrop`): remaining `ManuallyDrop<Guard>` drops 0.
pub fn partial_move_remaining_manually_drop() -> u32 {
    let p = ManualPair {
        first: String::from("m"),
        skipped: ManuallyDrop::new(Guard { id: 285 }),
    };
    drop(p.first);
    p.skipped.id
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
        OUTER_HOOK_DROPS.store(0, Ordering::SeqCst);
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

        // Owned struct fields, nested/generic structs, and retained outer own Drop.
        assert_eq!(owns_envelope(), 201);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        assert_eq!(
            take_envelope(Envelope {
                inner: Guard::new(201)
            }),
            201
        );
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        assert_eq!(owns_nested_envelope(), 202);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        assert_eq!(owns_generic_holder(), 203);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        assert_eq!(owns_outer_hook(), 204);
        assert_eq!(OUTER_HOOK_DROPS.swap(0, Ordering::SeqCst), 1);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        assert_eq!(own_mixed_manual_holder(), 210);
        assert_eq!(ALPHA_TOKEN_DROPS.swap(0, Ordering::SeqCst), 1);
        assert_eq!(GUARD_DROPS.load(Ordering::SeqCst), 0);

        // Proven live Vec contents (macro, push, From<[T; 1]>, Vec<Envelope>, VecHolder).
        assert_eq!(owns_vec_macro(), 1);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        assert_eq!(owns_vec_push(), 1);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        assert_eq!(owns_vec_from_arr(), 1);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        assert_eq!(owns_vec_envelope(), 1);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        assert_eq!(owns_vec_holder_nonempty(), 1);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        assert_eq!(owns_vec_holder_push(), 1);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        // Negative controls for moved/borrowed/ManuallyDrop structs and empty/moved/ManuallyDrop Vecs.
        let env = return_envelope();
        assert_eq!(GUARD_DROPS.load(Ordering::SeqCst), 0);
        assert_eq!(own_borrow_holder(&env.inner), 230);
        assert_eq!(GUARD_DROPS.load(Ordering::SeqCst), 0);
        drop(env);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        assert_eq!(forward_envelope(), 231);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        assert_eq!(move_envelope_field(), 232);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        assert_eq!(own_manual_holder(), 233);
        assert_eq!(GUARD_DROPS.load(Ordering::SeqCst), 0);

        assert_eq!(own_empty_vec_new(), 0);
        assert_eq!(own_empty_vec_macro(), 0);
        assert_eq!(own_empty_vec_with_capacity(), 0);
        assert_eq!(own_empty_vec_from_arr(), 0);
        assert_eq!(own_vec_holder_empty(), 0);
        assert_eq!(GUARD_DROPS.load(Ordering::SeqCst), 0);

        let v = return_vec_guard();
        assert_eq!(GUARD_DROPS.load(Ordering::SeqCst), 0);
        drop(v);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        forget_vec_guard();
        assert_eq!(GUARD_DROPS.load(Ordering::SeqCst), 0);

        assert_eq!(manually_drop_vec_guard(), 1);
        assert_eq!(GUARD_DROPS.load(Ordering::SeqCst), 0);

        pop_and_forget_vec_guard();
        assert_eq!(GUARD_DROPS.load(Ordering::SeqCst), 0);

        // Always-owning std wrappers & arrays (2-1 controls).
        assert_eq!(owns_box_guard(), 240);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        assert_eq!(take_box_guard(Box::new(Guard::new(240))), 240);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        assert_eq!(owns_box_holder(), 241);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        assert_eq!(owns_array_guard(), 242);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 2);

        assert_eq!(owns_arr_holder(), 244);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 2);

        assert_eq!(owns_refcell_guard(), 246);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        assert_eq!(owns_cell_guard(), 247);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        assert_eq!(owns_mutex_guard(), 248);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        assert_eq!(owns_rwlock_guard(), 249);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        assert_eq!(owns_pin_box_guard(), 250);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        let mut returned_box = return_box_guard();
        assert_eq!(GUARD_DROPS.load(Ordering::SeqCst), 0);
        assert_eq!(own_pin_mut_ref_guard(&mut returned_box), 251);
        assert_eq!(GUARD_DROPS.load(Ordering::SeqCst), 0);
        drop(returned_box);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        assert_eq!(own_box_u8(), 7);
        assert_eq!(own_zero_array_guard(), 0);
        assert_eq!(GUARD_DROPS.load(Ordering::SeqCst), 0);

        // Option / Result variant liveness (2-2 controls).
        assert!(owns_option_some());
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        assert!(owns_option_conditional(true));
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);
        assert!(!owns_option_conditional(false));
        assert_eq!(GUARD_DROPS.load(Ordering::SeqCst), 0);

        assert!(owns_option_take_drop_taken());
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        assert_eq!(owns_option_none_then_insert(), 263);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        assert!(owns_option_none_then_replace());
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        assert_eq!(owns_option_none_then_get_or_insert(), 265);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        assert!(owns_result_ok_guard());
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        assert!(owns_result_err_guard());
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        assert!(owns_option_envelope());
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        assert!(owns_option_box_guard());
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        assert!(!own_option_none_local());
        assert!(!own_option_from_make_none());
        assert!(own_result_err_u8_for_guard());
        assert!(own_result_ok_u8_for_guard());
        assert!(!own_option_none_envelope());
        assert!(!own_option_none_box_guard());
        assert!(!own_option_param(None));
        assert_eq!(GUARD_DROPS.load(Ordering::SeqCst), 0);

        let taken = option_take_return_taken();
        assert_eq!(GUARD_DROPS.load(Ordering::SeqCst), 0);
        drop(taken);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        assert_eq!(option_if_let_move_to_sink(), 271);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        assert!(!option_cleared_by_unknown_mut());
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        assert_eq!(own_empty_slice_holder(), 0);
        assert_eq!(own_zero_arr_holder(), 0);
        assert_eq!(own_mixed_zero_arr_holder(), 2);
        assert_eq!(GUARD_DROPS.load(Ordering::SeqCst), 0);

        // Projection drop controls (normal paths).
        assert_eq!(partial_move_drop_remaining(), 280);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        assert_eq!(partial_move_all_moved(false), 0);
        assert_eq!(GUARD_DROPS.load(Ordering::SeqCst), 0);
        assert_eq!(partial_move_all_moved(true), 281);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1); // dropped inside take_and_drop

        assert_eq!(variant_downcast_some_unwind(true, false), 282);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1); // dropped inside take_and_drop
        assert_eq!(variant_downcast_local_none(false), 0);
        assert_eq!(GUARD_DROPS.load(Ordering::SeqCst), 0);

        let mut gh = GuardFieldHolder {
            guard: Guard { id: 290 },
        };
        gh.replace(Guard { id: 291 });
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);
        let gh = gh.with_guard(Guard { id: 292 });
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);
        drop(gh);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        let mut oh = OptionFieldHolder { opt: None };
        oh.init_if_none();
        assert_eq!(GUARD_DROPS.load(Ordering::SeqCst), 0);
        oh.init_if_none();
        assert_eq!(GUARD_DROPS.load(Ordering::SeqCst), 0);
        drop(oh);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        let oh2 = OptionFieldHolder { opt: None }.with_opt(Guard { id: 293 });
        assert_eq!(GUARD_DROPS.load(Ordering::SeqCst), 0);
        drop(oh2);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        assert_eq!(partial_move_remaining_envelope(), 284);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        assert_eq!(partial_move_remaining_manually_drop(), 285);
        assert_eq!(GUARD_DROPS.load(Ordering::SeqCst), 0);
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

        // Struct field & Vec unwind vs empty-Vec panic controls.
        let env = envelope_return_or_panic(false);
        assert_eq!(GUARD_DROPS.load(Ordering::SeqCst), 0);
        drop(env);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        let res = std::panic::catch_unwind(|| {
            let _ = envelope_return_or_panic(true);
        });
        assert!(res.is_err());
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        let v = vec_return_or_panic(false);
        assert_eq!(GUARD_DROPS.load(Ordering::SeqCst), 0);
        drop(v);
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        let res = std::panic::catch_unwind(|| {
            let _ = vec_return_or_panic(true);
        });
        assert!(res.is_err());
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        let res = std::panic::catch_unwind(|| {
            vec_push_then_panic();
        });
        assert!(res.is_err());
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        let res = std::panic::catch_unwind(|| {
            empty_vec_then_panic();
        });
        assert!(res.is_err());
        assert_eq!(GUARD_DROPS.load(Ordering::SeqCst), 0);

        // Projection unwind controls: variant_downcast drops on unwind; local_none drops 0.
        let res = std::panic::catch_unwind(|| {
            let _ = variant_downcast_some_unwind(true, true);
        });
        assert!(res.is_err());
        assert_eq!(GUARD_DROPS.swap(0, Ordering::SeqCst), 1);

        let res = std::panic::catch_unwind(|| {
            let _ = variant_downcast_local_none(true);
        });
        assert!(res.is_err());
        assert_eq!(GUARD_DROPS.load(Ordering::SeqCst), 0);
    }
}
