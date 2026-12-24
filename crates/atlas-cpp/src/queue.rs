//! The work queue several builds share through a folder (`--shard-queue`): one plan, and a claim file
//! for each unit being parsed. Whether a unit is done is what the parse cache says of it.
use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};
use std::fs::OpenOptions;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub(crate) const SCHEMA: &str = "repo-atlas-queue/1";

/// How long a build waits for the one that holds `plan.lock`: longer than the minute an NFS client
/// may go on not seeing a new file.
const PLAN_WAIT: Duration = Duration::from_secs(90);

/// The units a build claims at once when none of them is heavy.
const LIGHT_BATCH: usize = 4;

/// The order all the builds take the units in, and what they must have in common.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Plan {
    pub schema: String,
    pub cdb_hash: String,
    pub options_hash: String,
    pub cache_salt_hash: String,
    pub cache_dir_canon: String,
    pub order: Vec<usize>,
}

/// Where the queue's units are parsed and kept.
pub(crate) trait Work {
    /// Whether the cache has a whole result of `unit`.
    fn stored(&self, unit: usize) -> bool;
    /// Parses `units`, and says of each whether the cache has its result now.
    fn run(&mut self, units: &[usize]) -> anyhow::Result<Vec<bool>>;
}

/// What a build did with the queue's units.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Drained {
    pub completed: usize,
    /// already in the cache
    pub skipped: usize,
    /// claimed by another build
    pub claimed: usize,
    /// parsed, but their results not stored: their claims stay
    pub failed: usize,
}

/// Creates `path`, which must not be there. Windows denies access to a file another build is just
/// deleting, as it does to a folder that is not writable: only what lasts is an error.
fn create_new(path: &Path) -> std::io::Result<()> {
    let mut tries = 0;
    loop {
        let made = OpenOptions::new().write(true).create_new(true).open(path);
        match made {
            Err(e) if cfg!(windows) && e.kind() == ErrorKind::PermissionDenied && tries < 100 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(5));
            }
            made => return made.map(drop),
        }
    }
}

fn remove(path: &Path) -> anyhow::Result<()> {
    std::fs::remove_file(path).with_context(|| format!("{} 삭제 실패", path.display()))
}

fn claims(dir: &Path) -> PathBuf {
    dir.join("claims")
}

/// Clears what stopped builds left (`--reclaim-claims`): their claims, and the lock of a plan none
/// of them published. When a plan is already published, validates its fingerprint and unit-order
/// permutation against `expected_plan` BEFORE removing any claim. Propagates filesystem errors on
/// `plan.json` lookup via `try_exists()` instead of treating them as absence.
pub(crate) fn reclaim(dir: &Path, expected_plan: &Plan) -> anyhow::Result<()> {
    let published = dir.join("plan.json");
    if published
        .try_exists()
        .with_context(|| format!("{} 확인 실패", published.display()))?
    {
        read_plan(&published, expected_plan)?;
    } else {
        for name in ["plan.lock", "plan.tmp"] {
            let path = dir.join(name);
            if path
                .try_exists()
                .with_context(|| format!("{} 확인 실패", path.display()))?
            {
                remove(&path)?;
            }
        }
    }
    let claims_dir = claims(dir);
    if claims_dir
        .try_exists()
        .with_context(|| format!("{} 확인 실패", claims_dir.display()))?
    {
        for entry in std::fs::read_dir(&claims_dir)? {
            let path = entry?.path();
            if path.extension().is_some_and(|e| e == "claim") {
                remove(&path)?;
            }
        }
    }
    Ok(())
}

/// The order of the queue's plan: the published one, which must be of `plan`'s build, or `plan`
/// published here.
pub(crate) fn join(dir: &Path, plan: Plan) -> anyhow::Result<Vec<usize>> {
    join_within(dir, plan, PLAN_WAIT)
}

fn join_within(dir: &Path, plan: Plan, wait: Duration) -> anyhow::Result<Vec<usize>> {
    std::fs::create_dir_all(claims(dir))
        .with_context(|| format!("작업 큐 {} 만들기 실패", dir.display()))?;
    let (published, lock) = (dir.join("plan.json"), dir.join("plan.lock"));
    if published.exists() {
        return read_plan(&published, &plan);
    }
    match create_new(&lock) {
        Ok(()) => {
            // another build may have published between the look above and the lock
            let written = if published.exists() {
                Ok(())
            } else {
                publish(dir, &published, &plan)
            };
            remove(&lock)?;
            written?;
        }
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {
            let start = Instant::now();
            while !published.exists() {
                if start.elapsed() >= wait {
                    bail!(
                        "작업 큐의 {}이 계획 없이 남아 있음: 이 큐의 빌드를 모두 멈춘 뒤 --reclaim-claims로 다시 실행할 것",
                        lock.display()
                    );
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        Err(e) => return Err(e).with_context(|| format!("{} 만들기 실패", lock.display())),
    }
    read_plan(&published, &plan)
}

fn publish(dir: &Path, published: &Path, plan: &Plan) -> anyhow::Result<()> {
    let tmp = dir.join("plan.tmp");
    std::fs::write(&tmp, serde_json::to_vec(plan)?)
        .and_then(|()| std::fs::rename(&tmp, published))
        .with_context(|| format!("{} 쓰기 실패", published.display()))
}

fn read_plan(published: &Path, own: &Plan) -> anyhow::Result<Vec<usize>> {
    let text =
        std::fs::read(published).with_context(|| format!("{} 읽기 실패", published.display()))?;
    let plan: Plan = serde_json::from_slice(&text)
        .with_context(|| format!("{} 형식 오류", published.display()))?;
    for (name, theirs, ours) in [
        ("schema", &plan.schema, &own.schema),
        ("cdbHash", &plan.cdb_hash, &own.cdb_hash),
        ("optionsHash", &plan.options_hash, &own.options_hash),
        ("cacheSaltHash", &plan.cache_salt_hash, &own.cache_salt_hash),
        ("cacheDirCanon", &plan.cache_dir_canon, &own.cache_dir_canon),
    ] {
        if theirs != ours {
            bail!(
                "작업 큐 {}가 다른 빌드의 것임 ({name}: {theirs}, 이 빌드는 {ours}): 빌드마다 새 --shard-queue 폴더를 쓸 것",
                published.display()
            );
        }
    }
    check_order(published, &plan.order, own.order.len())?;
    Ok(plan.order)
}

/// Verifies that `order` is an exact permutation of `0..expected_len`.
fn check_order(published: &Path, order: &[usize], expected_len: usize) -> anyhow::Result<()> {
    if order.len() != expected_len {
        bail!(
            "작업 큐 {}의 order 길이({})가 번역 단위 수({})와 다름",
            published.display(),
            order.len(),
            expected_len
        );
    }
    let mut seen = vec![false; expected_len];
    for &idx in order {
        let Some(slot) = seen.get_mut(idx) else {
            bail!(
                "작업 큐 {}의 order에 범위 밖 인덱스 {idx}가 있음 (총 {expected_len})",
                published.display()
            );
        };
        if *slot {
            bail!(
                "작업 큐 {}의 order에 중복 인덱스 {idx}가 있음",
                published.display()
            );
        }
        *slot = true;
    }
    Ok(())
}

/// Parses the units of `order` no build has done or claimed: a heavy one alone, others a few at a
/// time.
pub(crate) fn drain(
    dir: &Path,
    order: &[usize],
    heavy: impl Fn(usize) -> bool,
    work: &mut impl Work,
) -> anyhow::Result<Drained> {
    let claim = |unit: usize| claims(dir).join(format!("{unit}.claim"));
    let mut drained = Drained::default();
    let run = |batch: &mut Vec<usize>, work: &mut _, drained: &mut Drained| {
        for (&unit, stored) in batch.iter().zip(Work::run(work, batch)?) {
            if stored {
                remove(&claim(unit))?;
                drained.completed += 1;
            } else {
                drained.failed += 1;
            }
        }
        batch.clear();
        anyhow::Ok(())
    };
    let mut batch = Vec::new();
    for &unit in order {
        if work.stored(unit) {
            drained.skipped += 1;
            continue;
        }
        let path = claim(unit);
        match create_new(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                drained.claimed += 1;
                continue;
            }
            Err(e) => return Err(e).with_context(|| format!("{} 만들기 실패", path.display())),
        }
        // another build may have stored it and let go of its claim since the look above
        if work.stored(unit) {
            remove(&path)?;
            drained.skipped += 1;
            continue;
        }
        batch.push(unit);
        if heavy(unit) || batch.len() == LIGHT_BATCH {
            run(&mut batch, work, &mut drained)?;
        }
    }
    if !batch.is_empty() {
        run(&mut batch, work, &mut drained)?;
    }
    Ok(drained)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashSet;
    use std::sync::Mutex;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("atlas-queue-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn plan(order: &[usize]) -> Plan {
        Plan {
            schema: SCHEMA.into(),
            cdb_hash: "c".into(),
            options_hash: "o".into(),
            cache_salt_hash: "s".into(),
            cache_dir_canon: "d".into(),
            order: order.to_vec(),
        }
    }

    /// A cache several builds share; the units of `broken` are never stored.
    #[derive(Default)]
    struct Shared {
        done: Mutex<HashSet<usize>>,
        parsed: Mutex<Vec<Vec<usize>>>,
        broken: HashSet<usize>,
    }

    struct Fake<'a> {
        shared: &'a Shared,
        /// stored by another build when first looked up
        healed: RefCell<HashSet<usize>>,
    }

    impl Work for Fake<'_> {
        fn stored(&self, unit: usize) -> bool {
            let mut done = self.shared.done.lock().unwrap();
            let had = done.contains(&unit);
            if self.healed.borrow_mut().remove(&unit) {
                done.insert(unit);
            }
            had
        }

        fn run(&mut self, units: &[usize]) -> anyhow::Result<Vec<bool>> {
            self.shared.parsed.lock().unwrap().push(units.to_vec());
            let kept = |u: &usize| !self.shared.broken.contains(u);
            let mut done = self.shared.done.lock().unwrap();
            done.extend(units.iter().copied().filter(|u| kept(u)));
            Ok(units.iter().map(kept).collect())
        }
    }

    fn fake(shared: &Shared) -> Fake<'_> {
        Fake {
            shared,
            healed: RefCell::default(),
        }
    }

    fn left(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = (std::fs::read_dir(claims(dir)).unwrap())
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_build_takes_heavy_units_alone_and_leaves_done_and_claimed_ones() {
        let dir = temp("drain");
        let shared = Shared {
            done: Mutex::new([2].into()),
            broken: [6].into(),
            ..Shared::default()
        };
        let order = join(&dir, plan(&[7, 0, 1, 2, 3, 4, 5, 6, 8])).unwrap();
        create_new(&claims(&dir).join("3.claim")).unwrap();
        let mut work = fake(&shared);
        // another build stores 4 between the first look and the claim
        work.healed = RefCell::new([4].into());
        let drained = drain(&dir, &order, |u| u == 7, &mut work).unwrap();
        let expected = Drained {
            completed: 5,
            skipped: 2,
            claimed: 1,
            failed: 1,
        };
        assert_eq!(drained, expected);
        assert_eq!(
            *shared.parsed.lock().unwrap(),
            [vec![7], vec![0, 1, 5, 6], vec![8]]
        );
        assert_eq!(left(&dir), ["3.claim", "6.claim"]);

        // with the claims of the stopped builds cleared, what is missing is parsed
        reclaim(&dir, &plan(&[7, 0, 1, 2, 3, 4, 5, 6, 8])).unwrap();
        assert!(left(&dir).is_empty() && dir.join("plan.json").exists());
        let again = drain(&dir, &order, |_| false, &mut fake(&shared)).unwrap();
        assert_eq!((again.completed, again.skipped, again.failed), (1, 7, 1));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn builds_at_once_share_one_plan_and_parse_each_unit_once() {
        let dir = temp("race");
        let shared = Shared::default();
        let orders: Vec<Vec<usize>> = std::thread::scope(|s| {
            let builds: Vec<_> = (0..8)
                .map(|b| {
                    let (dir, shared) = (&dir, &shared);
                    // each would order the units its own way
                    let mut own: Vec<usize> = (0..60).collect();
                    own.rotate_left(b);
                    s.spawn(move || {
                        let order = join(dir, plan(&own)).unwrap();
                        drain(dir, &order, |u| u % 7 == 0, &mut fake(shared)).unwrap();
                        order
                    })
                })
                .collect();
            builds.into_iter().map(|b| b.join().unwrap()).collect()
        });
        assert!(orders.iter().all(|o| *o == orders[0]));
        let mut parsed = shared.parsed.into_inner().unwrap().concat();
        parsed.sort_unstable();
        assert_eq!(parsed, (0..60).collect::<Vec<_>>());
        assert!(left(&dir).is_empty() && !dir.join("plan.lock").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A file made and deleted by many at once is there or not, never denied (Windows).
    #[test]
    fn a_claim_let_go_at_that_moment_is_no_error() {
        let dir = temp("deleted");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("0.claim");
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    for _ in 0..500 {
                        match create_new(&path) {
                            Ok(()) => remove(&path).unwrap(),
                            Err(e) => assert_eq!(e.kind(), ErrorKind::AlreadyExists, "{e}"),
                        }
                    }
                });
            }
        });
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_plan_of_another_build_is_refused() {
        let dir = temp("other");
        join(&dir, plan(&[1, 0])).unwrap();
        // the published order holds, whatever the costs this build knows
        assert_eq!(join(&dir, plan(&[0, 1])).unwrap(), [1, 0]);
        for name in ["cdbHash", "optionsHash", "cacheSaltHash", "cacheDirCanon"] {
            let mut other = serde_json::to_value(plan(&[0, 1])).unwrap();
            other[name] = "x".into();
            let other = serde_json::from_value(other).unwrap();
            let e = join(&dir, other).unwrap_err().to_string();
            assert!(e.contains(name), "{e}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_lock_left_without_a_plan_is_named_and_reclaimed() {
        let dir = temp("lock");
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["plan.lock", "plan.tmp"] {
            create_new(&dir.join(name)).unwrap();
        }
        let e = join_within(&dir, plan(&[0]), Duration::from_millis(120)).unwrap_err();
        assert!(e.to_string().contains("--reclaim-claims"), "{e}");
        reclaim(&dir, &plan(&[0])).unwrap();
        assert!(!dir.join("plan.lock").exists() && !dir.join("plan.tmp").exists());
        assert_eq!(join(&dir, plan(&[0])).unwrap(), [0]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn reclaim_refuses_mismatched_plan_without_deleting_claims_and_checks_order() {
        let dir = temp("reclaim-guard");
        join(&dir, plan(&[0, 1, 2])).unwrap();
        create_new(&claims(&dir).join("1.claim")).unwrap();
        let mut wrong = plan(&[0, 1, 2]);
        wrong.options_hash = "different".into();
        let err = reclaim(&dir, &wrong).unwrap_err().to_string();
        assert!(err.contains("optionsHash"), "{err}");
        // claims must stay untouched when fingerprint mismatches
        assert_eq!(left(&dir), ["1.claim"]);

        // corrupted order permutations in plan.json are rejected
        for bad_order in [vec![0, 0, 1], vec![0, 1, 9], vec![0, 1]] {
            let mut bad = plan(&[0, 1, 2]);
            bad.order = bad_order;
            std::fs::write(dir.join("plan.json"), serde_json::to_vec(&bad).unwrap()).unwrap();
            assert!(join(&dir, plan(&[0, 1, 2])).is_err());
            assert!(reclaim(&dir, &plan(&[0, 1, 2])).is_err());
            assert_eq!(left(&dir), ["1.claim"]);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
