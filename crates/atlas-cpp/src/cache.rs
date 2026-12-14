//! Parse cache (C3-1): the result of parsing one translation unit ([`Tu`]) kept on disk, so a
//! file whose compile command and read files did not change is not parsed again, in the next
//! commit of a history or in the next run.
//!
//! - key: the cache format, this program (a hash of its executable) and libclang's version, the
//!   scope's public and generated paths, the unit's path in the repository, its compile command
//!   and the content of its source file. Paths in the checkout and in the CMake build folder are
//!   written as placeholders, so another checkout of the same commit (a history worktree) hits
//! - an entry holds up to [`VARIANTS`] results of the key, each with the files the parse read
//!   (`Tu::includes`, system headers too) and their content hashes. A result is used only when
//!   those hashes and the exclusion status of its checkout dependencies still match
//! - a unit with an `#include` clang did not find is not stored: a file of that name added later
//!   would change it
//!
//! The same inputs give the same `Tu` with or without the cache, so the data does not depend on
//! it (`tests/history.rs` builds every commit both ways).
use crate::parse::{Scope, Tu, Unit};
use anyhow::Context;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Bumped when the entry layout or the meaning of a key changes.
const FORMAT: &str = "repo-atlas-cpp-cache/20";
/// Results kept per key (one source file with the headers of several commits).
pub const VARIANTS: usize = 16;
/// Placeholders for the checkout and the build folder in keys and stored results. A control
/// character no path has; JSON writes it as `\u0001`.
const ROOT: &str = "\u{1}R";
const BUILD: &str = "\u{1}B";

/// A cache folder opened for one run of `repo-atlas`.
pub struct Cache {
    dir: PathBuf,
    /// what every key starts with: format, program, libclang
    salt: String,
    /// content hashes of files outside the checkout and the build folder (system headers),
    /// read once per run
    outside: Mutex<HashMap<PathBuf, Option<String>>>,
}

/// What one build did with the cache, for the report.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Stats {
    /// units whose result came from the cache
    pub hits: usize,
    /// units parsed
    pub parsed: usize,
    /// parsed units stored
    pub stored: usize,
    /// parsed units not stored: an `#include` was not found, or libclang failed
    pub not_stored: usize,
}

#[derive(Serialize, Deserialize)]
struct Entry {
    variants: Vec<Variant>,
}

#[derive(Serialize, Deserialize)]
struct Variant {
    /// (file with placeholders, content hash), sorted
    deps: Vec<(String, String)>,
    excluded_deps: Vec<(String, bool)>,
    /// the `Tu` as JSON with placeholders, without `includes`
    tu: String,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The content hash of a file, none when it cannot be read.
fn file_hash(path: &Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    Some(hex(&Sha256::digest(&bytes)[..16]))
}

impl Cache {
    /// The default folder: `repo-atlas-cpp-cache` in the temporary directory.
    pub fn default_dir() -> PathBuf {
        std::env::temp_dir().join("repo-atlas-cpp-cache")
    }

    /// Opens (and makes) the cache in `dir` for this program and the libclang it loads.
    pub fn open(dir: &Path) -> anyhow::Result<Self> {
        std::fs::create_dir_all(dir)
            .with_context(|| format!("캐시 폴더 {} 만들기 실패", dir.display()))?;
        let exe = std::env::current_exe().context("실행 파일 경로")?;
        let program = file_hash(&exe).with_context(|| format!("{} 읽기 실패", exe.display()))?;
        let clang = crate::libclang_version().map_err(|e| anyhow::anyhow!(e))?;
        let abi = crate::libclang_abi_version();
        Ok(Self {
            dir: dir.to_path_buf(),
            salt: format!("{FORMAT}\n{program}\n{clang}\natlas-abi={abi}"),
            outside: Mutex::new(HashMap::new()),
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The cache for one checkout: its canonical root and, when CMake configured it, the build
    /// folder.
    pub fn session<'a>(&'a self, scope: &'a Scope, build: Option<&Path>) -> Session<'a> {
        let build = build.map(|b| scope.normalize(b));
        Session {
            cache: self,
            scope,
            build,
            local: Mutex::new(HashMap::new()),
            stats: Stats::default(),
        }
    }
}

/// The cache while one checkout is built: file hashes inside it are read once per build.
pub struct Session<'a> {
    cache: &'a Cache,
    scope: &'a Scope,
    build: Option<PathBuf>,
    /// content hashes of files in the checkout and the build folder
    local: Mutex<HashMap<PathBuf, Option<String>>>,
    pub stats: Stats,
}

/// The key of a unit and where its entry is.
pub struct Key {
    path: PathBuf,
}

impl Session<'_> {
    /// `s` with the build folder and the checkout written as placeholders (the build folder first,
    /// in case it is inside the checkout).
    fn generic(&self, s: &str) -> String {
        let mut s = s.to_string();
        if let Some(b) = &self.build {
            s = s.replace(&*b.to_string_lossy(), BUILD);
        }
        s.replace(&*self.scope.root.to_string_lossy(), ROOT)
    }

    /// A path with placeholders back in this checkout.
    fn concrete(&self, s: &str) -> PathBuf {
        let mut s = s.replace(ROOT, &self.scope.root.to_string_lossy());
        if let Some(b) = &self.build {
            s = s.replace(BUILD, &b.to_string_lossy());
        }
        PathBuf::from(s)
    }

    /// The same for a JSON text: the placeholders as JSON writes them.
    fn json_generic(&self, text: &str) -> String {
        let esc = |p: &Path| {
            let q = serde_json::to_string(&*p.to_string_lossy()).unwrap_or_default();
            q[1..q.len().saturating_sub(1)].to_string()
        };
        let root = esc(&self.scope.root);
        match &self.build {
            Some(b) => text.replace(&esc(b), "\\u0001B").replace(&root, "\\u0001R"),
            None => text.replace(&root, "\\u0001R"),
        }
    }

    fn json_concrete(&self, text: &str) -> String {
        let esc = |p: &Path| {
            let q = serde_json::to_string(&*p.to_string_lossy()).unwrap_or_default();
            q[1..q.len().saturating_sub(1)].to_string()
        };
        let mut s = text.replace("\\u0001R", &esc(&self.scope.root));
        if let Some(b) = &self.build {
            s = s.replace("\\u0001B", &esc(b));
        }
        s
    }

    fn hash(&self, path: &Path) -> Option<String> {
        let inside = path.starts_with(&self.scope.root)
            || self.build.as_ref().is_some_and(|b| path.starts_with(b));
        // what the parse read: the overlay's file where it has one (a header only it has too)
        let disk = self.scope.resolve_disk_path(path);
        if inside || disk != path {
            return self
                .local
                .lock()
                .unwrap()
                .entry(path.to_path_buf())
                .or_insert_with(|| file_hash(&disk))
                .clone();
        }
        let mut outside = self.cache.outside.lock().unwrap_or_else(|e| e.into_inner());
        outside
            .entry(path.to_path_buf())
            .or_insert_with(|| file_hash(path))
            .clone()
    }

    /// The key of `unit`; none when its source file cannot be read.
    pub fn key(&self, unit: &Unit) -> Option<Key> {
        let content = self.hash(&unit.file)?;
        let mut h = Sha256::new();
        let mut put = |s: &str| {
            h.update(s.as_bytes());
            h.update([0u8]);
        };
        put(&self.cache.salt);
        put(&self.scope.generated.join("\n"));
        // the public paths decide which header-only copies count as vendored (C3-5, vendored.rs)
        put(&self.scope.public.join("\n"));
        // what decides the paths of the result and the builtin headers it read
        put(if self.scope.symlinks_keep {
            "keep"
        } else {
            "resolve"
        });
        for (label, dir) in &self.scope.include_roots {
            put(label.as_deref().unwrap_or_default());
            put(&dir.to_string_lossy());
        }
        let resource = self.scope.clang_resource_dir.as_deref();
        put(&resource.map(|d| d.to_string_lossy()).unwrap_or_default());
        if self.scope.no_ir {
            put("no_ir");
        }
        if self.scope.fast_pch {
            put("fast_pch");
        }
        if !self.scope.command_registrars.is_empty()
            || self.scope.app_vars.is_some()
            || self.scope.messages.is_some()
        {
            put("c8");
            put(&serde_json::to_string(&(
                &self.scope.command_registrars,
                &self.scope.app_vars,
                &self.scope.messages,
            ))
            .unwrap_or_default());
        }
        put(&self.generic(&unit.file.to_string_lossy()));
        put(&self.generic(&unit.dir.to_string_lossy()));
        // the arguments clang gets, without the overlay's temporary VFS file: the overlaid
        // content is in the hashes
        for a in crate::parse::clang_args_for_scope(unit, self.scope) {
            put(&self.generic(&a));
        }
        put(&content);
        let k = hex(&h.finalize());
        Some(Key {
            path: self.cache.dir.join(&k[..2]).join(format!("{k}.json.gz")),
        })
    }

    fn read(path: &Path) -> Option<Entry> {
        let file = std::fs::File::open(path).ok()?;
        let mut text = String::new();
        flate2::read::GzDecoder::new(file)
            .read_to_string(&mut text)
            .ok()?;
        serde_json::from_str(&text).ok()
    }

    /// The stored result of `key` whose read files all still have their content.
    pub fn get(&self, key: &Key) -> Option<Tu> {
        let entry = Self::read(&key.path)?;
        let found = entry.variants.iter().find(|v| {
            v.excluded_deps
                .iter()
                .all(|(rel, excluded)| self.scope.excluded(rel) == *excluded)
                && v.deps
                    .iter()
                    .all(|(p, h)| self.hash(&self.concrete(p)).as_deref() == Some(h.as_str()))
        })?;
        serde_json::from_str(&self.json_concrete(&found.tu)).ok()
    }

    fn dependency_hashes(&self, unit: &Unit, tu: &Tu) -> Option<Vec<(String, String)>> {
        let mut deps: Vec<(String, String)> = Vec::with_capacity(tu.includes.len());
        let mut dirs = Vec::new();
        for (i, arg) in unit.args.iter().enumerate().skip(1) {
            for flag in ["-I", "-iquote", "-isystem", "-idirafter"] {
                let dir = match arg.strip_prefix(flag) {
                    Some("") => unit.args.get(i + 1).map(String::as_str),
                    suffix => suffix,
                };
                if let Some(dir) = dir {
                    dirs.push(self.scope.normalize(&unit.dir.join(dir)));
                }
            }
        }
        for p in &tu.includes {
            if *p == unit.file {
                continue;
            }
            let canonical;
            let p = if p.starts_with(&self.scope.root)
                || self
                    .scope
                    .include_roots
                    .iter()
                    .any(|(_, d)| p.starts_with(d))
                || self.build.iter().chain(&dirs).any(|d| p.starts_with(d))
                || self.scope.resolve_disk_path(p) != *p
            {
                p
            } else {
                canonical = crate::paths::canonical(p);
                &canonical
            };

            let h = self.hash(p)?;
            deps.push((self.generic(&p.to_string_lossy()), h));
        }
        deps.sort();
        deps.dedup();

        Some(deps)
    }

    fn variant(&self, unit: &Unit, tu: &mut Tu) -> Option<Variant> {
        let deps = self.dependency_hashes(unit, tu)?;
        let mut excluded_deps: Vec<_> = std::iter::once(&unit.file)
            .chain(&tu.includes)
            .filter_map(|p| crate::paths::relative_to(&self.scope.root, p))
            .map(|rel| {
                let excluded = self.scope.excluded(&rel);
                (rel, excluded)
            })
            .collect();
        excluded_deps.sort_unstable();
        excluded_deps.dedup();
        // the result without `includes` (not written when empty), without copying it
        let includes = std::mem::take(&mut tu.includes);
        let text = serde_json::to_string(&*tu);
        tu.includes = includes;

        Some(Variant {
            deps,
            excluded_deps,
            tu: self.json_generic(&text.ok()?),
        })
    }

    /// Stores a parsed result under `key` (newest first, [`VARIANTS`] at most). Writing goes
    /// through a temporary file and a rename, so a reader never sees half an entry; a failed
    /// write only loses the entry.
    pub fn put(&mut self, key: &Key, unit: &Unit, tu: &mut Tu) {
        self.stats.parsed += 1;
        if tu.missing_include || tu.failed.is_some() {
            self.stats.not_stored += 1;
            return;
        }

        let Some(variant) = self.variant(unit, tu) else {
            self.stats.not_stored += 1;
            return;
        };
        let mut entry = Self::read(&key.path).unwrap_or(Entry {
            variants: Vec::new(),
        });
        entry
            .variants
            .retain(|v| v.deps != variant.deps || v.excluded_deps != variant.excluded_deps);
        entry.variants.insert(0, variant);
        entry.variants.truncate(VARIANTS);
        if write_entry(&key.path, &entry).is_ok() {
            self.stats.stored += 1;
        } else {
            self.stats.not_stored += 1;
        }
    }
}

/// What a parse hands each result to as soon as it has it, on the thread that called it: the
/// unit's place among the units it was given, and the result.
pub type Done<'a> = &'a mut dyn FnMut(usize, Tu);

/// Hands results that come in any order on to `take` in the units' order (17-12): one that
/// comes before those ahead of it waits, [`Tu::shrink`]ed.
pub struct InOrder<'a> {
    /// the place of the unit handed on next
    next: usize,
    early: HashMap<usize, Tu>,
    take: Done<'a>,
}

impl<'a> InOrder<'a> {
    /// Hands the results on to `take`, from the first unit.
    pub fn new(take: Done<'a>) -> Self {
        Self {
            next: 0,
            early: HashMap::new(),
            take,
        }
    }

    /// The result of the unit at place `i`.
    pub fn put(&mut self, i: usize, mut tu: Tu) {
        if i != self.next {
            tu.shrink();
            self.early.insert(i, tu);
            return;
        }
        (self.take)(i, tu);
        self.next += 1;
        while let Some(tu) = self.early.remove(&self.next) {
            (self.take)(self.next, tu);
            self.next += 1;
        }
    }

    /// How many units were handed on.
    pub fn taken(&self) -> usize {
        self.next
    }
}

pub(crate) fn progress(total: usize) -> impl FnMut(bool) {
    let start = std::time::Instant::now();
    let mut last = start;
    let (mut done, mut hits) = (0usize, 0usize);
    move |cached| {
        done += 1;
        hits += usize::from(cached);
        if total >= 2
            && (done == total
                || done.is_multiple_of(total.div_ceil(10))
                || last.elapsed().as_secs() >= 5)
        {
            let _ = writeln!(
                std::io::stderr(),
                "[cpp] 파싱 {done}/{total} (캐시 {hits}, {:.1}s)",
                start.elapsed().as_secs_f64()
            );
            let _ = std::io::stderr().flush();
            last = std::time::Instant::now();
        }
    }
}

fn lookup_units(
    shared: &Session,
    units: &[Unit],
    jobs: usize,
    mut found: impl FnMut(usize, Option<Key>, Option<Tu>),
) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let lookup = |u: &Unit| {
        let key = shared.key(u);
        let tu = key.as_ref().and_then(|k| shared.get(k));
        (key, tu)
    };
    let threads = jobs.clamp(1, units.len().max(1));
    if threads < 2 {
        for (i, u) in units.iter().enumerate() {
            let (key, tu) = lookup(u);
            found(i, key, tu);
        }
        return;
    }
    // reading, unzipping and decoding the entries take the time: the threads take the units
    // from one queue and send what they found here
    let next = AtomicUsize::new(0);
    let (tx, rx) = std::sync::mpsc::channel::<(usize, Option<Key>, Option<Tu>)>();
    std::thread::scope(|s| {
        for _ in 0..threads {
            let (tx, next, lookup) = (tx.clone(), &next, &lookup);
            s.spawn(move || {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(u) = units.get(i) else { break };
                    let (key, tu) = lookup(u);
                    // the receiver lives until every thread has ended
                    let _ = tx.send((i, key, tu));
                }
            });
        }
        drop(tx);
        for (i, key, tu) in rx {
            found(i, key, tu);
        }
    });
}

/// The results of `units`, handed to `take` one at a time in their order (17-12): what
/// `session` has, as it is read (on up to `jobs` threads), and the rest from `parse` (given the
/// units the cache lacks, in order). `parse` hands each result to its [`Done`] as soon as the unit
/// is parsed, and the result is stored then, while the other units are parsed (C3-3).
pub fn parse(
    session: &mut Session,
    units: &[Unit],
    jobs: usize,
    take: Done,
    parse: impl FnOnce(&[Unit], Done) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let mut progress = progress(units.len());
    let mut order = InOrder::new(take);
    let mut keys: Vec<Option<Key>> = std::iter::repeat_with(|| None).take(units.len()).collect();
    let mut hit = vec![false; units.len()];
    // on this thread, whichever thread looked the unit up
    lookup_units(session, units, jobs, |i, key, tu| {
        if let Some(tu) = tu {
            hit[i] = true;
            progress(true);
            order.put(i, tu);
        }
        keys[i] = key;
    });
    // the place in `units` of each miss, in their order
    let missed: Vec<usize> = (0..units.len()).filter(|&i| !hit[i]).collect();
    session.stats.hits += units.len() - missed.len();
    let misses: Vec<Unit> = missed.iter().map(|&i| units[i].clone()).collect();
    if !misses.is_empty() {
        parse(&misses, &mut |j, mut tu| {
            let i = missed[j];
            match &keys[i] {
                Some(k) => session.put(k, &units[i], &mut tu),
                None => {
                    session.stats.parsed += 1;
                    session.stats.not_stored += 1;
                }
            }
            progress(false);
            order.put(i, tu);
        })?;
    }
    if order.taken() < units.len() {
        anyhow::bail!("파싱 결과가 모자람");
    }
    Ok(())
}

fn write_entry(path: &Path, entry: &Entry) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    let text = serde_json::to_vec(entry).map_err(std::io::Error::other)?;
    {
        let file = std::fs::File::create(&tmp)?;
        let mut gz = flate2::write::GzEncoder::new(file, flate2::Compression::fast());
        gz.write_all(&text)?;
        gz.finish()?;
    }
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope(root: &str) -> Scope {
        Scope {
            root: PathBuf::from(root),
            ..Scope::default()
        }
    }

    #[test]
    fn kept_sdk_link_revalidates_its_current_target() {
        use std::fs;
        let dir = std::env::temp_dir().join(format!("atlas-cache-sdk-{}", std::process::id()));
        let root = dir.join("repo");
        fs::create_dir_all(&root).unwrap();
        let link = dir.join("sdk").join("current");
        let scope = Scope {
            root: root.clone(),
            symlinks_keep: true,
            include_roots: vec![(Some("ext".into()), link.clone())],
            ..Scope::default()
        };
        let unit = Unit {
            file: root.join("main.cpp"),
            dir: root,
            args: vec!["clang++".into(), "-I".into(), link.display().to_string()],
            outputs: Vec::new(),
        };
        fs::write(&unit.file, "#include <api.h>\n").unwrap();
        for (version, name) in [("v1", "old_fn"), ("v2", "new_fn")] {
            let target = dir.join("sdk").join(version);
            fs::create_dir_all(&target).unwrap();
            fs::write(target.join("api.h"), format!("inline void {name}() {{}}\n")).unwrap();
            #[cfg(unix)]
            std::os::unix::fs::symlink(&target, &link).unwrap();
            #[cfg(windows)]
            assert!(
                std::process::Command::new("cmd")
                    .args(["/C", "mklink", "/J"])
                    .args([&link, &target])
                    .output()
                    .unwrap()
                    .status
                    .success()
            );

            let cache = Cache::open(&dir.join("cache")).unwrap();
            let mut session = cache.session(&scope, None);
            let key = session.key(&unit).unwrap();
            assert!(session.get(&key).is_none(), "{version} should miss");
            let mut tu = {
                let _guard = crate::lock();
                crate::parse::Parser::new().unwrap().parse(&unit, &scope)
            };
            session.put(&key, &unit, &mut tu);
            let stored = session.get(&key).unwrap();
            assert_eq!(
                stored
                    .defs
                    .iter()
                    .map(|d| d.name.as_str())
                    .collect::<Vec<_>>(),
                [name]
            );
            #[cfg(unix)]
            fs::remove_file(&link).unwrap();
            #[cfg(windows)]
            fs::remove_dir(&link).unwrap();
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn paths_become_placeholders_and_back() {
        let c = Cache {
            dir: PathBuf::from("/nowhere"),
            salt: String::new(),
            outside: Mutex::new(HashMap::new()),
        };
        let a = scope("/tmp/wt-a");
        let mut s = c.session(&a, None);
        s.build = Some(PathBuf::from("/tmp/wt-a/build"));
        assert_eq!(s.generic("-I/tmp/wt-a/build/gen"), "-I\u{1}B/gen");
        assert_eq!(s.generic("-I/tmp/wt-a/include"), "-I\u{1}R/include");
        let json = r#"{"file":"/tmp/wt-a/x.h","b":"/tmp/wt-a/build/y.h"}"#;
        let g = s.json_generic(json);
        assert_eq!(g, r#"{"file":"\u0001R/x.h","b":"\u0001B/y.h"}"#);
        let b = scope("/tmp/wt-b");
        let mut t = c.session(&b, None);
        t.build = Some(PathBuf::from("/tmp/bb"));
        assert_eq!(
            t.json_concrete(&g),
            r#"{"file":"/tmp/wt-b/x.h","b":"/tmp/bb/y.h"}"#
        );
        assert_eq!(t.concrete("\u{1}R/a.h"), PathBuf::from("/tmp/wt-b/a.h"));
    }

    #[test]
    fn the_public_paths_are_part_of_the_key() {
        let dir = std::env::temp_dir().join(format!("atlas-cache-key-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let file = dir.join("a.cpp");
        std::fs::write(&file, "int f() { return 1; }\n").expect("write");
        let c = Cache {
            dir: dir.join("cache"),
            salt: String::new(),
            outside: Mutex::new(HashMap::new()),
        };
        let unit = Unit {
            file: file.clone(),
            dir: dir.clone(),
            args: vec!["-std=c++17".into()],
            outputs: Vec::new(),
        };
        let a = Scope {
            root: dir.clone(),
            ..scope("/unused")
        };
        let b = Scope {
            public: vec!["include/".into()],
            ..a.clone()
        };
        let ka = c.session(&a, None).key(&unit).expect("key").path;
        let kb = c.session(&b, None).key(&unit).expect("key").path;
        assert_ne!(ka, kb);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Stage 1 scope fields: the symlink mode, the include roots and clang's resource folder
    /// are in the key; the overlay is there only as the bytes it shows, wherever its VFS file is.
    #[test]
    fn the_key_follows_the_scope_and_the_overlaid_bytes() {
        let dir = std::env::temp_dir().join(format!("atlas-cache-scope-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for (file, text) in [
            ("base/a.cpp", "int f() { return 1; }\n"),
            ("ov1/a.cpp", "int f() { return 2; }\n"),
            ("ov1/new/n.h", "int n();\n"),
            ("ov2/a.cpp", "int f() { return 2; }\n"),
            ("ov2/new/n.h", "int n();\n"),
            ("ov3/a.cpp", "int f() { return 3; }\n"),
        ] {
            std::fs::create_dir_all(dir.join(file).parent().expect("parent")).expect("dir");
            std::fs::write(dir.join(file), text).expect("write");
        }
        let c = Cache {
            dir: dir.join("cache"),
            salt: String::new(),
            outside: Mutex::new(HashMap::new()),
        };
        let root = dir.join("base");
        let unit = Unit {
            file: root.join("a.cpp"),
            dir: root.clone(),
            args: vec!["clang++".into(), "-std=c++17".into()],
            outputs: Vec::new(),
        };
        let base = scope(&root.to_string_lossy());
        let key = |s: &Scope| c.session(s, None).key(&unit).expect("key").path;
        let changed = [
            Scope {
                symlinks_keep: true,
                ..base.clone()
            },
            Scope {
                include_roots: vec![(Some("ext".into()), dir.join("ext"))],
                ..base.clone()
            },
            Scope {
                clang_resource_dir: Some(dir.join("resource")),
                ..base.clone()
            },
        ];
        let mut keys: Vec<_> = changed.iter().map(&key).collect();
        keys.push(key(&base));
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), 4);

        let overlaid = |ov: &str, yaml: &str| Scope {
            overlay: Some(dir.join(ov)),
            vfs_overlay: Some(dir.join(yaml)),
            ..base.clone()
        };
        let (one, two) = (overlaid("ov1", "t1.yaml"), overlaid("ov2", "t2.yaml"));
        assert_eq!(key(&one), key(&two));
        assert_ne!(key(&one), key(&overlaid("ov3", "t1.yaml")));
        assert_ne!(key(&one), key(&base));

        // a result that read a header only the overlay has is stored, and found again by the
        // same bytes in another overlay, not without it
        let mut tu = Tu {
            file: "a.cpp".into(),
            includes: vec![root.join("new/n.h")],
            ..Tu::default()
        };
        let mut session = c.session(&one, None);
        let k = session.key(&unit).expect("key");
        session.put(&k, &unit, &mut tu);
        assert_eq!((session.stats.stored, session.stats.not_stored), (1, 0));
        let other = c.session(&two, None);
        assert!(other.get(&other.key(&unit).expect("key")).is_some());
        let plain = c.session(&base, None);
        assert!(plain.get(&k).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lookups_on_threads_hand_on_what_one_thread_does() {
        let dir = std::env::temp_dir().join(format!("atlas-cache-jobs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        // the last unit's source file is missing, so it has no key
        let units: Vec<Unit> = (0..12)
            .map(|i| {
                let file = dir.join(format!("u{i}.c"));
                if i < 11 {
                    std::fs::write(&file, format!("int f{i}(void) {{ return {i}; }}\n"))
                        .expect("write");
                }
                Unit {
                    file,
                    dir: dir.clone(),
                    args: vec!["-c".into()],
                    outputs: Vec::new(),
                }
            })
            .collect();
        let scope = Scope {
            root: dir.clone(),
            ..scope("/unused")
        };
        let tu = |u: &Unit| Tu {
            file: u
                .file
                .file_name()
                .expect("name")
                .to_string_lossy()
                .into_owned(),
            ..Tu::default()
        };
        let run = |jobs: usize| {
            let c = Cache {
                dir: dir.join(format!("cache-{jobs}")),
                salt: String::new(),
                outside: Mutex::new(HashMap::new()),
            };
            // units 2, 5, 8 and 11 are not in the cache
            let mut fill = c.session(&scope, None);
            for (_, u) in units[..11].iter().enumerate().filter(|(i, _)| i % 3 != 2) {
                let key = fill.key(u).expect("key");
                fill.put(&key, u, &mut tu(u));
            }
            let mut session = c.session(&scope, None);
            let (mut taken, mut misses) = (Vec::new(), Vec::new());
            parse(
                &mut session,
                &units,
                jobs,
                &mut |i, t| taken.push((i, t.file)),
                |m, done| {
                    misses = m.iter().map(|u| tu(u).file).collect();
                    // the last first, as worker processes may hand them on
                    for (j, u) in m.iter().enumerate().rev() {
                        done(j, tu(u));
                    }
                    Ok(())
                },
            )
            .expect("parse");
            (misses, taken, session.stats)
        };
        let one = run(1);
        assert_eq!(run(4), one);
        let (misses, taken, stats) = one;
        assert_eq!(misses, ["u2.c", "u5.c", "u8.c", "u11.c"]);
        let all: Vec<_> = (0..12).map(|i| (i, format!("u{i}.c"))).collect();
        assert_eq!(taken, all);
        let expected = Stats {
            hits: 8,
            parsed: 4,
            stored: 3,
            not_stored: 1,
        };
        assert_eq!(stats, expected);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
