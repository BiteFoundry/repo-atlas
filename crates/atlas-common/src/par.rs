//! Work spread over the machine's threads, with the results in input order.
use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};

thread_local! {
    static IN_PAR: Cell<bool> = const { Cell::new(false) };
}

struct InParGuard(bool);

impl InParGuard {
    fn enter() -> Self {
        Self(IN_PAR.replace(true))
    }
}

impl Drop for InParGuard {
    fn drop(&mut self) {
        IN_PAR.set(self.0);
    }
}

/// Stack of a worker thread: syn and the protobuf decoder recurse into nested input, so as much
/// as the main thread has and more (only the pages used are mapped).
const STACK: usize = 64 << 20;

/// `f(i)` for every `i` in `0..n` on as many threads as the machine has, the heaviest
/// (`weight`) first so that no thread is left with a big one at the end. A thread takes a run of
/// indices of about the same total weight at a time, so many light ones cost one fetch. The results
/// are in index order, the same as `(0..n).map(f)`. A panic in `f` goes on in the calling thread.
pub fn map<T: Send>(
    n: usize,
    weight: impl Fn(usize) -> usize,
    f: impl Fn(usize) -> T + Sync,
) -> Vec<T> {
    if n == 0 {
        return Vec::new();
    }
    if IN_PAR.get() || n == 1 {
        let _guard = InParGuard::enter();
        return (0..n).map(f).collect();
    }
    let mut order: Vec<(usize, usize)> = (0..n).map(|i| (weight(i), i)).collect();
    order.sort_by_key(|&(w, _)| std::cmp::Reverse(w));
    let threads = std::thread::available_parallelism()
        .map_or(1, |t| t.get())
        .min(n);
    let ends = run_ends(&order, threads);
    let next = AtomicUsize::new(0);
    let work = || {
        let _guard = InParGuard::enter();
        let mut done = Vec::new();
        loop {
            let run = next.fetch_add(1, Ordering::Relaxed);
            let Some(&end) = ends.get(run) else {
                break done;
            };
            let start = if run == 0 { 0 } else { ends[run - 1] };
            done.extend(order[start..end].iter().map(|&(_, i)| (i, f(i))));
        }
    };
    let mut out: Vec<Option<T>> = (0..n).map(|_| None).collect();
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                std::thread::Builder::new()
                    .stack_size(STACK)
                    .spawn_scoped(scope, work)
                    .expect("작업 스레드를 만들지 못함")
            })
            .collect();
        for w in workers {
            match w.join() {
                Ok(done) => {
                    for (i, t) in done {
                        out[i] = Some(t);
                    }
                }
                Err(panic) => std::panic::resume_unwind(panic),
            }
        }
    });
    out.into_iter()
        .map(|t| t.expect("every index is done"))
        .collect()
}

/// Where each run of `order` (weight, index), heaviest first, ends: about sixteen runs of equal
/// weight per thread, so a heavy index is a run of its own and light ones share one.
fn run_ends(order: &[(usize, usize)], threads: usize) -> Vec<usize> {
    let total = order
        .iter()
        .map(|&(w, _)| w.saturating_add(1))
        .fold(0, usize::saturating_add);
    let per = total.div_ceil(threads * 16).max(1);
    let mut ends = Vec::new();
    let mut acc = 0usize;
    for (k, &(w, _)) in order.iter().enumerate() {
        acc = acc.saturating_add(w.saturating_add(1));
        if acc >= per || k + 1 == order.len() {
            ends.push(k + 1);
            acc = 0;
        }
    }
    ends
}

/// `f()` with every `map` inside it running on this thread, as inside a `map` worker: for a job
/// that already runs beside others.
pub fn run_sequential<R>(f: impl FnOnce() -> R) -> R {
    let _guard = InParGuard::enter();
    f()
}

/// `a` on another thread while `b` runs on this one. A panic in either goes on in this thread.
pub fn both<A: Send, B>(a: impl FnOnce() -> A + Send, b: impl FnOnce() -> B) -> (A, B) {
    std::thread::scope(|scope| {
        let other = std::thread::Builder::new()
            .stack_size(STACK)
            .spawn_scoped(scope, a)
            .expect("작업 스레드를 만들지 못함");
        let b = b();
        match other.join() {
            Ok(a) => (a, b),
            Err(panic) => std::panic::resume_unwind(panic),
        }
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn results_keep_the_input_order() {
        let got = super::map(1000, |i| i % 7, |i| i * 2);
        assert_eq!(got, (0..1000).map(|i| i * 2).collect::<Vec<_>>());
        assert!(super::map(0, |_| 0, |i| i).is_empty());
        let skewed = super::map(5000, |i| if i % 1000 == 0 { 1 << 20 } else { 0 }, |i| i + 1);
        assert_eq!(skewed, (1..=5000).collect::<Vec<_>>());
    }

    #[test]
    fn runs_cover_the_order_once_with_heavy_indices_alone() {
        let order: Vec<(usize, usize)> =
            [(100, 3), (100, 0), (1, 1), (1, 2), (0, 4), (0, 5)].into();
        let ends = super::run_ends(&order, 2);
        assert_eq!(ends.last(), Some(&order.len()));
        assert_eq!(&ends[..2], [1, 2]);
        assert!(ends.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn nested_map_runs_on_calling_worker_and_resets_after_panic() {
        let got = super::map(
            8,
            |_| 1,
            |i| {
                let outer = std::thread::current().id();
                super::map(
                    4,
                    |_| 1,
                    |j| {
                        assert_eq!(std::thread::current().id(), outer);
                        i * 10 + j
                    },
                )
            },
        );
        assert_eq!(got[3], vec![30, 31, 32, 33]);
        let _ = std::panic::catch_unwind(|| {
            super::map(1, |_| 1, |_| panic!("boom"));
        });
        assert!(!super::IN_PAR.get());
    }
}
