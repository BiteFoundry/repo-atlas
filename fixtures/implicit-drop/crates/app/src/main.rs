//! Binary entrypoint mirroring RTT's `bin:rtt -> main -> <SingleInstanceGuard as Drop>::drop`.

/// Acquires the single-instance lock for the process lifetime and exercises guard helpers.
fn main() {
    let instance = guard_lib::SingleInstanceGuard::acquire();
    let _ = instance.handle();
    let _ = guard_lib::local_guard();
    let _ = guard_lib::own_alpha_token();
    let _ = guard_lib::own_cfg_guard();
}
